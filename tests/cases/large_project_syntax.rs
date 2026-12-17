use std::{fs, path::PathBuf, process::Command};

fn compare(name: &str, source: &str, release: &str, expected: Option<&str>) {
    let dir = std::env::temp_dir().join(format!(
        "rust-javac-oss-{}-{name}-{release}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).unwrap();
    let simple_name = name.rsplit('.').next().unwrap();
    let input = dir.join(format!("{simple_name}.java"));
    fs::write(&input, source).unwrap();
    let jdk = PathBuf::from(std::env::var_os("JAVA_HOME").unwrap()).join("bin");
    for (label, compiler) in [
        ("jdk", jdk.join("javac")),
        ("rust", PathBuf::from(env!("CARGO_BIN_EXE_rust-javac"))),
    ] {
        let out = dir.join(label);
        let result = Command::new(compiler)
            .args(["--release", release, "-proc:none", "-d"])
            .arg(&out)
            .arg(&input)
            .output()
            .unwrap();
        assert_eq!(
            result.status.code(),
            Some(if expected.is_some() { 0 } else { 1 }),
            "{label} {name}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        if let Some(expected) = expected {
            let run = Command::new(jdk.join("java"))
                .args(["-Xverify:all", "-cp"])
                .arg(&out)
                .arg(name)
                .output()
                .unwrap();
            assert!(
                run.status.success(),
                "{label}: {}",
                String::from_utf8_lossy(&run.stderr)
            );
            assert_eq!(String::from_utf8(run.stdout).unwrap().trim(), expected);
        }
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn commons_collections_generic_factory() {
    let source = include_str!("../../fixtures/regressions/commons-collections-multivalue/Multi.java");
    for release in ["8", "11", "17", "21"] {
        compare("Multi", source, release, Some("true"));
    }
    for variant in [
        source.replace("Multi.<K, V, ArrayList>make", "Multi.make"),
        source.replace("new Multi<>", "new Multi<K, V>"),
        source.replace("new Maker<>", "new Maker<C>"),
        source.replace("? super Collection>)", "? super ArrayList>)"),
    ] {
        compare("Multi", &variant, "8", Some("true"));
    }
}

#[test]
fn commons_collections_generic_factory_rejects_conflicting_constraints() {
    let source = include_str!("../../fixtures/regressions/commons-collections-multivalue/Multi.java");
    for invalid in [
        source.replace("? super Collection>)", "? super java.util.HashSet>)"),
        source.replace("new Maker<>(type)", "new Maker<>(java.util.HashSet.class)"),
        source
            .replace("ArrayList>make", "ArrayList<String>>make")
            .replace("ArrayList.class", "null"),
        source
            .replace("Class<C> type)", "Class<C> type, Class<C> other)")
            .replace(
                "ArrayList.class",
                "ArrayList.class, java.util.HashSet.class",
            ),
    ] {
        compare(
            "InvalidFactory",
            &invalid.replace("Multi", "InvalidFactory"),
            "8",
            None,
        );
    }
}

#[test]
fn nested_diamond_arguments_receive_the_outer_target() {
    let source = r#"public class NestedDiamond {
    static class Inner<U> {
        final U value;
        Inner(U value) { this.value = value; }
    }
    static class Outer<T> {
        final Inner<T> inner;
        <V> Outer(Inner<T> inner, V other) { this.inner = inner; }
    }
    public static void main(String[] args) {
        Outer<Number> x = new Outer<>(new Inner<>(1), 0);
        System.out.println(x.inner.value);
    }
}"#;
    compare("NestedDiamond", source, "8", Some("1"));
    let invalid = source.replace("Outer<Number>", "Outer<String>");
    compare("NestedDiamond", &invalid, "8", None);
    let invariant = source
        .replace(
            "Inner(U value) { this.value = value; }",
            "Inner(Class<U> type) { value = null; }",
        )
        .replace("new Inner<>(1)", "new Inner<>(Integer.class)");
    compare("NestedDiamond", &invariant, "8", None);
}

#[test]
fn guava_nested_diamond_preserves_the_factory_key() {
    let source = r#"import java.util.concurrent.ConcurrentHashMap;
public class NestedKeys<K> {
    final ConcurrentHashMap<K, Long> map;
    NestedKeys(ConcurrentHashMap<K, Long> map) { this.map = map; }
    static <K> NestedKeys<K> create() {
        return new NestedKeys<>(new ConcurrentHashMap<>());
    }
    public static void main(String[] args) {
        NestedKeys<String> keys = create();
        System.out.println(keys.map.size());
    }
}"#;
    compare("NestedKeys", source, "8", Some("0"));
}

#[test]
fn constructor_reference_arity_comes_from_the_target_in_a_super_call() {
    let source = r#"import java.util.function.Function;
public class EnclosingFactory {
    final String prefix = "outer:";
    class Product {
        final String text;
        Product(String value) { text = prefix + value; }
    }
    static Object make(Function<String, Object> factory) { return factory.apply("item"); }
    class Parent {
        Parent(Object value) { System.out.println(((Product) value).text); }
    }
    class Child extends Parent {
        Child() { super(make(Product::new)); }
    }
    public static void main(String[] args) { new EnclosingFactory().new Child(); }
}"#;
    for release in ["8", "17", "21"] {
        compare("EnclosingFactory", source, release, Some("outer:item"));
    }
    let invalid = source.replace("Product(String value)", "Product(String value, int count)");
    compare("EnclosingFactory", &invalid, "21", None);
}

#[test]
fn lucene_cast_and_expression_lists() {
    for release in ["8", "11", "17", "21"] {
        compare(
            "GenericPrimitiveArrayCast",
            include_str!(
                "../../fixtures/regressions/lucene-9.12-compat/GenericPrimitiveArrayCast.java"
            ),
            release,
            Some("7"),
        );
        compare(
            "ForExpressionList",
            include_str!("../../fixtures/regressions/lucene-9.12-compat/ForExpressionList.java"),
            release,
            Some("18"),
        );
    }
}

#[test]
fn nested_commas_and_annotated_catches() {
    compare(
        "Lists",
        r#"import java.util.*;
class Lists {
 static int n;
 static void step(int i, int j) { n = n * 10 + i + j; }
 public static void main(String[] args) {
    int i, j;
    for (i = 0, j = 1, step(i,j); i < 2; i++, j++, step(i,j)) {
        try { throw new IllegalArgumentException(); }
        catch (@SuppressWarnings("unused") RuntimeException outer) {
            try { throw outer; }
            catch (@SuppressWarnings("unused") RuntimeException inner) {
                if (inner != outer) throw new AssertionError();
            }
        }
    }
    System.out.println(n);
 }
}"#,
        "11",
        Some("135"),
    );
}

#[test]
fn reject_bare_primitives_and_non_statement_lists() {
    compare(
        "BadCast",
        "class BadCast { Object cast(Object o) {return (java.util.List<int>) o;} }",
        "17",
        None,
    );
    compare(
        "BadInit",
        "class BadInit { void f() {int i; for(i=0, 3; i<1; i++) {} } }",
        "17",
        None,
    );
    compare(
        "BadUpdate",
        "class BadUpdate { void f() {for(int i=0; i<1; i++, i+1) {} } }",
        "17",
        None,
    );
}

#[test]
fn anonymous_inherited_field_shadows_enclosing_field() {
    compare(
        "Shadow",
        r#"class Shadow {
    static class Parent { protected String in = "inner"; String value() {return in;} }
    int in = 2;
    String check(String s) {return s + in;}
    String test() {
        return new Parent() { String value() {return check(in.trim());} }.value();
    }
    public static void main(String[] args) { System.out.println(new Shadow().test()); }
}"#,
        "11",
        Some("inner2"),
    );
}

#[test]
fn recursive_bound_results_fit_unbounded_wildcard_targets() {
    let source = include_str!(
        "../../fixtures/regressions/spring-6.2-generic-inference/RecursiveBoundTarget.java"
    );
    for release in ["8", "11", "17", "21"] {
        compare("RecursiveBoundTarget", source, release, Some("42"));
    }
}

#[test]
fn recursive_results_prove_nested_upper_wildcards() {
    let source = r#"import java.util.*;
class RecursiveUpper {
    interface Node<X> {}
    static <T extends Node<T>> T read(Node<?> value) { return null; }
    public static void main(String[] args) {
        List<Node<? extends Node<?>>> first = new ArrayList<>();
        List<Node<? extends Node<? extends Node<?>>>> second = new ArrayList<>();
        Node<?> source = null;
        first.add(read(source));
        second.add(read(source));
        System.out.println(first.size() + second.size());
    }
}"#;
    compare("RecursiveUpper", source, "17", Some("2"));
}

#[test]
fn recursive_bound_results_cannot_satisfy_unrelated_type_arguments() {
    for target in [
        "String",
        "? super String",
        "? extends String",
        "? extends Node<String>",
        "? extends Node<? super String>",
        "? extends Runnable",
        "Node<?>",
    ] {
        let source = format!(
            r#"import java.util.List;
class BadRecursiveTarget {{
    interface Node<X> {{}}
    static <T extends Node<T>> T read(Node<?> value) {{ return null; }}
    void append(List<Node<{target}>> nodes, Node<?> value) {{
        nodes.add(read(value));
    }}
}}"#
        );
        compare("BadRecursiveTarget", &source, "17", None);
    }
}

#[test]
fn static_import_preserves_outer_extends_with_nested_super() {
    // Reduced from Commons Collections AllPredicate. The static import uses
    // the signature read from Validator's source header.
    let source = r#"package sample;
import java.util.Collection;
import java.util.Collections;
import static sample.Validator.validate;
interface Check<X> {}
class Validator {
    static void validate(Check<?>... checks) {}
    static <U> Check<? super U>[] validate(Collection<? extends Check<? super U>> checks) {
        return checks.toArray(new Check[0]);
    }
}
public class NestedPredicate {
    static <T> int count(Collection<? extends Check<? super T>> checks) {
        final Check<? super T>[] result = validate(checks);
        return result.length;
    }
    public static void main(String[] args) {
        Check<Object> item = new Check<Object>() {};
        System.out.println(NestedPredicate.<String>count(Collections.singletonList(item)));
    }
}"#;
    let invalid = r#"package sample;
import java.util.Collection;
import static sample.Validator.validate;
interface Check<X> {}
class Validator {
    static <U> Check<? super U>[] validate(Collection<? extends Check<? super U>> checks) {
        return null;
    }
}
public class NestedPredicate {
    static <T> Check<? super T>[] bad(Collection<? extends Check<String>> checks) {
        return validate(checks);
    }
}"#;
    for release in ["8", "21"] {
        compare("sample.NestedPredicate", source, release, Some("1"));
        compare("sample.NestedPredicate", invalid, release, None);
    }
}

#[test]
fn collector_uses_final_map_type_after_an_intermediate_filter() {
    // Reduced from AssertJ Core. Both chains change element type twice.
    let source = r#"import java.util.*;
import static java.util.stream.Collectors.*;
public class MappedValues {
    static Optional<String> wrap(String s) { return Optional.of(s + "!"); }
    static List<String> texts(List<String> xs) {
        return xs.stream().map(MappedValues::wrap).filter(Optional::isPresent)
            .map(Optional::get).collect(toList());
    }
    static class Node {
        final String name;
        Node(String s) { name = s + "?"; }
        String name() { return name; }
    }
    static Set<String> names(List<String> xs) {
        return xs.stream().filter(s -> s != null).map(s -> new Node(s))
            .filter(node -> node != null).map(Node::name)
            .filter(s -> !s.isEmpty()).collect(toSet());
    }
    public static void main(String[] args) {
        System.out.println(texts(Arrays.asList("ok")) + " " + names(Arrays.asList("yes")));
    }
}"#;
    for release in ["8", "11", "17", "21"] {
        compare("MappedValues", source, release, Some("[ok!] [yes?]"));
    }
    let widened = source.replace("List<String> texts", "List<CharSequence> texts");
    compare("MappedValues", &widened, "8", Some("[ok!] [yes?]"));
    let wrong_result = source.replace("List<String> texts", "List<Integer> texts");
    compare("MappedValues", &wrong_result, "8", None);
    let wrong_element = source.replace("Optional::get", "Optional::isPresent");
    compare("MappedValues", &wrong_element, "21", None);
}

#[test]
fn collector_tracks_the_resolved_method_reference_result() {
    // Reduced from Lucene SegmentDocValues.decRef. The consumer needs the
    // boxed stream element type to unbox the argument of get(long).
    let source = r#"import java.util.Collection;
import java.util.function.Consumer;
import java.util.stream.Collectors;
import java.util.stream.LongStream;

class CollectedValues {
    static <T> void applyToAll(Collection<T> values, Consumer<T> consume) {
        for (T value : values) consume.accept(value);
    }
    static void get(long value) { System.out.println(value); }
    public static void main(String[] args) {
        applyToAll(LongStream.of(42L).mapToObj(Long::valueOf).collect(Collectors.toList()),
                   gen -> { get(gen); });
    }
}"#;
    for release in ["8", "11", "17", "21"] {
        compare("CollectedValues", source, release, Some("42"));
    }
    let invalid = source.replace("get(long value)", "get(String value)");
    compare("CollectedValues", &invalid, "17", None);
}

#[test]
fn lambda_input_captured_by_anonymous_class() {
    for release in ["8", "17", "21"] {
        compare(
            "CapturedLambda",
            r#"import java.util.function.UnaryOperator;
public class CapturedLambda {
    static class Work {
        String text() { return "input"; }
    }
    static class Base {
        final UnaryOperator<Work> f;
        Base(UnaryOperator<Work> f) { this.f = f; }
    }
    static class Derived extends Base {
        Derived() {
            super(original -> new Work() {
                String text() { return original.text() + "!"; }
            });
        }
    }
    public static void main(String[] args) {
        System.out.println(new Derived().f.apply(new Work()).text());
    }
}
"#,
            release,
            Some("input!"),
        );
    }
}

#[test]
fn lambda_parameter_determines_anonymous_super_constructor() {
    let source = r#"import java.util.*;
import java.util.function.*;
public class AnonArg {
    static class Work {
        final List<String> items;
        Work(List<String> items) { this.items = items; }
        Work(int ignored) { items = Collections.emptyList(); }
        String text() { return "input"; }
    }
    static class Base {
        final UnaryOperator<Work> f;
        Base(UnaryOperator<Work> f) { this.f = f; }
    }
    static class Derived extends Base {
        Derived() {
            super(original -> new Work(original.items) {
                String text() { return original.text() + items.size(); }
            });
        }
    }
    public static void main(String[] args) {
        System.out.println(new Derived().f.apply(new Work(Arrays.asList("a"))).text());
    }
}"#;
    for release in ["8", "11", "17", "21"] {
        compare("AnonArg", source, release, Some("input1"));
    }
    let without_capture = source.replace("original.text()", "\"input\"");
    compare("AnonArg", &without_capture, "11", Some("input1"));
    let with_local = source
        .replace(
            "super(original -> new Work(original.items) {",
            "super(original -> { List<String> local = original.items; return new Work(local) {",
        )
        .replace("});", "}; });");
    compare("AnonArg", &with_local, "11", Some("input1"));
}

#[test]
fn chained_lambda_captures_the_resolved_input_instead_of_the_final_result() {
    let source = r#"import java.util.function.*;
class Router {
    static class One<T>{
        final T item;
        One(T item){this.item=item;}
        static <T>One<T> defer(Supplier<? extends One<? extends T>> s){return new One<>(s.get().item);}
        One<T> switchIfEmpty(One<? extends T> other){return this;}
        <R> One<R> flatMap(Function<? super T, ? extends One<? extends R>> f) {return new One<>(f.apply(item).item);}
    }
    interface Response { One<Void> write(); }
    interface Handler<T extends Response> { One<T> handle(); }
    interface Route<T extends Response> { One<Handler<T>> route(); }
    final Route<?> router;
    Router(Route<?> router){this.router=router;}
    static <R> One<R> fail(){return new One<>(null);}
    static <T> One<T> wrap(Supplier<One<T>> supplier){return supplier.get();}
    One<Void> test(){
        return One.defer(() -> {
            return this.router.route()
                .switchIfEmpty(fail())
                .flatMap(handler -> wrap(() -> handler.handle()))
                .flatMap(response -> wrap(() -> response.write()));
        });
    }
    public static void main(String[] args) {
        Response response=()->{System.out.println("ok");return new One<>(null);};
        Handler<Response> handler=()->new One<>(response);
        Route<Response> route=()->new One<>(handler);
        new Router(route).test();
    }
}"#;
    for release in ["8", "17", "21"] {
        compare("Router", source, release, Some("ok"));
    }
    let wrong_receiver = source.replace("response.write()", "response.handle()");
    compare("Router", &wrong_receiver, "17", None);
}

#[test]
fn diamond_lambda_return_types_the_next_call_in_a_chain() {
    let source = r#"import java.util.function.*;
class Chain {
    static class One<T>{
        final T item;
        One(T item){this.item=item;}
        <R> One<R> flatMap(Function<? super T, ? extends One<? extends R>> f) {return new One<>(f.apply(item).item);}
    }
    static <T> One<T> wrap(Supplier<One<T>> supplier){return supplier.get();}
    One<Integer> test(One<Integer> seq){
        return seq.flatMap(i -> new One<>(i.toString()))
                .flatMap(response -> wrap(() -> new One<>(response.length())));
    }
    public static void main(String[] args) {
        System.out.println(new Chain().test(new One<>(42)).item);
    }
}"#;
    compare("Chain", source, "17", Some("2"));
    let wrong = source.replace("response.length()", "response.intValue()");
    compare("Chain", &wrong, "17", None);
}

#[test]
fn diamond_uses_resolved_wildcard_factory_target() {
    for release in ["8", "17", "21"] {
        compare(
            "DiamondTarget",
            r#"import java.util.*;
public class DiamondTarget {
    interface Multi<K,V> extends Map<K,List<V>> {}
    static class Linked<K,V> extends HashMap<K,List<V>> implements Multi<K,V> {}
    @SuppressWarnings("unchecked")
    static <K,V> Multi<K,V> freeze(Multi<? extends K,? extends V> source) {
        return (Multi<K,V>)source;
    }
    static final Multi<String, String> EMPTY = freeze(new Linked<>());
    public static void main(String[] args) { System.out.println(EMPTY.size()); }
}
"#,
            release,
            Some("0"),
        );
    }
}

#[test]
fn diamond_argument_constrains_wildcard_factory_target() {
    compare(
        "BadDiamond",
        r#"class BadDiamond {
        static class Box<K> { Box(K value) {} }
        static <K> Box<K> freeze(Box<? extends K> source) { return null; }
        Box<String> bad = freeze(new Box<>(42));
    }"#,
        "17",
        None,
    );
}

#[test]
fn diamond_nested_in_generic_result() {
    compare(
        "JdbcTarget",
        r#"import java.util.*;
class JdbcTarget {
 interface Mapper<T> {}
 interface Extractor<R> {}
 static class Adapter<T> implements Extractor<List<T>> {
     Adapter(Mapper<T> mapper) {}
 }
 static <T> T result(T result) { return result; }
 <T> T query(String s, Extractor<T> extractor) { return null; }
 <T> List<T> query(String s, Mapper<T> mapper) {
     return result(query(s, new Adapter<>(mapper)));
 }
 public static void main(String[] args) { System.out.println(new JdbcTarget().query("", new Mapper<String>() {}) == null); }
}
"#,
        "17",
        Some("true"),
    );
}

#[test]
fn enum_annotations_do_not_supply_constructor_arguments() {
    compare(
        "Status",
        r#"public enum Status {
    @Deprecated(since = "6.0.5", forRemoval = true)
    OLD(103), NEW(200);
    final int code;
    Status(int code) {this.code = code;}
    public static void main(String[] args) throws Exception {
        Deprecated d = Status.class.getField("OLD").getAnnotation(Deprecated.class);
        System.out.println(OLD.code + ":" + d.since() + ":" + d.forRemoval());
    }
}
"#,
        "17",
        Some("103:6.0.5:true"),
    );
}
