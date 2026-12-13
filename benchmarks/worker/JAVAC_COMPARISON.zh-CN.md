# 常驻单文件编译：源码与耗时对照

这份记录对应索引优化前的版本，当时常驻 javac 在三个单文件场景中均比常驻 Rust 更快。源码检查和控制实验表明，差距集中在缓存粒度、依赖目录准备，以及 JVM 的 JIT。本次分析没有改动 Rust 编译器；后续已实施的优化及重新测量见[索引优化报告](INDEX_OPTIMIZATION.zh-CN.md)。

## 实测范围

使用与上一轮相同的优化 Rust 可执行文件，SHA-256 为 `3881c1dc12ac589b6b6abfd0207480f034ee02cac7cf20d56bd2f8f2c0217f3e`，JDK 为 Azul Zulu 21.0.11+10。常驻双方共用 Rust CLI 客户端和相同的本地通信协议，避免把不同客户端的启动成本混进比较。javac 后端使用公开 Compiler API 和复用的 StandardJavaFileManager，每个请求创建新的编译任务和上下文。

每项每个常驻模式先预热 40 次，再轮换顺序测量 21 次，取中位数。每次修改一个私有整数常量，明确只编译一个文件，依赖固定为已编译产物，禁用隐式源码编译和注解处理。计时不含 Maven、Gradle、单元测试或服务启动。

| 单文件 | Rust 新进程 | Rust 常驻 | javac 新 JVM | javac 常驻 | Rust 预热减少耗时 |
| --- | ---: | ---: | ---: | ---: | ---: |
| 小程序 | 201.6 ms | 85.1 ms | 412.1 ms | 57.2 ms | 57.8% |
| RuoYi SysIndexController | 279.9 ms | 262.9 ms | 960.3 ms | 135.8 ms | 6.1% |
| Spring NumberUtils | 289.6 ms | 174.8 ms | 716.6 ms | 87.8 ms | 39.6% |

全部 252 次正式请求和 246 次预热/准备请求成功。每次检查 class 的 ConstantValue 与主版本，避免实际跳过编译。21 轮中 Rust 两种模式的 class 字节逐轮一致，javac API 与 CLI 的字节也逐轮一致。12 组 JVM 校验、类来源和运行输出检查通过；运行校验不计入耗时。原项目源码未修改，依赖文件在前后保持相同哈希。

全部样本、源码与工具哈希见 [JSON 数据](../single-file-workers-2026-12-10-windows.json)。这些是三个指定文件及其依赖的结果，不是语言性能排名，也不代表构建工具端到端耗时。

## javac 源码里的区别

检查的是实际测试 JDK 的 `lib/src.zip`；其归档和各源码文件哈希记录在 JSON 中。上游参考固定到 `jdk-21.0.11+10`：

- [JavacFileManager](https://github.com/openjdk/jdk21u/blob/jdk-21.0.11%2B10/src/jdk.compiler/share/classes/com/sun/tools/javac/file/JavacFileManager.java)：`getContainer` 命中缓存后直接返回已有容器。`ArchiveContainer` 保留归档文件系统与包目录索引；`flush` 清理部分查询缓存，而 `close` 才关闭容器并清空容器表。
- [ClassFinder](https://github.com/openjdk/jdk21u/blob/jdk-21.0.11%2B10/src/jdk.compiler/share/classes/com/sun/tools/javac/code/ClassFinder.java)：按包调用 `fileManager.list`，请求不递归展开子包；类符号需要补全时，才读取相应类文件。
- [JRTIndex](https://github.com/openjdk/jdk21u/blob/jdk-21.0.11%2B10/src/jdk.compiler/share/classes/com/sun/tools/javac/file/JRTIndex.java)：当前运行时平台有共享的 JRT 包索引。历史 `--release` 由 JDKPlatformProvider 的 ct.sym 路径另行处理，不能笼统说所有平台索引都跨任务保留。
- [JavacTool](https://github.com/openjdk/jdk21u/blob/jdk-21.0.11%2B10/src/jdk.compiler/share/classes/com/sun/tools/javac/api/JavacTool.java)：公开 `getTask` 每次新建 Context。因此常驻比较没有复用上一次程序的 AST 或直接返回旧 class。

## Rust 当前仍重复的工作

[ArchiveCache::scan](../../crates/rusty-javac/src/compiler/classpath/cache.rs) 在命中前仍执行路径规范化、文件读取和全内容比较。这保证同大小、同时间戳的 JAR 替换也能被发现，但它的失效策略不同于本次固定依赖条件下复用的 javac 文件管理器。

单次热态请求仍读取的归档总字节为：小程序约 **90.8 MiB**、RuoYi 约 **149.2 MiB**、Spring 约 **112.5 MiB**。这包括 SDK 归档，而不只是用户依赖。

[build_class_catalog](../../crates/rusty-javac/src/compiler/classpath.rs) 每次新建 ClassCatalog、合并位置表、插入类名。RuoYi 单文件仍重建 **67,357 条类名记录**，Spring 为 **19,351 条**。这里指类名索引，不是把这些类的全部元数据都重新解析。

另一个明确的浪费是：历史 release 已用 ct.sym 的情况下，72 个平台 jmod 仍进入扫描任务，直到扫描完成后才被排除。JDK 21 的这些 jmod 总计约 **80.6 MiB**。小程序和 Spring 的 `--release 17` 请求均经过这一条路径。

额外热态剖析的第三次请求如下，属于独立分析运行，不与主表样本逐次配对：

| 文件 | catalog_parse | lower | validate/codegen/write | 内部 total |
| --- | ---: | ---: | ---: | ---: |
| 小程序 | 41.0 ms | 0.7 ms | 1.4 ms | 43.3 ms |
| RuoYi Controller | 150.6 ms | 5.7 ms | 4.3 ms | 160.9 ms |
| Spring NumberUtils | 118.4 ms | 7.1 ms | 9.1 ms | 135.3 ms |

该采样中目录阶段占内部总时间约 **88%–95%**。内部计时不含共同客户端、通信及服务器分派成本；也不能将独立剖析值直接从主表中位数相减。

## 缓存与 JIT 的控制实验

另起三个 JVM，分别保留文件管理器、每次创建并关闭文件管理器、保留文件管理器但使用 `-Xint`。每项预热 12 次、轮换测量 11 次，检查每次生成的常量。它是单独的诊断序列，不与主表绝对耗时混用。

| 单文件 | 默认 JIT + 复用文件管理器 | 默认 JIT + 每次新建文件管理器 | `-Xint` + 复用文件管理器 |
| --- | ---: | ---: | ---: |
| 小程序 | 57.7 ms | 59.2 ms | 253.4 ms |
| RuoYi Controller | 122.6 ms | 315.8 ms | 552.6 ms |
| Spring NumberUtils | 93.1 ms | 185.4 ms | 464.7 ms |

RuoYi 中只改变文件管理器生命周期，就从约 123 ms 上升到 316 ms；保留文件管理器但关闭 JIT，则约为 553 ms。两项因素都有实际影响，作用相互关联，不能把它们的耗时差相加。新建文件管理器仍享有 JVM 全局 JRT 索引和 OS 缓存，并不等于关闭全部缓存。

## 优化方向与正确性边界

应先在选择历史平台时避免扫描不会使用的 jmod，再复用合并后的只读包/类名索引，减少每次枚举和分配。每次请求的源码符号、泛型推断、错误和生成类型仍应独立，不能直接共享可变 ClassCatalog。

完整内容检查也需要更合适的失效机制，但不能为了速度退回只比较 mtime 与文件大小。本次 javac 比较固定了所有二进制依赖，没有验证其文件管理器在任意外部 JAR 替换时的失效行为。性能优化必须继续保留同大小同时间戳替换、目录增删、失败恢复、跨项目和 release 切换等回归。

## 复现

项目与依赖目录沿用 [端到端基准的准备方式](../build-tools/README.md)。`--output` 必须是尚不存在的目录。

```text
python tools/benchmark_single_file_workers.py --build-tools-root <prepared-projects> --rust <optimized-rust-javac> --jdk <jdk21> --output <new-output-directory>
python tools/benchmark_single_file_workers.py --ablate-javac --warmups 12 --rounds 11 --build-tools-root <prepared-projects> --rust <optimized-rust-javac> --jdk <jdk21> --output <another-new-output-directory>
```

Java helper 仅为基准工具；生产 Rust 编译器没有增加 javac fallback。原始测量使用的工具副本和当前支持控制实验的版本分别记录哈希。
