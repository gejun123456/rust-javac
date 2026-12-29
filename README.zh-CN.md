# rust-javac

[English](README.md) | 简体中文

用 Rust 编写的实验性 Java 编译器。提供兼容常用 `javac` 参数的命令行接口，直接读取 JDK 平台元数据，生成 **Java 8、11、17、21** 的 JVM 字节码，编译过程无需启动 `javac`。

已与 `javac` 在 **14 个真实开源仓库（17 组目标配置）**上完成编译和对照测试，涵盖 **Spring Framework**（Core / Context / Beans）、**Spring Boot Core**、**Guava**、**Jackson Databind**、**Netty**、**MyBatis**、**AssertJ**、**Gson**、**Apache Commons**（Lang / IO / Text / CSV）、**RuoYi（若依）** 和 **Spring PetClinic** —— 共跑通 **366,875 项官方单测，Rust 独有失败为零**。

CI 任务、Maven 外部编译和单次命令行调用常常需要冷启动编译器。AI 编程智能体一次修改多个文件，再根据诊断修复并重试，每一轮都要付出这笔时间。在 Commons Lang 上，冷启动 Rust CLI 编译五个改动文件只需 **71.1 毫秒**。经 Maven 执行包含引入错误和修复在内的四条命令，完整一轮耗时 **7.574 秒**。

[快速开始](#快速开始) · [性能实测](#性能实测) · [验证结果](#验证结果) · [已知限制](#已知限制) · [潜在演进方向](#潜在演进方向)

## 快速开始

安装 Rust 1.88+ 和 JDK 21，设置 `JAVA_HOME`，并确认 `java -version` 显示 21。在仓库根目录运行以下命令。

```bash
cargo build --release --locked --bin rust-javac
./target/release/rust-javac --release 21 -d target/hello examples/Hello.java
java -Xverify:all -cp target/hello Hello
```

[示例](examples/Hello.java)会输出 `hello rust-javac`。Windows 下使用 `rust-javac.exe`。默认分配器 mimalloc 的构建需要 C 工具链，可给 Cargo 加上 `--no-default-features` 改用系统分配器。

请显式列出全部源文件，或使用 `@argfile`。通过 `-cp`、`--class-path` 或 `CLASSPATH` 提供已编译的依赖，当前目录不会自动加入类路径。需要通过反射读取形参名时加上 `-parameters`。若未设置 `JAVA_HOME`，CLI 会从 `PATH` 中的 `javac` 路径定位 JDK。

<details>
<summary>接入 Maven 和 Gradle</summary>

如果 Maven 模块的依赖已编译好且无需注解处理器，可按以下方式配置编译插件。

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

### Gradle 8.14.3 · Windows

普通 Java 项目可在 `build.gradle` 中使用以下 Groovy 配置。示例目标为 Java 17，适用于不需要注解处理器或 JNI 头文件的项目。省略 `-PrustJavac` 即使用默认 javac。

```groovy
tasks.withType(JavaCompile).configureEach {
    options.release.set(17)
    options.incremental = true
    options.compilerArgs.add('-proc:none')
    if (project.hasProperty('rustJavac')) {
        options.fork = true
        options.forkOptions.executable = project.property('rustJavac')
        options.headerOutputDirectory.unsetConvention()
        options.headerOutputDirectory.set((File) null)
    }
}
```

Gradle 会根据可执行文件路径查找同一 JDK 的 `bin/java.exe`。在 rust-javac 仓库根目录用 PowerShell 创建独立的 JDK 21 副本，保持原 `JAVA_HOME` 不变。

```powershell
$rustJdk = Join-Path $env:TEMP ("rust-jdk-" + [guid]::NewGuid())
Copy-Item -LiteralPath $env:JAVA_HOME -Destination $rustJdk -Recurse -ErrorAction Stop
$compiler = Join-Path $rustJdk 'bin\javac.exe'
Copy-Item -LiteralPath .\target\release\rust-javac.exe -Destination $compiler -Force -ErrorAction Stop
```

在同一终端切到 Java 项目目录，运行 `./gradlew.bat "-PrustJavac=$compiler" --info jar`。查看 `Compiling with Java command line compiler` 后面的路径。保留输出目录并修改一个方法后重跑，在日志里查找 `Incremental compilation` 或 `Full recompilation`。如需让 CLI 连接常驻进程，请先[启动常驻进程并设置 `RUST_JAVAC_WORKER`](benchmarks/worker/README.md)。

Gradle 负责选择要重编的文件。无修改时可跳过编译，普通方法修改可增量编译。指定外部编译器后，涉及可内联常量的修改或编译失败后重试可能触发全量编译。见 [Gradle 的限制说明](https://docs.gradle.org/current/userguide/java_plugin.html#sec:incremental_compile)及[多版本 Spring 工程复测](benchmarks/build-tools/README.md)。

</details>

## 性能实测

测试环境为 Windows 11、Intel Core i5-13600K、Zulu 21.0.11。12 月 14 日的性能数据对应[记录中的 Wave-2 二进制](benchmarks/wave2-compiler-2026-12-14-windows.json)。下方的发布前验证使用了单独构建的版本。

### AI 智能体一次修改五个文件

[五轮实验](benchmarks/agent-5file-edit-2026-12-14-windows.json)依次执行同时修改五个文件、引入错误、修复重试、无改动再构建。项目包含 267 个 Commons Lang 源文件和一个验证程序，目标为 Java 8。两种构建工具均使用 Rust 常驻进程。下表取每轮四条命令总时间的中位数，包含命令启动，排除测试、打包和模型推理。

| 四步完整周期 | javac | Rust | 加速比 |
| --- | ---: | ---: | ---: |
| Maven 3.9.12 | 16.125 s | **7.574 s** | 2.13× |
| Gradle 8.14.3，常驻守护进程 | 3.565 s | **3.281 s** | 1.09× |

实验性 [Gradle 直连常驻编译器](benchmarks/build-tools/README.md#direct-worker-results-on-windows)在**四个步骤**中耗时中位数都更低，**5/5 轮**总耗时均更短。有修改时 Gradle 传入七个源文件，无修改时传入零个。每次预期编译失败后，Rust 适配器都保留了上次成功生成的全部 431 个类文件。

使用预编译依赖，只编译五个改动文件，可单独测量编译器延迟。

| 仅编译五个文件 | javac | Rust | 加速比 |
| --- | ---: | ---: | ---: |
| 双方冷启动 CLI | 733.6 ms | **71.1 ms** | 10.32× |
| 预热的进程内 javac 与 [Rust 常驻进程](benchmarks/worker/README.md) | 123.6 ms | **61.8 ms** | 2.00× |

[五文件实验脚本](benchmarks/build-tools/measure_agent_5files.py) · [打包与其他构建实测](benchmarks/build-tools/README.md)

### Wave-2 全量编译

[Rust 耗时](benchmarks/wave2-compiler-2026-12-14-windows.json)取预热一次后六轮测量的中位数，每轮启动新进程，使用空输出目录和已预热的文件系统缓存。**6.5×–12.6×** 为跨批次估算，对照数据来自同一台机器上 [12 月 8 日的 javac 冷启动中位数](benchmarks/v0.1.0-windows-i5-13600k.json)。Boot 基线使用 JDK 17，其余使用 JDK 21。

| 模块 | 源文件 | javac 冷启动 | Wave-2 Rust 约耗时 | 加速比 |
| --- | ---: | ---: | ---: | ---: |
| Commons Lang | 267 | 3,778.9 ms | **299 ms** | 12.6× |
| Jackson Databind | 481 | 4,703.5 ms | **516 ms** | 9.1× |
| Spring Core | 728 | 6,004.1 ms | **570 ms** | 10.5× |
| Spring Boot Core | 819 | 7,941.5 ms | **700 ms** | 11.4× |
| Guava | 610 | 7,566.8 ms | **1,164 ms** | 6.5× |

[编译阶段与并行优化](benchmarks/wave2-2026-12-14-windows.md) · [此前 17 组实测](benchmarks/archive-seek-2026-12-13-windows.json) · [常驻编译器对照](benchmarks/worker/OSS_BULK.zh-CN.md)

## 验证结果

[2026 年 12 月 14 日的发布前检查](results/release-readiness.json)在 Windows 上使用 Zulu 21.0.11 和 Corretto 8u372。

| 检查项目 | 结果 |
| --- | --- |
| Rust 工作区 | **866 项通过**（864 项原生测试和 2 项文档测试），0 失败，0 忽略 |
| Python 工具 | **104 项通过**，0 失败，0 跳过 |
| OpenJDK 21 javac | **1,305 项严格通过**，897 项仅结果一致，1,531 项未适配，0 失败，0 超时，0 基线回退 |

完整回归使用调试版对照驱动程序检查 3,733 项用例。冻结的发布版驱动程序另行通过了全部 50 项必测用例。仅结果一致的用例仍未验证诊断信息等价性，`all_javac_cases_passed` 仍为 **false**。

[开源项目对照](results/oss-release-current.json)覆盖 14 个仓库、16 组模块和 17 组目标配置。双方均编译成功，全部产出类通过 `-Xverify:all` 和加载来源检查，其中九组 Java 8 目标也在 Corretto 8 上通过。javac 生成 9,826 个类文件，Rust 生成 9,844 个，类名清单差异仅涉及编译器生成的空访问标记类。

| 项目 / 模块 | 版本 | Java | 源码数 | 通过 | 共同失败 | Rust 独有失败 |
| --- | --- | :---: | ---: | ---: | ---: | ---: |
| Guava | 33.8.0-jre | 21 | 610 | 202,575 | 0 | 0 |
| Commons Lang | 3.23.0-SNAPSHOT | 8 | 267 | 113,150 | 2\* | 0 |
| AssertJ Core | 3.27.7 | 8 | 792 | 17,323 | 0 | 0 |
| Commons IO | 2.23.0-SNAPSHOT | 8 | 278 | 7,764 | 0 | 0 |
| Spring Core | 6.2.19 | 17 | 728 | 5,160 | 1\* | 0 |
| Spring Context | 6.2.19 | 17 | 612 | 3,995 | 0 | 0 |
| Spring Boot Core | 3.5.8 | 17 | 819 | 3,608 | 46\* | 0 |
| Jackson Databind | 2.19.4 | 8 | 481 | 3,603 | 0 | 0 |
| Spring Beans | 6.2.19 | 17 | 333 | 2,169 | 0 | 0 |
| Commons Text | 1.15.1-SNAPSHOT | 8 | 113 | 2,039 | 0 | 0 |
| MyBatis 3 | 3.6.1-SNAPSHOT | 11 | 393 | 2,024 | 0 | 0 |
| Netty Common | 4.2.22.Final-SNAPSHOT | 8 | 223 | 1,778 | 0 | 0 |
| Commons CSV | 1.15.0-SNAPSHOT | 8 | 13 | 1,608 | 0 | 0 |
| Spring PetClinic | 4.0.0-SNAPSHOT | 17 | 30 | 79 | 0 | 0 |
| Gson（JDK 21 / JDK 8 子集） | 2.13.2 | 8 | 84 | 4,539 / 371 | 0 | 0 |
| RuoYi（6 模块，Java 8 与 21） | 4.7.7 | 8 & 21 | 271 × 2 | 203 行输出一致 | 0 | 0 |

- **14 套测试汇总（前 14 行），每个编译器各自统计**。366,875 项通过，153 项直接跳过，586 项中止，49 项共同失败。计入整个测试容器跳过的子用例后，启动器共报告 278 项跳过。另有 3 个 Spring Beans 方法和 5 个 Netty 方法因测试类中止而没有单项结果。首轮仅 javac 出现的两项时序失败在整套重跑后消失。最终对照中 **Rust 独有失败为零**。
- **\*共同失败**。Spring Boot Core 占 46 项，Commons Lang 有两个刻意触发失败的测试，Spring Core 有一项 Windows 清单路径测试失败。另行补齐测试依赖并共享 javac 生成的 Log4j 元数据后，Boot 双方均为 **3,654 项通过，11 项直接跳过，0 失败**。
- **Gson**。JDK 21 上双方各有 4,539 项通过、18 项忽略、2 项中止、0 失败。JDK 8 兼容子集各有 371 项通过、13 项忽略、1 项中止、0 失败。
- **运行时检查**。若依在 Java 8 和 21 上分别匹配全部 203 行输出。PetClinic 双方均通过 7 项 HTTP 检查，Boot 双方都成功启动非 Web 应用。

## 已知限制

本项目未通过 JCK 认证。在评估兼容性期间，生产环境或安全敏感项目建议继续使用 `javac` 生成发布产物。

- **语言与模块**。暂不支持预览特性、Java 22–25、第三方模块路径和完整 JPMS 检查。单个源码模块可以使用 JDK 模块。
- **构建工具**。Lombok、MapStruct、Dagger 等注解处理器须单独运行。暂不支持编译器插件、`-proc:only`、`-Werror` 和引导类路径覆盖。Lint 参数不会启用检查。Maven 传入 `-s` 时需显式指定 `-proc:none`。
- **输入和调试信息**。仅支持 UTF-8。`--release` 选择历史平台 API，部分边界检查尚不完善。使用已安装 JDK 的 API 时，`-source` 和 `-target` 须同时指定且版本一致。始终生成源文件和行号信息，`-g` 额外记录局部变量，不支持 `-g:none`。
- **常量**。[多版本 JAR](fixtures/regressions/multi-release-jar/README.md) 目前使用基础版本的类，可能内联错误的值。[源码路径依赖](fixtures/regressions/sourcepath-constant/README.md)仅提供元数据。如需内联常量，请显式编译相应源码或使用已编译的依赖。仅凭时间戳跳过编译的功能已停用。

[编译器支持范围](results/compiler-comparison.json) · [OpenJDK 适配清单](results/openjdk-adaptation-triage.json) · [其他兼容性检查](results/compatibility-2026-12-13.json) · [Commons Collections 4.4](results/commons-collections-4.4.json)

## 潜在演进方向

当前为实验性的 `v0.1.0` 版本，没有承诺后续排期或路线图。是否继续投入取决于社区反馈，欢迎 fork 或提交 PR。可能的方向包括：

- **Lombok 与 MapStruct 兼容** — 通过命令行预处理或在编译阶段展开常用注解。
- **纯 Rust 轻量级增量构建工具** — 追踪受影响的文件，避免 JVM 构建工具的启动开销。
- **Java 25 LTS** — 支持 `--release 25` 以及截至 Java 25 已正式发布的语言特性。

## 测试与贡献

Windows 完整回归需要 JDK 21、JDK 8、Python 和固定版本的测试输入。设置 `JAVA_HOME` 和 `JAVA8_HOME`，将 JDK 21 放在 `PATH` 首位，首次运行前准备好缓存。

```bash
python tools/fetch_openjdk_tests.py
python tools/fetch_testng.py
python tools/fetch_asmtools.py
python tools/check_regressions.py --offline --full
cargo test --locked --offline --workspace --doc
```

开发规范和提交检查见 [CONTRIBUTING.md](CONTRIBUTING.md)。

## 致谢与许可

本项目采用 **[MIT License](LICENSE)** 开源。基于 [Eatgrapes/Rusty-JavaC](https://github.com/Eatgrapes/Rusty-JavaC) 扩展（原始快照见 `reference/Rusty-JavaC`，上游来源说明见 [`crates/rusty-javac/UPSTREAM.md`](crates/rusty-javac/UPSTREAM.md)），上游 MIT 许可完整保留于 [`crates/rusty-javac/LICENSE`](crates/rusty-javac/LICENSE) 与 [`crates/rust-asm/LICENSE`](crates/rust-asm/LICENSE)。
