# Recursive-bound inference regression from Spring Framework 6.2.19

This case reduces the failure at `spring-messaging`'s
`CompositeMessageCondition.java:72`, observed at
commit `6214eae8bd02c2ed7ab382bb8d16a9cc6de49522`.

`RecursiveBoundTarget.java` passes a generic method result with the bound
`T extends Condition<T>` to `List<Condition<?>>.add`. Both Azul javac 21.0.11
and the Rust CLI accept it under `--release 8`, `11`, `17` and `21`.
Running each output with `-Xverify:all` prints `42`. The automated tests also
check nested upper wildcards implied by a recursive bound and reject
unrelated invariant, upper-bounded and lower-bounded type arguments.

```text
cargo test --test large_project_syntax recursive_
javac --release 17 -proc:none -d javac-out RecursiveBoundTarget.java
java -Xverify:all -cp javac-out RecursiveBoundTarget
rust-javac --release 17 -proc:none -d rust-out RecursiveBoundTarget.java
java -Xverify:all -cp rust-out RecursiveBoundTarget
```
