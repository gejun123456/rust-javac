# 完整开源模块的双方常驻编译对比

本轮使用当前 Rust 编译器重新编译真实项目的完整 Java 源码集合。对照组是常驻 JVM 中的 javac API，两边均完成预热。这与单文件延迟、冷 CLI 和 Maven/Gradle 完整构建是不同的测量。

环境为 Windows 11、Intel i5-13600K（20 个逻辑处理器）、约 24 GiB 内存、Azul JDK 21.0.11。Rust 使用默认 Cargo release 配置；被测二进制 SHA-256 为 `53e8f07e1652295f97609756a1f84904ece2373a723885cdb703b9d97d710a17`。每个目标版本均使用同一 JDK 21 的 `--release` 平台定义，运行检查也统一在 JDK 21 下执行。桌面后台应用未关闭，正式样本中的波动全部保留。

## 结果

17 组项目/目标版本组合全部通过编译、类清单和运行检查；Rust 在 16 组中更快，领先幅度为 1.52–2.60 倍。Commons CSV 的 Rust 耗时反而增加约 20.4%。以下均为 21 轮中位数，倍率为 javac 耗时除以 Rust 耗时，大于 1 表示 Rust 更快。

| 模块 | release / 原源码数 | Rust 常驻（ms） | javac 常驻（ms） | 倍率 |     |
| --- | ---: | ---: | ---: | ---: | --- |
| Spring Boot Core | 17 / 819 | 1190.5 | 2653.5 | 2.23x |     |
| Spring Core | 17 / 728 | 1016.8 | 2270.2 | 2.23x |     |
| Spring Context | 17 / 612 | 837.7 | 1978.1 | 2.36x |     |
| Spring Beans | 17 / 333 | 631.3 | 1097.2 | 1.74x |     |
| AssertJ Core | 8 / 792 | 1615.4 | 4195.6 | 2.60x |     |
| Guava | 21 / 610 | 2562.4 | 3898.8 | 1.52x |     |
| Jackson Databind | 8 / 481 | 1163.3 | 2286.2 | 1.97x |     |
| MyBatis 3 | 11 / 393 | 404.8 | 902.3 | 2.23x |     |
| Netty Common | 8 / 223 | 498.7 | 904.5 | 1.81x |     |
| Commons Lang | 8 / 267 | 700.8 | 1226.6 | 1.75x |     |
| Commons Text | 8 / 113 | 217.6 | 516.8 | 2.38x |     |
| Commons CSV | 8 / 13 | 142.5 | 118.4 | 0.83x |     |
| Commons IO | 8 / 278 | 443.8 | 774.5 | 1.75x |     |
| Gson | 8 / 84 | 212.1 | 344.0 | 1.62x |     |
| PetClinic | 17 / 30 | 96.1 | 149.9 | 1.56x |     |
| RuoYi | 8 / 271 | 326.8 | 746.5 | 2.28x |     |
| RuoYi | 21 / 271 | 353.0 | 806.5 | 2.28x |     |

[公开报告](../oss-workers-2026-12-10-windows.json)保留全部 714 次正式测量、1,360 次预热请求、源码快照、二进制/工具哈希、目标版本、类清单差异和验证结果。共 2,074 次编译全部成功；每组每个编译器的输出类数量逐轮稳定，依赖路径与本模块输出类零重叠，结束后重新核对全部 8,620 个固定输入。34 次 JVM 检查合计验证 19,448 个普通类的加载与来源；两边的 Spring Boot 容器检查也通过。

运行验证最初在 PetClinic 和两组 RuoYi 上失败，原因是 Windows Java 启动器读取 UTF-8 参数文件时错误处理中文依赖路径；javac 的产物能复现相同失败。验证工具改为使用含百分号编码绝对文件 URL 的 Class-Path 清单 JAR，通过简短 Unicode 命令行启动 JVM。随后对全部 17 组双方产物重新验证，均通过。原始失败日志保留在本地，公开报告记录这次跟进；全部原始编译样本照常保留，计时代码和编译器均未修改。[回归测试](../../tools/test_benchmark_oss_workers.py)实际加载中文目录中的 class，并覆盖超过 Windows 命令行上限的类路径；修复后的完整工具也通过 PetClinic 试跑，该试跑不混入主表。

这些结果支持完整模块编译存在收益；单文件延迟和 Maven/Gradle 的整体耗时仍需分别评估。此前单文件中 RuoYi Controller 的 Rust 常驻模式略慢，不能用这里的批量倍数替代它。

## Commons CSV 为什么较慢

补做了 Rust 侧分阶段诊断：每个场景预热 40 次，再测量 7 次，原始源码、目标版本、编译参数及二进制与主表相同，仍增加独立变更探针并清空输出。启用了 `RUSTY_JAVAC_PROFILE`，该独立诊断的耗时不与主表的无插桩对比混用。[诊断样本与阶段数据](../oss-csv-profile-2026-12-10-windows.json)保留全部 14 个正式样本。

CSV 有 13 个原始文件，合计约 275 KiB、7,292 行（包括注释）；其中 `CSVFormat.java` 单文件为 3,859 行。Rust 内部阶段的中位数为：目录准备与解析约 23 ms，HIR lowering 约 44 ms，声明/常量收尾约 3 ms，校验、字节码生成与写出约 56 ms。lowering 与代码生成的 7 个样本中，`CSVFormat.java` 每次都是最慢文件，两个阶段的结束时间基本由它决定。

当前这两个阶段按文件分配并行任务，集中在一个大文件里的工作无法进一步分给多个线程。这表明 CSV 的 Rust 侧瓶颈主要落在少数文件的处理热路径，小文件数量限制了文件级并行的收益；不能仅归因于客户端启动或项目文件数。作为对照，PetClinic 的 30 个源码文件总量仅约 60 KiB、1,921 行，同轮无插桩对比中 Rust 仍快 1.56 倍。

这里尚未定位到具体解析/校验函数，也未对 javac 做相同阶段的插桩，因此不把它当作双方约 24 ms 差距的完整函数级解释。`cpu_sum` 是各文件耗时之和，并非实际 CPU 时间；诊断主要用于确定接下来应分析 `CSVFormat.java` 的 lowering 和代码生成路径。

## 测量方法

- 每个项目分别启动新的 Rust worker 和 javac worker，各预热 40 次，再各测量 21 次；相邻轮次交换执行顺序，保留所有正式样本。
- 双方使用同一个 Rust CLI 客户端、参数文件和本地协议。计时从客户端启动至退出，包含参数解析、通讯、编译和写出 class；不含服务器启动、清空输出、产物检查、构建工具、依赖下载和单元测试。
- javac 使用 JDK 21 的公共 `JavaCompiler` API，每次创建新任务及编译上下文，复用 `StandardJavaFileManager`。JVM 参数为 `-Xms256m -Xmx2048m`。
- 双方统一使用 `--release`、`-proc:none -implicit:none -sourcepath "" -encoding UTF-8 -g:source,lines`；需要时启用 `-parameters`。所有目标源码显式列出，依赖为固定的已编译产物。
- 每次编译前清空各自的输出目录，每轮在完整原始源码集合之外增加一个修改常量的独立探针文件。因此实际输入数为表中源码数加一；探针用于检查本轮产物，原项目文件不修改。
- 每次请求后检查探针的 `ConstantValue` 和所有 class 的目标版本；用 javac 的首轮实际输出清单检查依赖路径是否混入本模块旧 class。
- 最后比较两边的类清单：允许未被 Rust 引用的空 synthetic 访问标记、synthetic 枚举 switch 辅助类存在布局差异；其他缺失视为失败。额外 Rust 类单独列出。
- 计时外分别用 `java -Xverify:all` 加载每个普通 class，访问字段、方法和构造器，并核对每个类的 `CodeSource` 必须是本轮输出目录；另运行项目的基本功能检查。
- Spring Boot Core 额外检查启动参数、数据大小转换、配置绑定和非 Web Spring 容器的启动/关闭。PetClinic 只做类加载与模型操作，本轮不宣称完整 Web 应用启动。
- 编译器、工具、源码和依赖做哈希固定及结束后复核。每轮只保留最新输出，避免大量重复构建产物占用磁盘。

这里的“完整模块”指显式清单中的 Java 主源码集合，依赖已预构建，不包含仓库其他模块、测试源码、Kotlin/Groovy、注解处理、下载及打包。RuoYi 将六个模块的 271 个源码作为一个编译请求。官方测试的历史结果仍单独记录；本轮运行检查不能替代全部官方测试。

## 复现工具

使用 [benchmark_oss_workers.py](../../tools/benchmark_oss_workers.py)，准备一个本机路径的 JSON 清单：

```json
{
  "projects": [{
    "name": "commons-csv",
    "sources": ["/projects/commons-csv/src/main/java/example/Example.java"],
    "classpath": ["/dependencies/example.jar"],
    "release": 8,
    "parameters": false,
    "source_sha256": {"/projects/commons-csv/src/main/java/example/Example.java": "actual-sha256"},
    "resource_roots": ["/projects/commons-csv/src/main/resources"],
    "revision": {"commit": "exact-project-commit"}
  }]
}
```

`sources` 必须列出该模块全部待编译的 Java 文件，`source_sha256` 为对应源文件的 SHA-256；清单中的依赖与资源目录必须存在。`name` 对应验证器支持的项目名，不能把示例路径当作真实测试输入。Spring Boot 项增加 `smoke_java`，指向 [OssBootSmoke.java](../../tools/benchmark_workers/OssBootSmoke.java)；该探针固定检查版本 3.5.8，与本轮源码快照一致。

```powershell
python tools/benchmark_oss_workers.py --inventory inputs.json `
  --rust target/release/rust-javac.exe --jdk /path/to/jdk21 `
  --output /path/to/new-result-directory --warmups 40 --rounds 21
```

输出目录必须不存在。可用重复的 `--include` 选择项目；失败会保留诊断并继续检查其他项目，最终退出码为非零。原始本机路径清单、参数文件、完整 class 哈希和日志保留在本地，公开报告去除本机路径与连接令牌。

比较 Rust 优化前后时可增加 `--baseline-rust /path/to/earlier-rust-javac`：三个后端共用当前 CLI 客户端、相同输入及轮换顺序。报告分别记录 class 字节是否完全一致，以及规范化后的代码是否一致。旧编译器的部分合成桥接方法存在输出顺序变化，因此字节不同时会进一步比较完整常量池内容（包括未使用的类引用）、声明元数据、指令、分支/异常处理、bootstrap 和调试信息。常量池编号、方法顺序及相应指令位置会规范化；StackMapTable 由此前对双方全部类的 JVM 校验单独检查。修改后的返回值、指令或常量池内容不能仅凭元数据相同而通过；对应工具回归见 [test_classfile_code_compare.py](../../tools/test_classfile_code_compare.py)。
