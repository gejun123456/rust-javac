# Compiler regressions from Lucene 9.12.0

The source project is Apache Lucene 9.12.0, commit
`e913796758de3d9b9440669384b29bec07e6a5cd`. The original failing Rust CLI SHA-256 was
`2b52977369fc1314f04c77ae1a39f8fd15b573643cedf0a3a1252ec82c86ce9d`.
The oracle is Azul JDK 21.0.11.

| Reproduction | javac result | Fixed Rust result | Releases |
|---|---|---|---|
| `GenericPrimitiveArrayCast.java` | Prints `7` | Prints `7` | 8, 11, 17, 21 |
| `ForExpressionList.java` | Prints `18` | Prints `18` | 8, 11, 17, 21 |
| `module-descriptor/` | Prints `module-ok` | Prints `module-ok` | 11, 21 |

Run the automated checks or compile each case into its own directory.

```text
cargo test --test large_project_syntax --test module_descriptor --test labeled_block_codegen --test exception_frame_locals
javac --release 11 -proc:none -d javac-out GenericPrimitiveArrayCast.java
rust-javac --release 11 -proc:none -d rust-out GenericPrimitiveArrayCast.java
java -Xverify:all -cp javac-out GenericPrimitiveArrayCast
java -Xverify:all -cp rust-out GenericPrimitiveArrayCast

javac --release 11 -proc:none -d javac-loop ForExpressionList.java
rust-javac --release 11 -proc:none -d rust-loop ForExpressionList.java
java -Xverify:all -cp javac-loop ForExpressionList
java -Xverify:all -cp rust-loop ForExpressionList

javac --release 11 -proc:none -d javac-module module-descriptor/module-info.java module-descriptor/example/ModuleProbe.java
rust-javac --release 11 -proc:none -d rust-module module-descriptor/module-info.java module-descriptor/example/ModuleProbe.java
java -Xverify:all --module-path javac-module -m benchmark.probe/example.ModuleProbe
java -Xverify:all --module-path rust-module -m benchmark.probe/example.ModuleProbe
```

The complete Core check includes the original module descriptor. It also
exercises the tokenizer, anonymous classes inside lambdas, and exception
handlers with overlapping local variables. The compiler supports a single
source module with platform dependencies. Third-party module paths and
multi-module compilation remain outside this check.
