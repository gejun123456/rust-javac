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
        "rusty-javac-lexical-inference-{}-{stamp}-{}",
        std::process::id(),
        NEXT_TEMP_DIR.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&root).unwrap();
    let source_file = root.join("LexicalInference.java");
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
                .arg("LexicalInference")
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
fn callee_variables_remain_inferable_without_becoming_source_declarations() {
    for version in [8, 21] {
        check(
            r#"
public class LexicalInference {
    static class List<A> {
        final A value;
        List(A value) { this.value=value; }
        List<A> prepend(A value) { return new List<A>(value); }
    }
    static <B> List<B> nil() { return new List<B>(null); }
    static <A> A identity(A value) { return value; }
    static <T> void lexical(T value) {
        class Local {
            class Nested { T get() { return value; } }
        }
        System.out.println(new Local().new Nested().get());
    }
    public static void main(String[] args) {
        System.out.println(nil().prepend("direct").value);
        System.out.println(identity(nil()).prepend("nested").value);
        lexical("lexical");
    }
}
"#,
            false,
            version,
        );
        for source in [
            "class LexicalInference<T> { void bad(Object value) { T target=value; } }",
            "class LexicalInference { <T>void method() { class Local { T bad(Object value) { return value; } } } }",
            "class LexicalInference { <T>void method() { class Local { class Nested { void bad(Object value) { T target=value; } } } } }",
        ] {
            check(source, true, version);
        }
    }
}

#[test]
fn checked_exceptions_constrain_lambda_variables_and_reach_the_caller() {
    for version in [8, 21] {
        check(
            r#"
import java.io.*;
public class LexicalInference {
    interface Action<E extends Throwable> { void run() throws E; }
    interface Function<C,E extends Throwable> { void run(C value) throws E; }
    static <E extends Throwable> void invoke(Action<E> action) throws E { action.run(); }
    static <E extends IOException> void bounded(Action<E> action) throws E { action.run(); }
    static <B,C,E extends Throwable> B nested(Function<C,E> action) { return null; }
    static <P extends Throwable> P make(Action<P> action) { return null; }
    static <F extends Throwable> void raise(F value) throws F {}
    static void propagate() throws Exception { raise(make(() -> { throw new Exception(); })); }
    static void checked() throws Exception {}
    static <C> void genericChecked(C value) throws Exception {}
    static void contained() {
        nested(value -> checked());
        nested(LexicalInference::genericChecked);
    }
    static class Checked extends Exception {}
    static void precise(Action<Checked> action) throws Checked {
        invoke(() -> { try { action.run(); } catch(Throwable value) { throw value; } });
    }
    static void subtype() throws FileNotFoundException {
        bounded(() -> { throw new FileNotFoundException("bounded"); });
    }
    public static void main(String[] args) throws Exception {
        contained();
        propagate();
        try { precise(() -> { throw new Checked(); }); }
        catch(Checked value) { System.out.println("precise"); }
        try { subtype(); }
        catch(FileNotFoundException value) { System.out.println(value.getMessage()); }
    }
}
"#,
            false,
            version,
        );
        let prelude = "class LexicalInference {interface Action<E extends Throwable>{void run() throws E;}static<E extends Throwable>void invoke(Action<E> action)throws E{}";
        for method in [
            "void bad(){invoke(()->{throw new Exception();});}",
            "static<P extends Throwable>P make(Action<P> action){return null;}static<F extends Throwable>void raise(F value)throws F{}void bad(){raise(make(()->{throw new Exception();}));}",
            "<X extends Throwable>void bad(){Action<X> action=()->{throw new Throwable();};}",
        ] {
            check(&format!("{prelude}{method}}}"), true, version);
        }
    }
}

#[test]
fn fixed_exceptions_are_checked_before_inference_variables_in_both_orders() {
    for version in [8, 21] {
        check(
            r#"
public class LexicalInference {
    static class Base extends Exception {}
    static class First extends Base {}
    static class Second extends Base {}
    interface A<E extends Exception> { void run() throws E,Second; }
    interface B<E extends Exception> { void run() throws Second,E; }
    static <E extends Exception> void first(A<E> action) throws E,Second { action.run(); }
    static <E extends Exception> void second(B<E> action) throws E,Second { action.run(); }
    static void throwing() throws First,Second { throw new First(); }
    static void one() throws First,Second { first(LexicalInference::throwing); }
    static void two() throws First,Second { second(LexicalInference::throwing); }
    public static void main(String[] args) throws Base {
        try { one(); } catch(First value) { System.out.println("first"); }
        try { two(); } catch(First value) { System.out.println("second"); }
    }
}
"#,
            false,
            version,
        );
    }
}
