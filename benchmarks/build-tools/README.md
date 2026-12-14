# Build-tool wall-time measurements

## Reproduce the December 13 packaging results

Use Windows, Python 3.10+, Git, Zulu JDK 21, Maven 3.9.12 and the Spring project’s Gradle 8.14.3 wrapper. Set `JAVA_HOME` to the original JDK 21 and put Maven on `PATH`. Spring can also need a Java 17 toolchain. Pass `--jdk17 <path>` to select an existing installation. The runs below use committed sources and write into **new** output directories. Short paths help with Windows filename limits.

From the rust-javac checkout in PowerShell, build the release executable and fetch the benchmark inputs once. You can also reuse existing Git repositories containing the commits.

```powershell
cargo build --release --locked --bin rust-javac
git clone --no-checkout https://gitee.com/y_project/RuoYi.git ../bench-ruoyi
git clone --no-checkout --depth 1 --branch v6.2.19 https://github.com/spring-projects/spring-framework.git ../bench-spring
python -B benchmarks/build-tools/measure.py ruoyi ../bench-ruoyi ../results-ruoyi --prepare-online
python -B benchmarks/build-tools/measure.py spring-core ../bench-spring ../results-core --prepare-online
python -B benchmarks/build-tools/measure.py spring-six ../bench-spring ../results-six --prepare-online
```

The first run needs access to dependency repositories and the Gradle distribution. `--prepare-online` allows each tool to populate its cache during warmup. The timed commands run offline. Omit this flag when caches are populated. The published runs used cached dependencies and a Maven Central mirror. Pass `--settings <settings.xml>` for a custom Maven mirror or repository. Use `--rounds 1` for a smoke test. Give each invocation a new output path.

[measure.py](measure.py) exports the pinned revision twice into temporary directories. It configures Maven's compiler plugin 3.1 or the version-specific Gradle init script, creates a private JDK copy for Gradle, and starts and stops one Rust worker. It never replaces the compiler in `JAVA_HOME`. The selected Git projects' build scripts run locally. Use trusted checkouts and dependencies. Each output folder retains build logs and a `report.json` with timings, revision, compiler digest, Java version and hashes of the class checked in each JAR. Keep logs private if they contain local paths.

| Workload | Pinned input | What runs |
| --- | --- | --- |
| `ruoyi` | `e405becf9ad082f66db63433d04988d6e27fe636` | Six Maven modules, Java 8 source and target, Boot repackaging, edits to `SysIndexController` |
| `spring-core` | `6214eae8bd02c2ed7ab382bb8d16a9cc6de49522` | JCL and Core compilation, Core JAR including its Java 21 overlay, edits to `NumberUtils` |
| `spring-six` | Same Spring revision | Clean and build JCL, Core, Beans, AOP, Expression and Context JARs |

Both arms receive the same source edits. Every edit changes a private integer constant. The script checks that constant inside the packaged class after each timed invocation. The no-edit step runs the same command again without changing anything. A skipped Gradle task counts as zero input files even if an old compiler argument file remains on disk. The source count shown for Spring Core covers its main Java task only.

Each compiler gets one untimed clean warmup (two for six modules). We alternate execution order for five clean builds, five edited builds and three no-edit builds. The six-module run measures clean builds only. Maven launches a fresh JVM on each command. Gradle keeps its daemon running and disables the build cache. Both use their regular javac APIs for the baseline. Rust uses the external command-line client with a persistent worker. Tests, dependency preparation and post-build checks are outside the timers. See [packaging samples](../packaging-2026-12-13-windows.json).

## Compare repeated edits on identical sources

[measure_edits.py](measure_edits.py) exports the same 267 Commons Lang production sources at `6586fbf3b469afe2092605cb154371dbf795b5e7` into four isolated directories. It adds a Java program that reads the edited method and an inlined constant. Minimal Maven and Gradle projects target Java 8 with annotation processing off. This isolates the compile commands from upstream packaging, test and documentation plugins.

Use the same prerequisites as above and put Gradle 8.14.3 (`gradle.bat`) on `PATH`. Run the script from the repository root.

```powershell
git clone --no-checkout https://github.com/apache/commons-lang.git ../bench-lang
python -B benchmarks/build-tools/measure_edits.py ../bench-lang ../results-edits --prepare-online
```

The initial compile is untimed. Each of five rounds changes the body of `MutablePair.getLeft()`, reruns without edits, changes `StringUtils.SPACE`, introduces an unresolved identifier and repairs it. The runner rotates the four compiler and build-tool combinations for each round. It times the complete `mvn compile` or `gradle compileJava` process, including the expected failed invocation. It checks the diagnostic on failures and runs `java -Xverify:all` after every successful command, outside the timing window. The cycle median is the median of the five round totals. Source edits, model inference, tests and packaging are excluded.

The report separates changed class files (based on file timestamps) from Java sources passed to the external Gradle compiler. A source can produce multiple classes. Gradle chooses the sources for incremental compilation. [Custom compiler limitations](https://docs.gradle.org/current/userguide/java_plugin.html#sec:incremental_compile) apply to inlineable constants and recovery after errors. [Maven Compiler Plugin 3.x](https://maven.apache.org/plugins/maven-compiler-plugin/compile-mojo.html#useIncrementalCompilation) normally recompiles the module when its sources change. See [edit-cycle samples](../edit-cycles-2026-12-13-windows.json).

## Gradle retry experiment

See the [Wave 2 measurements](../wave2-2026-12-14-windows.md) for the precompiled plugin, connection reuse and separate shared and dedicated daemon results.

With a custom executable, [Gradle 8.14.3 disables recovery after a compilation error](https://github.com/gradle/gradle/blob/v8.14.3/platforms/jvm/language-java/src/main/java/org/gradle/api/tasks/compile/JavaCompile.java#L145-L155). Setting `incrementalAfterFailure` to true on the task alone has no effect. The optional [retry script](gradle-retry.gradle) stages incremental class files in a temporary directory. It publishes them only after the compiler succeeds. On a compilation error it rethrows the failure and lets [Gradle restore the classes it stashed](https://github.com/gradle/gradle/blob/v8.14.3/platforms/jvm/language-java/src/main/java/org/gradle/api/internal/tasks/compile/incremental/transaction/CompileTransaction.java#L91-L110). Gradle still selects the sources and can request a full rebuild.

Run the same five-round experiment with three Gradle projects. This mode only requires the Gradle prerequisites above and a Commons Lang checkout. The `gradle-rust` control invokes the executable. The `gradle-retry-rust` arm now sends full and incremental requests directly from the Gradle daemon to the same resident worker.

```powershell
python -B benchmarks/build-tools/measure_edits.py ../bench-lang ../results-retry --gradle-retry
```

The runner checks the direct worker's source count in each log and rejects any compiler argument file in that project. The five steps must send 2, 0, 268, 2 and 2 sources respectively. The two incremental inputs are `MutablePair.java` and `Readback.java`. Every successful command must pass both JVM readback with `-Xverify:all` and a Java 8 class-file check of the actual `StringUtils.SPACE` ConstantValue. Every failed command must report `missingForBenchmark`. The recovery arm must also preserve the previous class inventory and all SHA-256 hashes.

To test dispatch separately, run `python -B benchmarks/build-tools/verify_gradle_retry.py ..` with an existing scratch directory as the argument. It creates a temporary private JDK and a small project. It checks executable fallback for an absent endpoint and unhandled options, verifies `-parameters` in the class file, then checks rollback and a one-source repair after a rejected worker request. It also tests connection reuse and recovery when a proxy closes the socket between edits. A full rebuild removes an obsolete package and must preserve an unrelated file.

### Direct worker results on Windows

The [archived measurements](../gradle-direct-worker-2026-12-13-windows.json) cover three runs on Windows 11 with an i5-13600K, 24 GiB of RAM, Zulu 21.0.11 and Gradle 8.14.3. Each used fresh projects, a fresh worker, one warmup per project and five timed rounds in rotating order. The direct worker won **13 of 15** paired cycles. Its pooled median took **141 ms less than javac (3.32%)** and **597 ms less than executable Rust (12.68%)**.

| Median over 15 rounds | Gradle + javac | Gradle + Rust executable | Gradle + direct Rust |
| --- | ---: | ---: | ---: |
| Method edit | 0.764 s | 0.781 s | 0.740 s |
| Unchanged | 0.667 s | 0.672 s | 0.690 s |
| Public constant edit | 1.198 s | 1.238 s | 1.149 s |
| Compile error | 0.811 s | 0.783 s | 0.767 s |
| Repair | 0.733 s | 1.230 s | 0.743 s |
| Five commands | **4.253 s** | **4.709 s** | **4.111 s** |

| Median of five cycle totals | Gradle + javac | Gradle + Rust executable | Gradle + direct Rust |
| --- | ---: | ---: | ---: |
| Run 1 | 4.293 s | 4.709 s | 4.135 s |
| Run 2 | 4.253 s | 4.693 s | 4.104 s |
| Run 3 | 4.188 s | 4.749 s | 4.111 s |

Direct Rust remained 23 ms slower on the unchanged build and 10 ms slower on repair than javac. All 15 direct failures preserved 431 previous class files. All 15 constant edits still sent all 268 sources. An [earlier direct-worker experiment with serial cleanup](../gradle-direct-worker-serial-clean-2026-12-13-windows.json) recorded 4.511 s versus 4.568 s for javac. Client startup varied between experiments, so compare against the controls in each run.

### Worker profile

Separate `RUSTY_JAVAC_PROFILE=1` measurements used five requests per edit type after an initial build. The compiler spent **14.022 → 10.703 ms** on `MutablePair.java` alone, **13.869 → 11.045 ms** on the two-source method edit and **12.697 → 10.880 ms** on repair. Including TCP connection and response time, the one-source median rose from 28.056 to 30.694 ms. The two-source method median fell from 17.654 to 14.370 ms.

| Full compile, median ms | Previous worker | Optimized worker |
| --- | ---: | ---: |
| Catalog and parsing | 50.013 | 27.675 |
| Lowering | 128.830 | 109.817 |
| Registration and finalization | 19.124 | 10.888 |
| Validation, code generation and writes | 160.814 | 149.008 |
| Compiler total | **354.926** | **300.614** |
| Including TCP | 376.914 | 306.798 |

Medians are independent. Directory enumeration and loose class metadata reads took 1.188 and 0.450 ms on the two-source edit. Both remain fresh on every request. The worker compares archives in 512 KiB windows and reuses syntax only for identical source text at the same language level. Member collection, capture finalization and switch finalization run in parallel on large inputs. Constant registration shares cycle detection across files and stays serial at 1.278 ms for the full build.

### Earlier executable-based recovery results

| Median wall time | Gradle + javac | Gradle + Rust | Gradle + Rust with recovery |
| --- | ---: | ---: | ---: |
| Method edit | 0.825 s | 0.835 s | 0.852 s |
| Unchanged | 0.720 s | 0.716 s | 0.711 s |
| Public constant edit | 1.256 s | 1.336 s | 1.348 s |
| Compile error | 0.863 s | 0.821 s | 0.821 s |
| Repair | 0.766 s | 1.315 s | 0.829 s |
| Five commands | **4.431 s** | **5.108 s** | **4.587 s** |

In [these Windows runs](../gradle-retry-2026-12-13-windows.json), all five repairs compiled two sources with recovery and 268 without it. The runner compares SHA-256 digests of all 431 previous classes before and after each failed compile with recovery. The repair must compile exactly two sources and pass the JVM readback. A public constant edit still sends all 268 files to both Rust variants.

### Using the adapter

This experiment depends on internal Gradle 8.14.3 classes. Use only with that version and the external compiler setup in [measure_edits.py](measure_edits.py). The runner builds [RustRetryPlugin.groovy](RustRetryPlugin.groovy) once before warmup with Gradle's bundled Groovy compiler. To package it for an existing project, put the distribution's `gradle.bat` on `PATH` and run this from the repository root, replacing `../my-project` with the project directory.

```powershell
python -B -c "import os, sys; from pathlib import Path; sys.path.insert(0, 'benchmarks/build-tools'); import measure_edits as m; m.build_adapter(Path('../my-project'), Path(os.environ['JAVA_HOME']))"
```

Add `buildscript { dependencies { classpath files('rust-javac-retry.jar') } }` at the top of a Groovy `build.gradle` and `apply plugin: RustRetryPlugin` after the JavaCompile configuration. Alternatively copy the [bootstrap script](gradle-retry.gradle) alongside the JAR and use `apply from: 'gradle-retry.gradle'` there. Supply the same private JDK's compiler path as both `-PrustJavac` and `options.forkOptions.executable`. Keep incremental compilation, failure reporting and recovery enabled, with `-proc:none` and no native headers. Gradle controls full rebuilds and cleans their outputs. Only incremental builds use rollback staging.

[Start a matching worker](../worker/README.md) and set `RUST_JAVAC_WORKER` and the same absolute `JAVA_HOME` in the Gradle client environment. The daemon speaks the authenticated loopback protocol for classpath builds with a release from 8 through 21, UTF-8, default debug information and optional `-parameters`. An absent endpoint or unhandled compiler options retain the executable path. Protocol errors, rejected credentials and compilation errors fail the task without resubmitting it. The adapter does not track constant dependencies, so Gradle can still request a full rebuild.

The benchmark also passes `-PrustJavacParallelClean=true` on JDK 21. This optional setting replaces the main `compileJava` task with a subclass. Use it only when that task is still lazily registered. Configure options with `tasks.withType(JavaCompile).configureEach` and apply the script before any plugin realizes the task. Omit the property for projects that need the original task type or have already realized the task.

When Gradle selects a full rebuild and at least 128 previous class files exist in its output history, a pool of four daemon threads runs Gradle's stale-output cleaner on disjoint batches. Each batch protects its parent directory. After all batches finish, Gradle removes empty directories and handles the remaining recorded outputs. Idle threads expire after 60 seconds. Incremental transactions skip this path.

The plugin shares one authenticated socket and the cleanup pool within its classloader. Alternating unrelated builds in a shared daemon can evict that loader. The benchmark records actual reuse for each compile. To measure repeated builds with a dedicated daemon per arm, append `--daemon-root ../gradle-homes` to the runner command. Use the same layout for both sides of a comparison.

## Earlier fresh-process packaging study

[2026-12-10 results](../build-tools-2026-12-10-windows.json) measure complete build commands on Windows, including JVM/client startup, project configuration, Java/Kotlin compilation, resources, JAR creation and Spring Boot repackaging. Unit tests and dependency downloads are excluded. Runtime verification runs separately after timing.

### Projects and execution

| Project | Scope | Default javac execution | Rust execution |
| --- | --- | --- | --- |
| RuoYi 4.7.7 snapshot | Six Maven modules, 271 Java files, executable Boot JAR | Compiler API inside each fresh Maven JVM | `maven-compiler-plugin` fork/executable |
| Spring Framework 6.2.19 | Spring Core JAR, JCL dependency, Kotlin and Java 21 multi-release source; 737 Java files | Compiler API with a warm Gradle daemon | External compiler in a private JDK layout |

Maven is 3.9.12, using the project's original compiler plugin 3.1 and Boot repackage plugin 2.1.1.RELEASE. Java source and target remain 1.8 with host JDK21 APIs. Annotation processing is disabled for both compilers. Only the Rust variant enables compiler fork mode.

Gradle is 8.14.3, using JDK21, Java release17 for base/JCL classes and release21 for the multi-release source. Both variants disable annotation processing, ErrorProne, warning-as-error enforcement and JNI header generation. Other lint flags are retained. The original Kotlin, resource, dependency and packaging tasks execute.

The [version-specific init script](spring-framework.init.gradle) selects `bench.compiler=javac|rust`. For Rust, `bench.rustHome` points to a private copy of JDK21 whose `bin/javac.exe` is the Rust compiler. Its Java runtime and metadata remain the same JDK distribution. The system JDK is unchanged. The multi-release plugin needs an explicit installation selection using Gradle 8.14.3's internal toolchain API. This script is a benchmark integration for the named project/version, rather than a general Gradle plugin.

The RuoYi working-tree snapshot contains tracked modifications; its 271 Java source hashes match the previously verified RuoYi dataset. Both compiler variants receive identical source/resource copies. The Spring checkout is clean at the revision recorded in the JSON.

### Commands and sampling

Dependency repositories are populated before measurement. All measured commands run offline, and no other build/test job runs concurrently. Each compiler uses its own reusable project copy and build outputs; dependency caches are shared.

Maven commands:

```text
mvn -o -B -ntp -DskipTests clean package
mvn -o -B -ntp -DskipTests package
```

The parent compiler-plugin configuration adds `<proc>none</proc>` for both variants. The Rust variant also sets `<fork>true</fork>` and `<executable>.../rust-javac.exe</executable>`; the javac baseline retains in-process compilation. Both use the same Maven settings and local repository.

Gradle commands, with the supplied init script and compiler-selection properties:

```text
gradlew --offline --no-build-cache :spring-core:clean :spring-jcl:clean :spring-core:jar
gradlew --offline --no-build-cache :spring-core:jar
```

The build cache is disabled so a clean build actually exercises compilation. Normal task up-to-date checks and incremental settings remain enabled. The daemon stays running. Build scans are disabled. Project configuration, Kotlin compilation and packaging remain inside the timed command.

One clean warmup per Maven variant and two per Gradle variant are discarded. There are five interleaved measured rounds per compiler for clean builds and single-file edits, and three for builds with no source edits. Compiler order alternates each round. The primary statistic is the median caller-observed wall time; the JSON also contains every sample, arithmetic means and ranges.

The single-file case adds/updates one private integer constant in `SysIndexController.java` or `NumberUtils.java`. The resulting classfile's `ConstantValue` is checked after every build to reject stale outputs. This covers that specific edit; other ABI/body changes may invalidate different amounts of work. Original sources are restored and rebuilt after measurement.

### Results and limits

Clean-build medians reduce from **10.48 to 7.95 seconds** for RuoYi/Maven and **5.86 to 4.71 seconds** for Spring Core/Gradle: approximately **24%** and **20%** less wall time. Single-file edit medians reduce from **6.80 to 5.28 seconds** and **3.49 to 3.02 seconds**, respectively.

All Maven clean samples are retained, including one **19.69-second Rust run**. Consequently its mean improvement is about **4%**, substantially below its median improvement. This variability matters when deciding whether to switch compilers.

RuoYi's original Maven configuration recompiles **18 Quartz sources even without edits** on both variants. In that case Rust is slower: **5.36 to 6.76 seconds**, a **26%** increase. Gradle's no-edit builds correctly skip all Java compilation; **1.99 versus 1.92 seconds** is build/configuration variability and provides no evidence of compiler acceleration.

An initial Gradle series was invalidated because the integration script mutated a shared upstream compiler-argument list. The generated arguments accumulated 83 `-proc:none` flags, forcing repeated compilation. Those preliminary samples are privately preserved. The final script copies and deduplicates the user argument list. Four untimed no-edit builds verified that both compilers' Java tasks were `UP-TO-DATE` before the final series. Gradle also generates its own `-proc:none`, so two stable occurrences in the final command file are expected.

### Artifact validation

- All Maven classes match the bytes packaged in their module JARs. The executable Boot JAR contains the current reactor JARs, excluding stale repository copies.
- Both Maven variants contain 301 own classes. They pass JVM verification and class-origin checks on actual JDK8 and JDK21; RuoYi metadata/utility smoke output matches.
- Both Gradle JARs contain 1,197 classes, including Kotlin and repackaged dependencies. They pass JVM verification, origin checks and Spring utility/generic-type smoke checks on actual JDK17 and JDK21. Java 21 multi-release entries are verified.
- The compiler backend matches the previous fully verified source snapshot. A CLI-only followup accepts Gradle's inert `-XDuseUnsharedTable=true`; all nine CLI regressions pass, including rejecting other unsupported `-XD` options. The entire native compiler suite was not rerun for this CLI-only followup.

Raw logs, snapshot manifests, preliminary measurements and the runnable harness stay in the private benchmark archive because they contain machine paths. Their hashes are recorded in the public JSON. These results establish bounded gains for the measured configurations; they do not establish a universal Maven/Gradle speedup or eliminate compatibility/integration costs.
