//! A hash map and a hash set whose workings are compiled once.
//!
//! The standard library compiles its whole table, with the hash inlined,
//! for every pair of key and value types: over two kilobytes a pair, and
//! the readers and writers of documents have some eighty of them. Here the
//! entries are a vector in the order they were put in, and the table beside
//! it holds only positions and pieces of hashes, so finding, growing and
//! removing know nothing of the types. Growing moves only those, and hashes
//! nothing again.
//!
//! The hash multiplies by a random number drawn once a run, and keeps both
//! halves of the product: a few operations a word, where the standard one
//! takes some forty. Without the number no file can be made whose names
//! collide, and nothing a conversion writes tells it.
//!
//! The methods are those of the standard map that are used here, by the
//! same names. The one difference that shows is the order of iteration:
//! as put in, where the standard one is random (a removal moves the last
//! entry to the place of the one taken out).

use std::borrow::Borrow;
use std::fmt::{Debug, Formatter};
use std::hash::{BuildHasher, Hash, Hasher, RandomState};
use std::sync::OnceLock;

/// The table of a map: where each entry is, by the hash of its key.
#[derive(Clone, Default)]
struct Slots {
    /// A power of two of them, or none; open addressing, one after another.
    slots: Vec<Slot>,
}

/// The place of an entry, plus one (none: zero), and the hash of its key.
#[derive(Clone, Copy, Default)]
struct Slot {
    hash: u32,
    place: u32,
}

impl Slots {
    /// The next slot with this hash, from `at` on; none when an empty one
    /// comes first.
    fn next(&self, hash: u32, mut at: usize) -> Option<(usize, usize)> {
        let mask = self.slots.len().wrapping_sub(1);
        loop {
            at &= mask;
            let slot = self.slots.get(at)?;
            if slot.place == 0 {
                return None;
            }
            if slot.hash == hash {
                return Some((at, slot.place as usize - 1));
            }
            at += 1;
        }
    }

    /// Notes the entry at `place`, whose key is in no slot yet. Entries are
    /// some bytes each, so four thousand million of them fit no memory this
    /// runs in, and a place fits its word.
    #[inline(never)]
    fn add(&mut self, hash: u32, place: usize) {
        // Never more than three quarters full.
        if (place + 1) * 4 > self.slots.len() * 3 {
            self.grow_to(place + 1);
        }
        let place = place as u32 + 1;
        self.put(Slot { hash, place });
    }

    /// Puts a slot in the first free one from its hash on.
    fn put(&mut self, slot: Slot) {
        let mask = self.slots.len() - 1;
        let mut at = slot.hash as usize & mask;
        while self.slots[at].place != 0 {
            at = (at + 1) & mask;
        }
        self.slots[at] = slot;
    }

    /// Makes room for `count` entries.
    #[inline(never)]
    fn grow_to(&mut self, count: usize) {
        let length = (count * 4 / 3 + 1).next_power_of_two().max(4);
        if length <= self.slots.len() {
            return;
        }
        let old = std::mem::replace(&mut self.slots, vec![Slot::default(); length]);
        for slot in old {
            if slot.place != 0 {
                self.put(slot);
            }
        }
    }

    /// The slot of the entry at `place`, which there is.
    fn slot_of(&self, hash: u32, place: usize) -> Option<usize> {
        let mut at = hash as usize;
        loop {
            let (slot, held) = self.next(hash, at)?;
            if held == place {
                return Some(slot);
            }
            at = slot + 1;
        }
    }

    /// Notes that the entry at `from` is at `to` now.
    #[inline(never)]
    fn renumber(&mut self, hash: u32, from: usize, to: usize) {
        if let Some(slot) = self.slot_of(hash, from) {
            self.slots[slot].place = to as u32 + 1;
        }
    }

    /// Empties the slot of the entry at `place`, and moves back those after
    /// it that would no longer be found.
    #[inline(never)]
    fn remove(&mut self, hash: u32, place: usize) {
        let Some(mut at) = self.slot_of(hash, place) else {
            return;
        };
        let mask = self.slots.len() - 1;
        let mut next = at;
        loop {
            next = (next + 1) & mask;
            let slot = self.slots[next];
            if slot.place == 0 {
                break;
            }
            // It may move back to `at` unless its hash starts it after.
            let home = slot.hash as usize & mask;
            if next.wrapping_sub(home) & mask >= next.wrapping_sub(at) & mask {
                self.slots[at] = slot;
                at = next;
            }
        }
        self.slots[at] = Slot::default();
    }
}

/// The number keys are hashed with: random, and odd, so that no word is lost
/// to it.
fn secret() -> u64 {
    static SECRET: OnceLock<u64> = OnceLock::new();
    *SECRET.get_or_init(|| RandomState::new().hash_one(0u64) | 1)
}

/// The product of two words, its upper half laid over its lower.
#[cfg(not(target_pointer_width = "32"))]
fn folded(left: u64, right: u64) -> u64 {
    let product = u128::from(left) * u128::from(right);
    product as u64 ^ (product >> 64) as u64
}

/// The same purpose served by two products of half words, crossed, where a
/// product of two words takes a function.
#[cfg(target_pointer_width = "32")]
fn folded(left: u64, right: u64) -> u64 {
    let low = (left & 0xFFFF_FFFF) * (right >> 32);
    let high = (left >> 32) * (right & 0xFFFF_FFFF);
    low ^ high.rotate_right(32)
}

/// A key's hash as it is made.
struct Folded {
    state: u64,
    secret: u64,
}

impl Folded {
    fn add(&mut self, word: u64) {
        self.state = folded(self.state ^ word, self.secret);
    }
}

impl Hasher for Folded {
    fn finish(&self) -> u64 {
        self.state
    }

    fn write(&mut self, bytes: &[u8]) {
        let mut words = bytes.chunks_exact(8);
        for word in &mut words {
            self.add(u64::from_le_bytes(word.try_into().unwrap_or([0; 8])));
        }
        // What is left as two pieces of four bytes that may share some, or
        // as three bytes that may be the same; with its length, so that a
        // zero byte more tells.
        let rest = words.remainder();
        let piece = |start: usize| {
            let four = rest
                .get(start..start + 4)
                .and_then(|four| four.try_into().ok());
            u64::from(u32::from_le_bytes(four.unwrap_or([0; 4])))
        };
        let last = match rest {
            [] => return,
            [first, .., last] if rest.len() < 4 => {
                u64::from(u32::from_le_bytes([*first, rest[1], *last, 0]))
            }
            [only] => u64::from(*only),
            _ => piece(0) << 32 | piece(rest.len() - 4),
        };
        self.state = self.state.wrapping_add(rest.len() as u64);
        self.add(last);
    }

    fn write_u8(&mut self, value: u8) {
        self.add(u64::from(value));
    }

    fn write_u16(&mut self, value: u16) {
        self.add(u64::from(value));
    }

    fn write_u32(&mut self, value: u32) {
        self.add(u64::from(value));
    }

    fn write_u64(&mut self, value: u64) {
        self.add(value);
    }

    fn write_usize(&mut self, value: usize) {
        self.add(value as u64);
    }
}

/// A key's hash.
fn hash_of<Asked: Hash + ?Sized>(key: &Asked) -> u32 {
    let secret = secret();
    let mut hasher = Folded {
        state: secret.rotate_left(32),
        secret,
    };
    key.hash(&mut hasher);
    hasher.finish() as u32
}

/// `std::collections::HashMap`, compiled once for the most part.
#[derive(Clone)]
pub struct HashMap<Key, Value> {
    entries: Vec<(Key, Value)>,
    slots: Slots,
}

impl<Key, Value> Default for HashMap<Key, Value> {
    fn default() -> Self {
        Self::new()
    }
}

impl<Key, Value> HashMap<Key, Value> {
    /// A map of nothing, which holds no memory.
    pub fn new() -> Self {
        HashMap {
            entries: Vec::new(),
            slots: Slots::default(),
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The entries, in the order they were put in.
    pub fn iter(&self) -> impl Iterator<Item = (&Key, &Value)> {
        self.entries.iter().map(|(key, value)| (key, value))
    }

    pub fn keys(&self) -> impl Iterator<Item = &Key> {
        self.entries.iter().map(|(key, _)| key)
    }

    pub fn values(&self) -> impl Iterator<Item = &Value> {
        self.entries.iter().map(|(_, value)| value)
    }

    pub fn values_mut(&mut self) -> impl Iterator<Item = &mut Value> {
        self.entries.iter_mut().map(|(_, value)| value)
    }
}

impl<Key: Hash + Eq, Value> HashMap<Key, Value> {
    pub fn with_capacity(count: usize) -> Self {
        let mut map = Self::new();
        map.entries.reserve(count);
        map.slots.grow_to(count);
        map
    }

    /// The hash of a key, and where its entry is.
    #[inline(never)]
    fn find<Asked>(&self, key: &Asked) -> (u32, Option<usize>)
    where
        Key: Borrow<Asked>,
        Asked: Hash + Eq + ?Sized,
    {
        let hash = hash_of(key);
        let mut at = hash as usize;
        while let Some((slot, place)) = self.slots.next(hash, at) {
            if self.entries[place].0.borrow() == key {
                return (hash, Some(place));
            }
            at = slot + 1;
        }
        (hash, None)
    }

    /// Where the entry of a key is.
    fn place<Asked>(&self, key: &Asked) -> Option<usize>
    where
        Key: Borrow<Asked>,
        Asked: Hash + Eq + ?Sized,
    {
        if self.entries.is_empty() {
            return None;
        }
        self.find(key).1
    }

    /// Adds the entry of a key that is not there. Its place.
    fn add(&mut self, hash: u32, key: Key, value: Value) -> usize {
        let place = self.entries.len();
        self.entries.push((key, value));
        self.slots.add(hash, place);
        place
    }

    pub fn get<Asked>(&self, key: &Asked) -> Option<&Value>
    where
        Key: Borrow<Asked>,
        Asked: Hash + Eq + ?Sized,
    {
        self.place(key).map(|place| &self.entries[place].1)
    }

    pub fn get_mut<Asked>(&mut self, key: &Asked) -> Option<&mut Value>
    where
        Key: Borrow<Asked>,
        Asked: Hash + Eq + ?Sized,
    {
        self.place(key).map(|place| &mut self.entries[place].1)
    }

    pub fn contains_key<Asked>(&self, key: &Asked) -> bool
    where
        Key: Borrow<Asked>,
        Asked: Hash + Eq + ?Sized,
    {
        self.place(key).is_some()
    }

    /// Gives a key a value; the one it had.
    pub fn insert(&mut self, key: Key, value: Value) -> Option<Value> {
        match self.entry(key) {
            Entry::Occupied(mut entry) => Some(std::mem::replace(entry.get_mut(), value)),
            Entry::Vacant(entry) => {
                entry.insert(value);
                None
            }
        }
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.slots.slots.clear();
    }

    /// Keeps the entries `is_kept` says to.
    pub fn retain(&mut self, mut is_kept: impl FnMut(&Key, &mut Value) -> bool) {
        let entries = std::mem::take(&mut self.entries);
        self.clear();
        for (key, mut value) in entries {
            if is_kept(&key, &mut value) {
                self.insert(key, value);
            }
        }
    }

    pub fn remove<Asked>(&mut self, key: &Asked) -> Option<Value>
    where
        Key: Borrow<Asked>,
        Asked: Hash + Eq + ?Sized,
    {
        let (hash, place) = self.find(key);
        let place = place?;
        self.slots.remove(hash, place);
        // The last entry takes the place of the one removed.
        let last = self.entries.len() - 1;
        if place < last {
            self.slots
                .renumber(hash_of(&self.entries[last].0), last, place);
        }
        Some(self.entries.swap_remove(place).1)
    }

    pub fn entry(&mut self, key: Key) -> Entry<'_, Key, Value> {
        match self.find(&key) {
            (_, Some(place)) => Entry::Occupied(OccupiedEntry { map: self, place }),
            (hash, None) => Entry::Vacant(VacantEntry {
                map: self,
                hash,
                key,
            }),
        }
    }
}

/// The entry of a key, there or not yet.
pub enum Entry<'m, Key, Value> {
    Occupied(OccupiedEntry<'m, Key, Value>),
    Vacant(VacantEntry<'m, Key, Value>),
}

pub struct OccupiedEntry<'m, Key, Value> {
    map: &'m mut HashMap<Key, Value>,
    place: usize,
}

pub struct VacantEntry<'m, Key, Value> {
    map: &'m mut HashMap<Key, Value>,
    hash: u32,
    key: Key,
}

impl<'m, Key, Value> OccupiedEntry<'m, Key, Value> {
    pub fn get(&self) -> &Value {
        &self.map.entries[self.place].1
    }

    pub fn get_mut(&mut self) -> &mut Value {
        &mut self.map.entries[self.place].1
    }

    pub fn into_mut(self) -> &'m mut Value {
        &mut self.map.entries[self.place].1
    }
}

impl<'m, Key: Hash + Eq, Value> VacantEntry<'m, Key, Value> {
    pub fn insert(self, value: Value) -> &'m mut Value {
        let place = self.map.add(self.hash, self.key, value);
        &mut self.map.entries[place].1
    }
}

impl<'m, Key: Hash + Eq, Value> Entry<'m, Key, Value> {
    pub fn and_modify(mut self, change: impl FnOnce(&mut Value)) -> Self {
        if let Entry::Occupied(entry) = &mut self {
            change(entry.get_mut());
        }
        self
    }

    pub fn or_insert(self, value: Value) -> &'m mut Value {
        self.or_insert_with(|| value)
    }

    pub fn or_insert_with(self, value: impl FnOnce() -> Value) -> &'m mut Value {
        match self {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => entry.insert(value()),
        }
    }

    pub fn or_default(self) -> &'m mut Value
    where
        Value: Default,
    {
        self.or_insert_with(Value::default)
    }
}

impl<Key: Debug, Value: Debug> Debug for HashMap<Key, Value> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        formatter.debug_map().entries(self).finish()
    }
}

impl<Key: Hash + Eq, Value: PartialEq> PartialEq for HashMap<Key, Value> {
    fn eq(&self, other: &Self) -> bool {
        self.len() == other.len()
            && self
                .iter()
                .all(|(key, value)| other.get(key) == Some(value))
    }
}

impl<Key, Value> IntoIterator for HashMap<Key, Value> {
    type Item = (Key, Value);
    type IntoIter = std::vec::IntoIter<(Key, Value)>;

    fn into_iter(self) -> Self::IntoIter {
        self.entries.into_iter()
    }
}

/// The entries of a map, one after another.
pub type Iter<'m, Key, Value> = std::iter::Map<
    std::slice::Iter<'m, (Key, Value)>,
    fn(&'m (Key, Value)) -> (&'m Key, &'m Value),
>;

impl<'m, Key, Value> IntoIterator for &'m HashMap<Key, Value> {
    type Item = (&'m Key, &'m Value);
    type IntoIter = Iter<'m, Key, Value>;

    fn into_iter(self) -> Self::IntoIter {
        self.entries.iter().map(|(key, value)| (key, value))
    }
}

impl<Key: Hash + Eq, Value> Extend<(Key, Value)> for HashMap<Key, Value> {
    fn extend<Entries: IntoIterator<Item = (Key, Value)>>(&mut self, entries: Entries) {
        for (key, value) in entries {
            self.insert(key, value);
        }
    }
}

impl<Key: Hash + Eq, Value> FromIterator<(Key, Value)> for HashMap<Key, Value> {
    fn from_iter<Entries: IntoIterator<Item = (Key, Value)>>(entries: Entries) -> Self {
        let mut map = Self::new();
        map.extend(entries);
        map
    }
}

impl<Key, Asked, Value> std::ops::Index<&Asked> for HashMap<Key, Value>
where
    Key: Hash + Eq + Borrow<Asked>,
    Asked: Hash + Eq + ?Sized,
{
    type Output = Value;

    fn index(&self, key: &Asked) -> &Value {
        match self.place(key) {
            Some(place) => &self.entries[place].1,
            None => panic!("no entry of this key"),
        }
    }
}

/// `std::collections::HashSet`, the keys of a `HashMap`.
#[derive(Clone)]
pub struct HashSet<Key> {
    keys: HashMap<Key, ()>,
}

impl<Key> Default for HashSet<Key> {
    fn default() -> Self {
        Self::new()
    }
}

impl<Key> HashSet<Key> {
    pub fn new() -> Self {
        HashSet {
            keys: HashMap::new(),
        }
    }

    pub fn len(&self) -> usize {
        self.keys.len()
    }

    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    /// The keys, in the order they were put in.
    pub fn iter(&self) -> impl Iterator<Item = &Key> {
        self.keys.keys()
    }
}

impl<Key: Hash + Eq> HashSet<Key> {
    /// Adds a key. Whether it was not there.
    pub fn insert(&mut self, key: Key) -> bool {
        self.keys.insert(key, ()).is_none()
    }

    pub fn contains<Asked>(&self, key: &Asked) -> bool
    where
        Key: Borrow<Asked>,
        Asked: Hash + Eq + ?Sized,
    {
        self.keys.contains_key(key)
    }

    pub fn remove<Asked>(&mut self, key: &Asked) -> bool
    where
        Key: Borrow<Asked>,
        Asked: Hash + Eq + ?Sized,
    {
        self.keys.remove(key).is_some()
    }
}

impl<Key: Hash + Eq> Extend<Key> for HashSet<Key> {
    fn extend<Keys: IntoIterator<Item = Key>>(&mut self, keys: Keys) {
        for key in keys {
            self.insert(key);
        }
    }
}

impl<Key: Hash + Eq> FromIterator<Key> for HashSet<Key> {
    fn from_iter<Keys: IntoIterator<Item = Key>>(keys: Keys) -> Self {
        let mut set = Self::new();
        set.extend(keys);
        set
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn does_what_the_standard_map_does() {
        let mut state = 0x9E37_79B9_7F4A_7C15_u64;
        let mut next = |most: u64| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state % most
        };
        for keys in [3, 40, 1000] {
            let mut ours: HashMap<String, u64> = HashMap::new();
            let mut theirs: std::collections::HashMap<String, u64> = Default::default();
            for step in 0..6000 {
                let key = next(keys).to_string();
                match next(5) {
                    0 | 1 => assert_eq!(ours.insert(key.clone(), step), theirs.insert(key, step)),
                    2 => assert_eq!(ours.remove(&key), theirs.remove(&key)),
                    3 => {
                        *ours.entry(key.clone()).or_default() += 1;
                        *theirs.entry(key).or_default() += 1;
                    }
                    _ => assert_eq!(ours.get(&key), theirs.get(&key)),
                }
                assert_eq!(ours.len(), theirs.len());
            }
            let mut held: Vec<_> = ours.clone().into_iter().collect();
            held.sort();
            let mut expected: Vec<_> = theirs.into_iter().collect();
            expected.sort();
            assert_eq!(held, expected);
            for (key, value) in &ours {
                assert_eq!(ours[key.as_str()], *value);
            }
        }
    }

    #[test]
    fn iterates_in_the_order_of_insertion() {
        let set: HashSet<u32> = (0..500).rev().chain(0..500).collect();
        assert!(set.iter().copied().eq((0..500).rev()));
        assert!(set.contains(&7) && !set.contains(&500));
        let empty: HashMap<u8, u8> = HashMap::new();
        assert_eq!(empty.get(&0), None);
        let roomy: HashMap<u8, u8> = HashMap::with_capacity(100);
        assert_eq!(roomy.get(&0), None);
    }
}
