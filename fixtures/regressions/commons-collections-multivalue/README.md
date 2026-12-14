# Commons Collections 4.4 generic factory

This regression reduces the overloaded factories and nested constructor in Commons Collections 4.4's `MultiValueMap`. Run from the repository root with JDK 21 and a release build.

```sh
src=fixtures/regressions/commons-collections-multivalue/Multi.java
javac --release 8 -proc:none -d target/multi-jdk "$src"
java -Xverify:all -cp target/multi-jdk Multi
./target/release/rust-javac --release 8 -proc:none -d target/multi-rust "$src"
java -Xverify:all -cp target/multi-rust Multi
```

Both compilers should print `true`. The unchecked call must select the `Class<C>` overload. The nested `Maker<>` must retain the caller's `C` even though its upper bound is `Collection<V>`.

`cargo test --test large_project_syntax commons_collections_generic_factory` compares the original example with javac for releases 8, 11, 17 and 21. The Java 8 variants also check explicit and implicit type arguments, incompatible map values, conflicting class tokens and incorrect collection element types.
