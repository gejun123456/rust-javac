# rust-javac

**Rust 实现的高性能 Java 编译器，支持 Java 8 / 11 / 17 / 21 LTS。**

[English](README.md) | 简体中文

`rust-javac` 是提供类 `javac` 命令行接口的实验性 Java 编译器，以纯 Rust 实现，可直接生成 JVM 字节码，支持 Java 8 / 11 / 17 / 21 目标版本。项目基于 [Eatgrapes/Rusty-JavaC](https://github.com/Eatgrapes/Rusty-JavaC) 0.2.3 扩展而来。

- **完整模块预热基准（2026-12-10）**：相对常驻 javac，**17 组项目/目标组合中 16 组更快**，Spring Boot Core **2.23 倍**、AssertJ **2.60 倍**；Commons CSV 则约慢 20%。[全部结果与范围](benchmarks/worker/OSS_BULK.zh-CN.md)。 [Windows 后续优化：3 个模块 Rust 耗时再降 13.7%～19.1%](benchmarks/worker/ALLOCATOR_FRAMES.zh-CN.md)。
- **预热编译**：可选的[常驻编译进程](benchmarks/worker/README.md)复用 JDK/JAR 元数据。最新的完整模块、单文件对比和完整构建实测列在下文最前面。
- **真实项目验证**：覆盖 Spring、Guava、Jackson、Netty、Gson、RuoYi 等项目，并进行 JVM 校验和测试结果对照。
- **常用构建接口**：支持 `--release 8|11|17|21`、`@argfile`、`-parameters` 及 Maven fork 模式；具体范围见下文。

---

## 快速开始

建议先选一个依赖已编译好的 Java 模块试用。项目如果依赖 Lombok、MapStruct 或 Dagger 生成代码，仍需单独运行注解处理步骤。

安装 Rust 1.88+ 和 JDK 21 后，在仓库根目录运行以下命令。装有多个 JDK 时，请先用 `java -version` 确认当前运行时为 21。只设置 `JAVA_HOME` 时，`PATH` 中的 `java` 仍可能指向旧版本。

```bash
cargo build --release --locked --bin rust-javac
./target/release/rust-javac --release 21 -d target/hello examples/Hello.java
java -Xverify:all -cp target/hello Hello
```

[示例程序](examples/Hello.java)会打印 `hello rust-javac`。在 PowerShell 中可使用 `./target/release/rust-javac.exe`。

Windows CLI 默认使用静态链接的 mimalloc 分配器，源码构建需要 C 工具链；可在构建命令加 `--no-default-features` 使用系统分配器。[耗时与内存对照](benchmarks/worker/ALLOCATOR_FRAMES.zh-CN.md)。

在 Maven 项目中作为外部编译器接入：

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

> `rust-javac` 优先从 `JAVA_HOME` 读取对应 JDK 标准库元数据；未设置 `JAVA_HOME` 时自动从 `PATH` 中的 `javac` 路径探测。

使用的 JDK 不能早于目标版本；编译这四个 LTS 目标时推荐统一使用 JDK 21。所有需要生成 class 的源文件须显式列出，依赖通过 `-cp` / `--class-path` 或 `CLASSPATH` 指定。当前目录不会自动加入类路径。

---

## 性能与兼容性实测

先列出最新的常驻预热实测，再保留此前批量源码与独立进程的测量，并分别标明日期和被测版本。

### 1. 常驻预热实测（2026-12-10～11）

[大项目实测](benchmarks/large-projects/README.zh-CN.md)中，常驻 Rust 将 Spring Framework 六个模块的 Gradle 干净构建从 **11.13 秒降至 7.68 秒（约省 31%）**。在 Windows 上用独立进程编译 [Lucene Core 的 1,122 个源文件](benchmarks/large-projects/lucene-core-2026-12-12-windows.json)，六轮中位数为 **Rust 1.86 秒、javac 7.44 秒**。Spring 19 个模块和 Lucene Core 均通过 [JVM 校验和功能检查](benchmarks/large-projects/compatibility-2026-12-12-windows.json)。

[2026-12-11 Windows 分配器与字节码优化复测](benchmarks/worker/ALLOCATOR_FRAMES.zh-CN.md)中，CSV、Gson、Guava 的 Rust 编译耗时比上一版本减少 **13.7%～19.1%**。CSV 本轮为 **96.47 ms**，同场常驻 javac 为 **110.88 ms**。单文件收益及内存代价见链接；以下完整模块表保留 2026-12-10 的二进制快照。

**完整开源模块：双方后端均常驻并预热。** 每个项目每个编译器先完成 40 次预热，再经同一个原生 CLI 客户端交替测量 21 轮。每轮在空输出目录重新编译全部列出的模块源码，另加一个修改常量的探针；依赖已预构建，不计构建工具、下载和单元测试。下表为中位数，倍率为 javac 耗时除以 Rust 耗时。

| 模块 | release / 原源码数 | Rust 常驻 | javac 常驻 | 倍率 |
| --- | ---: | ---: | ---: | ---: |
| Spring Boot Core | 17 / 819 | 1190.5 ms | 2653.5 ms | 2.23x |
| Spring Core | 17 / 728 | 1016.8 ms | 2270.2 ms | 2.23x |
| AssertJ Core | 8 / 792 | 1615.4 ms | 4195.6 ms | 2.60x |
| Guava | 21 / 610 | 2562.4 ms | 3898.8 ms | 1.52x |
| Jackson Databind | 8 / 481 | 1163.3 ms | 2286.2 ms | 1.97x |
| RuoYi | 8 / 271 | 326.8 ms | 746.5 ms | 2.28x |
| RuoYi | 21 / 271 | 353.0 ms | 806.5 ms | 2.28x |
| Commons CSV | 8 / 13 | 142.5 ms | 118.4 ms | 0.83x |

全部 **17 组**通过编译、类清单和运行检查；其中 **16 组** Rust 更快，领先幅度 **1.52–2.60 倍**。共 2,074 次编译全部成功，两边产物均检查类来源与基本功能，Spring Boot Core 还启动了非 Web 容器。见[完整 17 组结果与方法](benchmarks/worker/OSS_BULK.zh-CN.md)及[全部样本、哈希与验证记录](benchmarks/oss-workers-2026-12-10-windows.json)。这里测的是指定 Java 模块源码的编译阶段，依赖已预构建。

**单文件编译器耗时：双方后端均常驻并预热。**

两个编译器后端均保持运行，每个场景先完成 **40 次预热**，再轮换顺序测量 **21 轮**。双方使用**同一个 Rust CLI 客户端**和本地通信协议；javac 复用文件管理器，每次创建新的编译任务。每次请求修改私有常量并检查生成的 class。依赖固定为已编译产物，每次完整编译一个修改后的显式源码文件，不复用旧输出。

| 输入 | Rust 独立 CLI 进程 | Rust 常驻预热 | javac 独立 CLI 进程 | javac 常驻 API |
| --- | ---: | ---: | ---: | ---: |
| 小型 Java 程序 | 186.7 ms | **54.2 ms** | 451.0 ms | 62.6 ms |
| RuoYi `SysIndexController` | 254.8 ms | 135.9 ms | 932.9 ms | **121.0 ms** |
| Spring `NumberUtils` | 224.5 ms | **82.8 ms** | 706.2 ms | 89.7 ms |

以上为 Windows / i5-13600K / JDK 21 下，从客户端启动到退出的中位数。Rust 常驻模式在小程序和 Spring 场景分别减少 **13.3%、7.7%** 耗时，RuoYi 场景则增加 **12.3%**。桌面负载下的小幅差距有波动，全部正式样本均保留。下文 2026-12-08 的批量源码倍数对应不同工作负载和旧版二进制。

**完整构建：常驻 Rust 对比构建工具默认 javac。** Maven 对照组的 javac 在每条命令新启动的 Maven JVM 内运行；Gradle 对照组的 javac 使用预热 daemon。均不计测试和下载，干净构建、修改后构建各取 5 轮中位数。

| 项目 / 完整构建 | 默认 javac | Rust 常驻预热 | Rust 整体耗时变化 |
| --- | ---: | ---: | ---: |
| RuoYi / Maven 干净打包 | 11.18 s | **7.32 s** | 减少 34.6% |
| RuoYi / 修改单文件后打包 | 7.17 s | **5.15 s** | 减少 28.1% |
| Spring Core / Gradle 干净构建 JAR | 7.57 s | **5.47 s** | 减少 27.7% |
| Spring Core / 修改单文件后构建 JAR | **3.13 s** | 3.17 s | 增加 1.1% |

常驻进程构建后 RSS 快照为 **490–692 MiB**，不含构建工具自身，也不是连续采样的峰值。Gradle 无修改构建会跳过 Java 编译。详见[全部样本、无修改场景与哈希](benchmarks/worker-cache-followup-2026-12-10-windows.json)、[分析与限制](benchmarks/worker/CACHE_FOLLOWUP.zh-CN.md)和[常驻模式接入方法](benchmarks/worker/README.md)。分析中的直接 RPC 耗时仅用于诊断，当前 Maven/Gradle 接入仍会启动 CLI 客户端。

### 2. 此前直接调用编译器的开源项目源码编译耗时

下表时间来自 **2026-12-08 的 5 轮中位数基准**；测试列来自 2026-12-09 的兼容性复测。环境、参数和原始耗时见[基准数据](benchmarks/v0.1.0-windows-i5-13600k.json)。这些数据对应旧版二进制，与上面的常驻预热测量分开记录。

| 开源项目 | 目标 / 源码数 | `rust-javac` 冷 CLI | `javac` 冷 CLI | vs 冷 `javac` | `javac` 进程内热启动（0 JVM 启动） | vs 热 `javac` | 官方测试 / 运行检查 |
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
| **RuoYi 若依** (6 模块, Java 8) | `--release 8` / 271 | **0.546 s** | 3.793 s (`21`) | **6.94×** | — | — | Runtime smoke (203 lines) |
| **RuoYi 若依** (6 模块, Java 21) | `--release 21` / 271 | **0.494 s** | 3.711 s (`21`) | **7.51×** | 1.229 s | **2.49×** | Runtime smoke (203 lines) |
| **Netty Common** (4.2.22) | `--release 8` / 223 | **0.610 s** | 3.056 s (`21`) | **5.01×** | — | — | 1,778 pass |
| **Apache Commons Text** | `--release 8` / 113 | **0.388 s** | 1.691 s (`21`) | **4.36×** | — | — | 2,039 pass |
| **Google Gson** (2.13.2) | `--release 8` / 84 | **0.356 s** | 1.230 s (`8`) | **3.45×** | 0.557 s | **1.56×** | 4,541 run; 0 failures |
| **Spring PetClinic** | `--release 17` / 30 | **0.281 s** | 1.321 s (`17`) | **4.69×** | — | — | 79 pass + HTTP checks |
| **Apache Commons CSV** | `--release 8` / 13 | **0.312 s** | 0.923 s (`21`) | **2.96×** | 0.152 s | 0.49× | 1,608 pass |
| *单模块微基准（10 文件）* | `--release 21` / 10 | **0.126 s** | 0.491 s (`21`) | **3.88×** | 0.059 s | 0.47× | See results |
| *单文件微基准（1 文件）* | `--release 21` / 1 | **0.128 s** | 0.470 s (`21`) | **3.68×** | 0.041 s | 0.32× | See results |

成功、跳过、中止和失败分别统计；49 项 javac 同样失败的基线用例保留在[测试结果](results/oss-release-current.json)中。

### 3. 此前使用独立 Rust 进程的 Maven / Gradle 构建

**2026-12-10** 补测，计入配置、编译、资源处理与打包，不计单元测试和依赖下载。干净构建、单文件修改各取 **5 轮中位数**；无修改构建取 3 轮。详见[全部样本与配置](benchmarks/build-tools-2026-12-10-windows.json)和[测量方法](benchmarks/build-tools/README.md)。

已加入可选的 [Rust 常驻编译进程](benchmarks/worker/README.md)，复用 JDK/JAR 索引和类元数据。它与增量编译不同，完整构建实测与额外内存开销见接入说明。

| 项目 / 构建场景 | 默认 `javac` | `rust-javac` | 耗时变化 |
| --- | ---: | ---: | ---: |
| RuoYi / Maven 六模块干净打包 | 10.48 s | 7.95 s | 减少 24.1% |
| RuoYi / Maven 单文件修改后打包 | 6.80 s | 5.28 s | 减少 22.3% |
| RuoYi / Maven 无源码修改 | 5.36 s | 6.76 s | **增加 26.0%** |
| Spring Core / Gradle 干净构建 JAR | 5.86 s | 4.71 s | 减少 19.6% |
| Spring Core / Gradle 单文件修改后打包 | 3.49 s | 3.02 s | 减少 13.4% |
| Spring Core / Gradle 无源码修改 | 1.99 s | 1.92 s | 双方均未执行 Java 编译 |

Maven 保留了一轮 19.69 s 的 Rust 慢样本，按均值计算干净构建仅改善约 4%；原配置在无修改时也会重编译 18 个 Quartz 源文件。Gradle 使用预热 daemon 和针对该版本的接入脚本，双方均关闭可选编译器插件及注解处理。收益取决于构建场景，接入成本和回退也应一起评估。

### 4. 此前使用独立 Rust 进程的单文件重编

| 项目 / 重编单文件 | `rust-javac` 冷 CLI | `javac` 冷 CLI | vs 冷 `javac` | `javac` 进程内热启动 |
| --- | ---: | ---: | ---: | ---: |
| **Google Guava** (`ImmutableList.java`) | **319.3 ms** | 874.1 ms | **2.74×** | 197.6 ms |
| **Spring Core** (`ResolvableType.java`) | **373.3 ms** | 890.3 ms | **2.38×** | 250.0 ms |
| **Commons CSV** (`CSVFormat.java`) | **310.4 ms** | 730.0 ms | **2.35×** | 102.2 ms |
| **Jackson Databind** (`ObjectMapper.java`) | **438.7 ms** | 941.6 ms | **2.15×** | 212.7 ms |
| **AssertJ Core** (`Assertions.java`) | **534.7 ms** | 970.1 ms | **1.81×** | 218.3 ms |

这些历史单文件测量使用已编译的 `classes/` 和依赖，对比的是独立 Rust 进程与常驻 javac。[常驻编译进程](benchmarks/worker/README.md)现已可用，上面的最新双方预热对比给出了实际耗时。当前按完整内容校验，在内存中缓存归档索引和元数据；持久化磁盘索引仍属后续工作。

### 5. 此前直接编译基准的环境与测量口径

| 配置项 | 规格 |
| --- | --- |
| **CPU** | 13th Gen Intel Core i5-13600K（14 核 / 20 线程） |
| **内存** | 24 GB |
| **操作系统** | Windows 11 Pro（Build 26200） |
| **Rust 工具链** | `rustc 1.99.1 (58cf8f9c3 2026-10-13)`，`cargo build --release --locked --bin rust-javac` |
| **对照 JDK** | Amazon Corretto `1.8.0_372`、Azul Zulu `17.0.13`、Azul Zulu `21.0.11` |
| **被测二进制** | `rust-javac.exe`（`8,111,616` 字节，SHA-256 `12dc0fa4…a87cd7eeaf65c21`） |

- **公平性与方法说明**：
  - **冷启动 CLI**：每项先执行 1 轮不计时的 OS 缓存预热，随后交替运行 5 轮取**中位数**，每次输出至全新干净目录；双方传入相同参数（`-proc:none -implicit:none -encoding UTF-8`，按项目需要加 `-parameters`），不含依赖下载与打包耗时。
  - **热启动进程内 `javac`**：在同一 JDK 21 JVM 进程内通过 `ToolProvider.getSystemJavaCompiler()` 执行 2 轮 JIT 预热 + 5 轮计时取中位数（完全零 JVM 启动耗时）。
  - **并行策略差异**：`rust-javac` 在词法、语法、lowering 与字节码生成阶段多线程并行，而 `javac` 主要是单线程实现；加速比同时来自原生代码执行与多核并行。
  - **产物校验**：所有开源项目生成 `.class` 均经过 `java -Xverify:all` 校验，并通过类路径隔离与 `CodeSource` 确认测试实际加载的是 Rust 编译产物。

---

## 当前正确性状态与已知局限

`rust-javac` 仍是实验性编译器，尚未通过 JCK 认证。

生产或安全关键系统建议继续用 javac 生成发布产物，先在 CI 中对照验证 rust-javac。JVM 校验和测试通过是兼容性证据，不能证明所有程序的源码语义或业务安全都已得到保证。

- **[2026-12-13 兼容性复测](results/compatibility-2026-12-13.json)** 覆盖原有 17 组模块与目标版本组合，全部通过编译和运行检查。若依的 6 个模块也通过了 Maven 打包，产物在 JDK 8 和 21 上的功能检查结果一致。Maven 打包跳过了单元测试。
- **另测 8 个开源项目的源码包**，统一使用 JDK 21、目标 Java 8。JSON-java、Commons Codec、ASM、Commons Exec、HttpCore、SnakeYAML 在两边均通过编译和 JVM 校验。Commons Collections 4.4 只有 javac 能编译，见[泛型工厂方法复现](fixtures/regressions/commons-collections-multivalue/README.md)。Hamcrest 2.2 在 JDK 21 上两边都拒绝，JDK 8 的 javac 可以编译。
- **回归测试**在最后一次通配符修复前通过了全部 851 项原生测试，实际执行的 17,323 项 AssertJ 测试也与 javac 结果一致。修复后复测了 335 项相关原生测试、104 项工具测试和 50 项 OpenJDK 必测用例，全部通过。
- [此前的若依性能复测](results/version-check-fixes.json)显示，增加 Java 版本检查前后，编译耗时接近。
- **OpenJDK 21 `javac` 上游测试集**：**1,305** 项严格通过、**897** 项仅结果一致、**1,531** 项未适配、**0** 失败、**0** 超时。
- **2026-12-09 官方测试记录**中，JUnit Platform 在两个编译器下均有 **366,875 项成功、586 项中止、153 项终态跳过、49 项相同的失败**。Gson 另跑 **4,541 项 JUnit 4 测试**，0 失败。详见[项目结果](results/oss-release-current.json)和[构建信息](results/release-readiness.json)。
- **兼容范围**
  - 不支持注解处理器（`-proc:only`、Lombok、MapStruct、Dagger 等）。
  - 支持含 `module-info.java` 且只依赖 JDK 模块的单模块源码编译。第三方模块路径、多模块构建、完整 JPMS 诊断和部分 `--release` 平台 API 边界检查仍不支持。
  - 回归测试覆盖 [Lucene Core](fixtures/regressions/lucene-9.12-compat/README.md) 的数组泛型强转、循环和模块声明，以及 [Spring Framework](fixtures/regressions/spring-6.2-generic-inference/README.md) 的泛型推断。具体验证范围见[大项目实测](benchmarks/large-projects/README.zh-CN.md)。
  - 不支持 Java 22–25 新语言特性。

命令行兼容范围还有以下限制：

- `--release N` 同时选择语法级别、class 文件版本和对应历史 JDK API。显式指定相同级别的 `-source N -target N` 则使用已安装 JDK 的 API，与 javac 的这一区别保持一致。这两个参数必须同时指定；暂不接受单独指定 source、单独指定 target 或两者级别不同的组合，避免错误猜测 javac 的默认值。
- 源文件与 argfile 均须采用 UTF-8，其他 `-encoding` 值会明确报错。
- 支持默认的源码文件名与行号调试信息、`-g` 以及 `-g:source,lines[,vars]`；暂不支持 `-g:none` 或省略源码文件名、行号信息的调试选项。
- 注解处理器参数、编译器插件、preview 特性、JPMS 配置、引导类路径覆盖和 `-Werror` 会明确报错。`-Xlint` 与 `-deprecation` 为兼容构建参数而接受，但会警告尚未实现 lint 诊断。
- Maven 传入的 `-s <dir>` 在明确指定 `-proc:none` 时会作为未使用的生成源码目录接受，两者顺序不限；缺少 `-proc:none` 时仍拒绝 `-s`。
- `-sourcepath` 仅提供源码元数据，不会为未显式列出的源码生成 class；`-implicit:class` 会报错。从源码加载的依赖暂不支持常量内联，源码归档与源码目录都受影响；可只使用已编译依赖而不同时加载其源码元数据，或将相关源码显式纳入编译，详见[已知问题复现](fixtures/regressions/sourcepath-constant/README.md)。库中仅比较时间戳的增量跳过功能暂时停用，待其能正确追踪平台配置与依赖变化后再开放。

上方归档的性能数据对应记录中的特定二进制和测试环境，不能直接代表后续修复版本的性能。当前正确性报告单独标识冻结源码和二进制。[编译器范围对比](results/compiler-comparison.json)与[上游适配清单](results/openjdk-adaptation-triage.json)说明剩余差距。

---

## 后续版本规划（Next Milestone）

1. **内置 Lombok 与 MapStruct 展开（编译期内存透明展开 + `rust-javac expand` CLI）**：
   - 使用纯 Rust 多线程 AST 展开引擎原生支持高频 **Lombok** 注解（`@Getter`、`@Setter`、`@Data`、`@Value`、`@Builder`、`@Slf4j`/`@Log4j2`、`@NoArgsConstructor`/`@AllArgsConstructor`/`@RequiredArgsConstructor`、`@ToString`、`@EqualsAndHashCode`），同时支持**编译期内存透明展开（不修改源码）**与 **`rust-javac expand <src-dir> -o <out-dir>` 一键目录展开 CLI**（适配迁移与 AI Coding 场景）。
   - 复用 `rust-javac` 自身 `ClassCatalog` 类型表支持 **MapStruct** 常用子集（`@Mapper` / `@Mapping`）生成，并提供通用 APT 插件的两段式构建（`javac -proc:only` + `rust-javac`）接入指南。
2. **编译器预热与索引缓存**：已加入[实验性常驻进程](benchmarks/worker/README.md)，按完整内容校验复用归档索引和类元数据。增量编译和持久化磁盘索引仍属后续工作，实际收益以完整项目构建耗时为准。
3. **Java 25 LTS（`--release 25`）**：支持 classfile major version 69 与 Java 22–25 正式语言特性（未命名变量/模式 `_`、Flexible Constructor Bodies、Module Import Declarations、Compact Source Files 等）。

---

## 构建、测试与参与贡献

```bash
export JAVA_HOME=/path/to/jdk-21
export JAVA8_HOME=/path/to/jdk-8
cargo build --release --locked
cargo test --locked --workspace
python tools/fetch_testng.py
python -m unittest discover -s tools -p "test_*.py"
```

欢迎提交 Issue 与 Pull Request！开发规范、PR 自动化测试门禁及新手任务列表请查看 **[CONTRIBUTING.md](CONTRIBUTING.md)**。

## 致谢与许可

本项目采用 **[MIT License](LICENSE)** 开源。基于 [Eatgrapes/Rusty-JavaC](https://github.com/Eatgrapes/Rusty-JavaC) 扩展（原始快照见 `reference/Rusty-JavaC`，上游来源说明见 [`crates/rusty-javac/UPSTREAM.md`](crates/rusty-javac/UPSTREAM.md)），上游 MIT 许可完整保留于 [`crates/rusty-javac/LICENSE`](crates/rusty-javac/LICENSE) 与 [`crates/rust-asm/LICENSE`](crates/rust-asm/LICENSE)。
