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
        "rusty-javac-exception-bounds-{}-{stamp}-{}",
        std::process::id(),
        NEXT_TEMP_DIR.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&root).unwrap();
    let source_file = root.join("ExceptionRoots.java");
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
                .arg("ExceptionRoots")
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
fn receiver_bounds_of_unbound_thrown_variables_are_instantiated() {
    for version in [8,21] {
        check(r#"
public class ExceptionRoots {
    interface Source<E extends Exception & java.io.Serializable>{void get()throws E;}
    static<E extends Exception & java.io.Serializable>Source<E> source(Source<E> value){return value;}
    static class Envelope<E extends Exception>{
        <Z extends E>Z get()throws Z{return null;}
        <Y extends E,Z extends Y>Z chain()throws Z{return null;}
    }
    static class Shadow<E extends Exception>{<E extends Exception>E get()throws E{return null;}}
    static<X extends Exception>void declared(Envelope<X> value)throws X{value.get();value.chain();}
    static<Z extends Exception & java.io.Serializable>Z serial()throws Z{return null;}
    static<Z extends Throwable & java.io.Serializable>Z throwableSerial()throws Z{return null;}
    static<Y extends Throwable,Z extends Y>Z from(Y witness)throws Z{return null;}
    public static void main(String[]args){
        new Shadow<java.io.IOException>().get();
        new Envelope<Exception>().get();new Envelope<Exception>().chain();
        new Envelope<RuntimeException>().get();
        new Envelope<RuntimeException>().chain();
        System.out.println(serial()==null);
        source(()->{}).get();
        Exception redundant=throwableSerial();System.out.println(redundant==null);
        try{Exception constrained=from(new java.io.IOException());System.out.println(constrained==null);}
        catch(java.io.IOException ex){throw new AssertionError(ex);}
        Exception value=new Envelope<Exception>().get();System.out.println(value==null);
        try{new Envelope<java.io.IOException>().get();new Envelope<java.io.IOException>().chain();}
        catch(java.io.IOException ex){throw new AssertionError(ex);}
        try{declared(new Envelope<java.io.IOException>());}
        catch(java.io.IOException ex){throw new AssertionError(ex);}
    }
}
"#,false,version);
        for source in [
            "public class ExceptionRoots{static class Envelope<E extends Exception>{<Z extends E>Z get()throws Z{return null;}} static void test(){new Envelope<java.io.IOException>().get();}}",
            "public class ExceptionRoots{static class Shadow<E extends Exception>{<E extends java.io.IOException>E get()throws E{return null;}}static void test(){new Shadow<RuntimeException>().get();}}",
            "public class ExceptionRoots{static class Envelope<E extends Exception>{<Y extends E,Z extends Y>Z get()throws Z{return null;}} static void test(){new Envelope<java.io.IOException>().get();}}",
            "public class ExceptionRoots{static class Envelope<E extends Exception>{<Z extends E>Z get()throws Z{return null;}} static<X extends Exception>void test(Envelope<X> value){value.get();}}",
            "public class ExceptionRoots{static class Envelope<E extends Exception>{<Y extends E,Z extends Y>Z get()throws Z{return null;}} static<X extends Exception>void test(Envelope<X> value){value.get();}}",
            "public class ExceptionRoots{interface Source<E extends Exception & java.io.Serializable>{void get()throws E;} static<E extends Exception & java.io.Serializable>Source<E> source(Source<E>value){return value;} static void test(){source(()->{throw new java.io.IOException();}).get();}}",
        ] { check(source,true,version); }
    }
}

#[test]
fn return_target_projects_dependent_container_upper_bounds() {
    for version in [8,21] {
        check(r#"import java.util.*;public class ExceptionRoots {
            static<T,E extends List<T>>E typedNull(){return null;}
            static<T,E extends Iterable<T>>E iterableNull(){return null;}
            interface Strings extends Iterable<String>{}
            static<X extends Number>void lexical(){ArrayList<X> value=typedNull();}
            static<T extends Number>void sameName(){ArrayList<T> value=typedNull();}
            public static void main(String[]args){
                ArrayList<String> value=typedNull();Strings strings=iterableNull();
                List<? super Integer> writable=typedNull();List<?> unknown=typedNull();
                lexical();sameName();System.out.println(value==null&&strings==null);
            }
        }"#,false,version);
        for source in [
            "import java.util.*;class ExceptionRoots{static<T,E extends List<T>>E typedNull(T witness){return null;}void f(){ArrayList<String> value=typedNull(1);}}",
            "import java.util.*;class ExceptionRoots{static<T extends Number,E extends List<T>>E typedNull(){return null;}void f(){ArrayList<String> value=typedNull();}}",
        ] {check(source,true,version);}
    }
}
