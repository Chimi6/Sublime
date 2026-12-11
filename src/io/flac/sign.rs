//! The MD5 signature of a stream's samples, taken as they pass. Hashing
//! is a third of a fast encode or decode and depends on nothing else, so
//! where there is a second core it runs on a thread of its own, fed the
//! samples in order through a bounded queue; elsewhere (one core, a
//! WebAssembly module without threads: `crate::threads`) it runs in
//! line.
//!
//! That thread is what bounds a fast encode on many cores, so it is
//! given as little else to do as can be: the samples may come already
//! packed into the bytes that are hashed (`update_packed`), which the
//! encoder's workers do.

use super::md5::Md5;
use crate::audio::pcm::{self, Endian, Packing};

/// Hashes blocks of interleaved samples as a FLAC signature does: each
/// sample as a little-endian signed integer in whole bytes.
struct Hasher {
    md5: Md5,
    packing: Packing,
    packed: Vec<u8>,
}

/// How a signature takes samples of `bits` bits: the bytes that are
/// hashed are `pcm::pack`'s under this layout.
pub fn packing(bits: u8) -> Packing {
    Packing {
        bytes: usize::from(bits).div_ceil(8),
        endian: Endian::Little,
        offset_binary: false,
        padding: 0,
    }
}

impl Hasher {
    fn new(bits: u8) -> Hasher {
        Hasher {
            md5: Md5::default(),
            packing: packing(bits),
            packed: Vec::new(),
        }
    }

    fn update(&mut self, samples: &[i32]) {
        self.packed.clear();
        pcm::pack(samples, self.packing, &mut self.packed);
        self.md5.update(&self.packed);
    }
}

pub struct Signer {
    inline: Option<Hasher>,
    #[cfg(any(not(target_family = "wasm"), feature = "wasm-threads"))]
    thread: Option<thread::Remote>,
}

impl Signer {
    /// A signer for samples of `bits` bits.
    pub fn new(bits: u8) -> Signer {
        #[cfg(any(not(target_family = "wasm"), feature = "wasm-threads"))]
        {
            if crate::threads::several!()
                && let Some(remote) = thread::Remote::start(bits)
            {
                return Signer {
                    inline: None,
                    thread: Some(remote),
                };
            }
        }
        Signer {
            inline: Some(Hasher::new(bits)),
            #[cfg(any(not(target_family = "wasm"), feature = "wasm-threads"))]
            thread: None,
        }
    }

    /// Adds whole frames of interleaved samples.
    pub fn update(&mut self, samples: &[i32]) {
        if let Some(hasher) = &mut self.inline {
            hasher.update(samples);
            return;
        }
        #[cfg(any(not(target_family = "wasm"), feature = "wasm-threads"))]
        if let Some(remote) = &mut self.thread {
            remote.send(samples);
        }
    }

    /// Adds whole frames already packed as `packing` lays them out.
    /// Returns a buffer to pack the next into: `packed` itself, or one
    /// the hashing thread is done with.
    pub fn update_packed(&mut self, packed: Vec<u8>) -> Vec<u8> {
        if let Some(hasher) = &mut self.inline {
            hasher.md5.update(&packed);
            return packed;
        }
        #[cfg(any(not(target_family = "wasm"), feature = "wasm-threads"))]
        if let Some(remote) = &mut self.thread {
            return remote.send_packed(packed);
        }
        packed
    }

    /// The signature of everything added; `None` when the hashing thread
    /// was lost.
    pub fn finish(&mut self) -> Option<[u8; 16]> {
        if let Some(hasher) = self.inline.take() {
            return Some(hasher.md5.finish());
        }
        #[cfg(any(not(target_family = "wasm"), feature = "wasm-threads"))]
        if let Some(remote) = self.thread.take() {
            return remote.finish();
        }
        None
    }
}

#[cfg(any(not(target_family = "wasm"), feature = "wasm-threads"))]
mod thread {
    use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
    use std::thread::JoinHandle;

    use super::Hasher;

    /// Blocks waiting to be hashed before the sender waits: memory stays
    /// bounded when the samples come faster than MD5 takes them.
    const QUEUED: usize = 16;

    /// A block to hash, or a buffer handed back once it has been.
    enum Block {
        Samples(Vec<i32>),
        Packed(Vec<u8>),
    }

    pub struct Remote {
        blocks: SyncSender<Block>,
        /// Buffers the thread is done with, to be filled again.
        spare: Receiver<Block>,
        handle: JoinHandle<[u8; 16]>,
    }

    impl Remote {
        pub fn start(bits: u8) -> Option<Remote> {
            let (blocks, queue) = sync_channel::<Block>(QUEUED);
            let (returned, spare) = sync_channel::<Block>(QUEUED + 2);
            let spawned = std::thread::Builder::new().spawn(move || {
                let mut hasher = Hasher::new(bits);
                for block in queue {
                    match &block {
                        Block::Samples(samples) => hasher.update(samples),
                        Block::Packed(packed) => hasher.md5.update(packed),
                    }
                    // A full return queue only means the buffer is dropped.
                    let _ = returned.try_send(block);
                }
                hasher.md5.finish()
            });
            let handle = spawned.ok()?;
            Some(Remote {
                blocks,
                spare,
                handle,
            })
        }

        pub fn send(&mut self, samples: &[i32]) {
            let mut block = match self.spare.try_recv() {
                Ok(Block::Samples(block)) => block,
                _ => Vec::new(),
            };
            block.clear();
            block.extend_from_slice(samples);
            // A send fails only if the thread is gone, which `finish`
            // reports.
            let _ = self.blocks.send(Block::Samples(block));
        }

        pub fn send_packed(&mut self, packed: Vec<u8>) -> Vec<u8> {
            let _ = self.blocks.send(Block::Packed(packed));
            match self.spare.try_recv() {
                Ok(Block::Packed(spare)) => spare,
                _ => Vec::new(),
            }
        }

        pub fn finish(self) -> Option<[u8; 16]> {
            drop(self.blocks);
            self.handle.join().ok()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_signature_is_the_md5_of_the_packed_samples() {
        let samples: Vec<i32> = (0..10_000)
            .map(|index| (index * 37) % 4001 - 2000)
            .collect();
        for bits in [8u8, 12, 16, 24, 32] {
            let mut expected = Hasher::new(bits);
            expected.update(&samples);
            let expected = expected.md5.finish();
            let mut signer = Signer::new(bits);
            for piece in samples.chunks(777) {
                signer.update(piece);
            }
            assert_eq!(signer.finish(), Some(expected));
            // The same samples, packed by the caller.
            let mut signer = Signer::new(bits);
            let mut packed = Vec::new();
            for piece in samples.chunks(777) {
                packed.clear();
                pcm::pack(piece, packing(bits), &mut packed);
                packed = signer.update_packed(packed);
            }
            assert_eq!(signer.finish(), Some(expected));
        }
    }
}
