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
        "rusty-functional-decl-identity-{}-{stamp}-{}",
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
fn coinciding_actual_arguments_cannot_make_a_nonfunctional_declaration_functional() {
    let prefix="interface Q<T>{void m(T x);}interface R<S extends Number>{void m(S x);}interface QR<A,B extends Number,C>extends Q<A>,R<B>{}class GroundTarget{static void consume(QR<Integer,Integer,Void> value){}static void method(Integer value){}void test(){consume(";
    for version in [8,21] {
        for value in ["(Integer x)->{}", "GroundTarget::method"] {
            check(&format!("{prefix}{value});}}}}"),true,version);
        }
    }
}

#[test]
fn shared_symbolic_parameters_and_fixed_super_interfaces_still_form_sams() {
    let source=r#"interface Q<T>{void m(T x);}interface R<S extends Number>{void m(S x);}
        interface QR<T extends Number>extends Q<T>,R<T>{}
        interface Fixed extends Q<Integer>,R<Integer>{}
        public class GroundTarget{
            public static void main(String[]args){
                QR<Integer> generic=(Integer value)->System.out.println(value);
                Fixed fixed=(Integer value)->System.out.println(value+1);
                ((Q<Integer>)generic).m(5);((R<Integer>)generic).m(6);
                ((Q<Integer>)fixed).m(8);((R<Integer>)fixed).m(9);
            }
        }"#;
    for version in [8,21] {check(source,false,version);}
}
