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
        "rusty-javac-explicit-poly-result-targets-{}-{stamp}-{}",
        std::process::id(),
        NEXT_TEMP_DIR.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&root).unwrap();
    let source_file = root.join("ExplicitPolyResultTargets.java");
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
                .arg("ExplicitPolyResultTargets")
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
fn explicit_reference_results_keep_boxing_and_primitive_assignment_contexts(){for version in [8,21]{check(r#"
public class ExplicitPolyResultTargets {
 interface Fn<T,U>{T apply(U value);}
 static<T,U>T exec(Fn<T,U> f,U value){return f.apply(value);}
 static {int n=ExplicitPolyResultTargets.<Integer,Integer>exec((Integer x)->x+1,2);System.out.println(n);}
 void run(){final int offset=3;int a=ExplicitPolyResultTargets.<Integer,Integer>exec((Integer x)->x+offset,4);Number b=ExplicitPolyResultTargets.<Integer,Integer>exec((Integer x)->x+1,4);Object c=ExplicitPolyResultTargets.<String,Integer>exec((Integer x)->"n"+x,5);System.out.println(a+":"+b+":"+c);}
 public static void main(String[]args){new ExplicitPolyResultTargets().run();}
}
"#,false,version);}}
#[test]
fn explicit_type_arguments_still_reject_wrong_lambda_and_assignment_results(){for version in [8,21]{check(r#"public class ExplicitPolyResultTargets{interface Fn<T,U>{T f(U x);}static<T,U>T exec(Fn<T,U>f,U x){return f.f(x);}int bad(){return ExplicitPolyResultTargets.<Integer,Integer>exec((Integer x)->"bad",1);}}"#,true,version);check(r#"public class ExplicitPolyResultTargets{interface Fn<T,U>{T f(U x);}static<T,U>T exec(Fn<T,U>f,U x){return f.f(x);}int bad(){return ExplicitPolyResultTargets.<String,Integer>exec((Integer x)->"bad",1);}}"#,true,version);check(r#"public class ExplicitPolyResultTargets{interface Fn<T,U>{T f(U x);}static<T,U>T exec(Fn<T,U>f,U x){return f.f(x);}String bad(){return ExplicitPolyResultTargets.<Integer,Integer>exec((Integer x)->x,1);}}"#,true,version);}}
