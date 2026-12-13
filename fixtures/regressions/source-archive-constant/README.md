# Known source-archive constant inlining gap

Confirmed on 2026-12-10 with JDK21 and the Rust compiler in both fresh-process and persistent-worker modes. It also reproduces with the previous CLI binary (`d8923035b772718ff4fb44496358d1fb4bc1a26f1ae2fdb5d3d0fbfa4009fbbf`), before the worker changes. This is an existing source-metadata limitation, independent of archive-cache invalidation. It is a reproducer for an unresolved issue, not a passing regression or a release claim.

Run in a scratch copy of this directory using the JDK's `jar` and `javac`:

```text
jar --create --file sources.jar Lib.java
javac --release 8 -proc:none -implicit:none -cp sources.jar -d javac-out App.java
rust-javac --release 8 -proc:none -implicit:none -cp sources.jar -d rust-out App.java
java -Xverify:all -cp javac-out App
java -Xverify:all -cp rust-out App
```

Both compilations succeed and neither emits `Lib.class`. javac's output prints `1`; Rust's output throws `NoClassDefFoundError: Lib` because it retains a field reference instead of inlining the constant. The same Rust invocation through `RUST_JAVAC_WORKER` has the same result. The requested fix is to include source-only dependencies' constant-expression values in the catalog and inline them with javac-compatible constant-variable rules.

The passing worker source-archive regression separately compiles the runtime library and changes a method's return descriptor between requests, checking that a cached source archive cannot keep the old ABI. It does not certify constant inlining in source-only dependencies.

The [directory-sourcepath reproducer](../sourcepath-constant/README.md) confirms the same root cause without any source JAR, including observable extra class initialization when a compiled dependency is also present. The limitation therefore concerns source-dependency constants generally.
