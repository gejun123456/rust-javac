# Persistent Rust compiler

The [Wave 2 results](../wave2-2026-12-14-windows.md) cover full builds, individual files, direct requests and the byte-for-byte comparison of sequential and parallel output.

The [Windows allocator/frame followup (2026-12-11)](ALLOCATOR_FRAMES.zh-CN.md) measures **13.7–19.1%** lower Rust time on three complete modules, with same-round javac comparisons, single-file results and a 61-request memory check. Windows CLI builds default to the optional `fast-allocator` feature; building with `--no-default-features` selects the system allocator. The library leaves allocator selection to its embedding application. Earlier reports below retain their original binary snapshots.

`rust-javac --worker` starts an optional local compiler process. Its first stdout line has the form `RUST_JAVAC_WORKER=127.0.0.1:<port>/<token>`. Set that environment variable in build clients, then use the same compiler executable and javac arguments as usual. Keep the worker running in its own terminal. Unset the variable to return to a fresh compiler process per invocation.

The [17-module comparison (2026-12-10)](OSS_BULK.zh-CN.md) measures both compilers resident after 40 warmup requests, with 21 measured rounds per project. All 17 project/target combinations pass compilation and runtime checks; Rust is faster in 16 by 1.52–2.60x, while Commons CSV takes about 20% longer. [All samples and validation](../oss-workers-2026-12-10-windows.json) retain the runtime harness's Unicode-path followup. These compiler-stage results are separate from the single-file and complete-build measurements below.

For example, start the worker in one PowerShell terminal:

```powershell
$env:JAVA_HOME = 'C:/path/to/jdk-21'
./target/release/rust-javac --worker
```

Then, in a second terminal:

```powershell
$env:JAVA_HOME = 'C:/path/to/jdk-21'
$env:RUST_JAVAC_WORKER = '127.0.0.1:<port>/<token>' # copy the worker's actual value
./target/release/rust-javac --release 17 -d classes App.java
# The same variable is inherited by Maven/Gradle compiler fork processes.
mvn -o -DskipTests clean package
./target/release/rust-javac --worker-stop
Remove-Item Env:RUST_JAVAC_WORKER
```

Start the worker with the same `JAVA_HOME` as the clients. Maven/Gradle must already be configured to invoke `rust-javac`; setting the variable alone does not select a different compiler. See the [existing build-tool setup](../build-tools/README.md). In Windows PowerShell, use `Start-Process -WindowStyle Hidden` with redirected stdout/stderr if launching it in the background, then read the endpoint from the stdout file.

The worker accepts one compilation at a time, while each compilation retains its normal internal parallelism. Options, argfiles, source paths and `CLASSPATH` are resolved by each client. Its working directory accompanies the request. Clients report compiler diagnostics and exit codes normally; an unavailable worker produces an explicit error rather than silently changing execution mode. A different JDK requires a separate worker. Restart the worker when changing compiler binaries. Profiling/trace environment variables belong on the worker process.

The v1 protocol accepts consecutive framed requests on a socket. Each frame carries the same authentication fields as a fresh connection. Up to 16 idle connections can wait while other clients compile or stop the worker. The Gradle adapter checks a cached connection with operation 2 before submitting another compile. A closed or reset socket during the check triggers a fresh connection. A lost compile reply fails the build because resubmitting could write outputs twice. CLI clients still open a new connection per request.

To compare two release binaries with a prepared OSS inventory, use a new output directory and run the following command from the repository root. Each project gets one warmup and six measured compiles in alternating order for each mode. Cold runs start a new process with the OS file cache warm. Worker runs include CLI startup and RPC. Both modes use empty output directories and record `RUSTY_JAVAC_PROFILE=1` timings in milliseconds.

```powershell
python -B benchmarks/worker/measure_full_compiles.py --inventory ../inputs.json --before ../baseline.exe --after target/release/rust-javac.exe --output ../full-compiles --rounds 6
```

The endpoint uses an OS-generated random token and binds only IPv4 loopback. Keep the endpoint private. Requests are limited to 16 MiB. A worker exits after 10 idle minutes or 256 completed requests to limit the lifetime of process-wide interned symbols; restart it and update clients when it exits. `--worker-stop` closes it explicitly. This opt-in interface is experimental.

## Reused state and invalidation

- JDK/JAR archive indices, source entries and raw binary metadata are reused within a session. Cached metadata is cloned before a compilation changes its catalog.
- Ordered classpaths also have shared immutable class/package-name and location indices: at most 8 indices and 524,288 location records in total, with LRU eviction. Per-compilation declarations and resolution state stay separate. Index keys keep weak archive identities and readonly name/entry-number mappings, without retaining archive bytes. An exactly matching mapping can reuse the name index after repacking; metadata still comes from this request's validated archive. Historical releases skip host jmods when ct.sym must supply the platform API.
- Every compilation creates a fresh symbol catalog and compiles all explicitly requested sources. Loose class files, directory contents and source files are read again. A session can reuse immutable syntax trees for identical primary source text at the same language level. It clears this cache when adding an entry would exceed 2,048 entries or 8 MiB of source text. Tree storage uses additional memory. Generated class outputs are never cached.
- Each request also uses a fresh compilation thread so thread-local resolution/lowering memos cannot survive into another request. Internal compiler workers still run in parallel.
- Archive cache hits require byte-for-byte comparison with the current file, so a same-size replacement with a restored modification time invalidates the entry. Missing/unreadable/invalid files cannot reuse stale contents. Archive selection, historical release signatures and source-archive parsing retain their release-specific keys.
- The archive snapshot cache uses LRU eviction, at most 256 entries and 256 MiB of compressed archive data. Parsed metadata, symbol tables, temporary read buffers, allocator retention and interned symbols use additional memory; 256 MiB is **not** a process RSS limit. No persistent disk cache is created.

Library callers can hold `rusty_javac::CompilerSession` and call `session.compile(config)` repeatedly. Use a stable `JAVA_HOME`; serialize process-wide environment and working-directory changes. Dropping the session releases its archive cache, while process-wide interners live until process exit.

## Checking the benefit

Use the same optimized executable for both Rust modes. Measure client process start through exit, prime the worker separately, alternate order, and retain all samples. For build-tool measurements keep dependency caches populated and exclude tests equally. Clean builds must really compile; no-edit Gradle builds normally skip the compiler and do not measure its speed. Verify packaged classfiles and runtime behavior outside timing. Compare a freshly measured javac baseline under the same conditions; older measurements are historical context.

## Latest cache and invocation analysis

The [cache followup report](CACHE_FOLLOWUP.zh-CN.md) compares the previous and current persistent backends using the same current CLI client. RuoYi single-file time falls from **146.4 to 135.9 ms**; small/Spring changes are around **1%**. Maven clean/edit medians improve by **1.8% / 5.4%**, Spring clean by **4.8%**, while Spring edit is **4.9% slower** in this run. RSS snapshots rise from **379–556 MiB** to **490–692 MiB**. [All measurements and limits](../worker-cache-followup-2026-12-10-windows.json) are retained; this is not a universal speedup.

Independent diagnostics found a **31.9 ms** median for a version-only client invocation and **10.0 vs 45.1 ms** for a small compilation through direct worker RPC versus CLI. The optional [Gradle 8.14.3 adapter](../build-tools/README.md#using-the-adapter) now sends supported requests directly from the daemon. Maven and the standard executable configuration still launch the client. ThinLTO/codegen-units=1 did not consistently improve those earlier diagnostics. The 2026-12-11 followup measures the new source snapshot and adopts that build configuration. Its independent pilot showed only a small 0.8–1.6% benefit.

The current gate passes **789 native tests**, **99 tooling tests**, and **49 mandatory upstream cases**, with all five integrity checks passing. The earlier full upstream sweep below belongs to its recorded earlier binary.

## Earlier index optimization

The [index optimization report](INDEX_OPTIMIZATION.zh-CN.md) measures the earlier and current Rust workers in the same rotating sequence: single-file median time falls from **78.9 to 44.5 ms**, **238.8 to 143.0 ms**, and **167.8 to 82.8 ms**. Freshly measured resident javac takes **54.8**, **119.1**, and **86.4 ms**, respectively. Spring's small difference does not establish a stable lead, and RuoYi still favors resident javac. [All samples and validation](../worker-index-optimization-2026-12-10-windows.json) are retained. Archive invalidation still compares complete contents on every request.

The [new end-to-end build run](../worker-index-build-tools-2026-12-10-windows.json) has 78 successful measured builds. Current persistent Rust clean medians are **7.51 s** for RuoYi/Maven and **4.93 s** for Spring Core/Gradle, versus **10.06 s** and **6.72 s** with freshly measured javac. The additional benefit over current fresh Rust is only **5.3%** and **1.6%** for these clean commands; single-file edit commands improve by **0.6%** and **4.8%**. No-edit Gradle skips Java compilation. All samples are retained, and these desktop measurements do not establish guaranteed speedups.

That earlier frozen full regression gate passes **788 native tests**, **99 tooling tests**, and the pinned upstream baseline: **1,305 strict passes, 897 outcome-only cases, 1,531 unsupported cases**, with no failures, timeouts or baseline downgrades. All five input/binary integrity checks pass. The known source-dependency constant initialization issue remains reproducible in both Rust modes and is recorded separately; the full gate does not establish complete javac compatibility.

## Earlier worker results (before the index optimization)

[All samples, binary/source hashes, validation and limits](../worker-2026-12-10-windows.json) use the same optimized Rust executable for both Rust columns. Build commands, project revisions and integration settings match the [build-tool protocol](../build-tools/README.md), with a freshly measured javac baseline. No unit tests or dependency downloads are timed. All 78 measured builds succeed. Clean builds and one-file edits use 5-round medians; no-edit builds use 3 rounds.

| Project / command | javac | Fresh Rust process | Rust worker | Worker vs fresh Rust |
| --- | ---: | ---: | ---: | ---: |
| RuoYi / clean package | 11.27 s | 9.16 s | 8.41 s | 8.3% less time |
| RuoYi / one-file edit + package | 6.76 s | 5.51 s | 5.09 s | 7.7% less time |
| RuoYi / no edit + package | 4.56 s | 3.93 s | 4.03 s | 2.4% more time |
| Spring Core / clean jar | 8.20 s | 7.27 s | 5.86 s | 19.5% less time |
| Spring Core / one-file edit + jar | 3.04 s | 3.30 s | 2.85 s | 13.8% less time |
| Spring Core / no edit + jar | 1.92 s | 2.13 s | 2.08 s | Java compilation skipped |

**These medians do not establish a stable guaranteed improvement.** The desktop run has substantial variance and every outlier is retained. RuoYi clean arithmetic means are **8.48 s fresh Rust versus 9.84 s with the worker**, so its mean is about **16% worse**, despite the better median. Spring clean javac includes a **54.14 s** sample; fresh Rust's Spring single-edit samples include **25.87 s**. A spot check found about **2.55 GiB** available RAM during Maven measurement; background desktop applications were not disabled. This observation does not by itself identify the cause of a slow sample. The mode remains opt-in.

The direct compiler comparison of all 271 RuoYi files uses 9 measured requests per mode after a separate first request: medians **515 ms fresh versus 475 ms persistent**, about 8% less time. All 301 generated classfiles have identical bytes between modes. This direct measurement excludes Maven configuration and packaging.

The worker's observed post-build RSS ranges from **282 to 516 MiB**. These are snapshots, not a continuous peak-memory measurement or total build memory. The cache creates no persistent disk index.

Both Rust modes' Maven artifacts pass JVM verification and class-origin/utility checks on actual JDK8 and JDK21. Both Gradle JARs pass corresponding checks on JDK17 and JDK21, including the Java21 multi-release entries. Packaged class bytes match compiler outputs. Every edit's generated constant is checked to reject stale output; sources, compiler-plugin configuration and the private JDK compiler are restored afterward.

The earlier worker-index binary passed **26 focused tests**: 9 worker, 9 CLI, 5 binary-classpath and 3 field-owner regressions. Tooling **99/99** and mandatory OpenJDK **49/49** passed. A frozen full native run before its final lock-scope followup recorded **784 passes and one failure** exposing the pre-existing source-dependency constant issue. That failed report is preserved; that earlier snapshot had no all-green full native gate. The [2026-12-11 followup](SCOPE_SHARING.zh-CN.md) records the current full gate. The source-archive worker test checks method ABI changes with its runtime dependency; the unresolved constant case remains a separate reproducer.

## Single-file comparison

The [single-file comparison and javac source analysis](JAVAC_COMPARISON.zh-CN.md) separately compare both resident compilers through the same client/protocol. In those three cases, resident javac with a reused file manager is faster than the current Rust worker; this does not follow from cold CLI measurements. The study includes controls for file-manager reuse and JVM JIT, and identifies repeated catalog preparation in Rust.

## Known source-dependency limitation

Constants in dependencies loaded from source metadata are not yet inlined. This affects both [source-only JARs](../../fixtures/regressions/source-archive-constant/README.md) and [sourcepath directories](../../fixtures/regressions/sourcepath-constant/README.md), including extra class initialization when compiled dependency classes are also present. The previous compiler reproduces the same behavior; it is independent of worker caching. Use compiled dependencies without also loading their source metadata, or compile the relevant dependency sources explicitly. Both workarounds have been checked. This limitation is documented rather than counted as a passing regression.
