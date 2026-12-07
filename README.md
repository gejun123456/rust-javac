# Rust Java 编译器：RuoYi 性能与兼容性实验

基于 [Eatgrapes/Rusty-JavaC](https://github.com/Eatgrapes/Rusty-JavaC) 0.2.3 的本地兼容性修订版。可编辑编译器位于 `crates/rusty-javac`；`reference/Rusty-JavaC` 保留固定提交 `877c5dec9ad037ff49786c19e8cb93d99240afc0` 的原始参考源码。上游许可和来源说明见 `crates/rusty-javac/LICENSE`、`crates/rusty-javac/UPSTREAM.md`。

## 真实开源项目兼容与速度实测（2026-12-07，release 构建）

以下结果均基于同一版最终 `release` 编译器（`sha256: d10832f3…`，外置输出归档于 `D:\codex-javac-results\v31-oss-bench`）实测，编译计时为独立进程交错多次运行的对比测量（除 `RuoYi` 为 `tools/benchmark_ruoyi.py` 3 轮中位数外，其余项目均为 3 轮均值），不含依赖下载、打包或测试框架自身编译时间；所有通过项目均先校验每个生成主类来自 Rust 输出目录并通过 JVM `-Xverify:all`。

| 开源项目 | 目标 / 源码数 | 编译产物与校验 | 测试 / 运行实测 | Rust 耗时 | `javac` 耗时 | 加速比 |
| --- | --- | --- | --- | ---: | ---: | ---: |
| **Spring Boot Core** (3.5.8) | `--release 17 --parameters` / 819 源码 | `1,129 / 1,129` 类 `-Xverify:all` 通过 | `SpringBootAudit` 全通过；离线可编译测试 3,668 项：**3,202 成功 / 14 跳过 / 452 失败**（与 `javac 17` 的 3,202/14/452 完全一致） | 3.143 s | 7.377 s (`javac 17`) | **2.35×** |
| **MyBatis 3** (3.6.1-SNAPSHOT) | `--release 11 --parameters` / 393 源码 | `433 / 433` 类 `-Xverify:all` 通过 | 测试类针对 Rust 产物编译通过；离线 JUnit 5（排除 `TestcontainersTests,RequireIllegalAccess`）：**2,024 / 2,024** 通过，0 失败（19 跳过） | 1.590 s | 3.172 s (`javac 17`) | **1.99×** |
| **Google Gson** (2.13.2) | `--release 8` / 84 源码 | `209` 类真实 JDK 8 `-Xverify:all` 通过 | 117 个官方单元测试类：**4,541** 项运行、**0 失败**（18 忽略、2 assumption 跳过） | 0.562 s | 1.159 s (`javac 8`) | **2.06×** |
| **Spring PetClinic** (Boot 4.2.0) | `--release 17 --parameters` / 30 源码 | `25 / 25` 类 `-Xverify:all` 通过 | 本地 JUnit 5（排除 Docker 测试）：**79 / 79** 通过，0 失败 | 0.294 s | 1.240 s (`javac 17`) | **4.22×** |
| **Netty Common** (4.2.22) | `--release 8` / 223 源码 | `504 / 504` 类 `-Xverify:all` 通过 | 官方 JUnit 5（1,802 项）：**1,778 / 1,778** 通过，0 失败（7 跳过、12 中止） | 1.978 s | 2.878 s (`javac 21`) | **1.46×** |
| **Apache Commons Lang** | `--release 8` / 267 源码 | `430 / 430` 类 `-Xverify:all` 通过 | 官方 JUnit 5（113,173 项）：**113,150 成功 / 2 失败**（12 跳过、9 中止；与 `javac 21` 的 113,150/2 完全一致，2 项为 `DefaultLocaleExtensionTest` 内部刻意抛错辅助类） | 1.839 s | 3.089 s (`javac 21`) | **1.68×** |
| **Apache Commons IO** | `--release 8` / 278 源码 | `420 / 420` 类 `-Xverify:all` 通过 | 官方 JUnit 5（7,826 项）：**7,764 / 7,764** 通过，0 失败（44 跳过、18 中止） | 1.328 s | 2.951 s (`javac 21`) | **2.22×** |
| **Apache Commons Text** | `--release 8` / 113 源码 | `162 / 162` 类 `-Xverify:all` 通过 | 官方 JUnit 5（2,043 项）：**2,039 / 2,039** 通过，0 失败（1 跳过、3 中止） | 1.008 s | 1.608 s (`javac 21`) | **1.60×** |
| **Apache Commons CSV** | `--release 8` / 13 源码 | `20 / 20` 类 `-Xverify:all` 通过 | 官方 JUnit 5（排除 JMH/Perf 共 1,619 项）：**1,605 成功 / 3 失败**（11 跳过；与 `javac 21` 的 1,605/3 完全一致，3 项为 Windows CRLF 测试资源行尾差异） | 0.444 s | 0.872 s (`javac 21`) | **1.96×** |
| **RuoYi 若依** (6 模块, Java 8) | `--release 8` / 271 源码 | `301 / 301` 类真实 JDK 8 `-Xverify:all` 通过 | 203 行启动/反射/注解运行输出与 `javac` 完全一致 | 1.253 s | 3.072 s (`javac 21`) | **2.45×** |
| **RuoYi 若依** (6 模块, Java 21) | `--release 21` / 271 源码 | `300 / 300` 类 `-Xverify:all` 通过 | 203 行启动/反射/注解运行输出与 `javac` 完全一致 | 1.190 s | 3.082 s (`javac 21`) | **2.59×** |

补充说明：
- **Spring Boot 字节码与元数据对照**（`javac 17` 1,133 类 vs Rust 1,129 类）：差异为 4 个 `javac` 的枚举 `switch` 合成 `$1` 内部类；`Code` 属性存在性在 7,113 个公共非 Lambda 方法中 100% 一致，异常表条目数在 6,709 / 7,113 个方法中精确匹配，`generics` 元数据仅余 7 处匿名类构造器签名差异。
- **MyBatis 3 测试编译说明**：MyBatis 3 主源码为 `--release 11 --parameters`，其 `src/test/java` 使用了 `record`、文本块与 `instanceof` 模式匹配，测试类使用 JDK 21 `--release 21` 编译并在 JDK 21 `-Xverify:all` 下直接加载运行 Rust 编译的 433 个主类。
- **最新全量回归门禁**（`id-v32-full-gate`）：130 个本地测试集共 **710 项全通过、0 失败**（含覆盖上述开源项目真实缺陷的 `oss_semantic_regressions` 15 项回归用例），`tools` 单元测试 89 项全通过；OpenJDK 21 `javac` 上游集合共 **1,295 项严格通过、896 项仅结果一致、1,542 项未适配、0 失败、0 超时、0 未执行**（`all_javac_cases_passed = false`，仍非全面 `javac` 替代品）。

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
