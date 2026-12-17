use rusty_javac::{CompilerConfig, compile};
use std::{fs, path::PathBuf, process::Command};

fn compare(name: &str, source: &str, expected: Option<&str>) {
    let root = std::env::temp_dir().join(format!(
        "rust-javac-generic-targets-{}-{name}",
        std::process::id()
    ));
    fs::create_dir_all(&root).unwrap();
    let input = root.join(format!("{name}.java"));
    fs::write(&input, source).unwrap();
    let jdk = PathBuf::from(std::env::var_os("JAVA_HOME").unwrap()).join("bin");
    let oracle = root.join("javac");
    let output = Command::new(jdk.join("javac"))
        .args(["--release", "17", "-proc:none", "-d"])
        .arg(&oracle)
        .arg(&input)
        .output()
        .unwrap();
    assert_eq!(
        output.status.success(),
        expected.is_some(),
        "javac: {}\n{source}",
        String::from_utf8_lossy(&output.stderr)
    );
    let rust = root.join("rust");
    let mut config = CompilerConfig::new();
    config.java_version = 17;
    config.source_files = vec![input.to_string_lossy().into_owned()];
    config.output_dir = rust.to_string_lossy().into_owned();
    let result = compile(config);
    assert_eq!(result.is_ok(), expected.is_some(), "{result:?}\n{source}");
    if let Some(expected) = expected {
        for classes in [oracle, rust] {
            let run = Command::new(jdk.join("java"))
                .args(["-Xverify:all", "-cp"])
                .arg(&classes)
                .arg(name)
                .output()
                .unwrap();
            assert!(
                run.status.success(),
                "{classes:?}: {}",
                String::from_utf8_lossy(&run.stderr)
            );
            assert_eq!(String::from_utf8(run.stdout).unwrap().trim(), expected);
        }
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn lambda_factory_in_catch_uses_the_proper_return_from_try() {
    // Spring R2DBC DefaultDatabaseClient.inConnection
    let source = r#"import java.util.function.Function;
class DynamicTarget {
    static class Box<R> {
        static <V> Box<V> fail(Throwable x) { return null; }
        static <T,D> Box<T> use(D value, Function<? super D, ? extends Box<? extends T>> fn) {
            fn.apply(value);
            return new Box<T>();
        }
        Box<R> more() { return this; }
    }
    static <U> Box<U> create(Function<String, Box<U>> fn) {
        return Box.use("abc", name -> {
            try { return fn.apply(name); }
            catch (IllegalStateException x) { return Box.fail(x); }
        }).more();
    }
    public static void main(String[] args) {
        Box<String> value = create(name -> new Box<String>());
        System.out.println(value != null);
    }
}"#;
    compare("DynamicTarget", source, Some("true"));
    for invalid in [
        source.replace("Box.fail(x)", "Box.<Integer>fail(x)"),
        source.replace("<V> Box<V>", "<V extends Number> Box<V>"),
    ] {
        compare("DynamicTarget", &invalid, None);
    }
}

#[test]
fn collection_constructor_waits_for_the_element_type_before_finishing() {
    // Spring Web ReadOnlyHttpHeaders.entrySet
    let source = r#"import java.util.*;
import java.util.stream.Collectors;
class CollectSet {
    static Set<Map.Entry<String, List<String>>> read(Map<String, List<String>> values) {
        return values.entrySet().stream().map(AbstractMap.SimpleImmutableEntry::new)
            .collect(Collectors.collectingAndThen(
                Collectors.toCollection(LinkedHashSet::new), Collections::unmodifiableSet));
    }
    public static void main(String[] args) {
        System.out.println(read(Collections.singletonMap("a", Arrays.asList("b"))));
    }
}"#;
    compare("CollectSet", source, Some("[a=[b]]"));
    let invalid = source.replace("Set<Map.Entry<String, List<String>>>", "Set<Integer>");
    compare("CollectSet", &invalid, None);
}

#[test]
fn identity_factory_projects_a_list_input_to_an_iterable_output() {
    // Spring Web ServerWebExchange.cleanupMultipart
    let source = r#"import java.util.*;
import java.util.function.Function;
class Flatten {
    static class Source<T> {
        final T value;
        Source(T value) { this.value = value; }
        <R> Source<R> flatten(Function<? super T, ? extends Iterable<? extends R>> mapper) {
            return new Source<R>(mapper.apply(value).iterator().next());
        }
        <R> Source<R> map(Function<? super T, ? extends Source<? extends R>> mapper) {
            return new Source<R>(mapper.apply(value).value);
        }
        Source<Void> then() { return new Source<Void>(null); }
    }
    static class Part {
        Source<Void> delete() {
            System.out.println("deleted");
            return new Source<Void>(null);
        }
    }
    static <V extends CharSequence> Function<V, V> textOnly() { return Function.identity(); }
    static Source<Void> process(Source<Map<String, List<Part>>> source) {
        return source.flatten(Map::values).flatten(Function.identity())
            .map(part -> part.delete()).then();
    }
    public static void main(String[] args) {
        Map<String, List<Part>> parts = Collections.singletonMap("a", Arrays.asList(new Part()));
        process(new Source<Map<String, List<Part>>>(parts));
    }
}"#;
    compare("Flatten", source, Some("deleted"));
    for factory in ["Function.<List<String>>identity()", "textOnly()"] {
        let invalid = source.replace(
            ".flatten(Function.identity())",
            &format!(".flatten({factory})"),
        );
        compare("Flatten", &invalid, None);
    }
}

#[test]
fn collector_does_not_use_an_unresolved_lambda_field_as_an_integer() {
    // Lucene FieldInfos.getIndexedFields
    let source = r#"import java.util.*;
import java.util.stream.*;
class FieldCollector {
    static class Item { String name = "reader"; }
    static Collection<String> read(List<List<Item>> groups) {
        return groups.stream()
            .flatMap(g -> StreamSupport.stream(g.spliterator(), false).filter(i -> i != null))
            .map(i -> i.name).collect(Collectors.toSet());
    }
    public static void main(String[] args) {
        System.out.println(read(Collections.singletonList(Collections.singletonList(new Item()))));
    }
}"#;
    compare("FieldCollector", source, Some("[reader]"));
    let invalid = source.replace("Collection<String> read", "Collection<Integer> read");
    compare("FieldCollector", &invalid, None);
}

#[test]
fn nested_wildcard_results_retain_bounds_through_a_supertype() {
    // Spring WebFlux DefaultWebClient uses both Mono<T> and Publisher<T>
    // as upper bounds for the result of the same generic fallback factory.
    let source = r#"import java.util.function.Function;
class NestedWildcard {
    interface Parent<X> {}
    static class Box<T> implements Parent<T> {
        Box<T> recover(Function<? super Throwable, ? extends Box<? extends T>> fallback) {
            fallback.apply(new IllegalStateException());
            return this;
        }
    }
    static <T> Function<Throwable, Box<? extends T>> wrap(String response) {
        return err -> new Box<T>();
    }
    static Box<Void> use(Box<Void> response) { return response.recover(wrap("test")); }
    public static void main(String[] args) { System.out.println(use(new Box<Void>()) != null); }
}"#;
    compare("NestedWildcard", source, Some("true"));
    let lower = source.replace("Box<? extends", "Box<? super");
    compare("NestedWildcard", &lower, Some("true"));
    let projected = source
        .replace(
            "? extends Box<? extends T>",
            "? extends Parent<? extends T>",
        )
        .replace(
            "static Box<Void> use(Box<Void>",
            "static <R> Box<R> use(Box<R>",
        );
    compare("NestedWildcard", &projected, Some("true"));
    for invalid in [
        source.replace("static <T> Function", "static <T extends Number> Function"),
        source.replace("recover(wrap(", "recover(NestedWildcard.<Integer>wrap("),
        source.replace(
            "Function<Throwable, Box<? extends",
            "Function<Throwable, Box<? super",
        ),
        projected.replace("recover(wrap(", "recover(NestedWildcard.<String>wrap("),
    ] {
        compare("NestedWildcard", &invalid, None);
    }
}

#[test]
fn callback_result_keeps_the_receivers_wildcard_capture() {
    let source = r#"import java.util.function.Function;
class CaptureResult {
    static class Box<T> {
        Box<T> recover(Function<? super Throwable, ? extends Box<? extends T>> fallback) {
            fallback.apply(new IllegalStateException());
            return this;
        }
    }
    static <T> Box<T> release(Throwable ex) { return new Box<T>(); }
    static Box<? extends Throwable> run(Box<? extends Throwable> input) {
        return input.recover(ex -> release(ex));
    }
    public static void main(String[] args) {
        System.out.println(run(new Box<Exception>()) != null);
    }
}"#;
    compare("CaptureResult", source, Some("true"));
    let fixed = source
        .replace("Box<? extends Throwable> input", "Box<Exception> input")
        .replace(
            "ex -> release(ex)",
            "ex -> CaptureResult.<Exception>release(ex)",
        );
    compare("CaptureResult", &fixed, Some("true"));
    for invalid in [
        "new Box<Throwable>()",
        "CaptureResult.<Exception>release(ex)",
    ] {
        let bad = source.replace("ex -> release(ex)", &format!("ex -> {invalid}"));
        compare("CaptureResult", &bad, None);
    }
}
