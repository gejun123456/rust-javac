# rust-javac

**100% 纯 Rust 实现的高性能 Java 编译器，支持 Java 8 / 11 / 17 / 21 LTS。**

[English](README.md) | 简体中文

`rust-javac` 提供类 `javac` 开箱即用的命令行接口，前端解析、类型系统、语义校验与 JVM 字节码生成（`crates/rusty-javac` 与 `crates/rust-asm`）均为 **100% 纯 Rust 实现，编译器源码中不调用 `javac`**。项目基于 [Eatgrapes/Rusty-JavaC](https://github.com/Eatgrapes/Rusty-JavaC) 0.2.3 深度扩展而来，面向真实开源项目的兼容性与编译速度持续打磨。

- **快 3× – 7.5×**：在 14 个真实开源项目（Spring Boot、Spring Framework、Guava、AssertJ、Jackson、Netty、MyBatis、Gson、Apache Commons、若依）上，全量 CLI 编译稳定领先 `javac`。
- **连热 JVM 进程内 `javac` 也能反超 1.56× – 2.75×**：剔除全部 JVM 启动与 JIT 预热开销后，在 84–819 个源文件的中大型项目上，冷启动 `rust-javac` CLI 依然全面领先。
- **超过 37 万项官方 JUnit 测试 100% 一致**：全部编译产物通过 JVM `-Xverify:all` 严格校验，并与 `javac` 测试结果完全对齐。
- **开箱即用**：支持 `--release 8 | 11 | 17 | 21`、`@argfile`、`-parameters` 以及 Maven `maven-compiler-plugin` 直接接入。

---

## 快速开始

```bash
# 1. 构建发布版二进制（需要 Rust 2024 工具链与本地 JDK 标准库元数据）
cargo build --release --locked --bin rust-javac

# 2. 像 javac 一样直接编译
./target/release/rust-javac --release 21 -parameters -d out src/Hello.java
./target/release/rust-javac @javac.args -d out
```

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

---

## 性能与兼容性实测

以下数据全部基于发布版 `rust-javac` 二进制与 `javac` 使用**完全相同的 `@argfile` 参数**实测，采用 **1 轮 OS 缓存预热丢弃 + 5 轮交替采样中位数**。完整原始 JSON 归档于 [`benchmarks/v0.1.0-windows-i5-13600k.json`](benchmarks/v0.1.0-windows-i5-13600k.json)。

### 1. 真实开源项目全量编译速度与测试一致性

| 开源项目 | 目标 / 源码数 | `rust-javac` 冷 CLI | `javac` 冷 CLI | vs 冷 `javac` | `javac` 进程内热启动（0 JVM 启动） | vs 热 `javac` | 官方测试一致性（`-Xverify:all`） |
| --- | --- | ---: | ---: | ---: | ---: | ---: | --- |
| **Spring Boot Core** (3.5.8) | `--release 17` / 819 | **1.246 s** | 7.941 s (`17`) | **6.38×** | 3.421 s | **2.75×** | 3,668 项 JUnit 5（100% 一致） |
| **Spring Core** (6.2.19) | `--release 17` / 728 | **1.018 s** | 6.004 s (`21`) | **5.90×** | 2.300 s | **2.26×** | 5,191 项 JUnit 5（100% 一致） |
| **Spring Context** (6.2.19) | `--release 17` / 612 | **0.911 s** | 4.829 s (`21`) | **5.30×** | — | — | 4,058 项 JUnit 5（0 失败） |
| **Spring Beans** (6.2.19) | `--release 17` / 333 | **0.724 s** | 3.566 s (`21`) | **4.93×** | — | — | 2,179 项 JUnit 5（0 失败） |
| **AssertJ Core** (3.27.7) | `--release 8` / 792 | **1.552 s** | 7.382 s (`21`) | **4.76×** | 3.872 s | **2.50×** | 17,341 项 JUnit 5（0 失败） |
| **Google Guava** (33.8.0) | `--release 21` / 610 | **2.177 s** | 7.567 s (`21`) | **3.48×** | 3.526 s | **1.62×** | 203,094 项 JUnit（100% 一致） |
| **Jackson Databind** (2.19.4) | `--release 8` / 481 | **1.051 s** | 4.704 s (`21`) | **4.47×** | 1.716 s | **1.63×** | 3,603 项 JUnit 5（0 失败） |
| **MyBatis 3** (3.6.1) | `--release 11` / 393 | **0.537 s** | 3.253 s (`17`) | **6.06×** | — | — | 2,024 项 JUnit 5（0 失败） |
| **Apache Commons IO** | `--release 8` / 278 | **0.600 s** | 3.173 s (`21`) | **5.29×** | — | — | 7,826 项 JUnit 5（0 失败） |
| **Apache Commons Lang** | `--release 8` / 267 | **0.758 s** | 3.779 s (`21`) | **4.98×** | — | — | 113,173 项 JUnit 5（100% 一致） |
| **RuoYi 若依** (6 模块, Java 8) | `--release 8` / 271 | **0.546 s** | 3.793 s (`21`) | **6.94×** | — | — | 301 类真实 JDK 8 运行完全一致 |
| **RuoYi 若依** (6 模块, Java 21) | `--release 21` / 271 | **0.494 s** | 3.711 s (`21`) | **7.51×** | 1.229 s | **2.49×** | 300 类真实 JDK 21 运行完全一致 |
| **Netty Common** (4.2.22) | `--release 8` / 223 | **0.610 s** | 3.056 s (`21`) | **5.01×** | — | — | 1,802 项 JUnit 5（0 失败） |
| **Apache Commons Text** | `--release 8` / 113 | **0.388 s** | 1.691 s (`21`) | **4.36×** | — | — | 2,043 项 JUnit 5（0 失败） |
| **Google Gson** (2.13.2) | `--release 8` / 84 | **0.356 s** | 1.230 s (`8`) | **3.45×** | 0.557 s | **1.56×** | 4,541 项 JUnit（JDK 8，0 失败） |
| **Spring PetClinic** | `--release 17` / 30 | **0.281 s** | 1.321 s (`17`) | **4.69×** | — | — | 79 项 JUnit 5（0 失败） |
| **Apache Commons CSV** | `--release 8` / 13 | **0.312 s** | 0.923 s (`21`) | **2.96×** | 0.152 s | 0.49× | 1,619 项 JUnit 5（100% 一致） |
| *单模块微基准（10 文件）* | `--release 21` / 10 | **0.126 s** | 0.491 s (`21`) | **3.88×** | 0.059 s | 0.47× | 10 / 10 类 |
| *单文件微基准（1 文件）* | `--release 21` / 1 | **0.128 s** | 0.470 s (`21`) | **3.68×** | 0.041 s | 0.32× | 1 / 1 类 |

### 2. 单文件增量重编（基于已全量编译的 `classes/` + 依赖 classpath）

| 项目 / 重编单文件 | `rust-javac` 冷 CLI | `javac` 冷 CLI | vs 冷 `javac` | `javac` 进程内热启动 |
| --- | ---: | ---: | ---: | ---: |
| **Google Guava** (`ImmutableList.java`) | **319.3 ms** | 874.1 ms | **2.74×** | 197.6 ms |
| **Spring Core** (`ResolvableType.java`) | **373.3 ms** | 890.3 ms | **2.38×** | 250.0 ms |
| **Commons CSV** (`CSVFormat.java`) | **310.4 ms** | 730.0 ms | **2.35×** | 102.2 ms |
| **Jackson Databind** (`ObjectMapper.java`) | **438.7 ms** | 941.6 ms | **2.15×** | 212.7 ms |
| **AssertJ Core** (`Assertions.java`) | **534.7 ms** | 970.1 ms | **1.81×** | 218.3 ms |

> **为什么 1–13 个文件时热 JVM 更快？** 目前每次冷启动 `rust-javac` 都会重新从磁盘扫描 JDK `ct.sym` 与依赖 JAR 索引（约 120–500 ms）。下一版本引入常驻 Daemon 与磁盘索引缓存后，单文件增量目标压入 10–40 ms 区间。

### 3. 测试环境与测量口径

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

本项目仍在持续演进中，**目前还不是 100% 通过 JCK 的全面 `javac` 替代品**：

- **全量回归门禁**：**714 / 714** 项本地编译器测试（130 个测试集）和 **89 / 89** 项工具测试全通过、0 失败。
- **OpenJDK 21 `javac` 上游测试集**：**1,295** 项严格通过、**896** 项结果一致、**1,542** 项未适配、**0** 失败、**0** 超时。
- **暂未支持**：
  - 注解处理器（`-proc:only`、Lombok、MapStruct、Dagger 等）。
  - 完整 JPMS（`module-info.java`）模块隔离与部分边界 `--release` 平台 API 检查。
  - Java 22–25 新语言特性。

---

## 后续版本规划（Next Milestone）

1. **内置 Lombok 与 MapStruct 展开（编译期内存透明展开 + `rust-javac expand` CLI）**：
   - 使用纯 Rust 多线程 AST 展开引擎原生支持高频 **Lombok** 注解（`@Getter`、`@Setter`、`@Data`、`@Value`、`@Builder`、`@Slf4j`/`@Log4j2`、`@NoArgsConstructor`/`@AllArgsConstructor`/`@RequiredArgsConstructor`、`@ToString`、`@EqualsAndHashCode`），同时支持**编译期内存透明展开（不修改源码）**与 **`rust-javac expand <src-dir> -o <out-dir>` 一键目录展开 CLI**（适配迁移与 AI Coding 场景）。
   - 复用 `rust-javac` 自身 `ClassCatalog` 类型表支持 **MapStruct** 常用子集（`@Mapper` / `@Mapping`）生成，并提供通用 APT 插件的两段式构建（`javac -proc:only` + `rust-javac`）接入指南。
2. **编译器预热与极速增量模式**：新增常驻纯 Rust Daemon（按 `mtime + size` 复用 JDK `ct.sym` 与依赖 JAR 索引）以及可 `mmap` 复用的持久化磁盘索引缓存，将单文件增量压缩至 10–40 ms 级别。
3. **Java 25 LTS（`--release 25`）**：支持 classfile major version 69 与 Java 22–25 正式语言特性（未命名变量/模式 `_`、Flexible Constructor Bodies、Module Import Declarations、Compact Source Files 等）。

---

## 构建、测试与参与贡献

```bash
export JAVA_HOME=/path/to/jdk-21
cargo build --release --locked
cargo test --locked --workspace
python -m unittest discover -s tools -p "test_*.py"
```

欢迎提交 Issue 与 Pull Request！开发规范、PR 自动化测试门禁及新手任务列表请查看 **[CONTRIBUTING.md](CONTRIBUTING.md)**。

## 致谢与许可

本项目采用 **[MIT License](LICENSE)** 开源。基于 [Eatgrapes/Rusty-JavaC](https://github.com/Eatgrapes/Rusty-JavaC) 扩展（原始快照见 `reference/Rusty-JavaC`，上游来源说明见 [`crates/rusty-javac/UPSTREAM.md`](crates/rusty-javac/UPSTREAM.md)），上游 MIT 许可完整保留于 [`crates/rusty-javac/LICENSE`](crates/rusty-javac/LICENSE) 与 [`crates/rust-asm/LICENSE`](crates/rust-asm/LICENSE)。
