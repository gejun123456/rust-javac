# rust-javac

**A fast Java compiler written in Rust targeting Java 8 / 11 / 17 / 21 LTS.**

English | [简体中文](README.zh-CN.md)

`rust-javac` is an experimental Java compiler written entirely in Rust. It provides a `javac`-style CLI and emits JVM bytecode for Java 8 / 11 / 17 / 21 targets. Based on [Eatgrapes/Rusty-JavaC](https://github.com/Eatgrapes/Rusty-JavaC) 0.2.3.

- **Full-module warm benchmarks (2026-12-10):** faster in **16 of 17 measured project/target combinations** versus resident javac: **2.23x** for Spring Boot Core and **2.60x** for AssertJ. Commons CSV is about 20% slower. [All results and scope](benchmarks/worker/OSS_BULK.zh-CN.md). [Windows followup: 13.7–19.1% lower Rust time on 3 modules](benchmarks/worker/ALLOCATOR_FRAMES.zh-CN.md).
- **Warm compilation:** an opt-in [resident compiler](benchmarks/worker/README.md) reuses JDK/JAR metadata. Current full-module, single-file and complete-build measurements are shown first below.
- **Real project coverage:** Spring, Guava, Jackson, Netty, Gson, RuoYi and more, checked with JVM verification and test-result comparison.
- **Build integration:** `--release 8|11|17|21`, `@argfile`, `-parameters` and Maven fork mode. See the supported options below.

---

## Quick Start

Start with a Java module whose dependencies are already compiled. Projects that generate code with Lombok, MapStruct or Dagger still need a separate annotation processing step.

Run these commands from the repository root with Rust 1.88+ and JDK 21 installed. If you have several JDKs, check that `java -version` reports 21 before running the example. Setting `JAVA_HOME` alone may leave an older runtime on `PATH`.

```bash
cargo build --release --locked --bin rust-javac
./target/release/rust-javac --release 21 -d target/hello examples/Hello.java
java -Xverify:all -cp target/hello Hello
```

The [example](examples/Hello.java) prints `hello rust-javac`. In PowerShell, use `./target/release/rust-javac.exe`.

Windows CLI builds statically link mimalloc and require a C build toolchain. Add `--no-default-features` to the Cargo build command to use the system allocator. See the [time/memory comparison](benchmarks/worker/ALLOCATOR_FRAMES.zh-CN.md).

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

Use a JDK at least as new as the requested release; JDK 21 is recommended for all four supported LTS targets. List every source file to emit explicitly, and pass dependency locations with `-cp` / `--class-path` or `CLASSPATH`. The current directory is not added to the classpath automatically.

---

## Benchmarks

Current resident-worker measurements are listed first. Earlier bulk-source and fresh-process measurements follow with their own dates and binaries.

### 1. Warm Compilation (2026-12-10–11)

In the [large-project benchmark](benchmarks/large-projects/README.zh-CN.md), resident Rust reduced the clean Gradle build of six Spring Framework modules from **11.13 s to 7.68 s (31%)**. Compiling [Lucene Core's 1,122 sources](benchmarks/large-projects/lucene-core-2026-12-12-windows.json) in fresh processes took **1.86 s with Rust and 7.44 s with javac** (six-run medians on Windows). [JVM verification and smoke tests](benchmarks/large-projects/compatibility-2026-12-12-windows.json) pass for 19 Spring modules and Lucene Core.

The [Windows allocator/frame followup (2026-12-11)](benchmarks/worker/ALLOCATOR_FRAMES.zh-CN.md) reduces Rust compiler time by **13.7–19.1%** on CSV, Gson and Guava versus the previous binary. CSV now takes **96.47 ms**, versus **110.88 ms** for resident javac in the same run. The followup also records single-file results and memory costs. The full-module table below retains the 2026-12-10 binary snapshot.

**Full OSS modules: both backends resident and warmed.** Each project receives 40 warmup requests per compiler, followed by 21 measured rounds in alternating order through the same native CLI client. Each request recompiles all listed module sources plus one edited probe into empty output directories. Dependencies are prebuilt; build tools, downloads and unit tests are excluded. Values below are medians; speedup is javac time divided by Rust time.

| Module | Release / original sources | Resident Rust | Resident javac | Speedup |
| --- | ---: | ---: | ---: | ---: |
| Spring Boot Core | 17 / 819 | 1190.5 ms | 2653.5 ms | 2.23x |
| Spring Core | 17 / 728 | 1016.8 ms | 2270.2 ms | 2.23x |
| AssertJ Core | 8 / 792 | 1615.4 ms | 4195.6 ms | 2.60x |
| Guava | 21 / 610 | 2562.4 ms | 3898.8 ms | 1.52x |
| Jackson Databind | 8 / 481 | 1163.3 ms | 2286.2 ms | 1.97x |
| RuoYi | 8 / 271 | 326.8 ms | 746.5 ms | 2.28x |
| RuoYi | 21 / 271 | 353.0 ms | 806.5 ms | 2.28x |
| Commons CSV | 8 / 13 | 142.5 ms | 118.4 ms | 0.83x |

All **17 combinations** pass compilation, class-inventory and runtime checks; Rust is faster in **16**, by **1.52–2.60x**. All 2,074 compiles succeed. JVM checks verify class origins and basic functionality for both outputs; Spring Boot Core also starts a non-web container. See [all 17 results and methodology](benchmarks/worker/OSS_BULK.zh-CN.md) and [all samples, hashes and validation](benchmarks/oss-workers-2026-12-10-windows.json). These timings cover the listed Java module sources with prebuilt dependencies.

**Single-file compiler latency: both backends resident and warmed.**

Both backends stay running and receive **40 warmup requests per case**, followed by **21 measured rounds** in rotating order. Both use the **same native Rust CLI client** and local protocol; javac reuses a file manager and creates a new compilation task for each request. Each request changes a private constant and checks the emitted class. Dependencies are fixed compiled artifacts; this is full compilation of one edited explicit source, not cached output reuse.

| Input | Fresh Rust CLI | Resident Rust | Fresh javac CLI | Resident javac API |
| --- | ---: | ---: | ---: | ---: |
| Small Java program | 186.7 ms | **54.2 ms** | 451.0 ms | 62.6 ms |
| RuoYi `SysIndexController` | 254.8 ms | 135.9 ms | 932.9 ms | **121.0 ms** |
| Spring `NumberUtils` | 224.5 ms | **82.8 ms** | 706.2 ms | 89.7 ms |

These are client-start-to-exit medians on Windows / i5-13600K / JDK 21. Resident Rust takes **13.3% less time** for the small program and **7.7% less** for Spring, but **12.3% more** for RuoYi. Small differences vary with desktop load; every measured sample is retained. The 2026-12-08 bulk-source ratios below describe different workloads and an earlier binary.

**Complete builds: resident Rust versus the build tool's default javac.** Maven's javac runs inside a fresh Maven JVM for each command; Gradle's javac runs in a warm daemon. Tests and downloads are excluded. Clean and edit cases use 5-round medians.

| Project / complete build | Default javac | Resident Rust | Rust wall-time change |
| --- | ---: | ---: | ---: |
| RuoYi / Maven clean package | 11.18 s | **7.32 s** | 34.6% less |
| RuoYi / one-file edit + package | 7.17 s | **5.15 s** | 28.1% less |
| Spring Core / Gradle clean JAR | 7.57 s | **5.47 s** | 27.7% less |
| Spring Core / one-file edit + JAR | **3.13 s** | 3.17 s | 1.1% more |

The worker's post-build RSS snapshots are **490–692 MiB**, excluding build tools and without continuous peak sampling. No-edit Gradle skips Java compilation. See [all samples, no-edit results and hashes](benchmarks/worker-cache-followup-2026-12-10-windows.json), the [analysis and limits](benchmarks/worker/CACHE_FOLLOWUP.zh-CN.md), and [worker setup](benchmarks/worker/README.md). Direct RPC timings in the analysis are diagnostic only; the shipped Maven/Gradle integration still launches the CLI client.

### 2. Earlier Direct Compiler Timings on OSS Sources

The following timings are **5-round medians from 2026-12-08**; the test column summarizes the 2026-12-09 compatibility run. See [benchmark data](benchmarks/v0.1.0-windows-i5-13600k.json) for flags, environment and raw samples. These are earlier-binary measurements, separate from the resident-worker comparison above.

| Project | Target / Sources | `rust-javac` (Cold CLI) | `javac` (Cold CLI) | vs Cold `javac` | Warm In-Process `javac` (0 JVM Startup) | vs Warm `javac` | Official tests / runtime checks |
| --- | --- | ---: | ---: | ---: | ---: | ---: | --- |
| **Spring Boot Core** (3.5.8) | `--release 17` / 819 | **1.246 s** | 7.941 s (`17`) | **6.38×** | 3.421 s | **2.75×** | 3,608 pass; 46 shared failures |
| **Spring Core** (6.2.19) | `--release 17` / 728 | **1.018 s** | 6.004 s (`21`) | **5.90×** | 2.300 s | **2.26×** | 5,160 pass; 1 shared failure |
| **Spring Context** (6.2.19) | `--release 17` / 612 | **0.911 s** | 4.829 s (`21`) | **5.30×** | — | — | 3,995 pass |
| **Spring Beans** (6.2.19) | `--release 17` / 333 | **0.724 s** | 3.566 s (`21`) | **4.93×** | — | — | 2,169 pass |
| **AssertJ Core** (3.27.7) | `--release 8` / 792 | **1.552 s** | 7.382 s (`21`) | **4.76×** | 3.872 s | **2.50×** | 17,323 pass |
| **Google Guava** (33.8.0) | `--release 21` / 610 | **2.177 s** | 7.567 s (`21`) | **3.48×** | 3.526 s | **1.62×** | 202,575 pass |
| **Jackson Databind** (2.19.4) | `--release 8` / 481 | **1.051 s** | 4.704 s (`21`) | **4.47×** | 1.716 s | **1.63×** | 3,603 pass |
| **MyBatis 3** (3.6.1) | `--release 11` / 393 | **0.537 s** | 3.253 s (`17`) | **6.06×** | — | — | 2,024 pass |
| **Apache Commons IO** | `--release 8` / 278 | **0.600 s** | 3.173 s (`21`) | **5.29×** | — | — | 7,764 pass |
| **Apache Commons Lang** | `--release 8` / 267 | **0.758 s** | 3.779 s (`21`) | **4.98×** | — | — | 113,150 pass; 2 shared fixtures fail |
| **RuoYi** (6 modules, Java 8) | `--release 8` / 271 | **0.546 s** | 3.793 s (`21`) | **6.94×** | — | — | Runtime smoke (203 lines) |
| **RuoYi** (6 modules, Java 21) | `--release 21` / 271 | **0.494 s** | 3.711 s (`21`) | **7.51×** | 1.229 s | **2.49×** | Runtime smoke (203 lines) |
| **Netty Common** (4.2.22) | `--release 8` / 223 | **0.610 s** | 3.056 s (`21`) | **5.01×** | — | — | 1,778 pass |
| **Apache Commons Text** | `--release 8` / 113 | **0.388 s** | 1.691 s (`21`) | **4.36×** | — | — | 2,039 pass |
| **Google Gson** (2.13.2) | `--release 8` / 84 | **0.356 s** | 1.230 s (`8`) | **3.45×** | 0.557 s | **1.56×** | 4,541 run; 0 failures |
| **Spring PetClinic** | `--release 17` / 30 | **0.281 s** | 1.321 s (`17`) | **4.69×** | — | — | 79 pass + HTTP checks |
| **Apache Commons CSV** | `--release 8` / 13 | **0.312 s** | 0.923 s (`21`) | **2.96×** | 0.152 s | 0.49× | 1,608 pass |
| *Micro: 10 files* | `--release 21` / 10 | **0.126 s** | 0.491 s (`21`) | **3.88×** | 0.059 s | 0.47× | Class verification |
| *Micro: 1 file* | `--release 21` / 1 | **0.128 s** | 0.470 s (`21`) | **3.68×** | 0.041 s | 0.32× | Class verification |

Test outcomes are counted separately. The [results](results/oss-release-current.json) retain 49 shared baseline failures. An earlier native-only Netty timing mismatch is preserved as historical evidence; the final run matches on both compilers.

### 3. Earlier Maven and Gradle Builds with Fresh Rust Processes

Measured on **2026-12-10**, including configuration, compilation, resources and packaging. Unit tests and dependency downloads are excluded. Clean builds and one-file edits use **5-round medians**; no-edit builds use 3 rounds. See [raw samples and settings](benchmarks/build-tools-2026-12-10-windows.json) and the [measurement protocol](benchmarks/build-tools/README.md).

An opt-in [persistent Rust worker](benchmarks/worker/README.md) can reuse JDK/JAR indices and binary metadata. It is separate from incremental compilation; its complete-build measurements and memory cost are documented with the setup instructions.

| Project / build | Default `javac` | `rust-javac` | Wall-time reduction |
| --- | ---: | ---: | ---: |
| RuoYi / Maven clean package, 6 modules | 10.48 s | 7.95 s | 24.1% |
| RuoYi / Maven one-file edit + package | 6.80 s | 5.28 s | 22.3% |
| RuoYi / Maven no source edits | 5.36 s | 6.76 s | **26.0% increase** |
| Spring Core / Gradle clean JAR build | 5.86 s | 4.71 s | 19.6% |
| Spring Core / Gradle one-file edit + JAR | 3.49 s | 3.02 s | 13.4% |
| Spring Core / Gradle no source edits | 1.99 s | 1.92 s | No compiler ran |

The Maven sample includes a 19.69 s Rust outlier; its mean clean-build improvement is only about 4%. Maven also recompiles 18 Quartz sources without edits. Gradle uses a warm daemon and a version-specific integration script; optional compiler plugins/processing are disabled for both variants. These results show workload-dependent gains and integration costs.

### 4. Earlier Single-File Recompile with Fresh Rust Processes

| Project / Modified File | `rust-javac` (Cold CLI) | `javac` (Cold CLI) | vs Cold `javac` | Warm In-Process `javac` |
| --- | ---: | ---: | ---: | ---: |
| **Google Guava** (`ImmutableList.java`) | **319.3 ms** | 874.1 ms | **2.74×** | 197.6 ms |
| **Spring Core** (`ResolvableType.java`) | **373.3 ms** | 890.3 ms | **2.38×** | 250.0 ms |
| **Commons CSV** (`CSVFormat.java`) | **310.4 ms** | 730.0 ms | **2.35×** | 102.2 ms |
| **Jackson Databind** (`ObjectMapper.java`) | **438.7 ms** | 941.6 ms | **2.15×** | 212.7 ms |
| **AssertJ Core** (`Assertions.java`) | **534.7 ms** | 970.1 ms | **1.81×** | 218.3 ms |

These earlier single-file measurements use prebuilt `classes/` and dependencies, comparing a fresh Rust process with resident javac. The [resident worker](benchmarks/worker/README.md) is now available; the current warm-vs-warm comparison above measures its actual latency. Archive indices and metadata are cached in memory with full content validation; a persistent disk index remains future work.

### 5. Test Machine & Methodology for the Earlier Direct Benchmarks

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
  - **Verification** used `java -Xverify:all` and class origin checks. The table distinguishes upstream test suites from runtime smoke checks.

---

## Correctness Status & Known Limitations

`rust-javac` is experimental and has no JCK certification.

For production or security-sensitive systems, keep javac as the release compiler while evaluating rust-javac in CI. JVM verification and passing test suites provide compatibility evidence; they do not certify that source semantics or application security are preserved for every program.

- **[2026-12-13 compatibility checks](results/compatibility-2026-12-13.json)** covered all 17 existing module/target combinations. All compiled and passed runtime checks. RuoYi also built with Maven across six modules. The resulting JARs passed smoke checks on JDK 8 and 21. The Maven build skipped unit tests.
- **Eight additional source JARs** were compiled with JDK 21 targeting Java 8. JSON-java, Commons Codec, ASM, Commons Exec, HttpCore and SnakeYAML compiled and passed JVM verification with both compilers. Only javac compiled Commons Collections 4.4. See the [generic factory reproducer](fixtures/regressions/commons-collections-multivalue/README.md). Both compilers rejected Hamcrest 2.2 on JDK 21. JDK 8 javac accepted it.
- **Regression checks** passed all 851 native tests before the final wildcard fix. After that fix, all 335 focused native tests, 104 tooling tests and 50 mandatory OpenJDK cases passed. The earlier build also matched javac on all 17,323 executed AssertJ tests.
- The [earlier RuoYi performance check](results/version-check-fixes.json) found similar compilation times before and after the Java version checks.
- **OpenJDK 21 `javac` Test Suite**: **1,305** strict pass, **897** outcome-only match, **1,531** unadapted, **0** failed, **0** timeout.
- **Earlier upstream test runs (2026-12-09)** matched javac on the JUnit Platform with **366,875 successful tests, 586 aborted tests, 153 terminal skips and 49 matching failures** per compiler. Gson separately ran **4,541 JUnit 4 tests** with zero failures. See the [project results](results/oss-release-current.json) and [build details](results/release-readiness.json).
- **Compatibility boundaries**
  - Annotation processing (`-proc:only`, Lombok, MapStruct, Dagger) is unsupported.
  - A single source module can include `module-info.java` and depend on JDK modules. Third-party module paths, multi-module builds, full JPMS diagnostics, and some edge cases of `--release` platform API checks remain unsupported.
  - Regression tests cover [Lucene Core](fixtures/regressions/lucene-9.12-compat/README.md) array casts, loops and module descriptors, and [Spring Framework](fixtures/regressions/spring-6.2-generic-inference/README.md) generic inference. See the [large-project checks](benchmarks/large-projects/README.zh-CN.md) for the exact workloads.
  - Java 22–25 language features are unsupported.

Command-line compatibility has these additional limits:

- `--release N` selects the language level, classfile version, and historical JDK APIs. Explicit matching `-source N -target N` uses the installed JDK APIs instead, as javac does. Both options must be supplied together; source-only, target-only, and different source/target levels are currently rejected rather than guessing javac's defaults.
- Source files and argfiles must be UTF-8. Other `-encoding` values are rejected.
- Default source/line debug information, `-g`, and `-g:source,lines[,vars]` are supported. `-g:none` and debug selections that omit source or line information are rejected.
- Annotation processor options, compiler plugins, preview features, JPMS configuration, bootstrap-classpath overrides, and `-Werror` are rejected. `-Xlint` and `-deprecation` are accepted with a warning that lint diagnostics are not implemented.
- Maven's `-s <dir>` is accepted as an unused generated-source location with explicit `-proc:none`, in either argument order. Without `-proc:none`, `-s` is rejected.
- `-sourcepath` supplies source metadata; it does not generate classes for files omitted from the explicit source list. `-implicit:class` is rejected. Constants in dependencies loaded from source are not yet inlined, including source archives and sourcepath directories; use compiled dependencies without also loading their source metadata, or compile those sources explicitly. See the [known-issue reproducer](fixtures/regressions/sourcepath-constant/README.md). The library's timestamp-only incremental shortcut is disabled until it can safely track platform and dependency changes.

The archived benchmark timings above identify the measured binary and environment; they are not measurements of subsequent fixes. Current correctness results identify their own frozen source and binaries. [Compiler scope comparison](results/compiler-comparison.json) and [upstream adaptation inventory](results/openjdk-adaptation-triage.json) explain the remaining gaps.

---

## Roadmap (Next Milestone)

1. **Built-in Lombok & MapStruct Expansion (`rust-javac expand` + Transparent Compile Mode)**:
   - Pure-Rust, multi-threaded AST expansion for high-frequency **Lombok** annotations (`@Getter`, `@Setter`, `@Data`, `@Value`, `@Builder`, `@Slf4j`/`@Log4j2`, `@NoArgsConstructor`/`@AllArgsConstructor`/`@RequiredArgsConstructor`, `@ToString`, `@EqualsAndHashCode`) — working both transparently in-memory during compilation (zero source edits) and via an explicit `rust-javac expand <src-dir> -o <out-dir>` CLI for code generation / AI workflows.
   - Common **MapStruct** (`@Mapper` / `@Mapping`) code generation powered by `rust-javac`'s own type catalog, plus documented two-stage (`javac -proc:only` + `rust-javac`) integration for arbitrary APT plugins.
2. **Compiler reuse and index caching**: An [experimental persistent worker](benchmarks/worker/README.md) now reuses archive indices and binary metadata with content-based invalidation. Incremental compilation and a persistent disk index remain future work; complete build timings determine the benefit.
3. **Java 25 LTS (`--release 25`)**: Classfile major version 69 and finalized Java 22–25 features (unnamed variables/patterns `_`, flexible constructor bodies, module import declarations, compact source files).

---

## Building, Testing & Contributing

```bash
export JAVA_HOME=/path/to/jdk-21
export JAVA8_HOME=/path/to/jdk-8
cargo build --release --locked
cargo test --locked --workspace
python tools/fetch_testng.py
python -m unittest discover -s tools -p "test_*.py"
```

Contributions are welcome! Please read **[CONTRIBUTING.md](CONTRIBUTING.md)** for engineering standards, PR testing gates, and good first issues.

## Credits & License

Licensed under the **[MIT License](LICENSE)**. Based on [Eatgrapes/Rusty-JavaC](https://github.com/Eatgrapes/Rusty-JavaC) (reference snapshot in `reference/Rusty-JavaC`, upstream attribution in [`crates/rusty-javac/UPSTREAM.md`](crates/rusty-javac/UPSTREAM.md)); upstream MIT licenses are preserved in [`crates/rusty-javac/LICENSE`](crates/rusty-javac/LICENSE) and [`crates/rust-asm/LICENSE`](crates/rust-asm/LICENSE).
