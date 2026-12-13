# 只读作用域数据共享与热编译复测

本轮保留两处修改：校验分支共享同一方法体的只读 final 分析结果；类型解析器共享只读的 import 表。两处都减少深复制，分支的可变局部变量状态和方法的类型参数仍独立保存。

## 同场性能对照

新旧 Rust 和常驻 javac 各预热 40 次、测量 21 轮，轮换请求顺序。以下均为中位数，全部原始样本保存在[数据报告](../worker-scope-sharing-2026-12-11-windows.json)中。

| 模块 | 原 Rust | 本轮 Rust | 常驻 javac | Rust 耗时变化 |
| --- | ---: | ---: | ---: | --- |
| Commons CSV / release 8 | 114.49 ms | 111.87 ms | 106.20 ms | 减少 2.3% |
| Gson / release 8 | 194.31 ms | 191.80 ms | 321.06 ms | 减少 1.3% |
| Guava / release 21 | 2347.09 ms | 2360.71 ms | 3031.92 ms | 增加 0.6% |

这些变化较小，尚不能认定为稳定提速。按测量轮次配对重采样得到的耗时减少区间均包含零：CSV 约 -0.3% 至 4.8%，Gson 约 -3.9% 至 3.7%，Guava 约 -2.8% 至 4.1%。这是桌面样本的辅助分析，不保证样本独立。CSV 本轮仍略慢于常驻 javac；Gson 和 Guava 的同场中位数分别约为 javac 的 1/1.67、1/1.28。

每次请求都清空输出，编译完整模块源码及一个修改了常量的隔离探针，随后核对新常量和所有 class 版本。计时包含客户端请求、编译和 class 写盘，不包含输出删除、哈希核对、运行检查、构建工具或单元测试。共 549 次编译，其中 189 次正式测量。javac 复用 `StandardJavaFileManager`，每次创建新的编译任务；Rust 各请求也重新编译输入源码。

## 实现与边界

`MethodScope` 原来每次复制分支作用域，都会深复制 `LocalFinality` 中的集合和映射。该结果在方法体分析后只读，现在由 `Rc<LocalFinality>` 共享，guard 集合直接归该结果所有。局部变量、已初始化的 final 变量和其他分支状态继续各自更新。捕获校验、guard 校验、资源变量校验和 catch 精确重抛的分析仍执行。

`TypeResolver` 原来在进入方法或嵌套类时复制单类型、通配符、静态 import 的表及 import 声明列表。现在用 `Arc` 共享这些数据，构造解析器时通过 `Arc::make_mut` 填充。局部类型和方法类型变量的环境仍独立保存，保留遮蔽、静态导入优先级和歧义检查。

本轮没有保留“没有捕获场景就跳过分析”的候选版本：单独对照中 CSV 仅改善约 0.8%，Gson 和 Commons IO 分别回退约 0.7% 和 2.3%，没有显示值得保留的收益。泛型解析的其他候选也未进入最终源码。

## 复测入口

输入清单沿用[完整模块基准](OSS_BULK.zh-CN.md)的固定源码与编译依赖，每个输出目录须为新目录：

```powershell
python tools/benchmark_oss_workers.py --inventory "<inputs.json>" --rust "<current.exe>" --baseline-rust "<previous.exe>" --jdk "<JDK21>" --output "<new-directory>" --include commons-csv --include gson --include guava --warmups 40 --rounds 21
```

仅对照新旧 Rust 时可加 `--rust-only`，须同时提供 `--baseline-rust`。该模式不计时 javac 后端，仍用 JDK 构建检查助手并校验产物、类来源和基本功能。

## 回归与真实项目检查

最终源码快照通过全部本地原生测试 **797 项（144 个测试程序）**、工具测试 **104 项**、mandatory 上游用例 **49 项**，无失败或超时。源码快照、上游输入、驱动、测试程序及 JDK 的完整性核对全部通过。本轮执行 mandatory 门槛，没有重跑全部已适配的 OpenJDK 用例。

新增的 5 项原生回归包含 34 个 javac 差分场景，覆盖分支赋值、嵌套捕获、同名局部变量、精确重抛、guard、资源变量、静态导入、导入歧义和类型参数遮蔽；合法产物在 JVM 上运行，release 8 的合法产物另在实际 JDK 8 上检查。

另复核 **17 组项目/目标版本组合**，包括 Spring Core/Context/Beans、Spring Boot 核心模块、Guava、Gson、AssertJ、Jackson、MyBatis、Netty、Commons Lang/Text/CSV/IO、Petclinic 模型层和 RuoYi 的 Java 8/21 组合。新旧 Rust 与 javac 共 **204 次编译、51 组产物运行检查**通过；Spring Boot 另检查基本非 Web 上下文。新旧 Rust 的类清单及规范化代码一致。该阶段与回归并行，仅用于正确性检查，耗时未纳入性能结果；没有执行这些项目各自的完整单元测试套件。

## 快照

性能对照中的原 Rust SHA-256 为 `de3686f61ef673f29a88aad21ff0a06c9cf7f8454e08db8adab25580d8b53f25`，本轮为 `6997cf85c9e29eb5e8916d07a4bc7470e4961e40d775d6df3ea5edf914ebf9bc`。同一源码重新构建后的 Windows 可执行文件仅有 PE 时间戳和 CodeView 构建标识变化；归一化这些字段后整文件一致，详情见报告中的 `rebuild_verification`。

各轮数据对应各自冻结的二进制。此前的[成员索引优化](CSV_OPTIMIZATION.zh-CN.md)和[完整模块基准](OSS_BULK.zh-CN.md)保留历史快照，不能用不同时轮的绝对耗时相减计算收益。
