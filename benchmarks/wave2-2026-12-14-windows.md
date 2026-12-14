# Wave 2 on Windows, 14 December 2026

On an Intel Core i5-13600K with Windows 11 and Zulu 21.0.11, all ten full-build medians fell. In the shared Gradle daemon the new direct adapter took 4.142 s per edit cycle, 128 ms less than javac. A no-op still cost 11 ms more than javac. The [Gradle samples](wave2-gradle-2026-12-14-windows.json) and [compiler profiles and verification](wave2-compiler-2026-12-14-windows.json) record the exact release hashes. All before/after comparisons below use fresh measurements of the original and final binaries.

## Gradle 8.14.3 edit cycle

Each cell is a pooled median in milliseconds. Each layout had two independent project exports per version, one untimed build per arm and five timed rotating rounds per export. The cycle column takes the median of round totals. The constant edit includes Readback, making 268 sources. All 40 direct failures across the before and after runs preserved the SHA-256 hashes of all 431 prior classes. Successful commands passed Readback with `-Xverify:all` and ConstantValue checks. Direct source counts were 2, 0, 268, 2 and 2.

| Daemon | Compiler | Method | No-op | Constant | Error | Repair | Cycle |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Shared | javac before | 896 | 704 | 1,523 | 887 | 800 | 4,901 |
| Shared | Direct before | 934 | 778 | 1,308 | 865 | 834 | 4,821 |
| Shared | javac after | 746 | 683 | 1,241 | 846 | 751 | 4,270 |
| Shared | Direct after | 745 | 695 | 1,129 | 756 | 756 | 4,142 |
| Dedicated | javac before | 758 | 693 | 1,269 | 873 | 786 | 4,466 |
| Dedicated | Direct before | 792 | 743 | 1,143 | 799 | 787 | 4,292 |
| Dedicated | javac after | 755 | 696 | 1,250 | 829 | 755 | 4,281 |
| Dedicated | Direct after | 755 | 712 | 1,139 | 788 | 744 | 4,157 |

The shared direct cycle fell 680 ms while the javac control fell 631 ms. The dedicated cycle fell 136 ms while javac fell 185 ms. These shifts limit attribution. The [previous day's run](gradle-direct-worker-2026-12-13-windows.json) measured 4.111 s for direct Rust, 4.253 s for javac and a 23 ms no-op gap.

A skipped task contacts no compiler. The new build loads a precompiled Groovy plugin from one local JAR and avoids applying a source script and scanning Gradle's libraries for Guava on each command. Gradle log timestamps put the shared no-op gap inside the daemon at 45 → 19.5 ms, and the dedicated gap at 7 → 6.5 ms. Client startup, project switching and daemon state also vary. The data do not isolate a fixed 23 ms script cost or show no-op parity.

The plugin keeps one socket per classloader and reuses four daemon cleanup threads. Switching projects in the shared daemon resulted in zero reuses out of 40 compiles. Dedicated Gradle homes retained the socket for 40 of 40. Only a failed liveness check can trigger a reconnect before submission. A lost compile reply never triggers replay. Incremental staging, rollback and executable fallback remain in place.

A separate nine-round direct RPC test rotated the original worker, the new worker with fresh sockets, and the new worker with reuse. On the new binary median connection setup fell from 0.446 ms for a fresh socket to 0.162 ms for the authenticated probe. The original → reused two-source request took 13.77 → 11.55 ms, repair 12.96 → 12.03 ms, and the expected failure 17.68 → 17.90 ms. The full constant edit took 326.01 → 264.95 ms including TCP and 320.80 → 259.38 ms inside the compiler.

## Full compilations

One warmup preceded six alternating measured rounds per binary and mode. Each request used an empty output directory. The worker figures include a CLI invocation and local RPC. Cold CLI means a new process with a warm filesystem cache. Both binaries ran with `RUSTY_JAVAC_PROFILE=1`.

| Project | Sources | Worker wall ms | Cold CLI wall ms |
| --- | ---: | ---: | ---: |
| Commons Lang | 267 | 345.5 → 287.2 (−16.9%) | 342.0 → 298.9 (−12.6%) |
| Guava | 610 | 1,559.2 → 1,231.0 (−21.0%) | 1,524.2 → 1,163.9 (−23.6%) |
| Jackson Databind | 481 | 709.1 → 533.1 (−24.8%) | 689.8 → 515.5 (−25.3%) |
| Spring Core | 728 | 662.2 → 575.3 (−13.1%) | 642.2 → 570.0 (−11.3%) |
| Spring Boot Core | 819 | 760.3 → 680.0 (−10.6%) | 792.2 → 699.5 (−11.7%) |

For each file the combined column takes the median of the two stages added within each cold run. Each file appeared in the top three in all six samples for both stages. Only ObjectMapper cleared the 40% target. On Commons Lang the worker sum of elapsed times across files fell from 1,583.8 to 1,176.2 ms in lowering and from 2,164.1 to 1,943.7 ms in validation, generation and writing. These sums include waiting and exclude separate accounting for helper threads. They cannot establish CPU utilization.

| File | Cold lower ms | Cold validate, generate and write ms | Combined ms |
| --- | ---: | ---: | ---: |
| ArrayUtils.java | 106.1 → 73.5 | 108.5 → 88.0 | 214.6 → 161.4 (−24.8%) |
| Maps.java | 495.8 → 282.1 | 396.6 → 288.0 | 891.6 → 566.8 (−36.4%) |
| ObjectMapper.java | 177.2 → 73.7 | 110.0 → 74.7 | 281.1 → 148.2 (−47.3%) |

### What changed in the compiler

A separate instrumented baseline timed calls on the thread processing each file. The lowerer made about 329,000 catalog reads for Maps and 133,000 for ObjectMapper. The read timer includes lock acquisition and timer overhead. For ArrayUtils, contextual lambda inference took 67 ms inclusive. Validation, method emission and serialization took 42, 31 and 33 ms respectively. These diagnostics use nested timers and carry overhead. The release comparisons above use only stage timings.

- A member-name index rejects impossible nested-type lookups before hierarchy traversal. Per-thread caches use catalog epochs and complete applied types. Resolution skips unchanged contextual queries and specificity comparisons with one applicable candidate.
- Large classes lower independent method batches in source order. Local and anonymous types stay on the ordered path. Bounded scoped threads validate methods and nested types, and write distinct files after generation. Constant-pool construction and bridge emission stay ordered. The writer borrows resolved method trees and indexes UTF-8 constants in large pools.
- A randomized catalog traversal previously changed synthetic bridge order between builds. Sorting method-name groups keeps overloads in declaration order. The optimized sequential and parallel builds produced identical bytes across the entire OSS matrix.

A separate four-round comparison held the catalog, resolution and writer optimizations fixed. Enabling within-file parallelism cut the worker validation, generation and write stage by 22.3% for ArrayUtils, 12.8% for Maps and 6.7% for ObjectMapper. ObjectMapper lowering fell 18.3%. Whole-project effects were mixed. Commons Lang worker wall time fell 6.7% while Jackson worker time rose 5.4%, Spring Core cold time rose 2.8% and Spring Boot Core cold time rose 0.2%. The full release gains above include the serial optimizations.

## Verification and reproduction

- `cargo build --release --locked` produced no warnings from rusty-javac or the CLI. The existing 13 rust-asm warnings remained. Compiler sources make no external javac calls.
- `cargo test --locked --workspace --no-fail-fast` passed 866 tests with zero failures and zero ignored. `python -m unittest discover -s tools -p "test_*.py"` passed all 104 tests. The workspace suite used Zulu 21.0.11 first on PATH and Corretto 1.8.0_372 for JAVA8_HOME.
- All 17 OSS configurations passed JVM verification, origin and functional checks. Against the original binary, 9,493 of 9,861 class files matched byte for byte. The other 368 had reordered synthetic bridges with equivalent normalized code. A separate build with sequential within-file processing matched all 9,861 files byte for byte, including constant pools and bridge order.
- Use the [Gradle runner and adapter checks](build-tools/README.md#gradle-retry-experiment) and the [full compilation runner](worker/README.md). The OSS check used `tools/benchmark_oss_workers.py` with the same prepared inventory, `--rust-only --warmups 1 --rounds 3` and the old and new executables as `--baseline-rust` and `--rust`. The verifier's external JDK helpers are separate from the compiler.
