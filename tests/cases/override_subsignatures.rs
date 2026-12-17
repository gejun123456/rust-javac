use rusty_javac::{CompilerConfig, compile};
use std::sync::atomic::{AtomicU64, Ordering};
static NEXT_TEMP_DIR: AtomicU64 = AtomicU64::new(0);
use std::{fs, path::PathBuf, process::Command, time::{SystemTime, UNIX_EPOCH}};

fn check(source: &str, reject: bool, version: u32) {
    let home = std::env::var_os("JAVA_HOME").expect("JAVA_HOME is required for javac comparison");
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let root = std::env::temp_dir().join(format!("rusty-javac-override-subsignature-{}-{stamp}-{}", std::process::id(), NEXT_TEMP_DIR.fetch_add(1, Ordering::Relaxed)));
    fs::create_dir_all(&root).unwrap();
    let source_file = root.join("OverrideSubsignature.java");
    fs::write(&source_file, source).unwrap();
    let java = PathBuf::from(home).join("bin");
    let javac = Command::new(java.join("javac.exe")).args(["-encoding", "UTF-8", "-proc:none", "--release", &version.to_string(), "-d"])
        .arg(root.join("javac")).arg(&source_file).output().unwrap();
    assert_eq!(!javac.status.success(), reject, "javac: {}", String::from_utf8_lossy(&javac.stderr));
    let mut config = CompilerConfig::new();
    config.java_version = version;
    config.source_files = vec![source_file.to_string_lossy().into_owned()];
    config.output_dir = root.join("rust").to_string_lossy().into_owned();
    let result = compile(config);
    if reject { assert!(result.is_err(), "invalid Java was accepted"); }
    else {
        result.unwrap_or_else(|errors| panic!("{}", errors.join("\n")));
        let run = |directory: &str| {
            let out = Command::new(java.join("java.exe")).args(["-Xverify:all", "-cp"])
                .arg(root.join(directory)).arg("OverrideSubsignature").output().unwrap();
            assert!(out.status.success(), "JVM: {}", String::from_utf8_lossy(&out.stderr));
            out.stdout
        };
        assert_eq!(run("rust"), run("javac"));
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn typed_and_generic_class_methods_do_not_implement_raw_contracts_in_reverse() {
    for version in [8, 21] {
        for source in [
            "interface L<T>{}interface A{void f(L list);}class B{public void f(L<String> list){}}class OverrideSubsignature extends B implements A{}",
            "interface A{void f(Object value);}class B{public<T>void f(T value){}}class OverrideSubsignature extends B implements A{}",
        ] {check(source, true, version);}
    }
}

#[test]
fn nested_wildcard_substitution_does_not_create_a_covariant_return() {
    for version in [8, 21] {
        check(r#"
import java.util.*;
class OverrideSubsignature {
    static class Super<S>{}
    static class Flaw<T> extends Super<List<T>>{}
    static class Parent{Super<List<?>> value(){return null;}}
    static class Child extends Parent{Flaw<?> value(){return null;}}
}
"#, true, version);
    }
}

#[test]
fn raw_implementations_and_covariant_nested_wildcards_remain_legal() {
    for version in [8, 21] {
        check(r#"
import java.util.*;
public class OverrideSubsignature {
    interface Text{void use(List<String> list);}
    static class Raw{public void use(List list){System.out.println(list.size());}}
    static class Implementation extends Raw implements Text{}
    static class Super<S>{S value;Super(S value){this.value=value;}}
    static class Flaw<T> extends Super<List<T>>{Flaw(T value){super(Arrays.asList(value));}}
    static class Parent{Super<? extends List<?>> value(){return null;}}
    static class Child extends Parent{Flaw<?> value(){return new Flaw<String>("value");}}
    interface Getter<T>{T get();}
    static class Generic<T>{public T get(){return null;}}
    static class StringValue extends Generic<String> implements Getter<String>{}
    public static void main(String[] args){
        Text text=new Implementation();text.use(Arrays.asList("a","b"));
        Parent parent=new Child();System.out.println(parent.value().value.size());
        Getter<String> getter=new StringValue();System.out.println(getter.get());
    }
}

"#, false, version);
    }
}

#[test]
fn override_annotations_require_inherited_instance_subsignatures() {
    for version in [8, 21] {
        for source in [
            "class OverrideSubsignature{@Override void missing(){}}",
            "class Parent{public static void method(){}}class OverrideSubsignature extends Parent{@Override public static void method(){}}",
            "class Parent{private void method(){}}class OverrideSubsignature extends Parent{@Override private void method(){}}",
            "interface Parent{void method(String value);}abstract class OverrideSubsignature implements Parent{@Override public void method(Object value){}}",
        ] {check(source, true, version);}
        check(r#"
public class OverrideSubsignature {
    interface Parent<T>{T method(T value);}
    static class Implementation implements Parent<String>{
        @Override public String method(String value){return value;}
    }
    interface StringForm{@Override String toString();}
    static class Base{public<T>T identity(T value){return value;}}
    static class Derived extends Base{@Override public<U>U identity(U value){return value;}}
    public static void main(String[] args){System.out.println(new Implementation().method(new Derived().identity("ok")));}
}
"#, false, version);
    }
    check("public record OverrideSubsignature(int value){@Override public int value(){return value;}public static void main(String[] args){System.out.println(new OverrideSubsignature(7).value());}}", false, 21);
}

#[test]
fn static_hiding_checks_return_types_access_and_throws() {
    for version in [8, 21] {
        for source in [
            "class Parent{static void method(){}}class OverrideSubsignature extends Parent{static int method(){return 1;}}",
            "class Parent{static void method(){}}class OverrideSubsignature extends Parent{private static void method(){}}",
            "class Parent{static void method(){}}class OverrideSubsignature extends Parent{static void method()throws Exception{}}",
        ] {check(source, true, version);}
        check("class Parent{static Object value(){return null;}}public class OverrideSubsignature extends Parent{static String value(){return \"ok\";}public static void main(String[] args){System.out.println(value());}}", false, version);
    }
}

#[test]
fn unbounded_wildcard_subsignatures_erased_generic_returns_and_enclosing_static_varargs_work() {
    for version in [8, 21] {
        check(r#"
import java.util.*;
public class OverrideSubsignature {
    interface Box<T> {}
    interface Handler<T> { void handle(Box<? extends T> item); }
    static class ObjectHandler implements Handler<Object> {
        @Override public void handle(Box<?> item) {}
    }
    interface GenericFetcher { <E> List<E> fetch(); }
    static class ObjectFetcher implements GenericFetcher {
        @Override public List<Object> fetch() { return Arrays.asList("ok"); }
    }
    static abstract class Base {
        protected static <T> T invoke(Object first, Object... rest) {
            return (T) Arrays.asList(first, rest.length);
        }
    }
    static class Sub extends Base {
        static class Nested {
            List<?> zeroVarargs(Object x) { return invoke(x); }
            List<?> oneVararg(Object x, Object y) { return invoke(x, y); }
        }
    }
    public static void main(String[] args) {
        new ObjectHandler().handle(null);
        System.out.println(new ObjectFetcher().fetch());
        Sub.Nested n = new Sub.Nested();
        System.out.println(n.zeroVarargs("a") + "|" + n.oneVararg("b", "c"));
    }
}
"#, false, version);
    }
}
