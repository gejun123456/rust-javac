# Spring Boot 零源码迁移评测

本目录使用官方 [Spring PetClinic](https://github.com/spring-projects/spring-petclinic) 的固定原始提交做对照。Java 源码、测试、资源和 POM 完全一致，只通过命令参数切换编译器。测量脚本在独立目录创建三个 checkout，不修改原始项目。

## 最快试用：不改 POM

先构建 `rust-javac` 的 release 版本，并设置 `JAVA_HOME` 指向 JDK 21。在不依赖注解处理器的 Maven 项目中运行：

```powershell
./mvnw.cmd clean package -DskipTests `
  '-Dmaven.compiler.fork=true' `
  '-Dmaven.compiler.executable=C:/tools/rust-javac.exe' `
  '-Dmaven.compiler.proc=none'
```

Linux/macOS 使用 `./mvnw`，将换行反引号改为反斜杠，替换实际编译器路径即可。去掉这三个编译器参数就回到默认 javac。`-DskipTests` 只用于将编译/打包测速与测试执行分开；业务使用可去掉它。

想保留配置时，将 [profile 片段](rust-javac-profile.xml) 加到项目的 `<profiles>` 中，之后只需一个开关：

```powershell
./mvnw.cmd '-Drust.javac=C:/tools/rust-javac.exe' clean package
```

不指定 `rust.javac` 时 profile 不激活。此方式不覆盖项目原有的 Java release、依赖版本或其他构建插件。

**适用边界：** 当前编译器支持 Java 8/11/17/21 LTS，尚不支持 Lombok、MapStruct、Dagger 等注解处理器。`proc=none` 只能用于确认不需要它们的项目。本次 PetClinic 不需要这些处理器，不能据此声称所有 Spring Boot 项目都能直接迁移。

## IntelliJ 的使用方式

先通过命令行验证，再导入相同的 Maven 项目。使用 profile 方案，并在 Maven Runner 中设置 `rust.javac` 属性，然后启用 `Settings → Build, Execution, Deployment → Build Tools → Maven → Runner → Delegate IDE build/run actions to Maven`。也可以在 Maven 工具窗口运行带属性的构建命令。

JetBrains 的[官方说明](https://www.jetbrains.com/help/idea/maven-runner.html)支持将构建/运行委托给 Maven。该方式无需开发 IntelliJ 插件；未委托的 IDE 内置构建不保证使用 Rust 编译器。本次验证的是命令行构建，未实测 IDE 调试/热替换。

## 复现实测

工具要求：Python 3.10+、Git、JDK 21、Maven 3.9.x、构建完成的 release `rust-javac`。先 clone 官方源码并 checkout 报告中的固定提交，再用原始 Maven 配置完成一次联网构建，准备依赖。正式评测全部离线。

```powershell
python tools/benchmark_spring_boot_maven.py `
  --source C:/bench/petclinic-upstream `
  --work-dir C:/bench/petclinic-comparison-new `
  --jdk C:/tools/jdk-21 `
  --maven C:/tools/apache-maven/bin/mvn.cmd `
  --rust target/release/rust-javac.exe `
  --settings C:/bench/settings.xml
```

`--settings` 可省略；若提供，必须指向预热过依赖的同一 Maven 仓库。`--work-dir` 必须是尚不存在的新目录。源项目有已跟踪修改时脚本会拒绝运行。Linux/macOS 换成对应的 Maven 可执行脚本。正式结果留在工作目录的 `report.json`，每次构建的完整日志在 `logs/`，输入哈希清单在 `input-manifest.json`。

脚本比较默认 javac、Rust 独立进程、Rust 常驻进程。每组先执行两次干净打包预热，再轮换顺序分别测五次干净编译、五次干净打包、五次修改单文件后打包，以及三次无修改打包。所有样本和异常慢样本都保留。常驻进程启动在计时外，额外启动成本不能视为免费；独立进程列才是只加三个参数的体验。

计时覆盖 Maven 启动、原始格式/校验插件、资源处理、Java 编译、测试源码编译、JAR 和 Boot 重打包；不包含依赖下载、测试执行、应用启动。原项目 SBOM 插件会在离线模式下自行跳过，双方一致。`clean compile` 也包含 Maven 与前置插件耗时，不是编译器函数的纯耗时。

每次单文件修改对双方使用相同的私有整数常量，并检查生成 class 的 ConstantValue，排除旧产物；所有打包检查 Boot JAR 内业务 class 与当次输出逐字节一致，并检查 class major 61。最后恢复全部已跟踪文件，再分别运行官方测试和 `java -Xverify:all -jar` 的 HTTP 验证；MySQL/Postgres Docker 用例的原始跳过/中止状态单列，不作为成功测试计数。

## 演示材料

生成视频使用 [render_spring_boot_demo.py](../../tools/render_spring_boot_demo.py)，读取实际 `report.json`，需要 Pillow 和 FFmpeg。视频明确标注为“中位数耗时动画”，不是同时并行运行的录屏。只有完成状态的实测报告可以生成视频。

```powershell
python tools/render_spring_boot_demo.py --report C:/bench/petclinic-comparison-new/report.json --output C:/bench/spring-boot-demo.mp4 --ffmpeg C:/tools/ffmpeg.exe
```

宣传建议同时展示完整构建节省的秒数和比例，附上机器、项目提交、命令和样本。若后续录真实终端，应顺序执行两种构建，原速保留完整命令与成功输出；不要让两个编译器同时争抢 CPU，也不要把编译阶段倍数当成整个项目的构建倍数。

## 降低迁移成本的下一步

建议先完善 Maven/Gradle 构建工具接入，再做 IntelliJ 入口：

1. **当前可用：** 下载原生编译器，通过 Maven 三个参数试跑；确认后使用本目录的 opt-in profile。CLI 的 `-version` 已修复为构建工具可识别的兼容级别前缀，并保留 Rust 实现身份；`--version` 继续显示软件版本。
2. **下一阶段：** 提供标准 Maven/Gradle 插件，自动选择平台二进制、校验下载、管理 worker、检测注解处理器，并给出清楚的兼容性报错。目标是用户只加一个插件和一个开关；这些自动能力尚未实现，不应宣传为已经可用。
3. **随后：** IntelliJ 插件提供安装、切换、兼容性诊断和耗时展示，复用上述构建链。先保证终端、CI、IDE 三处用相同配置得到相同产物，避免维护多条编译路径。

注解处理器兼容与 Gradle 增量编译行为都影响实际迁移率，需要独立验证。本目录的速度结果属于 Maven，不能推导为 Gradle 或 IDE 内置增量构建的速度提升。

本次结果见 [官方 Spring PetClinic 实测报告](RESULTS.zh-CN.md)，附两段可播放的演示视频和全部正式样本。视频为日志回放/数据动画，均有明确标注。

如果离线验证缺少测试运行器，在另一目录用相同原始项目先联网执行一次 `mvn test`，补齐测试依赖后，给同一评测命令加 `--validate-existing` 可只重跑产物/测试/HTTP 验证，保留已有正式性能样本；不要重新挑选更快的样本替换。
