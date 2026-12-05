# Source and local changes

Vendored from the cached crates.io `rust-asm` 0.2.0 package, upstream
<https://github.com/cubewhy/rust-asm>, under its included MIT license.

Local changes encode local-variable instructions and `iinc` with JVM `wide`
when their operands exceed the narrow encoding. Both writer passes use the
same encoding so branch offsets and computed stack maps remain consistent.
