# OpenJDK javac 测试基线

上游为 [openjdk/jdk](https://github.com/openjdk/jdk/tree/jdk-21-ga/test/langtools/tools/javac)，固定在 `jdk-21-ga`，提交 `890adb6410dab4606a4f26a942aed02fb2f55387`。锁定信息见 [upstream.json](upstream.json)。

完整测试源码已下载至 `reference/openjdk-jdk21/test/langtools/tools/javac`：5,341 个 Java 文件、6,809 个文件。源码保持原样，保留上游根目录 LICENSE 和各文件的版权头；这些测试遵循其各自的上游许可证，不改为本项目的 MIT 许可。`reference/` 不纳入本仓库提交，其他机器通过固定版本重新获取。

```powershell
python tools/fetch_openjdk_tests.py
```

本项目的适配器读取 Java 注释内的 jtreg 指令。当前识别 3,733 个测试条目，其中 2,117 个是已支持指令候选，1,616 个需要更多指令、库、编译选项或 javac Java API 支持。此前新增 121 项指令适配后，本轮将三个实际需要模块编译的条目明确归为未支持，并修正同一注释重复 `@test` 多拆出的一项；这些变化不是测试通过数量。它**不是完整 jtreg**；指令支持不保证测试所需的模块设置和运行资源已经复现，参考 javac 未通过时会单独记录。

支持 `@compile` 及 `@run compile` 的同一编译动作，包含 `/fail`、`/ref=` 和正整数 `/timeout=`；未知选项仍会拒绝。支持 `@clean` 与 `@run clean`，按动作顺序清理两边各自的隔离输出：精确类名只删除该 `.class`，不会自动删除其内部类；`pkg.*` 只清理该包目录中的文件，不递归清理子包；`*` 对应默认包。这与 [jtreg CleanAction](https://github.com/openjdk/jtreg/blob/master/src/share/classes/com/sun/javatest/regtest/exec/CleanAction.java) 的处理方式一致，测试源码不参与清理。

`@run main` 支持有限的断言、验证、堆／栈大小和 `-D` JVM 选项；未知选项、测试路径属性覆盖及 `${...}` 展开仍未支持。每次运行保留 `-Xverify:all`，`/timeout=` 还受命令行 `--timeout` 上限约束。`main/fail` 需两边均抛出同类型的未捕获主线程异常、标准输出一致，并继续完成类验证；完整异常诊断尚未核对，因此结果仍为 `outcome_only`。启动器失败、不同异常、验证失败或超时不会被当成预期测试失败而通过。

隐式源码依赖采用标准 javac 源码路径按需解析：参考编译通过一个 `JavaCompiler`／`TaskListener` 辅助程序记录真正触发 `PARSE` 的文件，保留原显式输入清单，再将这些源码原样复制为 Rust 的显式输入。不会把整个测试目录的 Java 文件一律编译；Rust 的 classpath 仍只使用自身的类输出，不能使用参考字节码。每一步都重新选择依赖，因此先前编译和 `clean` 动作仍会影响下一步选择。报告记录每个输入的来源、SHA-256 和显式／隐式角色，同时记录辅助程序源码哈希。辅助程序只负责参考编译及输入选择，所有 Rust 语义、字节码、运行结果和类清单仍由 Rust 实际产物独立检验。

源码路径中的上游文件只读，处理器以 `-proc:none` 禁用，所有类文件写入隔离输出。主类名与测试文件名不同时，会优先选择对应主类的源文件。模块描述符以及依赖 javac／处理器 API 的隐式源仍明确不支持；不会通过忽略模块或替换测试源码来使参考编译通过。

对于只确认包存在、却不加载包内类型的通配导入，辅助程序另记录标准文件管理器在 `SOURCE_PATH` 中实际列出的 Java 源包，通过 `--source-packages-file` 将点分包名传给 Rust 驱动。该接口只登记包，不登记未读取的类型，也不生成额外 class。空目录、仅有子包或资源文件的目录不会登记为可导入包。第 2 版输入选择记录会在每个编译阶段保留 `source_packages`，未使用的邻近坏源码仍不参与编译。

运行标准输出默认在路径规范化后逐字比较。[输出策略](runtime-output-policies.json) 为六个已审阅的测试记录固定源码哈希与规则：只给默认对象哈希和隐藏 Lambda 地址做一致重命名，保留对象重复关系；只对指定的连续反射方法日志块按完整签名排序，保留数量、重复条目和块边界。源码哈希不匹配时不启用规则。原始 stdout、规范化 stdout、启用的规则及策略文件哈希均保留在报告中；JVM 执行、退出码、内部断言、字节码验证及类清单检查照常执行。未增加通用排序或忽略输出的开关。

负例的 `-XDrawDiagnostics` 核对读取 Rust 自行产生的结构化报告，并逐字比较其实际标准错误、固定 `.out` 和参考 javac 输出，只规范化 CRLF 换行。只有编译器声明诊断完整且三方一致的动作才能完整通过；当前逐步支持整数溢出及非法进制字面量。未知语法、其他错误和未能证明完整的报告仍为 `outcome_only`，错误位置、参数、空格、末尾换行或额外标准输出不一致都不会通过。

```powershell
# 只盘点，不执行
python tools/run_openjdk_tests.py --inventory-only

# 固定首批 100 项，方便跟踪修复前后的差异
python tools/run_openjdk_tests.py --jdk C:\path\to\jdk21 --case-list fixtures/openjdk/baseline-100.txt --max-tests 0 --jobs 4

# 运行全部基础指令候选
python tools/run_openjdk_tests.py --jdk C:\path\to\jdk21 --max-tests 0 --jobs 4 --timeout 10

# 聚焦一个目录或测试；匹配的是含 #序号 的测试 ID
python tools/run_openjdk_tests.py --jdk C:\path\to\jdk21 --include '4917091/*' --max-tests 0

# 日常修复只重跑上次失败项，可再按目录筛选；保留上次报告用于追踪，不混算全量通过率
python tools/run_openjdk_tests.py --jdk C:\path\to\jdk21 --failed-from target/openjdk-tests/<上次运行>/report.json --max-tests 0 --jobs 4
python tools/run_openjdk_tests.py --jdk C:\path\to\jdk21 --failed-from target/openjdk-tests/<上次运行>/report.json --include 'lambda/*' --max-tests 0 --jobs 4

# 重跑当前跨轮追踪清单中的剩余项
python tools/run_openjdk_tests.py --jdk C:\path\to\jdk21 --case-list results/openjdk-remaining.txt --max-tests 0 --jobs 3
```

完成复测后，使用原始报告更新追踪清单；各轮保留自己的编译器哈希，不合并成当前版本全量通过率：

```powershell
python tools/update_openjdk_history.py target/openjdk-tests/<时间>/report.json
```

每次运行复制固定的编译器 EXE、记录编译器及适配器源码 SHA-256 和 JDK 版本，给每项测试建立隔离工作目录。执行测试时不修改上游源码；两边使用对应的独立类目录和运行资源副本。每次正向编译后立即对照类清单，避免差异被后续清理隐藏；整组正向编译还会通过 JVM `-Xverify:all`。简单 main 测试对照退出结果和标准输出（仅规范化隔离目录的路径差异）。

结果状态：

- `passed`：该测试的已支持动作及附加验证均通过。
- `outcome_only`：负向编译测试的拒绝结果匹配、预期 main 异常类型及输出匹配，或有尚未核对的 golden 诊断；**不是完整测试通过**。
- `failed`：编译结果、运行结果、字节码验证或类清单不一致。需要根据日志区分语言缺口与允许的实现差异。
- `crashed` / `timeout`：编译器崩溃或超时，不作为预期拒绝。
- `unsupported`：需要未支持的库、指令或编译器 API；不计为通过。
- `reference_incompatible` / `reference_timeout`：当前适配条件下 javac 参考未按预期完成，不计为 Rust 通过或失败。
- `adapter_error`：适配器自身错误，需先修复工具。
- `not_run`：尚未运行。

日志和可续查的 JSON 位于 `target/openjdk-tests/<时间>/`。生成可搜索报告：

```powershell
python tools/render_openjdk_report.py target/openjdk-tests/<时间>/report.json --output results/openjdk-current.html
```

适配器单元测试与 Class Compare 工具测试：

```powershell
$env:JAVA_HOME = 'C:\path\to\jdk21'
python -m unittest discover -s tools -p 'test_*.py' -v
```

测试指令的含义参考 [OpenJDK jtreg FAQ](https://github.com/openjdk/jtreg/blob/master/src/share/doc/javatest/regtest/faq.md)。测试描述按独立注释分隔；同一注释中重复 `@test` 不创建额外用例，对照实现为 [RegressionTestFinder.scanFile](https://github.com/openjdk/jtreg/blob/master/src/share/classes/com/sun/javatest/regtest/config/RegressionTestFinder.java)。修正后当前清单共 3,733 项，旧报告的 3,734 项包括一项虚假描述；历史原始报告保留。

`@clean` 始终从各自输出目录删除文件。为完成额外的 JVM 反射验证，仅将被删的 class 原样归档到各编译器独立目录，最终验证的 classpath 先放当前产物，再放自有归档；报告记录归档 class 的 SHA256。归档不参与后续编译、测试运行或输出清单，不借用参考编译器产物。这样可验证故意移除依赖的编译测试，同时保留其真实编译条件。后续验收以语言和可观察行为正确为目标，结合若依等真实项目，不要求与 javac 的所有辅助成员和指令完全同构。

Diagnostic golden files use jtreg 7.2+1 `CompileAction.compareGoldenFile` line comparison. CR, LF and CRLF end lines, and the final line ending is optional. Extra blank lines and all characters within lines remain significant. Rust stderr must separately match its complete diagnostic certificate, with only CRLF normalization. The pinned jtreg revision and source hash are recorded in [diagnostic-output-policy.json](diagnostic-output-policy.json); reports retain its SHA-256 alongside the frozen adapter hash. Runtime stdout comparison is unchanged.
