//! Encrypted PDFs that open without a password (the standard security
//! handler, revisions 2 to 6, with an empty user password): the key, and
//! the RC4 and AES that streams and strings are under. A file that asks
//! for a password is refused, as is any other handler.
//!
//! The ciphers and hashes are here because nothing else in the library
//! needs them; they undo what the file says and guard nothing.

use crate::io::pdf::PdfError;
use crate::io::pdf::object::{Dictionary, Object};

#[cold]
#[inline(never)]
fn fail(message: &str) -> PdfError {
    PdfError(message.to_string())
}

const NEEDS_PASSWORD: &str = "the PDF is encrypted and asks for a password: not supported";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Cipher {
    None,
    Rc4,
    Aes128,
    Aes256,
}

/// What decrypts a document's strings and streams.
pub struct Decryptor {
    key: Vec<u8>,
    strings: Cipher,
    streams: Cipher,
    /// Whether the document's metadata stream is encrypted too.
    metadata: bool,
}

const PADDING: [u8; 32] = [
    0x28, 0xBF, 0x4E, 0x5E, 0x4E, 0x75, 0x8A, 0x41, 0x64, 0x00, 0x4E, 0x56, 0xFF, 0xFA, 0x01, 0x08,
    0x2E, 0x2E, 0x00, 0xB6, 0xD0, 0x68, 0x3E, 0x80, 0x2F, 0x0C, 0xA9, 0xFE, 0x64, 0x53, 0x69, 0x7A,
];

impl Decryptor {
    /// Reads the encryption dictionary (its values resolved) and finds the
    /// key the empty password gives; `id` is the first file identifier.
    pub fn new(dictionary: &Dictionary, id: &[u8]) -> Result<Decryptor, PdfError> {
        let integer = |key: &[u8]| dictionary.get(key).and_then(Object::as_integer);
        let string = |key: &[u8]| match dictionary.get(key) {
            Some(Object::String(bytes)) => bytes.as_slice(),
            _ => &[],
        };
        if dictionary.get(b"Filter").and_then(Object::as_name) != Some(b"Standard") {
            return Err(fail(
                "the PDF is encrypted by a handler that is not the standard one: not supported",
            ));
        }
        let version = integer(b"V").unwrap_or(0);
        let revision = integer(b"R").unwrap_or(2);
        let metadata = !matches!(
            dictionary.get(b"EncryptMetadata"),
            Some(Object::Bool(false))
        );
        let bits = integer(b"Length").unwrap_or(40);
        // Some writers give the length in bytes.
        let bits = if bits < 40 { bits * 8 } else { bits };
        let mut length = (bits.clamp(40, 256) / 8) as usize;
        if version == 4 && dictionary.get(b"Length").is_none() {
            length = 16;
        }
        let (strings, streams, length) = match version {
            1 => (Cipher::Rc4, Cipher::Rc4, 5),
            2 | 3 => (Cipher::Rc4, Cipher::Rc4, length.min(16)),
            4 | 5 => {
                let filter = |key: &[u8]| -> Result<Cipher, PdfError> {
                    let name = dictionary
                        .get(key)
                        .and_then(Object::as_name)
                        .unwrap_or(b"Identity");
                    if name == b"Identity" {
                        return Ok(Cipher::None);
                    }
                    let method = dictionary
                        .get(b"CF")
                        .and_then(Object::as_dictionary)
                        .and_then(|filters| filters.get(name))
                        .and_then(Object::as_dictionary)
                        .and_then(|filter| filter.get(b"CFM"))
                        .and_then(Object::as_name);
                    match method {
                        Some(b"V2") => Ok(Cipher::Rc4),
                        Some(b"AESV2") => Ok(Cipher::Aes128),
                        Some(b"AESV3") => Ok(Cipher::Aes256),
                        Some(b"None") | None => Ok(Cipher::None),
                        _ => Err(fail(
                            "the PDF is encrypted by a method that is not supported",
                        )),
                    }
                };
                let (strings, streams) = (filter(b"StrF")?, filter(b"StmF")?);
                let is_aes = strings == Cipher::Aes128 || streams == Cipher::Aes128;
                let length = match version {
                    5 => 32,
                    _ if is_aes => 16,
                    _ => length.min(16),
                };
                (strings, streams, length)
            }
            _ => {
                return Err(fail(
                    "the PDF is encrypted by a method that is not supported",
                ));
            }
        };
        if strings == Cipher::None && streams == Cipher::None {
            // Only what is attached is under a password.
            return Ok(Decryptor {
                key: Vec::new(),
                strings,
                streams,
                metadata,
            });
        }
        // Of the lengths a file of version 4 may mean, the one that fits.
        let lengths: &[usize] = if version == 4 {
            &[length, 16, 5]
        } else {
            &[length]
        };
        let key = if revision >= 5 {
            modern_key(string(b"U"), string(b"UE"), revision)?
        } else {
            let permissions = integer(b"P").unwrap_or(0) as i32;
            let attempt = |length: &usize| {
                legacy_key(
                    string(b"O"),
                    string(b"U"),
                    permissions,
                    id,
                    revision,
                    *length,
                    metadata,
                )
            };
            let found = lengths.iter().find_map(|length| attempt(length).ok());
            found.ok_or_else(|| fail(NEEDS_PASSWORD))?
        };
        Ok(Decryptor {
            key,
            strings,
            streams,
            metadata,
        })
    }

    /// The key of one object: the file's with the object's numbers mixed in.
    fn object_key(&self, cipher: Cipher, number: u32, generation: u16) -> Vec<u8> {
        if cipher == Cipher::Aes256 {
            return self.key.clone();
        }
        let mut seed = self.key.clone();
        seed.extend_from_slice(&number.to_le_bytes()[..3]);
        seed.extend_from_slice(&generation.to_le_bytes());
        if cipher == Cipher::Aes128 {
            seed.extend_from_slice(b"sAlT");
        }
        let length = (self.key.len() + 5).min(16);
        md5(&seed)[..length].to_vec()
    }

    fn run(&self, cipher: Cipher, data: &[u8], number: u32, generation: u16) -> Vec<u8> {
        match cipher {
            Cipher::None => data.to_vec(),
            Cipher::Rc4 => {
                let mut data = data.to_vec();
                rc4(&self.object_key(cipher, number, generation), &mut data);
                data
            }
            Cipher::Aes128 | Cipher::Aes256 => {
                aes_cbc(&self.object_key(cipher, number, generation), data)
            }
        }
    }

    /// Whether streams are as they are in the file.
    pub fn leaves(&self, dictionary: &Dictionary) -> bool {
        let kind = dictionary.get(b"Type").and_then(Object::as_name);
        let is_plain = kind == Some(b"XRef") || (kind == Some(b"Metadata") && !self.metadata);
        // A stream that names the Identity crypt filter is not encrypted.
        let is_identity = crate::io::pdf::filter::filters(dictionary)
            .first()
            .is_some_and(|(name, parameters)| {
                name == b"Crypt"
                    && parameters
                        .as_ref()
                        .and_then(|parameters| parameters.get(b"Name"))
                        .and_then(Object::as_name)
                        .is_none_or(|name| name == b"Identity")
            });
        self.streams == Cipher::None || is_plain || is_identity
    }

    pub fn stream(&self, data: &[u8], number: u32, generation: u16) -> Vec<u8> {
        self.run(self.streams, data, number, generation)
    }

    /// Decrypts every string in an object read from the file itself.
    pub fn strings(&self, object: &mut Object, number: u32, generation: u16) {
        if self.strings == Cipher::None {
            return;
        }
        match object {
            Object::String(bytes) => {
                *bytes = self.run(self.strings, bytes, number, generation);
            }
            Object::Array(items) => {
                for item in items {
                    self.strings(item, number, generation);
                }
            }
            Object::Dictionary(dictionary) | Object::Stream(dictionary, _) => {
                for (_, value) in &mut dictionary.0 {
                    self.strings(value, number, generation);
                }
            }
            _ => {}
        }
    }
}

/// Revisions 2 to 4: the key from the padded empty password, checked
/// against `/U`.
fn legacy_key(
    owner: &[u8],
    user: &[u8],
    permissions: i32,
    id: &[u8],
    revision: i64,
    length: usize,
    metadata: bool,
) -> Result<Vec<u8>, PdfError> {
    let mut seed = PADDING.to_vec();
    seed.extend_from_slice(owner.get(..32).unwrap_or(owner));
    seed.extend_from_slice(&permissions.to_le_bytes());
    seed.extend_from_slice(id);
    if revision >= 4 && !metadata {
        seed.extend_from_slice(&[0xFF; 4]);
    }
    let mut digest = md5(&seed);
    if revision >= 3 {
        for _ in 0..50 {
            digest = md5(&digest[..length]);
        }
    }
    let key = digest[..length].to_vec();
    let is_right = if revision == 2 {
        let mut check = PADDING.to_vec();
        rc4(&key, &mut check);
        user.get(..32) == Some(&check[..])
    } else {
        let mut seed = PADDING.to_vec();
        seed.extend_from_slice(id);
        let mut check = md5(&seed);
        for round in 0..20u8 {
            let turned: Vec<u8> = key.iter().map(|byte| byte ^ round).collect();
            rc4(&turned, &mut check);
        }
        user.get(..16) == Some(&check[..])
    };
    if is_right {
        Ok(key)
    } else {
        Err(fail(NEEDS_PASSWORD))
    }
}

/// Revisions 5 and 6: the file's key is in `/UE`, under a hash of the
/// password (empty here) and a salt from `/U`.
fn modern_key(user: &[u8], wrapped: &[u8], revision: i64) -> Result<Vec<u8>, PdfError> {
    let (Some(check), Some(salt), Some(key_salt), Some(wrapped)) = (
        user.get(..32),
        user.get(32..40),
        user.get(40..48),
        wrapped.get(..32),
    ) else {
        return Err(fail("the PDF's encryption dictionary is damaged"));
    };
    let hash = |salt: &[u8]| {
        if revision == 5 {
            sha256(salt).to_vec()
        } else {
            hardened(salt)
        }
    };
    if hash(salt) != check {
        return Err(fail(NEEDS_PASSWORD));
    }
    let aes = Aes::new(&hash(key_salt));
    let mut key = Vec::with_capacity(32);
    let mut previous = [0u8; 16];
    for block in wrapped.chunks_exact(16) {
        let mut state = [0u8; 16];
        state.copy_from_slice(block);
        aes.decrypt(&mut state);
        key.extend(
            state
                .iter()
                .zip(&previous)
                .map(|(byte, chain)| byte ^ chain),
        );
        previous.copy_from_slice(block);
    }
    Ok(key)
}

/// ISO 32000-2, algorithm 2.B, for the empty password.
fn hardened(salt: &[u8]) -> Vec<u8> {
    let mut key = sha256(salt).to_vec();
    let mut round = 0;
    loop {
        let mut block = Vec::with_capacity(64 * key.len());
        for _ in 0..64 {
            block.extend_from_slice(&key);
        }
        let aes = Aes::new(&key[..16]);
        let mut chain = [0u8; 16];
        chain.copy_from_slice(&key[16..32]);
        for part in block.chunks_exact_mut(16) {
            for (byte, link) in chain.iter_mut().zip(part.iter()) {
                *byte ^= link;
            }
            aes.encrypt(&mut chain);
            part.copy_from_slice(&chain);
        }
        let sum: u32 = block[..16].iter().map(|byte| u32::from(*byte)).sum();
        key = match sum % 3 {
            0 => sha256(&block).to_vec(),
            1 => sha512(&block, true),
            _ => sha512(&block, false),
        };
        round += 1;
        let last = block[block.len() - 1];
        if round >= 64 && u32::from(last) <= round - 32 {
            key.truncate(32);
            return key;
        }
    }
}

fn rc4(key: &[u8], data: &mut [u8]) {
    if key.is_empty() {
        return;
    }
    let mut state: [u8; 256] = std::array::from_fn(|index| index as u8);
    let mut other = 0usize;
    for index in 0..256 {
        other = (other + usize::from(state[index]) + usize::from(key[index % key.len()])) & 255;
        state.swap(index, other);
    }
    let (mut first, mut second) = (0usize, 0usize);
    for byte in data {
        first = (first + 1) & 255;
        second = (second + usize::from(state[first])) & 255;
        state.swap(first, second);
        let at = usize::from(state[first].wrapping_add(state[second]));
        *byte ^= state[at];
    }
}

/// MD5 (RFC 1321).
fn md5(data: &[u8]) -> [u8; 16] {
    const SHIFTS: [[u32; 4]; 4] = [
        [7, 12, 17, 22],
        [5, 9, 14, 20],
        [4, 11, 16, 23],
        [6, 10, 15, 21],
    ];
    // The sines the RFC defines the constants by.
    let sines: [u32; 64] =
        std::array::from_fn(|index| ((index as f64 + 1.0).sin().abs() * 4294967296.0) as u32);
    let mut state = [0x67452301u32, 0xefcdab89, 0x98badcfe, 0x10325476];
    let mut message = data.to_vec();
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&(data.len() as u64 * 8).to_le_bytes());
    for chunk in message.chunks_exact(64) {
        let words: [u32; 16] = std::array::from_fn(|index| {
            let at = index * 4;
            u32::from_le_bytes([chunk[at], chunk[at + 1], chunk[at + 2], chunk[at + 3]])
        });
        let [mut a, mut b, mut c, mut d] = state;
        for index in 0..64 {
            let (mix, word) = match index / 16 {
                0 => ((b & c) | (!b & d), index),
                1 => ((d & b) | (!d & c), (5 * index + 1) % 16),
                2 => (b ^ c ^ d, (3 * index + 5) % 16),
                _ => (c ^ (b | !d), (7 * index) % 16),
            };
            let sum = a
                .wrapping_add(mix)
                .wrapping_add(sines[index])
                .wrapping_add(words[word]);
            a = d;
            d = c;
            c = b;
            b = b.wrapping_add(sum.rotate_left(SHIFTS[index / 16][index % 4]));
        }
        for (total, value) in state.iter_mut().zip([a, b, c, d]) {
            *total = total.wrapping_add(value);
        }
    }
    let mut out = [0u8; 16];
    for (bytes, word) in out.chunks_exact_mut(4).zip(state) {
        bytes.copy_from_slice(&word.to_le_bytes());
    }
    out
}

/// The first `count` primes: SHA-2's constants are the fractions of their
/// roots.
fn primes(count: usize) -> Vec<u64> {
    let mut found: Vec<u64> = Vec::with_capacity(count);
    let mut candidate = 2;
    while found.len() < count {
        if found.iter().all(|prime| candidate % prime != 0) {
            found.push(candidate);
        }
        candidate += 1;
    }
    found
}

/// The first 64 bits of the fraction of a number's square root (`power`
/// 2) or cube root (3), by whole-number bisection.
fn root_fraction(number: u64, power: u32) -> u64 {
    // The root of number * 2^(64 * power), whose low 64 bits are wanted.
    let (mut low, mut high) = (0u128, 1u128 << 70);
    while high - low > 1 {
        let middle = (low + high) / 2;
        if power_at_most(middle, power, number) {
            low = middle;
        } else {
            high = middle;
        }
    }
    low as u64
}

/// Whether `root ^ power <= number * 2 ^ (64 * power)`, in limbs of 32 bits.
fn power_at_most(root: u128, power: u32, number: u64) -> bool {
    let limbs = |mut value: u128| {
        let mut out = Vec::new();
        while value > 0 {
            out.push((value & 0xFFFF_FFFF) as u64);
            value >>= 32;
        }
        out
    };
    let factor = limbs(root);
    let mut product = vec![1u64];
    for _ in 0..power {
        let mut next = vec![0u64; product.len() + factor.len() + 1];
        for (i, a) in product.iter().enumerate() {
            let mut carry = 0u64;
            for (j, b) in factor.iter().enumerate() {
                let sum = next[i + j] + a * b + carry;
                next[i + j] = sum & 0xFFFF_FFFF;
                carry = sum >> 32;
            }
            next[i + factor.len()] += carry;
        }
        product = next;
    }
    let shift = 2 * power as usize;
    let high: u128 = product
        .iter()
        .skip(shift)
        .rev()
        .fold(0u128, |value, limb| value << 32 | u128::from(*limb));
    let low_is_zero = product.iter().take(shift).all(|limb| *limb == 0);
    high < u128::from(number) || (high == u128::from(number) && low_is_zero)
}

fn sha256(data: &[u8]) -> [u8; 32] {
    let primes = primes(64);
    let mut state: [u32; 8] =
        std::array::from_fn(|index| (root_fraction(primes[index], 2) >> 32) as u32);
    let constants: Vec<u32> = primes
        .iter()
        .map(|prime| (root_fraction(*prime, 3) >> 32) as u32)
        .collect();
    let mut message = data.to_vec();
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&(data.len() as u64 * 8).to_be_bytes());
    for chunk in message.chunks_exact(64) {
        let mut words = [0u32; 64];
        for (word, bytes) in words.iter_mut().zip(chunk.chunks_exact(4)) {
            *word = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
        }
        for index in 16..64 {
            let (early, late) = (words[index - 15], words[index - 2]);
            let first = early.rotate_right(7) ^ early.rotate_right(18) ^ (early >> 3);
            let second = late.rotate_right(17) ^ late.rotate_right(19) ^ (late >> 10);
            words[index] = words[index - 16]
                .wrapping_add(first)
                .wrapping_add(words[index - 7])
                .wrapping_add(second);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = state;
        for index in 0..64 {
            let turned = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let choice = (e & f) ^ (!e & g);
            let first = h
                .wrapping_add(turned)
                .wrapping_add(choice)
                .wrapping_add(constants[index])
                .wrapping_add(words[index]);
            let other = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let majority = (a & b) ^ (a & c) ^ (b & c);
            let second = other.wrapping_add(majority);
            (h, g, f, e) = (g, f, e, d.wrapping_add(first));
            (d, c, b, a) = (c, b, a, first.wrapping_add(second));
        }
        for (total, value) in state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
            *total = total.wrapping_add(value);
        }
    }
    let mut out = [0u8; 32];
    for (bytes, word) in out.chunks_exact_mut(4).zip(state) {
        bytes.copy_from_slice(&word.to_be_bytes());
    }
    out
}

/// SHA-512, or SHA-384 when `short`.
fn sha512(data: &[u8], short: bool) -> Vec<u8> {
    thread_local! {
        static TABLES: (Vec<u64>, [u64; 16]) = {
            let primes = primes(80);
            let constants = primes.iter().map(|prime| root_fraction(*prime, 3)).collect();
            (constants, std::array::from_fn(|index| root_fraction(primes[index], 2)))
        };
    }
    TABLES.with(|(constants, starts)| {
        // SHA-384 starts from the ninth to the sixteenth primes.
        let first = if short { 8 } else { 0 };
        let mut state: [u64; 8] = std::array::from_fn(|index| starts[first + index]);
        let mut message = data.to_vec();
        message.push(0x80);
        while message.len() % 128 != 112 {
            message.push(0);
        }
        message.extend_from_slice(&(data.len() as u128 * 8).to_be_bytes());
        for chunk in message.chunks_exact(128) {
            let mut words = [0u64; 80];
            for (word, bytes) in words.iter_mut().zip(chunk.chunks_exact(8)) {
                *word = bytes
                    .iter()
                    .fold(0u64, |value, byte| value << 8 | u64::from(*byte));
            }
            for index in 16..80 {
                let (early, late) = (words[index - 15], words[index - 2]);
                let first = early.rotate_right(1) ^ early.rotate_right(8) ^ (early >> 7);
                let second = late.rotate_right(19) ^ late.rotate_right(61) ^ (late >> 6);
                words[index] = words[index - 16]
                    .wrapping_add(first)
                    .wrapping_add(words[index - 7])
                    .wrapping_add(second);
            }
            let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = state;
            for index in 0..80 {
                let turned = e.rotate_right(14) ^ e.rotate_right(18) ^ e.rotate_right(41);
                let choice = (e & f) ^ (!e & g);
                let first = h
                    .wrapping_add(turned)
                    .wrapping_add(choice)
                    .wrapping_add(constants[index])
                    .wrapping_add(words[index]);
                let other = a.rotate_right(28) ^ a.rotate_right(34) ^ a.rotate_right(39);
                let majority = (a & b) ^ (a & c) ^ (b & c);
                let second = other.wrapping_add(majority);
                (h, g, f, e) = (g, f, e, d.wrapping_add(first));
                (d, c, b, a) = (c, b, a, first.wrapping_add(second));
            }
            for (total, value) in state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
                *total = total.wrapping_add(value);
            }
        }
        let mut out: Vec<u8> = state.iter().flat_map(|word| word.to_be_bytes()).collect();
        if short {
            out.truncate(48);
        }
        out
    })
}

/// AES (FIPS 197) with a key of 16 or 32 bytes.
struct Aes {
    rounds: Vec<[u8; 16]>,
    forward: [u8; 256],
    backward: [u8; 256],
}

/// Twice a byte in AES's field.
fn doubled(value: u8) -> u8 {
    (value << 1) ^ (if value & 0x80 != 0 { 0x1B } else { 0 })
}

fn times(value: u8, factor: u8) -> u8 {
    let (mut value, mut factor, mut out) = (value, factor, 0);
    while factor > 0 {
        if factor & 1 != 0 {
            out ^= value;
        }
        value = doubled(value);
        factor >>= 1;
    }
    out
}

impl Aes {
    fn new(key: &[u8]) -> Aes {
        let (mut forward, mut backward) = ([0u8; 256], [0u8; 256]);
        // Each byte's inverse by walking the field with a generator and
        // its inverse, then the affine step.
        let (mut value, mut inverse) = (1u8, 1u8);
        loop {
            value ^= doubled(value);
            inverse ^= inverse << 1;
            inverse ^= inverse << 2;
            inverse ^= inverse << 4;
            if inverse & 0x80 != 0 {
                inverse ^= 0x09;
            }
            let mixed = inverse
                ^ inverse.rotate_left(1)
                ^ inverse.rotate_left(2)
                ^ inverse.rotate_left(3)
                ^ inverse.rotate_left(4);
            forward[usize::from(value)] = mixed ^ 0x63;
            if value == 1 {
                break;
            }
        }
        forward[0] = 0x63;
        for (index, value) in forward.iter().enumerate() {
            backward[usize::from(*value)] = index as u8;
        }
        let words = key.len() / 4;
        let count = 4 * (words + 7);
        let mut schedule: Vec<[u8; 4]> = key
            .chunks_exact(4)
            .map(|word| [word[0], word[1], word[2], word[3]])
            .collect();
        let mut constant = 1u8;
        for index in words..count {
            let mut word = schedule[index - 1];
            if index % words == 0 {
                word.rotate_left(1);
                word = word.map(|byte| forward[usize::from(byte)]);
                word[0] ^= constant;
                constant = doubled(constant);
            } else if words > 6 && index % words == 4 {
                word = word.map(|byte| forward[usize::from(byte)]);
            }
            let before = schedule[index - words];
            schedule.push(std::array::from_fn(|at| word[at] ^ before[at]));
        }
        let rounds = schedule
            .chunks_exact(4)
            .map(|words| std::array::from_fn(|at| words[at / 4][at % 4]))
            .collect();
        Aes {
            rounds,
            forward,
            backward,
        }
    }

    fn add(state: &mut [u8; 16], round: &[u8; 16]) {
        for (byte, key) in state.iter_mut().zip(round) {
            *byte ^= key;
        }
    }

    fn encrypt(&self, state: &mut [u8; 16]) {
        let last = self.rounds.len() - 1;
        Aes::add(state, &self.rounds[0]);
        for round in 1..=last {
            let from = state.map(|byte| self.forward[usize::from(byte)]);
            for (at, byte) in state.iter_mut().enumerate() {
                *byte = from[(at + 4 * (at % 4)) % 16];
            }
            if round < last {
                for column in state.chunks_exact_mut(4) {
                    let whole = column[0] ^ column[1] ^ column[2] ^ column[3];
                    let first = column[0];
                    for at in 0..4 {
                        let next = if at == 3 { first } else { column[at + 1] };
                        column[at] ^= whole ^ doubled(column[at] ^ next);
                    }
                }
            }
            Aes::add(state, &self.rounds[round]);
        }
    }

    fn decrypt(&self, state: &mut [u8; 16]) {
        let last = self.rounds.len() - 1;
        Aes::add(state, &self.rounds[last]);
        for round in (0..last).rev() {
            let from = *state;
            for (at, byte) in from.iter().enumerate() {
                state[(at + 4 * (at % 4)) % 16] = self.backward[usize::from(*byte)];
            }
            Aes::add(state, &self.rounds[round]);
            if round > 0 {
                for column in state.chunks_exact_mut(4) {
                    // The inverse mix is the forward one after this step.
                    let even = doubled(doubled(column[0] ^ column[2]));
                    let odd = doubled(doubled(column[1] ^ column[3]));
                    column[0] ^= even;
                    column[1] ^= odd;
                    column[2] ^= even;
                    column[3] ^= odd;
                    let whole = column[0] ^ column[1] ^ column[2] ^ column[3];
                    let first = column[0];
                    for at in 0..4 {
                        let next = if at == 3 { first } else { column[at + 1] };
                        column[at] ^= whole ^ doubled(column[at] ^ next);
                    }
                }
            }
        }
    }
}

/// AES-CBC with the vector first and the padding taken off; blocks cut
/// short at the end are left out.
fn aes_cbc(key: &[u8], data: &[u8]) -> Vec<u8> {
    if data.len() < 32 || !matches!(key.len(), 16 | 32) {
        return Vec::new();
    }
    let aes = FastAes::new(Aes::new(key));
    let mut out = Vec::with_capacity(data.len() - 16);
    let (vector, body) = data.split_at(16);
    let mut previous = vector;
    for block in body.chunks_exact(16) {
        let mut state = [0u8; 16];
        state.copy_from_slice(block);
        aes.decrypt(&mut state);
        out.extend(state.iter().zip(previous).map(|(byte, chain)| byte ^ chain));
        previous = block;
    }
    if let Some(padding) = out.last().copied()
        && (1..=16).contains(&padding)
    {
        out.truncate(out.len() - usize::from(padding));
    }
    out
}

/// AES decryption by tables, for whole streams.
struct FastAes {
    aes: Aes,
    /// A byte's part of the inverse mix, as the first of its column.
    mixed: Vec<u32>,
    /// The round keys with the inverse mix applied, as columns.
    rounds: Vec<[u32; 4]>,
}

impl FastAes {
    fn new(aes: Aes) -> FastAes {
        let column = |value: u8| {
            u32::from_be_bytes([
                times(value, 14),
                times(value, 9),
                times(value, 13),
                times(value, 11),
            ])
        };
        let mixed = (0..=255u8)
            .map(|byte| column(aes.backward[usize::from(byte)]))
            .collect();
        let last = aes.rounds.len() - 1;
        let rounds = aes
            .rounds
            .iter()
            .enumerate()
            .map(|(index, round)| {
                std::array::from_fn(|at| {
                    let word: [u8; 4] = std::array::from_fn(|byte| round[4 * at + byte]);
                    if index == 0 || index == last {
                        return u32::from_be_bytes(word);
                    }
                    (0..4).fold(0, |total, byte| {
                        total ^ column(word[byte]).rotate_right(8 * byte as u32)
                    })
                })
            })
            .collect();
        FastAes { aes, mixed, rounds }
    }

    fn decrypt(&self, state: &mut [u8; 16]) {
        let last = self.rounds.len() - 1;
        let mut columns: [u32; 4] = std::array::from_fn(|at| {
            let bytes = std::array::from_fn(|byte| state[4 * at + byte]);
            u32::from_be_bytes(bytes) ^ self.rounds[last][at]
        });
        let byte_of = |columns: &[u32; 4], at: usize, row: usize| {
            (columns[(at + 4 - row) % 4] >> (24 - 8 * row)) as u8
        };
        for round in (1..last).rev() {
            columns = std::array::from_fn(|at| {
                (0..4).fold(self.rounds[round][at], |total, row| {
                    let byte = byte_of(&columns, at, row);
                    total ^ self.mixed[usize::from(byte)].rotate_right(8 * row as u32)
                })
            });
        }
        for at in 0..4 {
            let word: [u8; 4] = std::array::from_fn(|row| {
                self.aes.backward[usize::from(byte_of(&columns, at, row))]
            });
            let word = u32::from_be_bytes(word) ^ self.rounds[0][at];
            state[4 * at..4 * at + 4].copy_from_slice(&word.to_be_bytes());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    #[test]
    fn hashes_match_their_published_vectors() {
        assert_eq!(hex(&md5(b"abc")), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(
            hex(&sha256(b"abc")),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            hex(&sha512(b"abc", false)),
            "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f"
        );
        assert_eq!(
            hex(&sha512(b"abc", true)),
            "cb00753f45a35e8bb5a03d699ac65007272c32ab0eded1631a8b605a43ff5bed8086072ba1e7cc2358baeca134c825a7"
        );
    }

    #[test]
    fn ciphers_match_their_published_vectors() {
        let mut data = b"Plaintext".to_vec();
        rc4(b"Key", &mut data);
        assert_eq!(hex(&data), "bbf316e8d940af0ad3");
        // FIPS 197, appendix C: AES-128 and AES-256.
        for (length, coded) in [
            (16u8, "69c4e0d86a7b0430d8cdb78070b4c55a"),
            (32, "8ea2b7ca516745bfeafc49904b496089"),
        ] {
            let key: Vec<u8> = (0..length).collect();
            let plain: [u8; 16] = std::array::from_fn(|at| at as u8 * 0x11);
            let aes = Aes::new(&key);
            let mut state = plain;
            aes.encrypt(&mut state);
            assert_eq!(hex(&state), coded);
            let mut again = state;
            aes.decrypt(&mut again);
            assert_eq!(again, plain);
            FastAes::new(aes).decrypt(&mut state);
            assert_eq!(state, plain);
        }
    }
}
