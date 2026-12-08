## 改动说明

<!-- 简述本 PR 解决的问题、根因分析或新增的能力，并关联对应 Issue（如有） -->

## 兼容性与验证自检清单

- [ ] 编译器核心（`crates/rusty-javac/src/`、`crates/rust-asm/src/`、`src/`）保持 100% 纯 Rust 实现，未调用外部 `javac`
- [ ] 已新增最小回归测试（含合法用例的 `javac` + JVM `-Xverify:all` 运行输出一致对比，及必要的非法用例拒绝检查）
- [ ] 本地已通过 `cargo build --release --locked` 与 `cargo test --locked`（在配置了 `JAVA_HOME` JDK 21 与 `JAVA8_HOME` JDK 8 的环境下）
- [ ] 本地已通过 `python -m unittest discover -s tools -p "test_*.py"`
- [ ] 未提交任何临时构建目录、JAR 依赖或外部仓库大文件
- [ ] （如涉及类型推断 / 语义校验 / 字节码核心改动）已通过或待维护者运行 `python tools/check_regressions.py --offline --full`
