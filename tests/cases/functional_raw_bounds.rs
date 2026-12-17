use rusty_javac::{CompilerConfig, compile};
use std::{
    fs,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

static NEXT: AtomicU64 = AtomicU64::new(0);

fn check(source: &str, reject: bool, version: u32) {
    check_runtime(source, reject, version, None);
}

fn check_runtime(source: &str, reject: bool, version: u32, failure: Option<&str>) {
    let home = std::env::var_os(if version == 8 {
        "JAVA8_HOME"
    } else {
        "JAVA_HOME"
    })
    .unwrap();
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "rusty-functional-raw-bounds-{}-{stamp}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(root.join("javac")).unwrap();
    let file = root.join("GroundTarget.java");
    fs::write(&file, source).unwrap();
    let bin = PathBuf::from(home).join("bin");
    let mut command = Command::new(bin.join("javac.exe"));
    command.args(["-encoding", "UTF-8", "-proc:none"]);
    if version == 8 {
        command.args(["-source", "8", "-target", "8"]);
    } else {
        command.args(["--release", &version.to_string()]);
    }
    let reference = command
        .arg("-d")
        .arg(root.join("javac"))
        .arg(&file)
        .output()
        .unwrap();
    assert_eq!(
        !reference.status.success(),
        reject,
        "source: {source}\njavac: {}",
        String::from_utf8_lossy(&reference.stderr)
    );
    let mut config = CompilerConfig::new();
    config.java_version = version;
    config.source_files = vec![file.to_string_lossy().into_owned()];
    config.output_dir = root.join("rust").to_string_lossy().into_owned();
    let result = compile(config);
    if reject {
        assert!(result.is_err(), "invalid Java accepted: {source}");
    } else {
        result.unwrap_or_else(|errors| panic!("source: {source}\n{}", errors.join("\n")));
        let run = |directory: &str| {
            let output = Command::new(bin.join("java.exe"))
                .args(["-Xverify:all", "-cp"])
                .arg(root.join(directory))
                .arg("GroundTarget")
                .output()
                .unwrap();
            if let Some(failure) = failure {
                assert!(!output.status.success() && String::from_utf8_lossy(&output.stderr).contains(failure), "{directory} JVM: {}", String::from_utf8_lossy(&output.stderr));
            } else {
                assert!(output.status.success(), "{directory} JVM: {}", String::from_utf8_lossy(&output.stderr));
            }
            output.stdout
        };
        assert_eq!(run("rust"), run("javac"), "source: {source}");
    }
    fs::remove_dir_all(root).unwrap();
}


#[test]
fn class_type_argument_bounds_require_subtyping_without_unchecked_conversion() {
    for version in [8,21] {
        for source in [
            "class A<T>{}class B<X>extends A<X>{}class I<E extends A<E>>{}class GroundTarget{I<B> value;}",
            "class I<T extends Comparable<T>>{}class GroundTarget{I<Comparable> value;}",
            "class I<T extends java.util.List<?>>{}class GroundTarget{I<java.util.List> value;}",
            "class I<T extends java.util.List<String>>{}class GroundTarget{I<java.util.ArrayList> value;}",
            "class Raw extends java.util.ArrayList{}class I<T extends java.util.List<String>>{}class GroundTarget{I<Raw> value;}",
            "class I<T extends java.util.List<String>>{}class GroundTarget{I<? super java.util.List> value;}",
            "class A<T>{}class B<X>extends A<X>{}interface I<E extends A<E>>{void accept(E e);}class GroundTarget{<E extends A<E>>void take(I<E>x){}void f(){take((B b)->{});}}",
        ] {check(source,true,version);}
    }
}

#[test]
fn upper_wildcards_and_unchecked_method_invocations_keep_their_distinct_rules() {
    let source=r#"class A<T>{}class B<X>extends A<X>{}class Good extends A<Good>{}interface Fn<E extends A<E>>{void accept(E value);}class I<T extends java.util.List<String>>{}class RawBound<T extends java.util.List>{}
        public class GroundTarget{
            I<?> any;I<? extends java.util.List> upper;I<java.util.ArrayList<String>> exact;RawBound<java.util.List> rawBound;
            static<E extends A<E>>void take(E value){}
            static void test(B value){take(value);GroundTarget.<B>take(value);}
            public static void main(String[]args){test(new B());System.out.println("raw invocation");Fn<Good> function=(Good value)->System.out.println(value.getClass().getSimpleName());function.accept(new Good());}
        }"#;
    for version in [8,21] {check(source,false,version);}
}

#[test]
fn source_enum_and_parameterized_subclasses_prove_proper_bounds_before_member_bodies() {
    let source=r#"class Box<T extends Enum<T>>{}class C<T extends Comparable<T>>{}
        public class GroundTarget{
            Box<Color> before;C<Value> value;
            enum Color{A,B}
            static class Value implements Comparable<Value>{public int compareTo(Value other){return 0;}}
            public static void main(String[]args){System.out.println(Color.B.name());}
        }"#;
    for version in [8,21] {check(source,false,version);}
}

#[test]
fn diamond_can_use_unchecked_arguments_without_making_a_raw_bound_witness() {
    let source=r#"class Box<T extends java.util.List<String>>{Box(T value){}}
        public class GroundTarget{public static void main(String[]args){Box<?> value=new Box<>(new java.util.ArrayList());System.out.println(value!=null);}}"#;
    for version in [8,21] {check(source,false,version);}
}
