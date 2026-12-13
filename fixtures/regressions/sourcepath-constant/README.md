# Known sourcepath constant inlining gap

This is the directory form of the [source-archive constant issue](../source-archive-constant/README.md). It also affects a dependency that already has a compiled class when its source is supplied through `-sourcepath`. It is an unresolved reproducer, not a passing regression. Both the previous CLI (`d8923035...`) and the worker followup (`3881c1dc...`) reproduce it.

In a scratch copy, on Windows:

```text
javac --release 8 -proc:none -d libclasses src/Lib.java
javac --release 8 -proc:none -implicit:none -cp libclasses -sourcepath src -d javac-out App.java
rust-javac --release 8 -proc:none -implicit:none -cp libclasses -sourcepath src -d rust-out App.java
java -Xverify:all -cp "javac-out;libclasses" App
java -Xverify:all -cp "rust-out;libclasses" App
```

Use `:` instead of `;` for runtime classpaths on Unix. javac prints only `1`. Rust prints `initialized` and then `1`, because its field access triggers a class initializer that javac avoids by inlining the constant. If the compiled library is omitted, javac still runs and prints `1`, while Rust throws `NoClassDefFoundError: Lib`.

Workarounds are to use compiled dependencies without also loading their source metadata, or include the dependency sources explicitly in the compilation. The shared source-metadata constant registration needs fixing; this is not an archive-cache invalidation problem.
