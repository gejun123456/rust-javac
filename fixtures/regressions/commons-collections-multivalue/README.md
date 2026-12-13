# Commons Collections 4.4 generic factory

This is a known compatibility gap in the Java 8 target. Run from the repository root with JDK 21 and a release build.

```sh
src=fixtures/regressions/commons-collections-multivalue/Multi.java
javac --release 8 -proc:none -d target/multi-jdk "$src"
java -Xverify:all -cp target/multi-jdk Multi
./target/release/rust-javac --release 8 -proc:none -d target/multi-rust "$src"
java -Xverify:all -cp target/multi-rust Multi
```

The expected output is `true`. javac accepts the unchecked call. rust-javac rejects this example because it infers `Class<Collection<V>>` where the nested `Maker<>` receives `Class<C>`. A complete fix must also select the correct overload in the original module and keep rejecting incompatible map values and collection element types.
