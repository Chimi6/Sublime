//! Whether a reader or writer may start threads here, and how many.
//!
//! Everywhere but in WebAssembly the standard library answers. A
//! WebAssembly module has no threads, except the threaded build (the
//! `wasm-threads` feature, for `wasm32-wasip1-threads`): there the host
//! starts them, on a pool of workers it made beforehand, and says how many
//! it has, since the standard library cannot ask from inside the module.

/// Whether this build starts threads at all.
pub const AVAILABLE: bool = cfg!(any(not(target_family = "wasm"), feature = "wasm-threads"));

/// Whether this build has no threads: a WebAssembly module other than the
/// threaded one.
pub const NONE: bool = !AVAILABLE;

/// How many threads may run at once: the machine's count, or one where
/// that cannot be asked.
#[cfg(not(any(feature = "wasm-threads", target_family = "wasm")))]
macro_rules! count {
    () => {
        std::thread::available_parallelism().map_or(1, |count| count.get())
    };
}

/// How many threads may run at once: what the host said it has
/// (`set_count`), and one until it does.
#[cfg(feature = "wasm-threads")]
macro_rules! count {
    () => {
        $crate::threads::host_count()
    };
}

/// How many threads may run at once: one, said as a number, so that a module
/// without threads is built without what would start them.
#[cfg(all(not(feature = "wasm-threads"), target_family = "wasm"))]
macro_rules! count {
    () => {
        1usize
    };
}

/// Whether more than one thread may run at once.
#[cfg(not(any(feature = "wasm-threads", target_family = "wasm")))]
macro_rules! several {
    () => {
        std::thread::available_parallelism().is_ok_and(|count| count.get() > 1)
    };
}

/// Whether more than one thread may run at once.
#[cfg(all(not(feature = "wasm-threads"), target_family = "wasm"))]
macro_rules! several {
    () => {
        false
    };
}

/// Whether more than one thread may run at once.
#[cfg(feature = "wasm-threads")]
macro_rules! several {
    () => {
        $crate::threads::host_count() > 1
    };
}

pub(crate) use count;
pub(crate) use several;

/// What the host said it runs at once.
#[cfg(feature = "wasm-threads")]
pub fn host_count() -> usize {
    HOST.load(std::sync::atomic::Ordering::Relaxed)
}

/// The threaded module's host says how many threads it can run at once.
#[cfg(feature = "wasm-threads")]
pub fn set_count(threads: usize) {
    HOST.store(threads.max(1), std::sync::atomic::Ordering::Relaxed);
}

#[cfg(feature = "wasm-threads")]
static HOST: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(1);
