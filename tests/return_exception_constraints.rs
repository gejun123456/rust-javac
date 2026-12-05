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
        "rusty-javac-return-exception-{}-{stamp}-{}",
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
fn return_constraints_also_constrain_invocation_exceptions() {
    for version in [8, 21] {
        check(r#"
public class ExceptionRoots {
    static class Envelope<E extends Exception>{<Z extends E>Z get()throws Z{return null;}}
    static<Z extends Throwable>Z throwable()throws Z{return null;}
    static<Z extends Exception>Z exception()throws Z{return null;}
    static<Z extends Throwable>Z[] array()throws Z{return null;}
    @SuppressWarnings("unchecked")
    static<Z extends Throwable>Z unsafe()throws Z{return (Z)(Throwable)new java.io.IOException();}
    static java.io.IOException handled()throws java.io.IOException{return throwable();}
    static<X extends Exception>X handledGeneric()throws X{return throwable();}
    public static void main(String[]args){
        Throwable a=throwable();Exception b=throwable();RuntimeException c=throwable();
        Throwable d=exception();Exception e=exception();RuntimeException f=exception();
        System.out.println(a==null && b==null && c==null && d==null && e==null && f==null);
        Object object=unsafe();Throwable thrown=unsafe();Exception checked=unsafe();
        System.out.println(object.getClass()==thrown.getClass() && thrown.getClass()==checked.getClass());
        try{RuntimeException bad=unsafe();throw new AssertionError(bad);}
        catch(ClassCastException expected){System.out.println("runtime");}
        try{System.out.println(handled()==null);}catch(java.io.IOException ex){throw new AssertionError(ex);}
        Exception generic=handledGeneric();System.out.println(generic==null);
        new Envelope<Exception>().get();
        Exception inherited=new Envelope<Exception>().get();System.out.println(inherited==null);
        Exception[] array=array();System.out.println(array==null);
    }
}
"#, false, version);
        for source in [
            "public class ExceptionRoots{static<Z extends Throwable>Z get()throws Z{return null;} static void test(){java.io.IOException x=get();}}",
            "public class ExceptionRoots{static<Z extends Exception>Z get()throws Z{return null;} static void test(){java.io.IOException x=get();}}",
            "public class ExceptionRoots{static<Z extends Exception>Z get()throws Z{return null;} static void test(){java.io.IOException x=((get()));}}",
            "public class ExceptionRoots{static<Z extends Throwable>Z get()throws Z{return null;} static java.io.IOException test(){return get();}}",
            "public class ExceptionRoots{static<Z extends Exception>Z get()throws Z{return null;} static<X extends Exception>void test(){X x=get();}}",
            "public class ExceptionRoots{static<Z extends java.io.IOException>Z get()throws Z{return null;} static void test(){Throwable x=get();}}",
        ] { check(source, true, version); }
    }
}

#[test]
fn failed_return_constraints_do_not_fall_back_to_object_bounded_variables() {
    for version in [8, 21] {
        check(r#"
public class ExceptionRoots {
    static class Box<T>{}
    static<I extends Box<T>,T>T get(I value){return null;}
    public static void main(String[]args){
        Integer value=get(new Box<Integer>());Object widened=get(new Box<Integer>());
        System.out.println(value==null && widened==null);
    }
}
"#,false,version);
        check("public class ExceptionRoots{static class Box<T>{} static<I extends Box<T>,T>T get(I value){return null;} static void test(){String value=get(new Box<Integer>());}}",true,version);
        check("public class ExceptionRoots{static class Box<T>{} static<I extends Box<T>,T>T get(I value){return null;} static String test(){return get(new Box<Integer>());}}",true,version);
    }
}
