# Rusty-JavaC

> [!WARNING]
> This project is still under heavy development. It is not intended to replace the official Java compiler yet.

Rusty-JavaC is a Java compiler written in Rust.

## Why

The official Java compiler is written in Java. While this is great for self-hosting, it can be slow and memory-intensive in some cases. Rust provides several advantages for a compiler project:

- **Performance**: Rust's zero-cost abstractions and lack of a garbage collector allow for a faster compilation process.
- **Safety**: Rust's ownership model ensures memory safety and thread safety, reducing bugs in the compiler itself.
- **Modern Tooling**: Leveraging Cargo and the Rust ecosystem makes it easier to manage dependencies and build cross-platform binaries.

## Pipeline

The compiler is one Cargo package with stages split into modules under `src/`:

```text
Java source
  -> lexer
  -> parser
  -> ast
  -> hir lowering
  -> type and call resolution
  -> bytecode generation
  -> JVM .class file
```

## Use It

As a library:

```bash
cargo add rusty-javac
```

Or in `Cargo.toml`:

```toml
rusty-javac = "VERSION"
```

For repeated compilations, keep a `rusty_javac::CompilerSession` and call
`session.compile(config)` with a new `CompilerConfig` for each request. The
session reuses immutable archive indices and binary metadata while rereading
source files, directory dependencies and archive contents. Each request still
compiles its complete source list. Keep `JAVA_HOME` fixed and serialize changes
to the process environment or working directory. See the repository's
[persistent compiler instructions](../../benchmarks/worker/README.md) for the
optional CLI worker and cache limits.

## Build

Requirements:

- Rust 1.88+
- cargo

```bash
git clone https://github.com/Eatgrapes/Rusty-JavaC.git
cd Rusty-JavaC
cargo build --locked
```

## Status

Some parts of Java are still incomplete. See [TODO.md](TODO.md) for the current backlog.

## Contributing

First Thanks!We welcome any PRs
Read [CONTRIBUTING.md](CONTRIBUTING.md) before opening a PR.

## License

[MIT](LICENSE)
