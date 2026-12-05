use rusty_javac::{CompilerConfig, compile};
use std::sync::atomic::{AtomicU64, Ordering};
use std::{fs, path::PathBuf, process::Command, time::{SystemTime, UNIX_EPOCH}};
static NEXT_TEMP_DIR: AtomicU64 = AtomicU64::new(0);

fn check(source: &str, reject: bool) {
    let home = std::env::var_os("JAVA_HOME").expect("JAVA_HOME is required for javac comparison");
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let root = std::env::temp_dir().join(format!("rusty-javac-generic-followup-{}-{stamp}-{}", std::process::id(), NEXT_TEMP_DIR.fetch_add(1, Ordering::Relaxed)));
    fs::create_dir_all(&root).unwrap();
    let source_file = root.join("GenericFollowup.java");
    fs::write(&source_file, source).unwrap();
    let java = PathBuf::from(home).join("bin");
    let javac = Command::new(java.join("javac.exe")).args(["-encoding", "UTF-8", "-proc:none", "--release", "21", "-d"])
        .arg(root.join("javac")).arg(&source_file).output().unwrap();
    assert_eq!(!javac.status.success(), reject, "source: {source}\njavac: {}", String::from_utf8_lossy(&javac.stderr));
    let mut config = CompilerConfig::new();
    config.source_files = vec![source_file.to_string_lossy().into_owned()];
    config.output_dir = root.join("rust").to_string_lossy().into_owned();
    let result = compile(config);
    if reject { assert!(result.is_err(), "invalid Java was accepted"); }
    else {
        result.unwrap_or_else(|errors| panic!("{}", errors.join("\n")));
        let run = |directory: &str| {
            let out = Command::new(java.join("java.exe")).args(["-Xverify:all", "-cp"])
                .arg(root.join(directory)).arg("GenericFollowup").output().unwrap();
            assert!(out.status.success(), "JVM: {}", String::from_utf8_lossy(&out.stderr));
            out.stdout
        };
        assert_eq!(run("rust"), run("javac"));
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn specializing_class_variables_does_not_resolve_overload_ambiguity() {
    check("interface Test<T>{void f(T t);void f(String s);} class GenericFollowup {void m(Test<String> t){t.f(\"\");}}", true);
}

#[test]
fn raw_intersection_erasure_and_member_creation_keep_java_invocation_types() {
    check(r#"
public class GenericFollowup<X extends java.io.Serializable & Runnable> {
    class Member<T>{private T same(T t){return t;}}
    interface ShortInt {int apply(Short s);}
    void run(X x){((Runnable)x).run();}
    static <T>String choose(java.util.function.Supplier<T> s){return "supplier";}
    static <T>String choose(T t){return "object";}
    static String choose(Runnable r){return "runnable";}
    public static void main(String[] args){
        GenericFollowup raw=new GenericFollowup();
        try{raw.run("");throw new AssertionError();}catch(ClassCastException expected){}
        GenericFollowup<?> outer=new GenericFollowup();
        ShortInt call=(outer.new Member<Short>())::same;
        System.out.println(call.apply((short)77));
        System.out.println(choose((java.util.function.Supplier<String>)()->"x"));
    }
}
"#, false);
}

#[test]
fn member_types_cannot_mix_raw_and_parameterized_qualifiers() {
    for source in [
        "class Outer<T>{class Inner<U>{}} class GenericFollowup {Outer<String>.Inner bad;}",
        "class Outer<T>{class Inner<U>{}} class GenericFollowup {Outer.Inner<String> bad;}",
        "class Outer<T>{class Inner<U>{}} class GenericFollowup {Object m(){return (Outer<?>.Inner)null;}}",
        "class Outer<T>{class Inner<U>{}} class GenericFollowup {Object m(Outer raw){return raw.new Inner<String>();}}",
        "class Outer<T>{class Inner<U>{}} class GenericFollowup {Object m(){return new Outer.Inner<>();}}",
        "class Outer<T>{static class Nested<U>{}} class GenericFollowup {Outer<String>.Nested<Integer> bad;}",
        "class Outer<T>{static class Nested<U>{}} class GenericFollowup {Object f(Outer raw){return raw.new Nested<String>();}}",
        "class Outer<T>{class Inner<U>{}static class Nested{Inner field;}} class GenericFollowup {}",
        "class Outer<T>{class Inner<U>{}static class Nested{Inner<String> field;}} class GenericFollowup {}",
        "class Outer<T>{class Inner{}static class Nested{class Deep{Inner field;}}} class GenericFollowup {}",
        "class Outer<T>{static class Nested<U>{}} @java.lang.annotation.Target(java.lang.annotation.ElementType.TYPE_USE) @interface A{} class GenericFollowup {Outer<String>.@A Nested bad;}",
    ] { check(source, true); }
}

#[test]
fn raw_and_parameterized_member_types_keep_legal_static_and_nongeneric_members() {
    check(r#"
public class GenericFollowup<T> {
    class Inner<U>{U value;Inner(U value){this.value=value;}}
    class Plain{}
    static class Nested<V>{}
    @java.lang.annotation.Target(java.lang.annotation.ElementType.TYPE_USE) @interface TA{}
    GenericFollowup<String>.@TA Nested<Integer> annotatedStatic;
    static class Derived extends GenericFollowup<String>{Inner<Integer> value;}
    static class Nongeneric {class Member<V>{}static class Holder{Member<String> value;}}
    static class RawQualified {GenericFollowup.Inner value;}
    java.util.Map.Entry<String,Integer> platformEntry;
    public static void main(String[] args){
        GenericFollowup<String> outer=new GenericFollowup<String>();
        GenericFollowup<String>.Inner<Integer> typed=outer.new Inner<Integer>(7);
        GenericFollowup rawOuter=outer;
        GenericFollowup.Inner raw=rawOuter.new Inner(8);
        GenericFollowup<String>.Plain plain=outer.new Plain();
        GenericFollowup.Nested<String> nested=new GenericFollowup.Nested<String>();
        System.out.println(typed.value+":"+raw.value+":"+(plain!=null)+":"+(nested!=null));
    }
}
"#, false);
}
