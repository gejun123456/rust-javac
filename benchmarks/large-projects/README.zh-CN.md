# 大项目实测：Spring Framework 与 Lucene（2026-12-12）

Spring Framework 六个模块的 Gradle 干净构建中，常驻 Rust 将中位数从 **11.13 秒降到 7.68 秒**，省约 **3.45 秒（31.0%）**。后续修复后，十九个 Spring 模块和 Lucene Core 也通过了[兼容性检查](compatibility-2026-12-12-windows.json)。31% 的计时结果仅适用于首轮六模块基准。

## 修复后的兼容性复测

| 工作负载 | 编译与打包 | JDK 21 运行检查 |
|---|---|---|
| Spring Framework 6.2.19 | 4,619 个主 Java 源文件和 1 个 Java 21 多版本源文件，19 个 JAR | 6,877 个类通过来源和 JVM 校验，22 项功能检查与 javac 一致 |
| Lucene Core 9.12.0 | 1,122 个源文件，2,465 个 class 文件，包含模块描述符 | 2,464 个类通过 JVM 校验，写入 3 篇文档，搜索 `alpha` 命中 2 篇 |
| Lucene Core 普通类路径 | 1,121 个源文件，2,464 个 class 文件 | 2,464 个类通过 JVM 校验，查询结果相同 |

Spring 使用下文相同的 Gradle 构建设置。逐一检查 20 个 Java 编译任务实际执行，核对了全部 6,583 个 Java class 文件与各自产出 JAR 中的字节。JAR 还包含 Kotlin 和重打包的类。另在关闭多版本覆盖时验证了基础实现。[功能检查](checks/SpringSmokes19.java)包含事务回滚、HTTP 状态码、只读请求头、上传资源清理、WebFlux 响应和 Java 21 虚拟线程等。验证时双方运行类路径均补充了 `com.sun.mail:jakarta.mail:2.0.1`，项目源码和编译类路径保持原样。

Lucene 使用 JDK 21 的 `java -Xverify:all` 校验，检查模块声明并运行[索引和搜索用例](checks/LuceneSmoke.java)。普通类路径运行时，双方都加入 Lucene 的 `core/src/resources` 以提供 `META-INF/services` 中的编解码器注册信息。两个项目的检查都没有运行上游完整单元测试。

将 Lucene Core 源码分别编译到 `javac-mod` 和 `rust-mod`，在本目录运行以下命令即可用同一份检查程序对照两套产物。普通类路径模式将模块选项替换为包含检查程序、编译产物和上述资源目录的类路径。

```text
javac --release 11 -proc:none -cp javac-mod -d checks-out checks/LuceneSmoke.java
java -Xverify:all --module-path javac-mod --add-modules org.apache.lucene.core -cp checks-out LuceneSmoke
java -Xverify:all --module-path rust-mod --add-modules org.apache.lucene.core -cp checks-out LuceneSmoke
```

Spring 的功能检查使用 JDK 21，以 `--release 17` 编译 `checks/SpringSmokes19.java` 和 [OssWorkerVerifier.java](../../tools/benchmark_workers/OssWorkerVerifier.java)。编译时引用 javac 构建的 19 个 JAR 和外部依赖。运行时使用 `java -Xverify:all`，分别在类路径中加载各自的 19 个 JAR、检查程序和相同的外部依赖，每轮对照 22 个检查的输出。

## 修复后的 Lucene Core 编译耗时

在 Windows 上用独立进程编译包含模块描述符的 1,122 个源文件，六轮中位数从 **javac 7.44 秒降到 Rust 1.86 秒**，耗时减少 **75.0%**。javac 为 Azul JDK 21.0.11，Rust 使用通过上面兼容性复测的 release 二进制。Rust 的六次结果为 1.81 至 3.50 秒，javac 为 7.07 至 7.81 秒。[原始样本](lucene-core-2026-12-12-windows.json)保留了最慢一轮。

双方各做一次准备编译，随后交替先后顺序，每次启动新进程并写入空目录。计时包括进程启动和 class 输出，不包含 Gradle、单元测试或编译后检查。每次均在计时结束后比对 2,465 个 class 文件的名称，并用 JVM 执行相同的索引和查询检查。该结果仅衡量独立编译器进程，常驻编译器需要单独测量。

在仓库根目录使用[计时脚本](measure_lucene.py)复现，替换源码目录、JDK 和可执行文件路径即可。

```text
python benchmarks/large-projects/measure_lucene.py --source <lucene-core-src-java> --jdk <jdk21> --rust <rust-javac> --output <new-results.json>
```

## 首轮 Spring 六模块 Gradle 构建

首轮数据来自 Windows 同机串行实验，见[全部样本、二进制哈希和检查结果](../large-projects-2026-12-12-windows.json)。这组数据使用修复前的二进制。

Spring Framework [v6.2.19 固定提交](https://github.com/spring-projects/spring-framework/tree/6214eae8bd02c2ed7ab382bb8d16a9cc6de49522) 的 JCL、Core、Beans、AOP、Expression、Context，共 **2,029 个主 Java 源文件**，另有 Core 的 **1 个 Java 21 多版本源文件**。Kotlin、资源、依赖重打包和 JAR 任务保留。

| 编译方式 | 5 轮中位数 | 全部样本范围 | 相对 javac 节省 |
|---|---:|---:|---:|
| javac，Gradle 常驻 daemon 中的 Compiler API | 11.13 s | 10.40–11.85 s | — |
| Rust，每次启动编译进程 | 8.74 s | 7.40–9.78 s | 2.39 s / 21.5% |
| Rust，常驻编译进程，经 CLI 转发 | 7.68 s | 7.00–8.55 s | 3.45 s / 31.0% |

常驻 Rust 相比独立 Rust 的中位数再省约 **1.06 秒（12.1%）**。收益覆盖这次六模块构建，不能外推为整个 Spring Framework 或所有 Gradle 项目的加速比例。

每种方式先做两次完整干净构建预热，再交错、轮换顺序测五轮。每次命令先清理这六个模块，再生成六个 JAR；计时包含 Gradle 启动/连接 daemon、配置、编译、资源和打包，**不含单元测试、依赖下载和计时后的验证**。所有样本保留，未删慢样本。

Gradle 8.14.3，Azul JDK 21.0.11，基础 Java 使用 `--release 17`，Core 多版本源码使用 `--release 21`。两边关闭 APT、ErrorProne、`-Werror` 和 JNI 头文件生成，保留其余 lint 参数；Rust 接受 lint 参数但尚不实现对应诊断。原始项目源码未改动。Java 版本元数据对称设为 17，避免基准 toolchain 选择意外使 Core 变为 Java 21 variant、无法供 Beans 使用。

`--offline --no-build-cache --max-workers=4`；没有其他构建或测试并行运行。依赖与 buildSrc 已预构建，其中 `spring-instrument` 的两个 Java 源文件作为依赖保持 `UP-TO-DATE`，不包含在六模块清理范围内。每个样本均确认六个 `compileJava` 和 Core 的 `compileJava21Java` 实际执行，检查 class 数与 major version；常驻进程的 CPU 增量确认只有常驻 arm 使用了该 worker。

最终两边各 **2,825 个主 Java class** 与相应 JAR 中的字节逐一一致，Core 的 Java 21 多版本条目也与本次输出一致。使用同一变体的六个 JAR 一起运行，而非用 javac 的模块替换 Rust 依赖；`-Xverify:all` 检查 **2,840 个非 package-info 类**的加载来源与反射元数据，并完成日志、工具方法、BeanWrapper、AOP 代理、SpEL 和 Spring 容器六项冒烟检查。这些检查不等同于运行整个上游测试套件。

## 双方常驻的编译阶段

每个模块独立启动双方 server，均先做 **40 次预热、21 次计时**。每个请求重新编译全部列出的模块源码，并修改一个独立探针常量，输出目录提前清空。计时包含相同 Rust CLI 客户端与 RPC；校验和清理在计时外。javac 每次创建新任务并复用文件管理器，JVM 参数为 `-Xms256m -Xmx2048m`。

各模块依赖已预构建并冻结，模块清单与整个 Gradle 构建分开记录。不能将各模块中位数之和称为一次完整项目构建耗时。结果见上述公开 JSON 的 `resident_compiler_by_module`。

| 模块 | 主 Java 源文件 | 常驻 javac 中位数 | 常驻 Rust 中位数 | javac / Rust |
|---|---:|---:|---:|---:|
| JCL | 8 | 77.76 ms | 62.41 ms | 1.25× |
| Core | 728 | 1,713.58 ms | 728.09 ms | 2.35× |
| Beans | 333 | 869.07 ms | 465.28 ms | 1.87× |
| AOP | 226 | 578.17 ms | 213.48 ms | 2.71× |
| Expression | 122 | 369.88 ms | 179.31 ms | 2.06× |
| Context | 612 | 1,535.52 ms | 690.63 ms | 2.22× |

共完成 **732 次编译请求**（包括预热），全部成功；双方各模块均通过输出清单、类来源、JVM 校验和功能冒烟检查。每次还编译一个独立探针，不计入表中的项目源码数。这是基础 Java 源集的编译，不包含 Core 的多版本源码或 Kotlin 编译。

编译阶段使用 [`tools/benchmark_oss_workers.py`](../../tools/benchmark_oss_workers.py)。init 脚本的 `:模块:benchmarkExportClasspath` 任务导出实际源码、classpath 和 release；按工具说明生成带源码 SHA-256 的 inventory，并将项目内部依赖冻结到独立目录，避免后续 Gradle `clean` 改动输入。工具记录依赖归档与源码摘要，结束时再次核对编译器、工具及输入未变。

## 首轮基准遇到的兼容性问题

| 工作负载 | Java 源文件数 | javac | Rust |
|---|---:|---|---|
| Spring Framework 十九个 Java 模块 | 4,619，另有多版本源码 | 构建成功 | 事务/消息模块失败 |
| Lucene 9.12.0 Core，包含模块描述符 | 1,122 | 编译成功，2,465 class | 拒绝模块声明 |
| Lucene Core，双方均排除模块描述符 | 1,121 | 编译成功，2,464 class | 仍有语法、泛型和代码生成错误 |

十九模块范围为 JCL、Core、Beans、AOP、Expression、Context、Context Support、TX、JDBC、Messaging、Web、WebMVC、WebFlux、WebSocket、ORM、OXM、JMS、R2DBC、Instrument；不包括 AspectJ、测试代码和所有其他 source set，不能称为整个仓库的所有构建任务。

Lucene 来自 [9.12.0 固定提交](https://github.com/apache/lucene/tree/e913796758de3d9b9440669384b29bec07e6a5cd)，使用 `--release 11 -proc:none -implicit:none -encoding UTF-8 -g:source,lines`，Core 无需外部依赖。排除 `module-info.java` 后仍遇到 `List<float[]>` / `KnnFieldVectorsWriter<byte[]>` 数组泛型强转、`for` 初始化/更新表达式列表、泛型方法推断和匿名类成员查找问题；`StandardTokenizerImpl` 还报告缺失字节码指令。Spring 的失败包含递归类型约束、diamond 构造器推断和 Reactor 链式泛型推断。

首轮基准的原始结果保留在公开 JSON 中。后续用同一批源码和依赖复查了 [12 月 10 日基准使用的编译器](../build-tools-2026-12-10-windows.json)、从 Git 提交 `a986e35` 单独构建的编译器和首轮基准二进制。三个版本均复现了 Lucene 排除描述符后的 14 条诊断，以及 Spring 事务和消息模块的 5 条诊断。这个对照说明这些问题在近期性能优化前就存在，不能据此确定最早引入问题的提交。

修复后的自动回归包含 [Lucene 最小用例](../../fixtures/regressions/lucene-9.12-compat/README.md)和 [Spring 递归类型约束](../../fixtures/regressions/spring-6.2-generic-inference/README.md)。运行检查还覆盖了两种旧版能生成 class、但 JVM 校验失败的情形。第一种是异常处理路径复用 `long` 占用的第二个局部变量槽，第二种是根据 lambda 参数的字段选择匿名类父构造器。两种最小例在 12 月 10 日的编译器和 `a986e35` 上都能复现。

## 复测与后续优化

使用本目录的[版本限定 Gradle init 脚本](spring.init.gradle)。准备两个相同源码副本；`bench.compiler=javac` 使用 JDK21，`bench.compiler=rust` 的 `bench.rustHome` 指向专用 JDK21 副本，其 `bin/javac.exe` 为被测 Rust 编译器。系统 JDK 保持原状。先联网完成依赖准备，再计时：

```text
gradlew --offline --console=plain --no-scan --no-build-cache --max-workers=4 -I spring.init.gradle -Dbench.compiler=javac :spring-jcl:clean :spring-core:clean :spring-beans:clean :spring-aop:clean :spring-expression:clean :spring-context:clean :spring-jcl:jar :spring-core:jar :spring-beans:jar :spring-aop:jar :spring-expression:jar :spring-context:jar
```

Rust arm 添加 `-Dbench.rustHome=<private-jdk>` 并切换 `bench.compiler=rust`；常驻 arm 另设 worker 打印的 `RUST_JAVAC_WORKER`。两边的 `JAVA_HOME` 指向同一原始 JDK21。脚本中的多版本 toolchain 接入使用 Gradle 8.14.3 内部 API，是此版本项目的基准配置，不是通用 Gradle 插件。`-Dbench.metrics=<file>` 可记录每个 JavaCompile 任务的执行状态、源码数和耗时。

[三个优化候选](OPTIMIZATION_REVIEW.zh-CN.md)的收益仍需实际测量。十九模块的验证范围为编译、打包和运行检查。
