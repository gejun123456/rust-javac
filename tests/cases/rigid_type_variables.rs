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
        "rusty-javac-rigid-type-variables-{}-{stamp}-{}",
        std::process::id(),
        NEXT_TEMP_DIR.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&root).unwrap();
    let source_file = root.join("RigidTypeVariables.java");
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
            let runtime = if version == 8 {
                std::env::var_os("JAVA8_HOME").map(PathBuf::from)
                    .map(|home| home.join("bin/java.exe")).unwrap_or_else(|| java.join("java.exe"))
            } else { java.join("java.exe") };
            let out = Command::new(runtime)
                .args(["-Xverify:all", "-cp"])
                .arg(root.join(directory))
                .arg("RigidTypeVariables")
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
fn declaration_variables_do_not_accept_values_of_their_upper_bounds() {
    for version in [8, 21] {
        for source in [
            "class RigidTypeVariables<T> { void bad(Class value) { T t = value; } }",
            "class RigidTypeVariables<T extends Number> { void bad() { T t = 1; } }",
            "class RigidTypeVariables<T extends Number> { T bad(Number value) { return value; } }",
            "class RigidTypeVariables<T> { <U> void bad(U value) { T t = value; } }",
            "class RigidTypeVariables<T> { String source() { return \"value\"; } T bad() { return source(); } }",
            "class RigidTypeVariables<T extends Number> { Number source() { return 1; } T bad() { return source(); } }",
            "class RigidTypeVariables<T> { <U> String source(U value) { return \"value\"; } T bad() { return source(1); } }",
            "class RigidTypeVariables<T> { void accept(T value) {} void bad() { accept(new Object()); } }",
        ] {
            check(source, true, version);
        }
        check(
            r#"
public class RigidTypeVariables<T> {
    T same(T value) { return value; }
    <U extends T> T dependent(U value) { return value; }
    T nil() { return null; }
    static <U> U identity(U value) { return value; }
    static <U> U empty() { return null; }
    T context(T value) { return identity(value); }
    T contextEmpty() { return empty(); }
    public static void main(String[] args) {
        RigidTypeVariables<String> test = new RigidTypeVariables<>();
        System.out.println(test.same("same"));
        System.out.println(test.dependent("dependent"));
        System.out.println(test.context("context"));
        System.out.println(test.nil());
        System.out.println(test.contextEmpty());
    }
}
"#,
            false,
            version,
        );
    }
}

#[test]
fn class_variables_remain_rigid_in_inferred_and_explicit_method_and_constructor_bounds() {
    for version in [8,21] {
        for source in [
            "class RigidTypeVariables { static<X,Y extends X>X choose(X first,Y second){return second;}static<X>X bad(X value){return choose(value,1);} }",
            "class RigidTypeVariables<S>{<T extends S>void take(T value){}void f(){take(1);}}",
            "class RigidTypeVariables<S>{<T extends S>void take(T first,T second){}void f(){take(1,1);}}",
            "class RigidTypeVariables<S>{<T extends S>RigidTypeVariables(T value){}void f(){new RigidTypeVariables<S>(1);}}",
            "class RigidTypeVariables<S>{<T extends S>RigidTypeVariables(T first,T second){}void f(){new RigidTypeVariables<S>(1,1);}}",
            "class RigidTypeVariables<S>{<T extends S>void take(T value){}void f(){this.<Integer>take(null);}}",
            "class RigidTypeVariables<S>{<T extends S>RigidTypeVariables(T value){}void f(){new <Integer>RigidTypeVariables<S>(null);}}",
            "class RigidTypeVariables{static class Box<S>{<T extends S>void take(T value){}}<T>void f(Box<T>b){b.take(1);}}",
            "class RigidTypeVariables<S extends Number>{<T extends S>void take(T value){}void f(){take(1);}}",
            "class Base<S>{<T extends S>Base(T value){}}class RigidTypeVariables<S>extends Base<S>{RigidTypeVariables(){super(1);}}",
            "class RigidTypeVariables<S>{<T extends S>RigidTypeVariables(T value){}RigidTypeVariables(){this(1);}}",
            "class RigidTypeVariables{static class Box<S>{<T extends S>void take(T value){}}void f(Box<?>b){b.take(1);}}",
            "class RigidTypeVariables{static class Box<S>{<T extends S>void take(T value){}}void f(Box<? super Integer>b){b.take(1.0);}}",
            "class RigidTypeVariables{static class Box<S>{<T extends S>void take(T value){}}<X extends Box<? extends Number>>void f(X b){b.take(1);}}",
            "class RigidTypeVariables{static class Box<S extends Number>{<T extends S>void take(T value){}}void f(Box b){b.take(\"bad\");}}",
        ] {check(source,true,version);}
    }
}

#[test]
fn raw_receiver_erasure_and_dependent_invocation_variables_still_allow_legal_calls() {
    for version in [8,21] {
        check(r#"public class RigidTypeVariables {
            static class Box<S>{
                <T extends S>Box(T value){System.out.println(value);}
                <T extends S>void take(T value){System.out.println(value);}
                <T extends S>void pair(T first,T second){System.out.println(first+":"+second);}
            }
            static class Derived extends Box<Number>{Derived(){super(9);}}
            static class Outer<S>{class Inner{<T extends S>void take(T value){}}}
            static void rawInner(Outer.Inner inner){inner.take(1);}
            static<Y>void proper(Box<Y>b,Y value){b.take(value);}
            static<T>void sameName(Box<T>b,T value){b.take(value);}
            static<X extends Box<Number>>void subtypeReceiver(X b){b.take(7);b.<Integer>take(null);}
            static<X,Y extends X>void invocation(X first,Y second){}
            static<X>void fresh(X value){invocation(value,1);}
            @SuppressWarnings("unchecked")static void raw(Box box){box.take("raw");box.pair(1,1);}
            public static void main(String[]args){
                Box<Number> box=new Box<Number>(1);box.take(2.0);box.pair(1,2.0);
                box.<Integer>take(null);new <Integer>Box<Number>(null);
                Box<Number> diamond=new Box<>(6);new Box<>(7);new Derived().take(10);
                proper(box,3);sameName(box,4);subtypeReceiver(box);raw(box);new Box("raw-constructor");fresh("fresh");
                Box<? super Integer> writable=box;writable.take(5);
            }
        }"#,false,version);
    }
}
