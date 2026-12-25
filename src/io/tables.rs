//! Tables that are worked out, not read: large to carry, and quick to make.

/// A function that gives a table made by a `const` expression. The compiler
/// makes it, and the program carries it. In a WebAssembly module, which is
/// fetched before it runs and in which these are the bytes that compress
/// least, it is made when first asked for: some twenty microseconds, once.
macro_rules! table {
    ($(#[$doc:meta])* fn $name:ident() -> $kind:ty = $make:expr;) => {
        $(#[$doc])*
        #[cfg(not(target_family = "wasm"))]
        #[inline(always)]
        fn $name() -> &'static $kind {
            // A static, not a const: indexing a const copies the whole table
            // onto the stack in unoptimized builds.
            static TABLE: $kind = $make;
            &TABLE
        }

        $(#[$doc])*
        #[cfg(target_family = "wasm")]
        fn $name() -> &'static $kind {
            static TABLE: std::sync::OnceLock<Box<$kind>> = std::sync::OnceLock::new();
            TABLE.get_or_init(|| Box::new($make))
        }
    };
}

pub(crate) use table;
