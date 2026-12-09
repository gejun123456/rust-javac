# rust-javac

**A fast, 100% pure-Rust Java compiler targeting Java 8 / 11 / 17 / 21 LTS.**

English | [简体中文](README.zh-CN.md)

`rust-javac` is a drop-in `javac`-compatible compiler written entirely in Rust (parser, type checker, semantic analyzer, and JVM bytecode emitter in `crates/rusty-javac` and `crates/rust-asm` — zero calls to `javac` in compiler code). Originally forked from [Eatgrapes/Rusty-JavaC](https://github.com/Eatgrapes/Rusty-JavaC) 0.2.3 and heavily extended for real-world OSS compatibility and speed.

- **3× – 7.5× faster** than `javac` CLI across 14 real-world OSS projects (Spring Boot, Spring Framework, Guava, AssertJ, Jackson, Netty, MyBatis, Gson, Apache Commons, RuoYi).
- **1.56× – 2.75× faster than warm in-process `javac`** (`javax.tools.JavaCompiler`, zero JVM startup) on medium-to-large modules (84–819 source files).
- **370,000+ upstream JUnit tests** pass under `java -Xverify:all` with **100% parity against `javac`**.
- **Java 8 / 11 / 17 / 21 LTS** (`--release 8 | 11 | 17 | 21`), `@argfile`, `-parameters`, and Maven fork support.

---

## Quick Start

```bash
# 1. Build the release binary (requires Rust 2024 toolchain + a local JDK for standard library APIs)
cargo build --release --locked --bin rust-javac

# 2. Compile Java files just like javac
./target/release/rust-javac --release 21 -parameters -d out src/Hello.java
./target/release/rust-javac @javac.args -d out
```

Use directly in Maven via `maven-compiler-plugin`:

```xml
<plugin>
  <groupId>org.apache.maven.plugins</groupId>
  <artifactId>maven-compiler-plugin</artifactId>
  <configuration>
    <fork>true</fork>
    <executable>/path/to/rust-javac</executable>
    <release>21</release>
    <proc>none</proc>
  </configuration>
</plugin>
```

> `rust-javac` reads JDK standard library metadata (`ct.sym` / `jmods` / `rt.jar`) from `JAVA_HOME`, or auto-detects it from `javac` on `PATH` if `JAVA_HOME` is unset.

---

## Benchmarks

All numbers below are **5-round medians** (after 1 discarded OS-cache warmup round) measured directly on the shipped `rust-javac` release binary using identical `@argfile` flags as `javac`. Full raw timings and environment details are archived in [`benchmarks/v0.1.0-windows-i5-13600k.json`](benchmarks/v0.1.0-windows-i5-13600k.json).

### 1. Real-World OSS Projects: Full Compilation & Test Parity

| Project | Target / Sources | `rust-javac` (Cold CLI) | `javac` (Cold CLI) | vs Cold `javac` | Warm In-Process `javac` (0 JVM Startup) | vs Warm `javac` | Official Test Parity (`-Xverify:all`) |
| --- | --- | ---: | ---: | ---: | ---: | ---: | --- |
| **Spring Boot Core** (3.5.8) | `--release 17` / 819 | **1.246 s** | 7.941 s (`17`) | **6.38×** | 3.421 s | **2.75×** | 3,668 JUnit 5 (100% parity) |
| **Spring Core** (6.2.19) | `--release 17` / 728 | **1.018 s** | 6.004 s (`21`) | **5.90×** | 2.300 s | **2.26×** | 5,191 JUnit 5 (100% parity) |
| **Spring Context** (6.2.19) | `--release 17` / 612 | **0.911 s** | 4.829 s (`21`) | **5.30×** | — | — | 4,058 JUnit 5 (0 failures) |
| **Spring Beans** (6.2.19) | `--release 17` / 333 | **0.724 s** | 3.566 s (`21`) | **4.93×** | — | — | 2,179 JUnit 5 (0 failures) |
| **AssertJ Core** (3.27.7) | `--release 8` / 792 | **1.552 s** | 7.382 s (`21`) | **4.76×** | 3.872 s | **2.50×** | 17,341 JUnit 5 (0 failures) |
| **Google Guava** (33.8.0) | `--release 21` / 610 | **2.177 s** | 7.567 s (`21`) | **3.48×** | 3.526 s | **1.62×** | 203,094 JUnit (100% parity) |
| **Jackson Databind** (2.19.4) | `--release 8` / 481 | **1.051 s** | 4.704 s (`21`) | **4.47×** | 1.716 s | **1.63×** | 3,603 JUnit 5 (0 failures) |
| **MyBatis 3** (3.6.1) | `--release 11` / 393 | **0.537 s** | 3.253 s (`17`) | **6.06×** | — | — | 2,024 JUnit 5 (0 failures) |
| **Apache Commons IO** | `--release 8` / 278 | **0.600 s** | 3.173 s (`21`) | **5.29×** | — | — | 7,826 JUnit 5 (0 failures) |
| **Apache Commons Lang** | `--release 8` / 267 | **0.758 s** | 3.779 s (`21`) | **4.98×** | — | — | 113,173 JUnit 5 (100% parity) |
| **RuoYi** (6 modules, Java 8) | `--release 8` / 271 | **0.546 s** | 3.793 s (`21`) | **6.94×** | — | — | 301 classes, JDK 8 runtime parity |
| **RuoYi** (6 modules, Java 21) | `--release 21` / 271 | **0.494 s** | 3.711 s (`21`) | **7.51×** | 1.229 s | **2.49×** | 300 classes, JDK 21 runtime parity |
| **Netty Common** (4.2.22) | `--release 8` / 223 | **0.610 s** | 3.056 s (`21`) | **5.01×** | — | — | 1,802 JUnit 5 (0 failures) |
| **Apache Commons Text** | `--release 8` / 113 | **0.388 s** | 1.691 s (`21`) | **4.36×** | — | — | 2,043 JUnit 5 (0 failures) |
| **Google Gson** (2.13.2) | `--release 8` / 84 | **0.356 s** | 1.230 s (`8`) | **3.45×** | 0.557 s | **1.56×** | 4,541 JUnit (0 failures, JDK 8) |
| **Spring PetClinic** | `--release 17` / 30 | **0.281 s** | 1.321 s (`17`) | **4.69×** | — | — | 79 JUnit 5 (0 failures) |
| **Apache Commons CSV** | `--release 8` / 13 | **0.312 s** | 0.923 s (`21`) | **2.96×** | 0.152 s | 0.49× | 1,619 JUnit 5 (100% parity) |
| *Micro: 10 files* | `--release 21` / 10 | **0.126 s** | 0.491 s (`21`) | **3.88×** | 0.059 s | 0.47× | 10 / 10 classes |
| *Micro: 1 file* | `--release 21` / 1 | **0.128 s** | 0.470 s (`21`) | **3.68×** | 0.041 s | 0.32× | 1 / 1 class |

### 2. Single-File Incremental Recompile (against prebuilt `classes/` + classpath)

| Project / Modified File | `rust-javac` (Cold CLI) | `javac` (Cold CLI) | vs Cold `javac` | Warm In-Process `javac` |
| --- | ---: | ---: | ---: | ---: |
| **Google Guava** (`ImmutableList.java`) | **319.3 ms** | 874.1 ms | **2.74×** | 197.6 ms |
| **Spring Core** (`ResolvableType.java`) | **373.3 ms** | 890.3 ms | **2.38×** | 250.0 ms |
| **Commons CSV** (`CSVFormat.java`) | **310.4 ms** | 730.0 ms | **2.35×** | 102.2 ms |
| **Jackson Databind** (`ObjectMapper.java`) | **438.7 ms** | 941.6 ms | **2.15×** | 212.7 ms |
| **AssertJ Core** (`Assertions.java`) | **534.7 ms** | 970.1 ms | **1.81×** | 218.3 ms |

> **Why is warm in-process `javac` faster on 1–13 files?** Each cold `rust-javac` process currently re-indexes JDK `ct.sym` and dependency JARs from disk (~120–500 ms). A persistent daemon mode + disk index cache is planned for the next milestone to bring single-file incremental builds into the 10–40 ms range.

### 3. Test Machine & Methodology

| Component | Specification |
| --- | --- |
| **CPU** | 13th Gen Intel Core i5-13600K (14 cores / 20 threads) |
| **RAM** | 24 GB |
| **OS** | Windows 11 Pro (Build 26200) |
| **Rust Toolchain** | `rustc 1.99.1 (58cf8f9c3 2026-10-13)`, `cargo build --release --locked --bin rust-javac` |
| **Baseline JDKs** | Amazon Corretto `1.8.0_372`, Azul Zulu `17.0.13`, Azul Zulu `21.0.11` |
| **Measured Binary** | `rust-javac.exe` (`8,111,616` bytes, SHA-256 `12dc0fa4…a87cd7eeaf65c21`) |

- **Fairness & Protocol**:
  - **Cold CLI**: 1 discarded warmup round + 5 interleaved measured rounds (`rust-javac` and `javac` alternate order each round), writing into fresh output directories. Both receive identical flags (`-proc:none -implicit:none -encoding UTF-8`, plus `-parameters` where used by the project). No dependency download or packaging time is included.
  - **Warm In-Process `javac`**: Invokes `ToolProvider.getSystemJavaCompiler()` inside a single JDK 21 JVM with 2 JIT warmup rounds followed by 5 measured rounds (zero JVM startup overhead).
  - **Parallelism**: `rust-javac` parallelizes lexing, parsing, lowering, and bytecode emission across CPU threads, whereas `javac` is predominantly single-threaded. Speedups reflect both native execution and multi-core scaling.
  - **Verification**: Every compiled OSS module was verified with `java -Xverify:all` and its official test suite run with classpath isolation (verified via `CodeSource` that tests executed Rust-emitted `.class` files, not Maven Central JARs).

---

## Correctness Status & Known Limitations

`rust-javac` is actively developed and **not yet a 100% JCK-certified `javac` replacement**:

- **Native & Tools Gate**: **714 / 714** native compiler tests (130 suites) and **89 / 89** Python tooling tests pass with 0 failures.
- **OpenJDK 21 `javac` Test Suite**: **1,295** strict pass, **896** outcome-only match, **1,542** unadapted, **0** failed, **0** timeout.
- **Not Yet Supported**:
  - Annotation processing (`-proc:only`, Lombok, MapStruct, Dagger).
  - Full JPMS (`module-info.java`) enforcement and exhaustive `--release` platform API checks on edge cases.
  - Java 22–25 language features.

---

## Roadmap (Next Milestone)

1. **Built-in Lombok & MapStruct Expansion (`rust-javac expand` + Transparent Compile Mode)**:
   - Pure-Rust, multi-threaded AST expansion for high-frequency **Lombok** annotations (`@Getter`, `@Setter`, `@Data`, `@Value`, `@Builder`, `@Slf4j`/`@Log4j2`, `@NoArgsConstructor`/`@AllArgsConstructor`/`@RequiredArgsConstructor`, `@ToString`, `@EqualsAndHashCode`) — working both transparently in-memory during compilation (zero source edits) and via an explicit `rust-javac expand <src-dir> -o <out-dir>` CLI for code generation / AI workflows.
   - Common **MapStruct** (`@Mapper` / `@Mapping`) code generation powered by `rust-javac`'s own type catalog, plus documented two-stage (`javac -proc:only` + `rust-javac`) integration for arbitrary APT plugins.
2. **Warm Daemon Mode & Disk Index Cache**: Background pure-Rust daemon caching JDK `ct.sym` and dependency JAR indices (invalidated by `mtime + size`) to bring single-file incremental builds down to 10–40 ms, plus an `mmap`-able disk cache for stateless CI/CLI runs.
3. **Java 25 LTS (`--release 25`)**: Classfile major version 69 and finalized Java 22–25 features (unnamed variables/patterns `_`, flexible constructor bodies, module import declarations, compact source files).

---

## Building, Testing & Contributing

```bash
export JAVA_HOME=/path/to/jdk-21
cargo build --release --locked
cargo test --locked --workspace
python -m unittest discover -s tools -p "test_*.py"
```

Contributions are welcome! Please read **[CONTRIBUTING.md](CONTRIBUTING.md)** for engineering standards, PR testing gates, and good first issues.

## Credits & License

Licensed under the **[MIT License](LICENSE)**. Based on [Eatgrapes/Rusty-JavaC](https://github.com/Eatgrapes/Rusty-JavaC) (reference snapshot in `reference/Rusty-JavaC`, upstream attribution in [`crates/rusty-javac/UPSTREAM.md`](crates/rusty-javac/UPSTREAM.md)); upstream MIT licenses are preserved in [`crates/rusty-javac/LICENSE`](crates/rusty-javac/LICENSE) and [`crates/rust-asm/LICENSE`](crates/rust-asm/LICENSE).
