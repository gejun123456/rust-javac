# rust-javac

English | [简体中文](README.zh-CN.md)

An experimental Java compiler written in Rust. Its `javac`-style CLI emits JVM bytecode for **Java 8, 11, 17 and 21** without launching `javac`. It reads the JDK's platform metadata directly.

Verified against `javac` on **14 real-world open-source repositories** (17 target configs), including **Spring Framework** (Core, Context, Beans), **Spring Boot Core**, **Guava**, **Jackson Databind**, **Netty**, **MyBatis**, **AssertJ**, **Gson**, **Apache Commons** (Lang, IO, Text, CSV), **RuoYi** and **Spring PetClinic** — passing **366,875 official tests** with **zero Rust-only failures**.

CI jobs, forked Maven builds and one-off CLI commands often pay for a fresh compiler process. An AI coding agent can pay that cost repeatedly as it edits several files, compiles, reads diagnostics and retries. On five Commons Lang files, a fresh Rust CLI took **71.1 ms**. An end-to-end cycle through Maven took **7.574 s** for four commands, including an intentional error and a repair.

[Quick start](#quick-start) · [Benchmarks](#benchmarks) · [Verification](#verification) · [Limitations](#limitations) · [Possible future directions](#possible-future-directions)

## Quick start

Use Rust 1.88+ and JDK 21. Set `JAVA_HOME` and check that `java -version` reports 21. Run these commands from the repository root.

```bash
cargo build --release --locked --bin rust-javac
./target/release/rust-javac --release 21 -d target/hello examples/Hello.java
java -Xverify:all -cp target/hello Hello
```

The [example](examples/Hello.java) prints `hello rust-javac`. On Windows, use `rust-javac.exe`. The default Windows allocator, mimalloc, requires a C toolchain to build. Pass `--no-default-features` to Cargo for the system allocator.

List all sources explicitly or use `@argfile`. Supply compiled dependencies through `-cp`, `--class-path` or `CLASSPATH`. The current directory is never added automatically. Use `-parameters` for reflection. If `JAVA_HOME` is unset, the CLI looks for the JDK containing `javac` on `PATH`.

<details>
<summary>Maven and Gradle integration</summary>

For a Maven module with prebuilt dependencies and no annotation processors, configure the compiler plugin as follows.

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

### Gradle 8.14.3 · Windows

For a Java project without annotation processors or JNI header generation, add this Groovy configuration to `build.gradle`. This example targets Java 17. Omit `-PrustJavac` to use the default javac.

```groovy
tasks.withType(JavaCompile).configureEach {
    options.release.set(17)
    options.incremental = true
    options.compilerArgs.add('-proc:none')
    if (project.hasProperty('rustJavac')) {
        options.fork = true
        options.forkOptions.executable = project.property('rustJavac')
        options.headerOutputDirectory.unsetConvention()
        options.headerOutputDirectory.set((File) null)
    }
}
```

Gradle looks for `bin/java.exe` in the JDK containing the compiler. From the rust-javac repository root, create a private JDK 21 copy in PowerShell. Keep `JAVA_HOME` pointing at the original JDK.

```powershell
$rustJdk = Join-Path $env:TEMP ("rust-jdk-" + [guid]::NewGuid())
Copy-Item -LiteralPath $env:JAVA_HOME -Destination $rustJdk -Recurse -ErrorAction Stop
$compiler = Join-Path $rustJdk 'bin\javac.exe'
Copy-Item -LiteralPath .\target\release\rust-javac.exe -Destination $compiler -Force -ErrorAction Stop
```

In the same terminal, switch to your Java project and run `./gradlew.bat "-PrustJavac=$compiler" --info jar`. Check the path after `Compiling with Java command line compiler`. Edit a method, rerun without cleaning, and look for `Incremental compilation` or `Full recompilation`. To use the CLI with a worker, [start a worker and set `RUST_JAVAC_WORKER`](benchmarks/worker/README.md) before launching Gradle.

Gradle selects the sources to recompile. It can skip unchanged tasks and compile method edits incrementally. With an external compiler, edits involving inlineable constants and retries after compilation errors can trigger full compilation. See [Gradle limitations](https://docs.gradle.org/current/userguide/java_plugin.html#sec:incremental_compile) and the [multi-release Spring benchmark](benchmarks/build-tools/README.md).

</details>

## Benchmarks

Windows 11, Intel Core i5-13600K, Zulu 21.0.11. These December 14 measurements identify their own [Wave-2 binary](benchmarks/wave2-compiler-2026-12-14-windows.json). The pre-release verification below used a separate build.

### Five-file agent edit cycle

The [five-round experiment](benchmarks/agent-5file-edit-2026-12-14-windows.json) edits five files together, introduces an error, repairs it, then builds again unchanged. The project contains 267 Commons Lang sources and a verification program targeting Java 8. Both build tools use a resident Rust worker. Cycle medians include command startup and exclude tests, packaging and model inference.

| Four-command cycle | javac | Rust | Speedup |
| --- | ---: | ---: | ---: |
| Maven 3.9.12 | 16.125 s | **7.574 s** | 2.13× |
| Gradle 8.14.3, warm daemons | 3.565 s | **3.281 s** | 1.09× |

The experimental [Gradle direct worker](benchmarks/build-tools/README.md#direct-worker-results-on-windows) had a lower median on **all four steps** and won **5/5 complete rounds**. Gradle passed seven sources after edits and none for the unchanged build. The Rust adapter preserved all 431 prior classes on each expected error.

Compiling just the five changed files against prebuilt classes isolates compiler latency.

| Compiler only | javac | Rust | Speedup |
| --- | ---: | ---: | ---: |
| Fresh CLI | 733.6 ms | **71.1 ms** | 10.32× |
| Warm in-process javac vs [Rust worker](benchmarks/worker/README.md) | 123.6 ms | **61.8 ms** | 2.00× |

[Edit-cycle script](benchmarks/build-tools/measure_agent_5files.py) · [Packaging and other workloads](benchmarks/build-tools/README.md)

### Wave-2 full compilation

The [Rust medians](benchmarks/wave2-compiler-2026-12-14-windows.json) cover six fresh-process builds after one warmup, each with an empty output directory and warm filesystem cache. The **6.5×–12.6×** range uses the [December 8 cold javac medians](benchmarks/v0.1.0-windows-i5-13600k.json) on the same machine. These are cross-run estimates. The Boot baseline used JDK 17. All other baselines used JDK 21.

| Module | Sources | Cold javac | Wave-2 Rust, approx. | Ratio |
| --- | ---: | ---: | ---: | ---: |
| Commons Lang | 267 | 3,778.9 ms | **299 ms** | 12.6× |
| Jackson Databind | 481 | 4,703.5 ms | **516 ms** | 9.1× |
| Spring Core | 728 | 6,004.1 ms | **570 ms** | 10.5× |
| Spring Boot Core | 819 | 7,941.5 ms | **700 ms** | 11.4× |
| Guava | 610 | 7,566.8 ms | **1,164 ms** | 6.5× |

[Compiler profiles and parallelism](benchmarks/wave2-2026-12-14-windows.md) · [Earlier 17-workload benchmark](benchmarks/archive-seek-2026-12-13-windows.json) · [Warm workers](benchmarks/worker/OSS_BULK.zh-CN.md)

## Verification

[2026-12-14 release checks](results/release-readiness.json) on Windows used Zulu 21.0.11 and Corretto 8u372.

| Check | Result |
| --- | --- |
| Rust workspace | **866 passed** (864 native tests + 2 doctests), 0 failed or ignored |
| Python tools | **104 passed**, 0 failed or skipped |
| OpenJDK 21 javac | **1,305 strict passes**, 897 outcome-only matches, 1,531 unadapted, 0 failures, timeouts or baseline regressions |

The full gate used a debug driver for the 3,733-case inventory. The frozen release driver also passed all 50 mandatory cases. Outcome-only matches do not establish diagnostic equivalence. `all_javac_cases_passed` remains **false**.

[OSS parity](results/oss-release-current.json) covers 14 repositories, 16 module workloads and 17 target configurations. Both compilers built all 17. Every emitted class passed `-Xverify:all` with origin checks, including all nine Java 8 targets on Corretto 8. javac emitted 9,826 classes and Rust emitted 9,844. The only names unique to either compiler were empty synthetic access markers.

| Project / module | Version | Java | Sources | Passed | Shared fail | Rust-only fail |
| --- | --- | :---: | ---: | ---: | ---: | ---: |
| Guava | 33.8.0-jre | 21 | 610 | 202,575 | 0 | 0 |
| Commons Lang | 3.23.0-SNAPSHOT | 8 | 267 | 113,150 | 2\* | 0 |
| AssertJ Core | 3.27.7 | 8 | 792 | 17,323 | 0 | 0 |
| Commons IO | 2.23.0-SNAPSHOT | 8 | 278 | 7,764 | 0 | 0 |
| Spring Core | 6.2.19 | 17 | 728 | 5,160 | 1\* | 0 |
| Spring Context | 6.2.19 | 17 | 612 | 3,995 | 0 | 0 |
| Spring Boot Core | 3.5.8 | 17 | 819 | 3,608 | 46\* | 0 |
| Jackson Databind | 2.19.4 | 8 | 481 | 3,603 | 0 | 0 |
| Spring Beans | 6.2.19 | 17 | 333 | 2,169 | 0 | 0 |
| Commons Text | 1.15.1-SNAPSHOT | 8 | 113 | 2,039 | 0 | 0 |
| MyBatis 3 | 3.6.1-SNAPSHOT | 11 | 393 | 2,024 | 0 | 0 |
| Netty Common | 4.2.22.Final-SNAPSHOT | 8 | 223 | 1,778 | 0 | 0 |
| Commons CSV | 1.15.0-SNAPSHOT | 8 | 13 | 1,608 | 0 | 0 |
| Spring PetClinic | 4.0.0-SNAPSHOT | 17 | 30 | 79 | 0 | 0 |
| Gson (JDK 21 / JDK 8 subset) | 2.13.2 | 8 | 84 | 4,539 / 371 | 0 | 0 |
| RuoYi (6 modules, Java 8 & 21) | 4.7.7 | 8 & 21 | 271 × 2 | 203 lines matched | 0 | 0 |

- **14 suites subtotal (top 14 rows), per compiler** — 366,875 passed, 153 directly skipped, 586 aborted and 49 shared failures. Launchers counted 278 skips including children of skipped containers. Class-level assumptions left three Spring Beans methods and five Netty methods without individual outcomes. Two javac-only timing failures cleared on a full rerun. Final paired runs had **zero Rust-only failures**.
- **\*Shared failures** — 46 in Spring Boot Core, two intentional Commons Lang fixtures and one Windows manifest test in Spring Core. In a separate run with additional test dependencies and shared javac-generated Log4j metadata, Boot matched at **3,654 passes, 11 direct skips and zero failures**.
- **Gson** — on JDK 21, each output had 4,539 passes, 18 ignored, 2 aborted and 0 failures. The compatible JDK 8 subset had 371 passes, 13 ignored, 1 aborted and 0 failures.
- **Runtime checks** — RuoYi matched all 203 output lines on both Java 8 and 21. Both PetClinic builds passed seven HTTP checks. Both Boot builds started a non-web application.

## Limitations

This compiler has no JCK certification. Keep `javac` as the release compiler for production or security-sensitive applications while evaluating compatibility.

- **Language and modules.** Preview features, Java 22–25, third-party module paths and full JPMS checks are unsupported. A single source module may use JDK modules.
- **Build tools.** Run Lombok, MapStruct, Dagger and other annotation processors separately. Compiler plugins, `-proc:only`, `-Werror` and boot classpath overrides are unsupported. Lint flags do not enable lint checks. Maven's `-s` requires explicit `-proc:none`.
- **Inputs and debug info.** Use UTF-8. `--release` selects historical APIs with some remaining gaps. Matching `-source` and `-target` must be supplied together and use installed APIs. Source and line tables are always emitted. `-g` adds local variables. `-g:none` is unsupported.
- **Constants.** [Multi-release JARs](fixtures/regressions/multi-release-jar/README.md) use base classes and may inline the wrong value. [Source-path dependencies](fixtures/regressions/sourcepath-constant/README.md) supply metadata only. Compile these sources explicitly or use compiled dependencies for constant inlining. Timestamp-only incremental skipping is disabled.

[Compiler scope](results/compiler-comparison.json) · [OpenJDK adaptation](results/openjdk-adaptation-triage.json) · [Additional compatibility checks](results/compatibility-2026-12-13.json) · [Commons Collections 4.4](results/commons-collections-4.4.json)

## Possible future directions

This is an experimental `v0.1.0` release with no committed roadmap or schedule. Further work depends on community interest, and forks or pull requests are welcome. Potential directions include:

- **Lombok and MapStruct** — expand common annotations via a CLI pre-pass or during compilation.
- **Lightweight incremental build tool in pure Rust** — track affected files without JVM build-tool startup overhead.
- **Java 25 LTS** — add `--release 25` and finalized language features through Java 25.

## Testing and contributing

The full Windows gate requires JDK 21, JDK 8, Python and the pinned inputs. Set `JAVA_HOME` and `JAVA8_HOME`, put JDK 21 first on `PATH` and prepare the caches once.

```bash
python tools/fetch_openjdk_tests.py
python tools/fetch_testng.py
python tools/fetch_asmtools.py
python tools/check_regressions.py --offline --full
cargo test --locked --offline --workspace --doc
```

See [CONTRIBUTING.md](CONTRIBUTING.md) for development and pull request checks.

## Credits & License

Licensed under the **[MIT License](LICENSE)**. Based on [Eatgrapes/Rusty-JavaC](https://github.com/Eatgrapes/Rusty-JavaC) (reference snapshot in `reference/Rusty-JavaC`, upstream attribution in [`crates/rusty-javac/UPSTREAM.md`](crates/rusty-javac/UPSTREAM.md)); upstream MIT licenses are preserved in [`crates/rusty-javac/LICENSE`](crates/rusty-javac/LICENSE) and [`crates/rust-asm/LICENSE`](crates/rust-asm/LICENSE).
