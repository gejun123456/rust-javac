use rusty_javac::{CompilerConfig, compile};
use std::sync::atomic::{AtomicU64, Ordering};
static NEXT_TEMP_DIR: AtomicU64 = AtomicU64::new(0);
use std::{
    fs,
    path::PathBuf,
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

fn check(source: &str, reject: bool, version: u32) {
    let home = std::env::var_os("JAVA_HOME").expect("JAVA_HOME is required for javac comparison");
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "rusty-javac-method-reference-inputs-{}-{stamp}-{}",
        std::process::id(),
        NEXT_TEMP_DIR.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&root).unwrap();
    let source_file = root.join("MethodReferenceInputs.java");
    fs::write(&source_file, source).unwrap();
    let java = PathBuf::from(home).join("bin");
    let javac = Command::new(java.join("javac.exe"))
        .args([
            "-encoding",
            "UTF-8",
            "-proc:none",
            "--release",
            &version.to_string(),
            "-d",
        ])
        .arg(root.join("javac"))
        .arg(&source_file)
        .output()
        .unwrap();
    assert_eq!(
        !javac.status.success(),
        reject,
        "javac: {}",
        String::from_utf8_lossy(&javac.stderr)
    );
    let mut config = CompilerConfig::new();
    config.java_version = version;
    config.source_files = vec![source_file.to_string_lossy().into_owned()];
    config.output_dir = root.join("rust").to_string_lossy().into_owned();
    let result = compile(config);
    if reject {
        assert!(result.is_err(), "invalid Java was accepted");
    } else {
        result.unwrap_or_else(|errors| panic!("{}", errors.join("\n")));
        let run = |directory: &str| {
            let out = Command::new(java.join("java.exe"))
                .args(["-Xverify:all", "-cp"])
                .arg(root.join(directory))
                .arg("MethodReferenceInputs")
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "JVM: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            out.stdout
        };
        assert_eq!(run("rust"), run("javac"));
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn method_reference_inputs_and_constructor_results_constrain_invocation_variables() {
    for version in [8, 21] {
        check(
            r#"
import java.util.function.*;
public class MethodReferenceInputs {
    interface Term {}
    static class A implements Term {}
    static class B implements Term {
        B(String name, Term argument) { System.out.println(name + ":" + argument.getClass().getSimpleName()); }
    }
    static class Input {}
    void take(Input value) { System.out.println("input"); }
    int returnValue(Input value) { System.out.println("discarded"); return 1; }
    static <T> void run(Consumer<T> action) { action.accept(null); }
    static <U,T> void call(BiFunction<U,T,T> factory,U first,T second) { factory.apply(first,second); }
    public static void main(String[] args) {
        MethodReferenceInputs test = new MethodReferenceInputs();
        run(test::take);
        run(test::returnValue);
        call(B::new,"made",new A());
    }
}
"#,
            false,
            version,
        );
        for source in [
            "import java.util.function.*;class MethodReferenceInputs{void take(String value){} static <T>void run(Consumer<T> action,T value){} void bad(){run(this::take,1);}}",
            "import java.util.function.*;class MethodReferenceInputs{void take(String value){} <T>Consumer<T> bad(){return this::take;}}",
        ] {
            check(source, true, version);
        }
    }
}

#[test]
fn nested_reference_captures_and_diamond_context_keep_inferred_parameter_bounds() {
    for version in [8, 21] {
        check(
            r#"
import java.util.*;
import java.util.stream.*;
public class MethodReferenceInputs {
    static class Node {
        Node accept(String value) { System.out.println(value); return this; }
    }
    interface Marker {}
    interface E<T> { void apply(Q receiver, T value); }
    static class C<T extends Comparable<?>> {
        final E<T> operation;
        C(E<T> operation) { this.operation = operation; }
        void run(T value) { operation.apply(new Q(),value); }
    }
    static class Q { void apply(Marker value) { System.out.println("intersection"); } }
    static class Value implements Comparable<Value>, Marker {
        public int compareTo(Value other) { return 0; }
    }
    static <T extends Comparable<T> & Marker> C<T> create() { return new C<>(Q::apply); }
    public static void main(String[] args) {
        Stream.of(new Node()).map(node -> {
            Optional.of("capture").ifPresent(node::accept);
            return null;
        }).forEach(value -> {});
        C<Value> value = create();
        value.run(new Value());
    }
}
"#,
            false,
            version,
        );
        check(
            r#"
class MethodReferenceInputs {
    interface Marker {}
    interface E<T> { void apply(Q receiver,T value); }
    static class C<T extends Comparable<?>> { C(E<T> operation) {} }
    static class Q { void apply(Marker value) {} }
    C<String> bad() { return new C<String>(Q::apply); }
}
"#,
            true,
            version,
        );
    }
}

#[test]
fn generic_unbound_references_keep_receiver_captures_and_return_arguments() {
    for version in [8, 21] {
        check(
            r#"
import java.util.function.*;
public class MethodReferenceInputs {
    interface Box<T> {
        T get();
        <R> Box<R> map(Function<T,R> function);
    }
    static class Value<T> implements Box<T> {
        final T value;
        Value(T value) { this.value=value; }
        public T get() { return value; }
        public <R> Box<R> map(Function<T,R> function) { return new Value<>(function.apply(value)); }
    }
    static Number read(Box<? extends Box<? extends Number>> box) {
        Number inferred=box.map(Box::get).get();
        Number explicit=box.<Number>map(Box::get).get();
        return inferred.intValue()+explicit.intValue();
    }
    public static void main(String[] args) {
        Box<Box<Number>> box=new Value<>(new Value<Number>(21));
        System.out.println(read(box));
    }
}
"#,
            false,
            version,
        );
    }
}
