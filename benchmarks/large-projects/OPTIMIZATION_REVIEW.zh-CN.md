# 大项目优化候选（2026-12-12）

独立 agent 完成了只读审查，未修改或构建编译器。以下是待测假设，不是已证实的热点或加速结果。本轮大项目基准保持现有编译器二进制不变。

| 优先级 | 位置 | 候选与验证方法 |
|---|---|---|
| 1 | `ClassCatalog::clear_declared_members` / `replace_declared_members`，`catalog.rs` | 清理单个 owner 时对整个字段表、preview 成员表执行 `retain`。先统计扫描元素数与写锁耗时，再验证按 owner 分桶或维护反向索引。所有插入路径、隐藏构造参数和匿名类替换都必须保持一致。 |
| 2 | `Cache::sync` / `TrackedWriteGuard::drop`，`catalog.rs` | 写锁释放递增全局 epoch，线程随后清空类型和方法查询缓存。先按修改原因记录失效次数、清表元素量、命中率和实际 metadata 加载数。新增元数据会影响重载、继承和先前的失败查询，不能直接放宽失效规则。 |
| 3 | `resolve_supertype_application_from`，`catalog.rs` | 泛型超类型投影反复创建 BFS 容器、替换类型参数。先统计完整 `(start Ty, target owner)` 的重复比例和展开节点数，再考虑带 catalog identity/epoch 的有界缓存；需要覆盖 capture、bounds、raw、enclosing 类型及失败结果失效。 |

优先在 Spring Beans/Context、Guava、AssertJ 上测量。Lucene 要先修复兼容性错误，才能用于完整编译性能验证。现有调度已经按源码长度倒序、动态领取文件任务；这次审查没有提供直接修改线程数或引入方法级并行的依据。

每项改动应独立对比二进制，运行相应兼容性回归，再验证同一源码和依赖下的完整构建收益。不能用 CSV 的阶段占比推断大项目热点。
