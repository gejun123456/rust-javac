# 贡献指南与开发规范（Contributing Guide）

欢迎为 **rust-javac** 贡献代码、提交 Bug 复现或完善文档！
编译器项目对正确性极其敏感，所有 Pull Request 都必须通过自动化对照测试门禁后方可合并。

---

## 一、核心开发红线（Hard Rules）

1. **100% 纯 Rust 实现，严禁在编译器源码中调用 `javac`**
   - `crates/rusty-javac/src/`、`crates/rust-asm/src/` 和 `src/` 内禁止调用外部 `javac` 进程或借助 JDK 编译器做 fallback。
   - `javac` 仅允许在 `tests/` 集成测试与 `tools/` 对照脚本中作为正确性验证基线（Oracle）。
2. **严禁特判测试名或放宽已有断言**
   - 所有语法、类型推断、语义校验与字节码修复都必须遵循 JLS / JVMS 通用规则，禁止针对特定测试类名、文件名写硬编码特判，禁止删除、跳过或弱化现有回归用例。
3. **每个修复/新特性必须附带最小 `javac` 对照测试**
   - 对已确认的编译器缺陷，先加入能稳定复现的最小用例，确认修复前失败、修复后通过；记录所用版本、复现命令和失败原因。已有测试能覆盖同一根因时，应复用并保留该守护，无需重复添加相同用例。
   - 合法 Java 用例：在相同版本下同时用 `javac` 和 `rust-javac` 编译，确保生成字节码通过 JVM `-Xverify:all` 校验，且**实际运行输出完全一致**（涉及泛型/字节码/反射时建议同时覆盖 Java 8 与 Java 21）。
   - 非法 Java 用例（如适用）：验证 `javac` 报错拒绝且 `rust-javac` 同样报错拒绝。
   - 字节码成员归属、描述符、反射或分别编译行为出错时，还应覆盖对应的结构或行为断言，不能仅检查编译退出码。
   - 新用例必须进入仓库并被自动门禁执行；仅保存在临时目录、手工脚本或日志中的复现不算永久回归测试。上游原件暂不能适配时，先添加等价的 Rust 集成回归用例，并保留原件来源。
   - 推荐将新的回归测试添加到 `tests/cases/` 下对应专题文件（若新建模块则挂到 `tests/suite_1.rs`~`tests/suite_6.rs` 之一），或追加至 `tests/cases/oss_semantic_regressions.rs`。
4. **保持仓库干净**
   - 严禁提交大型构建产物、临时目录、依赖 JAR 或外部开源项目快照。本地跑全量门禁时请通过 `--build-dir` 与 `--output` 将输出放到仓库外目录。
5. **实事求是的兼容性与性能口径**
   - 任何 PR 描述或文档中引用的测试数、通过率、耗时与加速比，必须来自同一版最终构建的直接实测输出；不得将局部通过表述为“全部 `javac` 用例通过”。

---

## 二、PR 测试与合并门槛

### 1. 自动 CI 门禁（所有 PR 必过，由 `.github/workflows/ci.yml` 自动执行）

本地开发请先配置好 **Rust 1.88+（2024 edition）**、**JDK 21（`JAVA_HOME`）**、**JDK 8（`JAVA8_HOME`）** 与 **Python 3.10+**，提交 PR 前本地先跑一遍。Rust 1.88 是源码使用的 let chains 和锁定依赖 `zip` 8.6.0 的最低要求；CI 会单独检查该最低版本。

```powershell
# Windows PowerShell 示例
$env:JAVA_HOME  = 'C:\path\to\jdk-21'
$env:JAVA8_HOME = 'C:\path\to\jdk-8'

# 1. 发布版编译检查（确保无破坏构建）
cargo build --release --locked

# 2. 全量工作区本地回归（含真实 javac 对照与 JVM -Xverify:all）
cargo test --locked --workspace

# 3. 工具链单元测试
python tools/fetch_testng.py
python -m unittest discover -s tools -p "test_*.py"
```

> **提示**：未设置 `JAVA_HOME` / `JAVA8_HOME` 时部分外部 Java 对比测试会失败或无法验证，PR 合并以设置完整 JDK 8 + JDK 21 环境后的全绿结果为准。Linux / macOS CI 同时检查发布版构建、纯库单测，以及通过 CLI 生成 Java 8 / 17 / 21 字节码后在 JDK 21 上实际运行；完整集成测试目前由 Windows CI 执行。

### 2. 核心改动附加门禁（合并前由维护者或贡献者执行）

当 PR 修改了以下核心模块时：
- 类型系统与泛型推断（`crates/rusty-javac/src/ty/`、`call_resolver/`、`hir/infer.rs`、`hir/lowering/expr.rs`）
- 语义校验与流分析（`crates/rusty-javac/src/hir/flow.rs`、`bytecode/validation/`）
- 字节码/元数据生成（`crates/rusty-javac/src/bytecode/`、`classfile/`、`crates/rust-asm/`）

除上述 CI 必过项外，合并前还需运行**全量回归门禁**（包含 OpenJDK 21 上游 `javac` 测试集）：

```powershell
# 首次拉取固定版本的 OpenJDK 测试输入（后续自动复用缓存）
python tools/fetch_openjdk_tests.py
python tools/fetch_testng.py
python tools/fetch_asmtools.py --jdk $env:JAVA_HOME

# 运行完整回归门禁（建议把构建与报告放到仓库外目录）
python tools/check_regressions.py --offline --full --build-dir /tmp/rust-javac-build --output /tmp/rust-javac-report
```

**合并标准**：
- `status == "passed"`
- 本地测试集 **0 失败**，`tools` 单元测试 **0 失败**
- OpenJDK 21 上游集合 **0 失败、0 超时**，且**不允许任何原本 `passed` 的用例降级**
- 若改动位于热路径（解析、类目查找、重载实例化、字节码写出），建议用开源模块确认无明显性能回退

---

## 三、代码目录速览

| 目录 / 文件 | 职责 |
| --- | --- |
| `crates/rusty-javac/src/parser/` | 词法分析与无损 CST 语法解析（`logos` + `rowan`） |
| `crates/rusty-javac/src/ty/` | 内部类型表示、泛型签名解析与变量替换 |
| `crates/rusty-javac/src/call_resolver/` | 类目（`ClassCatalog`）、继承层次、泛型方法/构造器重载解析与类型推断 |
| `crates/rusty-javac/src/hir/` | HIR 降级、Lambda/方法引用目标推断、确定赋值/可达性流分析 |
| `crates/rusty-javac/src/bytecode/` | 语义校验、桥方法生成、字节码指令与栈帧生成 |
| `crates/rusty-javac/src/classfile/` | `.class` 常量池、属性（含 JSR 308 类型注解）写出 |
| `crates/rust-asm/` | 底层纯 Rust JVM classfile 读写库 |
| `src/bin/rust-javac.rs` | 面向用户的标准 `javac` 兼容 CLI 入口 |
| `src/main.rs` | 面向自动化评测/对照的 `javac-comparison-driver` 入口 |
| `tests/` | 130+ 端到端 `javac` 对照与 JVM `-Xverify:all` 回归测试 |
| `tools/` | 回归门禁、OpenJDK 测试适配器、Classfile 元数据对比与性能基准脚本 |

---

## 四、提交流程建议

1. Fork 仓库并从 `master` 拉取特性/修复分支（如 `fix/generic-capture-...` 或 `feat/java25-...`）。
2. 编写最小改动与对应的 `javac` 对照测试。
3. 运行本地检查确保全部通过（`cargo build --release --locked`、`cargo test --locked --workspace`、`unittest`）。
4. 提交 Pull Request，按 PR 模板填写改动背景、根因分析与测试结果。
5. 等待 GitHub Actions CI 全绿及维护者 Review（核心语义改动按需补跑 `--full` 门禁）后合并。

---

## 五、欢迎认领的方向（Good First Issues & Roadmap）

- **跨平台测试适配**：将 `tests/cases/*.rs` 中的 `javac.exe` / `java.exe` 统一封装为按平台自适应（Windows `.exe` / Linux & macOS 无后缀），让完整集成测试在 Linux/macOS CI 上也能全量跑通。
- **Java 25 LTS 特性支持**：`--release 25`、classfile v69、未命名变量/模式 `_`、Flexible Constructor Bodies、Module Import Declarations 等。
- **编译器预热与极速增量**：可选常驻 Daemon 模式与持久化磁盘 classpath 索引缓存。
- **OpenJDK 21 上游待办项**：参考 `results/openjdk-backlog.json` 将更多 `outcome_only` / `unsupported` 用例推进到 `passed`。
