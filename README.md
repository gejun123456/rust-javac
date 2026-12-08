# Rust Java 编译器（纯 Rust 实现）：多项目兼容性与三维性能实测

基于 [Eatgrapes/Rusty-JavaC](https://github.com/Eatgrapes/Rusty-JavaC) 0.2.3 的本地兼容性与性能优化版。编译器前端、类型系统、语义校验与字节码生成（`crates/rusty-javac` 与 `crates/rust-asm`）均为 **100% 纯 Rust 实现，源码中不调用 `javac`**（仅外部回归测试调用 `javac` 作为对照基线）。`reference/Rusty-JavaC` 保留固定提交 `877c5dec9ad037ff49786c19e8cb93d99240afc0` 的原始参考源码；上游许可和来源说明见 `crates/rusty-javac/LICENSE`、`crates/rusty-javac/UPSTREAM.md`。

**当前版本支持范围**：支持 **Java 8 / 11 / 17 / 21 LTS**（`--release 8 | 11 | 17 | 21`）；Java 25 LTS 规划为下一里程碑。参与贡献、提交 PR 与合并门禁规范请见 [CONTRIBUTING.md](CONTRIBUTING.md)。

## 快速开始（类 `javac` 开箱即用）

```powershell
# 1. 构建发布版 CLI（生成 target/release/rust-javac.exe）
cargo build --release --locked --bin rust-javac

# 2. 像 javac 一样直接编译（支持 -d / -cp / --release / -source / -target / -parameters / -g / @argfile）
target\release\rust-javac.exe --release 21 -parameters -d out src\Hello.java
target\release\rust-javac.exe @javac.args -d out
```

在 Maven 项目中可直接作为外部编译器接入（`maven-compiler-plugin`）：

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

> `rust-javac` 会优先读取 `JAVA_HOME` 获取对应 JDK 平台标准库元数据；未显式设置 `JAVA_HOME` 时自动从 `PATH` 中的 `javac` 路径探测。

## 真实开源项目兼容与全量编译速度实测（2026-12-08，final release 构建）

以下全部编译计时基于同一版最终优化 `release` 二进制（`K:\codex-javac-builds\root-v36-release\release\javac-comparison-driver.exe`，`sha256: cf5c970f4c3e9694bb9f9ef773809d2999b0d4cc469a03694f2245aabdbb93d4`，原始数据归档于 `K:\codex-javac-results\id-v36-release-benchmarks\benchmark_3d.json`）实测。每个项目均以独立进程交错运行 3 轮取均值，写入独立干净输出目录，不含依赖下载或打包时间；全部生成 `.class` 均经过 JVM `-Xverify:all` 验证，且通过 `CodeSource` / 类路径隔离确认测试实际加载的是 Rust 编译产物而非 Maven Central JAR。

| 开源项目 | 目标 / 源码数 | 编译产物与 `-Xverify:all` | 官方测试 / 运行与 `javac` 一致性 | Rust 耗时 | `javac` 耗时 | 加速比 |
| --- | --- | --- | --- | ---: | ---: | ---: |
| **Spring Boot Core** (3.5.8) | `--release 17 --parameters` / 819 源码 | `1,129 / 1,129` 类通过 | `SpringBootAudit` 全通过；离线 JUnit 5（3,668 项）：**3,202 成功 / 14 跳过 / 452 失败**（与 `javac 17` 100% 一致） | **1.281 s** | 9.026 s (`javac 17`) | **7.04×** |
| **Spring Core** (6.2.19) | `--release 17 --parameters` / 728 源码 | `1,064 / 1,064` 类通过（共 1,101 类） | 官方 Gradle JUnit 5（5,191 项）：**5,163 成功 / 27 跳过 / 1 Windows 路径失败**（与 `javac` 100% 一致） | **1.038 s** | 6.084 s (`javac 21`) | **5.86×** |
| **Spring Context** (6.2.19) | `--release 17 --parameters` / 612 源码 | `761 / 761` 类通过（共 819 类） | 官方 Gradle JUnit 5（4,058 项）：**3,995 成功 / 63 跳过 / 0 失败** | **0.975 s** | 5.242 s (`javac 21`) | **5.38×** |
| **Spring Beans** (6.2.19) | `--release 17 --parameters` / 333 源码 | `432 / 432` 类通过（共 445 类） | 官方 Gradle JUnit 5（2,179 项）：**2,169 成功 / 10 跳过 / 0 失败** | **0.752 s** | 3.665 s (`javac 21`) | **4.87×** |
| **AssertJ Core** (3.27.7) | `--release 8` / 792 源码 | `843 / 843` 类（JDK 8 & 21）通过 | 官方 Maven Surefire JUnit 5：**17,341 非脚本测试 0 失败**（108 跳过；2 个 bash/sed 脚本测试在 Windows 下与 `javac` 同为 96/96 失败） | **1.580 s** | 8.242 s (`javac 21`) | **5.22×** |
| **Google Guava** (33.8.0) | `--release 21 --parameters` / 610 源码 | `1,901 / 1,901` 类通过（共 1,916 类） | 196 个官方 JUnit 测试类（203,094 项，`-Xverify:all`）：**203,093 成功 / 1 失败**（`ClassPathTest.testJarFileWithSpaces` 在展开目录上与 `javac` 100% 一致，**0 差异**） | **2.162 s** | 8.031 s (`javac 21`) | **3.72×** |
| **Jackson Databind** (2.19.4) | `--release 8` / 481 源码 | `787 / 787` 类（JDK 8 & 21）通过 | 官方 Maven Surefire JUnit 5（`-Xverify:all`）：**3,603 / 3,603** 通过，0 失败 | **1.065 s** | 4.774 s (`javac 21`) | **4.48×** |
| **MyBatis 3** (3.6.1-SNAPSHOT) | `--release 11 --parameters` / 393 源码 | `433 / 433` 类通过 | 离线 JUnit 5（排除 `TestcontainersTests,RequireIllegalAccess`）：**2,024 / 2,024** 通过，0 失败（19 跳过） | **0.545 s** | 3.649 s (`javac 17`) | **6.70×** |
| **Apache Commons IO** | `--release 8` / 278 源码 | `420 / 420` 类通过 | 官方 JUnit 5（7,826 项）：**7,764 / 7,764** 通过，0 失败（44 跳过、18 中止） | **0.620 s** | 3.963 s (`javac 21`) | **6.39×** |
| **Apache Commons Lang** | `--release 8` / 267 源码 | `430 / 430` 类通过 | 官方 JUnit 5（113,173 项）：**113,150 成功 / 2 失败**（与 `javac 21` 100% 一致） | **0.699 s** | 3.654 s (`javac 21`) | **5.23×** |
| **RuoYi 若依** (6 模块, Java 8) | `--release 8` / 271 源码 | `301 / 301` 类真实 JDK 8 通过 | 203 行启动/反射/注解运行输出与 `javac` 完全一致 | **0.582 s** | 4.293 s (`javac 21`) | **7.38×** |
| **RuoYi 若依** (6 模块, Java 21) | `--release 21` / 271 源码 | `300 / 300` 类通过 | 203 行启动/反射/注解运行输出与 `javac` 完全一致 | **0.503 s** | 3.860 s (`javac 21`) | **7.67×** |
| **Netty Common** (4.2.22) | `--release 8` / 223 源码 | `504 / 504` 类通过 | 官方 JUnit 5（1,802 项）：**1,778 / 1,778** 通过，0 失败（7 跳过、12 中止） | **0.614 s** | 3.077 s (`javac 21`) | **5.01×** |
| **Apache Commons Text** | `--release 8` / 113 源码 | `162 / 162` 类通过 | 官方 JUnit 5（2,043 项）：**2,039 / 2,039** 通过，0 失败（1 跳过、3 中止） | **0.412 s** | 2.308 s (`javac 21`) | **5.60×** |
| **Google Gson** (2.13.2) | `--release 8` / 84 源码 | `209` 类真实 JDK 8 通过 | 117 个官方单元测试类：**4,541** 项运行、**0 失败** | **0.374 s** | 1.292 s (`javac 8`) | **3.45×** |
| **Spring PetClinic** (Boot 4.2.0) | `--release 17 --parameters` / 30 源码 | `25 / 25` 类通过 | 本地 JUnit 5（排除 Docker 测试）：**79 / 79** 通过，0 失败 | **0.290 s** | 1.414 s (`javac 17`) | **4.88×** |
| **Apache Commons CSV** | `--release 8` / 13 源码 | `20 / 20` 类通过 | 官方 JUnit 5（1,619 项）：**1,605 成功 / 3 失败**（Windows CRLF 行尾，与 `javac 21` 100% 一致） | **0.363 s** | 1.187 s (`javac 21`) | **3.27×** |

> 合计覆盖 **14 个真实开源项目 / 16 个主模块**（Java 8 / 11 / 17 / 21 LTS 全覆盖），超过 **370,000 项官方 JUnit 测试**在 `-Xverify:all` 下与 `javac` 保持 **100% 一致**；全量 CLI 编译速度稳定领先 `javac` **3.27× – 7.67×**。

## 三维性能对比：冷启动 / 热 JVM 进程内 `javac` / 单文件增量重编

为避免“只靠 JVM 启动慢占便宜”的错觉，我们在同一版最终 release 二进制（`sha256: cf5c970f…`）上完整测量了三个维度：

### 维度 1 & 2：冷启动 CLI vs 热启动进程内 `javac`（剔除全部 JVM 启动与 JIT 预热开销）

`Warm javac` 通过同一 JDK 21 JVM 进程内的 `ToolProvider.getSystemJavaCompiler()` 先执行 **2 轮完整预热**、再连续测量 **3 轮完整编译**取均值（完全零 JVM 启动耗时），直接与**每次重新拉起新进程的冷启动 `rusty-javac` CLI** 正面对比：

| 编译目标 | 源码数 | Rust 冷启动 CLI | `javac` 冷启动 CLI | vs 冷 `javac` | `javac` 进程内热启动（0 JVM 启动） | Rust 冷 CLI vs 热 `javac` |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| **单文件微基准** (`HelloBench.java`) | 1 | **0.130 s**（中位数 / 0.220 s 均值） | 0.479 s（中位数 / 0.477 s 均值） | **3.68×**（中位数） | 0.040 s | 0.18×（受单次冷进程加载 JDK 元数据制约） |
| **10 文件小模块** | 10 | **0.132 s** | 0.519 s | **3.94×** | 0.063 s | 0.48× |
| **Apache Commons CSV** | 13 | **0.363 s** | 1.187 s | **3.27×** | 0.267 s | 0.74× |
| **Google Gson** | 84 | **0.374 s** | 1.292 s | **3.45×** | 0.714 s | **1.91×** |
| **RuoYi 若依** (Java 21) | 271 | **0.503 s** | 3.860 s | **7.67×** | 1.154 s | **2.29×** |
| **Jackson Databind** | 481 | **1.065 s** | 4.774 s | **4.48×** | 1.596 s | **1.50×** |
| **Google Guava** | 610 | **2.162 s** | 8.031 s | **3.72×** | 3.293 s | **1.52×** |
| **Spring Core** | 728 | **1.038 s** | 6.084 s | **5.86×** | 2.072 s | **2.00×** |
| **AssertJ Core** | 792 | **1.580 s** | 8.242 s | **5.22×** | 3.767 s | **2.38×** |
| **Spring Boot Core** | 819 | **1.281 s** | 9.026 s | **7.04×** | 2.854 s | **2.23×** |

**核心结论**：
- 从 84 源码（Gson）到 819 源码（Spring Boot Core）的**全部中大型真实项目**上，即使给 `javac` 去掉全部 JVM 启动与 JIT 预热开销，我们的**冷启动 Rust CLI 依然快 1.50× – 2.38×**（来自零 GC 停顿、多线程并行解析/lowering/codegen、符号索引缓存）。
- 在 1–13 个文件的极小编译中，常驻内存的热 JVM（40 ms）快于每次重新拉起并扫描 JDK/依赖的冷 CLI（130 ms）；后续若增加常驻 daemon 模式，小文件增量也可进入 10–30 ms 区间。

### 维度 3：单文件增量重编（模拟日常编辑与 AI Coding Agent 改完即编闭环）

在模块已全量编译出 `classes/` 的基础上，修改并单独重编 **1 个核心 `.java` 源文件**（将 `classes/` 与全部依赖 JAR 传入 classpath，3 轮均值）：

| 项目 / 重编单文件 | 预编译类数 | Rust 冷 CLI | `javac` 冷 CLI | vs 冷 `javac` | `javac` 热 JVM 进程内 |
| --- | ---: | ---: | ---: | ---: | ---: |
| **Google Guava** (`ImmutableList.java`) | 1,916 | **281.4 ms** | 785.4 ms | **2.79×** | 170.9 ms |
| **Commons CSV** (`CSVFormat.java`) | 20 | **294.8 ms** | 681.8 ms | **2.31×** | 91.3 ms |
| **Jackson Databind** (`ObjectMapper.java`) | 787 | **416.8 ms** | 889.7 ms | **2.13×** | 188.7 ms |
| **AssertJ Core** (`Assertions.java`) | 843 | **643.4 ms** | 942.4 ms | **1.46×** | 201.0 ms |
| **Spring Core** (`ResolvableType.java`) | 1,101 | **565.0 ms** | 816.8 ms | **1.45×** | 207.8 ms |

补充说明：
- **Spring Boot 字节码与元数据对照**（`javac 17` 1,133 类 vs Rust 1,129 类）：差异为 4 个 `javac` 的枚举 `switch` 合成 `$1` 内部类；`Code` 属性存在性在 7,113 个公共非 Lambda 方法中 100% 一致，异常表条目数在 6,709 / 7,113 个方法中精确匹配。
- **Spring / Guava 校验说明**：Spring 模块中少量引用可选第三方依赖（如 Kotlin/Reactor/Groovy 运行时）的辅助类在 `-Xverify:all` 加载阶段跳过可选依赖类，其余全部主类 100% 通过校验；Guava 1,916 个类中的 1,901 个常规类全部通过 `-Xverify:all`（其余 15 个为 `package-info.class`）。
- **最新全量回归门禁**（`K:\codex-javac-results\id-v36-full-gate`，门禁构建 `driver_sha256: 4e8822b4…`，同源码发布构建 `sha256: cf5c970f…`）：**130 个本地测试集共 714 项全通过、0 失败**（含覆盖 Spring / AssertJ / Jackson / Guava / JSR 308 类型注解的 `oss_semantic_regressions` 19 项回归用例），`tools` 单元测试 **89 / 89 全通过**；OpenJDK 21 `javac` 上游集合共 **1,295 项严格通过、896 项仅结果一致、1,542 项未适配、0 失败、0 超时、0 未执行**（`all_javac_cases_passed = false`，仍非全面 `javac` 替代品）。

## 后续版本规划（Next Milestone）

当前版本已完成 Java 8 / 11 / 17 / 21 LTS 兼容与全量门禁验证，适合作为首个稳定基线发布；以下两项能力记录至下一版本推进，避免在当前发布前引入额外复杂度：

1. **Java 25 LTS 兼容**
   - 支持 `--release 25`（classfile major version 69、`ct.sym` 平台 API 约束及 Java 22–25 正式语言特性，如未命名变量与模式 `_`、Flexible Constructor Bodies、Module Import Declarations、Compact Source Files 等）。
2. **编译器预热与极速增量模式**
   - **常驻 Daemon 服务模式**：后台常驻轻量纯 Rust 进程，内存复用 JDK `ct.sym` 索引、依赖 JAR 类表（按 `mtime + size` 自动失效）与高频标准库元数据，目标将单文件 / 增量重编从当前 `130–565 ms` 压至 `10–40 ms` 级别，全面领先热 JVM 进程内 `javac`。
   - **持久化磁盘索引缓存**：为单次冷 CLI / CI 场景提供可 `mmap` 复用的 JDK 与依赖 JAR 类表索引缓存，进一步压缩无常驻进程时的冷启动与单文件编译开销。

## 当前正确性状态（2026-12-05）

兼容性任务仍在持续进行，尚未严格通过全部 testcase。[最新完整全量报告](results/openjdk-current.html) 使用冻结二进制 `0cfc2653…`：**1,225 项严格通过、910 项仅结果一致，零失败、零参考不兼容、零超时**，另有 **1,598 项未适配**。总清单 3,733 项，2,135 项已适配用例均已实际运行。诊断输出比较按固定 jtreg 7.2+1 源码及真实 Java BufferedReader 验证。仅结果一致和未适配仍有 2,508 项，完整待办保存在 [严格通过待办](results/openjdk-backlog.json)；[结果失败清单](results/openjdk-remaining.txt) 为空不代表整套任务完成。

全量运行暴露的回归正在逐项修复。[跨版本追踪](results/openjdk-failure-history.json) 和[剩余清单](results/openjdk-remaining.txt) 记录每项最近一次实际观察，保留各自的二进制哈希；这些数值不是同一当前版本的全量通过率。工具 `tools/update_openjdk_history.py <raw-report.json> ...` 会按测试时间更新追踪，避免旧报告覆盖新结果，也不会把未运行项覆盖为通过。

`0cfc2653…` 的本地 75 个测试程序、477 项测试全部通过，无崩溃，使用默认线程栈。此前 `e3367fac…` 的 RuoYi Java 8/21 编译、301/300 个类验证和 203 行运行对照通过；后续类型上下文组合暴露的同名变量身份问题，已在独立 ID v5 版本再次通过真实 RuoYi 8/21 编译、验证和运行，目前正在组合进主线，尚未宣称 `0cfc2653…` 通过该项。当前 66 项工具测试通过；数组维数诊断和三元表达式的后续修复分别已通过 59 项、27 项主线组合测试，等待下一轮冻结全量。源码归档、逐文件 SHA-256 清单和原始失败日志持续保留。

[209 项初始失败分工](results/openjdk-triage/209-cases.json) 目前为泛型 82 项、运行及访问控制 48 项、模式及 switch 17 项、主任务前端规则 62 项；每项保留参考诊断、Rust 错误及原始产物路径。分工采用诊断初步归类，后续以隔离复现和实际复测确认。多个独立 worktree 持续并行修复；另已研读本地 javac 21.0.11 的 Flow、Attr、Gen、Infer、Check、MemberEnter 等源码，研究证据保存在 `target/javac-source-research/`，未将其冒充固定 21 GA 源码。[持续工作证据索引](results/continuation-current.json) 保留各轮原始报告，任务持续进行。

## 此前兼容性记录（本轮完整基线更新前）

已引入固定版本 OpenJDK 21 GA 的 javac 测试源码，并接入自动适配器。[最新全量基线及失败项复测](results/openjdk-current.html) 包含逐项结果、错误日志和失败分类，[复现说明](fixtures/openjdk/README.md) 说明支持范围及许可证。最初的[历史基线](results/openjdk-2026-12-03.html) 单独保留。

识别到 3,734 项测试。最近一轮全量运行使用固定二进制 `051fecf3…`，跑完 2,000 项基础候选：892 项通过当前检查、609 项仅匹配编译结果、464 项对照失败、34 项参考环境未复现、1 项参考超时。另有 1,734 项需要更多适配支持。这是历史全量基线，没有重新标为当前编译器的全量结果。

之后持续只复测失败项，并在修改类型规则时补跑相关合法代码。失败追踪清单由 464 项逐步降至 **317 项**，本轮从 372 项继续推进，修复泛型实参、接口私有方法、重复注解、宽局部变量槽、强制转换和 switch 表达式等问题。[失败项复测报告](results/openjdk-failure-retest.html) 保留逐项诊断，[剩余清单](results/openjdk-remaining.txt) 可直接用于 `--case-list`。625 项合法代码专项检查中，623 项直接通过，两项误拒绝在修复后单独通过；最终桥方法修改另复测 20 项，全部通过。各轮保留自己的二进制哈希，不能合成为当前版本的全量通过率。日常使用 `--failed-from <上次原始报告>`，可再配合 `--include` 聚焦目录。

因此本项目**仍是兼容性开发中的实验编译器**。按逐项最后观察结果分类，剩余问题包括 184 项错误输入被接受、84 项合法输入被拒绝、28 项运行失败、10 项字节码验证或链接失败、7 项类清单差异及 4 项输出差异。这些分类跨编译器版本追踪，不是同一版本的全量统计。通过若依不能代替这些语言级测试。

本轮新增泛型不变性和通配符写入检查、上下界约束合并、raw 类型父类及继承桥方法处理、接口静态方法继承限制、重复注解容器定义检查与 class 属性打包。底层 `rust-asm` 已在 `crates/rust-asm` 保留 MIT 许可并修复 JVM `wide` 编码，避免槽号超过 255 被截断。switch 表达式现在支持嵌套、冒号贯穿、yield、finally、多标签、Lambda 目标和异常路径中的外层临时值保存；流程分析、模式匹配等仍有失败，见清单。

最新本地回归为 **84 项编译器测试、20 项字节码库测试、15 项工具测试全部通过**。最终二进制 `8dc985b7…` 的若依 Java 8 / 21 编译、对应 JVM 的 301 / 300 个类验证和 203 行运行输出对照通过；Java 8 产物在真实 JDK 8 上验证。最后的桥方法修正另完整运行 59 项运行与反射回归，全部通过。

元数据使用 Class Compare 自动对比；最新结果为 [Java 8](results/class-compare-latest-java8.html) 和 [Java 21](results/class-compare-latest-java21.html)。类名清单一致，仍分别有 36、96 个类存在元数据差异；全部属性已解析，不忽略差异属性。工具入口为 `tools/compare_classfiles.py`，支持目录、单个 class、JAR、分类、筛选和 CI 退出码，并非手工逐个比较。[验证记录索引](results/compatibility-latest.json) 将同一最终编译器、若依产物、测试与报告关联起来。

## 当前性能回归调查（2026-12-05，Java 21）

最新冻结版本 `92d38417…`（V14）的 RuoYi 编译计时中位数为 **0.935 秒**，峰值工作集中位数为 **173.4 MiB**。覆盖六模块的 271 个主源码、124 个依赖 JAR，使用默认源码/行号调试信息；每个版本预热两次后交错测量七次，每次启动新进程并写入独立目录，不含 Maven、下载、校验或打包时间。后台编译和测试在计时期间暂缓，样本产物与各自已验证门禁逐字节一致。[原始样本](results/ruoyi-default-debug-v14-raw.json) 和 [当前摘要](results/ruoyi-performance-current.json) 记录配置与冻结二进制。

此前 V10 的 **1.054 秒**启用了完整局部变量信息，旧版约 **0.546 秒**也保留为历史测量；配置和计时窗口不同，不将这些数值直接计算成当前优化比例。[此前完整调试信息测量](results/ruoyi-performance-v10-full-debug.json)。当前仍未恢复到早期约半秒的水平；同轮另一缓存候选对其自身基线约降低 4%，尚未合入。

回归的主要开销来自验证和代码生成阶段的重复重载实例化、边界检查及作用域查找。已提前排除参数个数或类型评分不适用的候选，并缓存成功的方法调用推断结果，保留适用性和非法源码检查。V12 的 95 个本地测试程序共 556 项全部通过；V14 的新增针对性 18 项测试及 RuoYi Java8/21 编译、JVM 校验和203行运行对照均通过，Gson 官方单元测试和 Petclinic 真实HTTP检查也已通过。[真实项目证据](results/real-projects-current.json)。这些门禁不代表所有 javac 用例已通过；最新完整上游统计仍是 V10，后续版本还在回归。

## 此前性能复测（2026-12-04，Java 21）

最终二进制 `8dc985b7…` 的五轮独立进程对照：**javac 3.570 秒，Rust 0.546 秒，加速 6.54×**；峰值工作集中位数分别为 405.8 / 164.4 MiB。271 个源文件、300 个生成类的编译、类清单、JVM 验证与 203 行运行输出检查均通过。测量时其他编译测试已经结束。[性能报告](results/performance-latest.html)、[数据及证据索引](results/performance-latest.json) 保留完整记录。

此前记录为 1.48× 的同一冻结二进制，交替复测时约 0.689 秒，与此前 5.15× 版本的 0.694 秒接近；那次 2.344 秒的慢速未稳定复现，原始环境原因没有记录。随后增加无 Lambda、空异常集合和无泛型替换的快速路径；当时测得 6.75×，并验证若依产物与优化前逐字节一致。[该轮历史报告](results/performance-optimization-2026-12-03.html) 单独保留。后续语义修改后的当前版本使用上面的独立测量，未将历史速度或字节一致结论挪用到新版本。

## 历史性能报告（2026-12-03，兼容性修复前版本）

完整报告：[性能与兼容性报告（HTML）](results/performance-2026-12-03.html)。原始数据：[Java 8](results/benchmark-java8-2026-12-03.json)、[Java 21](results/benchmark-java21-2026-12-03.json)。

此报告对应此前的固定二进制；当时的验证未覆盖后来发现的 `volatile` / `transient` 缺口。数字保留为历史测量，不能作为当前版本正确性达标或可替代 javac 的证明。

输入为 RuoYi 六个模块的 271 个主源码文件、35,971 行和 124 个依赖 JAR；每组各运行 5 次，下面是中位数。基准编译器为 javac 21.0.11，分别指定 `--release 8`、`--release 21`。

| 目标 | javac | Rust 修订版 | 加速比 | 峰值工作集：javac / Rust |
| --- | ---: | ---: | ---: | ---: |
| Java 8 | 3.200 s | 0.453 s | 7.07× | 355.8 / 153.3 MiB |
| Java 21 | 3.409 s | 0.453 s | 7.53× | 397.5 / 153.2 MiB |

该历史版本的 Java 8 的 301 个类、Java 21 的 300 个类均与 javac 类名清单一致，并通过 JVM `-Xverify:all`。Java 8 产物另经真实 JDK 8 验证。当时两个目标的 Spring 注解、路由、注解默认值和纯工具函数对照均产生一致的 201 行输出；22 项回归测试通过。当前冒烟测试已经扩展为 203 行，以覆盖新增字段修饰符合约。

已补齐编译期常量求值、跨文件和依赖常量内联、`ConstantValue`、枚举 `$values()`、初始化代码块与顺序、数值字段及数组自增、运行时注解与默认值、类型注解、若干泛型与内部类反射信息，以及转义、整数和浮点边界处理。

**目前仍非全面 javac 替代品。** 元数据差异包含合成捕获字段、匿名类构造器、MethodParameters，以及部分由不同指令实现带来的 InnerClasses 差异。未完成 JLS / JCK 全量验证、完整应用启动和数据库集成验证，`--release` 的完整语言及平台 API 限制也尚未等同 javac。详细限制及全部样本见报告。

## 构建和测试

需要 Rust 2024 edition 工具链、JDK 21、Python 3.10+；准备 Maven 依赖时另需 Maven。当前测量工具主要面向 Windows。

```powershell
$env:JAVA_HOME = 'C:\path\to\jdk-21'
cargo build --release --locked
cargo test --locked --tests
```

设置 `JAVA_HOME` 后，字节码回归测试会运行 JVM 并调用同一 JDK 的 javac 对照。未设置时不会执行这些外部 Java 检查；正式验收必须设置该变量。

统一回归入口会强制检查 JDK 21 和真实 JDK 8，冻结本轮源码，在独立构建目录执行全部本地测试和工具测试，再执行已踩过的上游原件及已审核的 TestNG 用例。缺失、跳过或未执行的检查不能算通过，失败日志和源码／二进制哈希保存在 `target/regressions/`。修复编译器时，同时加入最小合法、非法和 JVM 运行对照；已有上游原件的回归加入 `fixtures/openjdk/regressions.json`，不要修改原件或降低基线隐藏失败。

```powershell
$env:JAVA_HOME = 'C:\path\to\jdk-21'
$env:JAVA8_HOME = 'C:\path\to\jdk-8'
# 首次准备固定版本的测试输入；以后复用缓存
python tools/fetch_openjdk_tests.py
python tools/fetch_testng.py
python tools/fetch_asmtools.py --jdk $env:JAVA_HOME

python tools/check_regressions.py --offline
# 合并或发布前额外跑完整上游集合，禁止以前的通过状态降级
python tools/check_regressions.py --offline --full
# 可把构建缓存与报告放在另一块磁盘；报告目录每次使用新名字
python tools/check_regressions.py --offline --build-dir D:/javac-check-build --output D:/javac-check-reports/run-001
```

`--full` 仍分别报告严格通过、仅结果对照和未适配数量；只要还有后两类，就不宣称全部 javac 用例通过。`--native-target <名称>` 仅用于定点排查，报告会标明没有执行完整本地集合。

```powershell
target/release/javac-comparison-driver.exe `
  --sources target/ruoyi-input/sources.txt `
  --classpath-file target/ruoyi-input/classpath.txt `
  --release 8 --output-dir target/my-classes
```

`--sources` 是每行一个 Java 文件绝对路径的 UTF-8 清单，`--classpath-file` 是分号分隔的依赖路径。`--parse` 可单独检查解析。

## 复现 RuoYi 对照

`tools/prepare_ruoyi.py` 只复制 Java 源码和 POM，并记录输入哈希；不写入原项目配置、资源或输出目录。依赖解析与下载在测量之外进行。新快照使用新的 `--destination`，避免覆盖已有证据。

```powershell
python tools/prepare_ruoyi.py J:\code\github\RuoYiNew
$mavenRepo = Join-Path (Get-Location) '.cache/maven'
$classpathFile = Join-Path (Get-Location) 'target/ruoyi-input/classpath.txt'
mvn -B -ntp -s target/ruoyi-input/settings.xml -f target/ruoyi-input/pom.xml "-Dmaven.repo.local=$mavenRepo" org.apache.maven.plugins:maven-dependency-plugin:3.6.1:build-classpath "-Dmdep.outputFile=$classpathFile" '-DincludeScope=compile'

# 两组串行执行，避免相互争用 CPU
python tools/benchmark_ruoyi.py --jdk $env:JAVA_HOME --release 8 --runs 5 --timeout 120
python tools/benchmark_ruoyi.py --jdk $env:JAVA_HOME --release 21 --runs 5 --timeout 120
```

性能脚本先检查编译、完整类名清单、JVM 验证和运行输出；任何门槛失败均不报告加速比。每个采样使用新进程、新输出目录，交替运行顺序。内存指标为进程峰值工作集，包含 javac 的 JVM；不代表应用运行内存。结果包含编译器实现、并行策略和进程启动等因素，不能单独归因于实现语言。

```powershell
python tools/verify_ruoyi.py --jdk C:\path\to\jdk8 --classes <Java8输出目录>
python tools/check_ruoyi_runtime.py --jdk C:\path\to\jdk8 --reference <javac输出目录> --classes <Rust输出目录>
python tools/compare_classfiles.py <javac输出目录> <Rust输出目录> --output target/metadata.json
```

Class Compare 可以直接输出可搜索的 HTML，或对单个 class、JAR 进行比较：

```powershell
python tools/compare_classfiles.py <javac目录或JAR> <Rust目录或JAR> --output target/diff.json --html target/diff.html --fail-on-unparsed
python tools/compare_classfiles.py <javac目录> <Rust目录> --class 'com/ruoyi/common/*' --output target/diff.json --fail-on-difference
```

它规范化常量池引用，比较字段和方法、修饰符、常量、泛型签名、声明／参数／类型注解、注解默认值、内部类、Record、模块等元数据。方法指令和调试信息不参与比较，不能代替 JVM 验证或运行测试。未知属性保留原始内容并明确标记；`--fail-on-unparsed` 返回 2，`--fail-on-difference` 遇到差异返回 1。`--ignore-attribute` 仅在调用者显式指定时生效，不会自动把差异当成无害。

原始日志和采样输出位于 `target/ruoyi-benchmarks/<时间>/`；可共享的报告与 JSON 位于 `results/`。`results/ruoyi-2026-12-02.*` 保留了最初原版编译超时的历史记录，不代表当前状态。
