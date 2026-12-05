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
fn generic_factories_receive_parameterized_targets_before_outer_inference_is_frozen() {
    let prefix=r#"public class RigidTypeVariables{static class Box<T>{final T value;Box(T value){this.value=value;}}static<T>Box<T>nil(){return new Box<T>(null);}static<T>Box<T>cons(T value,Box<T>tail){return new Box<T>(value);}static<A,B extends A>A choose(A a,B b){return a;}static<A,B extends A>B get(Box<A>a,Box<B>b){return b.value;}static<T>Box<T>same(Box<T>box){return box;}static void accept(Box<String>x){}static<T>Box<T>proper(Box<T>x){return same(x);}"#;
    for version in [8,21] {
        for body in [r#"Box<String>one=cons("one",nil());System.out.println(one.value);"#,r#"choose(cons("two",nil()),nil());"#,r#"choose(nil(),cons("three",nil()));"#,r#"String result=get(cons("four",nil()),nil());System.out.println(result);"#,r#"System.out.println(get(cons("five",nil()),nil()));"#] {
            check(&format!("{prefix}public static void main(String[]args){{{body}}}}}"),false,version);
        }
        for body in [r#"void bad(Box<Integer>x){accept(same(x));}"#,r#"void bad(){Box<Integer>x=cons("bad",nil());}"#] {
            check(&format!("{prefix}{body}}}"),true,version);
        }
    }
}

#[test]
fn factory_targets_do_not_fix_free_thrown_variables_to_checked_upper_bounds() {
    let source=r#"public class RigidTypeVariables{
        interface MyInt<T,E extends Exception>{}
        <T,E extends Exception>T f(MyInt<T,E> g)throws java.io.IOException,E{return null;}
        <T,E extends Exception>T lists(java.util.List<E> g)throws java.io.IOException,E{return null;}
        static<T>T any(){return null;}
        static<T>java.util.List<T>nil(){return null;}
        static<T>void when(T value){}
        void good()throws java.io.IOException{when(f(any()));when(lists(nil()));}
        public static void main(String[]args)throws Exception{new RigidTypeVariables().good();System.out.println("ok");}
    }"#;
    for version in [8,21]{check(source,false,version);}
}
