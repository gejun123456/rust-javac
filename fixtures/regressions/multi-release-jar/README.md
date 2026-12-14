# Known issue with versioned classes in a JAR

The classpath reader skips `META-INF/versions/`. For a JAR with
`Multi-Release: true`, this can silently inline a different constant from javac.
The issue reproduces before and after the buffered ZIP seek change.

Run from the repository root with Python 3 and `JAVA_HOME` set to JDK 21.
On Windows the executable is `target/release/rust-javac.exe`.

```sh
python fixtures/regressions/multi-release-jar/check.py target/release/rust-javac
```

The script builds two JARs whose manifests differ only in the multi-release
flag. Each contains the same field with a different value in the base, Java 11
and Java 17 classes. It compiles the consumer and runs it without the JAR on
the runtime classpath. Exit status 1 signals a difference.

| Manifest flag | Compiler | Release 8 | Release 11 | Release 17 | Release 21 |
|---|---|---:|---:|---:|---:|
| false | Both | 8 | 8 | 8 | 8 |
| true | javac 21 | 8 | 11 | 17 | 17 |
| true | rust-javac | 8 | 8 | 8 | 8 |

This is a standalone reproducer for an open issue. It is excluded from the
passing regression counts.
