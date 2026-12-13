# Build-tool wall-time measurements

[2026-12-10 results](../build-tools-2026-12-10-windows.json) measure complete build commands on Windows, including JVM/client startup, project configuration, Java/Kotlin compilation, resources, JAR creation and Spring Boot repackaging. Unit tests and dependency downloads are excluded. Runtime verification runs separately after timing.

## Projects and execution

| Project | Scope | Default javac execution | Rust execution |
| --- | --- | --- | --- |
| RuoYi 4.7.7 snapshot | Six Maven modules, 271 Java files, executable Boot JAR | Compiler API inside each fresh Maven JVM | `maven-compiler-plugin` fork/executable |
| Spring Framework 6.2.19 | Spring Core JAR, JCL dependency, Kotlin and Java 21 multi-release source; 737 Java files | Compiler API with a warm Gradle daemon | External compiler in a private JDK layout |

Maven is 3.9.12, using the project's original compiler plugin 3.1 and Boot repackage plugin 2.1.1.RELEASE. Java source and target remain 1.8 with host JDK21 APIs. Annotation processing is disabled for both compilers. Only the Rust variant enables compiler fork mode.

Gradle is 8.14.3, using JDK21, Java release17 for base/JCL classes and release21 for the multi-release source. Both variants disable annotation processing, ErrorProne, warning-as-error enforcement and JNI header generation. Other lint flags are retained. The original Kotlin, resource, dependency and packaging tasks execute.

The [version-specific init script](spring-framework.init.gradle) selects `bench.compiler=javac|rust`. For Rust, `bench.rustHome` points to a private copy of JDK21 whose `bin/javac.exe` is the Rust compiler. Its Java runtime and metadata remain the same JDK distribution. The system JDK is unchanged. The multi-release plugin needs an explicit installation selection using Gradle 8.14.3's internal toolchain API. This script is a benchmark integration for the named project/version, rather than a general Gradle plugin.

The RuoYi working-tree snapshot contains tracked modifications; its 271 Java source hashes match the previously verified RuoYi dataset. Both compiler variants receive identical source/resource copies. The Spring checkout is clean at the revision recorded in the JSON.

## Commands and sampling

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

## Results and limits

Clean-build medians reduce from **10.48 to 7.95 seconds** for RuoYi/Maven and **5.86 to 4.71 seconds** for Spring Core/Gradle: approximately **24%** and **20%** less wall time. Single-file edit medians reduce from **6.80 to 5.28 seconds** and **3.49 to 3.02 seconds**, respectively.

All Maven clean samples are retained, including one **19.69-second Rust run**. Consequently its mean improvement is about **4%**, substantially below its median improvement. This variability matters when deciding whether to switch compilers.

RuoYi's original Maven configuration recompiles **18 Quartz sources even without edits** on both variants. In that case Rust is slower: **5.36 to 6.76 seconds**, a **26%** increase. Gradle's no-edit builds correctly skip all Java compilation; **1.99 versus 1.92 seconds** is build/configuration variability and provides no evidence of compiler acceleration.

An initial Gradle series was invalidated because the integration script mutated a shared upstream compiler-argument list. The generated arguments accumulated 83 `-proc:none` flags, forcing repeated compilation. Those preliminary samples are privately preserved. The final script copies and deduplicates the user argument list. Four untimed no-edit builds verified that both compilers' Java tasks were `UP-TO-DATE` before the final series. Gradle also generates its own `-proc:none`, so two stable occurrences in the final command file are expected.

## Artifact validation

- All Maven classes match the bytes packaged in their module JARs. The executable Boot JAR contains the current reactor JARs, excluding stale repository copies.
- Both Maven variants contain 301 own classes. They pass JVM verification and class-origin checks on actual JDK8 and JDK21; RuoYi metadata/utility smoke output matches.
- Both Gradle JARs contain 1,197 classes, including Kotlin and repackaged dependencies. They pass JVM verification, origin checks and Spring utility/generic-type smoke checks on actual JDK17 and JDK21. Java 21 multi-release entries are verified.
- The compiler backend matches the previous fully verified source snapshot. A CLI-only followup accepts Gradle's inert `-XDuseUnsharedTable=true`; all nine CLI regressions pass, including rejecting other unsupported `-XD` options. The entire native compiler suite was not rerun for this CLI-only followup.

Raw logs, snapshot manifests, preliminary measurements and the runnable harness stay in the private benchmark archive because they contain machine paths. Their hashes are recorded in the public JSON. These results establish bounded gains for the measured configurations; they do not establish a universal Maven/Gradle speedup or eliminate compatibility/integration costs.
