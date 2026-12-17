use rusty_javac::{CompilerConfig, compile};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

static NEXT_DIRECTORY: AtomicU64 = AtomicU64::new(0);

const PROVIDER: &str = r#"package pack;public class PrivateProvider {
    private class P{}
    public static class Box<T>{T value;Box(T value){this.value=value;}public T get(int index){return value;}}
    public P p=new P();public P[] values=new P[1];
    public java.util.Vector<P> items=new java.util.Vector<P>();
    public Box<P> box=new Box<P>(p);
    public Box<P[]> arrays=new Box<P[]>(null);
    public Box<P[]> nonnullArrays=new Box<P[]>(values);
    public PrivateProvider(){items.add(p);}
    public P direct(){return p;}public void take(P value){}
    public <T>T generic(){return null;}
}"#;

fn directory() -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "rust-private-cast-{}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
        NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&path).unwrap();
    path
}
fn rust(file: &Path, output: &Path, version: u32) -> Result<(), Vec<String>> {
    fs::create_dir_all(output).unwrap();
    let mut config = CompilerConfig::new();
    config.java_version = version;
    config.source_files = vec![file.to_string_lossy().into_owned()];
    config.output_dir = output.to_string_lossy().into_owned();
    config.classpath = vec![config.output_dir.clone()];
    compile(config)
}
fn home(version: u32) -> Option<PathBuf> {
    (if version == 8 {
        std::env::var_os("JAVA8_HOME").or_else(|| std::env::var_os("JAVA_HOME"))
    } else {
        std::env::var_os("JAVA_HOME")
    })
    .map(PathBuf::from)
}
fn javac(home: &Path, file: &Path, output: &Path, version: u32) -> bool {
    fs::create_dir_all(output).unwrap();
    let mut command = Command::new(home.join("bin/javac.exe"));
    command.args(["-proc:none"]);
    if version == 8 && std::env::var_os("JAVA8_HOME").is_some() {
        command.args(["-source", "8", "-target", "8"]);
    } else {
        command.args(["--release", &version.to_string()]);
    }
    command
        .arg("-cp")
        .arg(output)
        .arg("-d")
        .arg(output)
        .arg(file)
        .output()
        .unwrap()
        .status
        .success()
}
fn run(home: &Path, output: &Path, class: &str) -> Vec<u8> {
    let result = Command::new(home.join("bin/java.exe"))
        .args(["-Xverify:all", "-cp"])
        .arg(output)
        .arg(class)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{class}: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    result.stdout
}

#[test]
fn implicit_generic_cast_access_matches_the_target_and_jvm_return_descriptor() {
    for version in [8, 21] {
        let dir = directory();
        let provider = dir.join("PrivateProvider.java");
        fs::write(&provider, PROVIDER).unwrap();
        let output = dir.join("rust");
        rust(&provider, &output, version).unwrap();
        let jdk = home(version);
        let reference = dir.join("javac");
        if let Some(home) = &jdk {
            assert!(javac(home, &provider, &reference, version));
        }
        for (index, (statement, accepted, direct_runtime)) in [
            ("a.p=a.items.get(0);", false, false),
            ("a.p=a.box.get(0);", false, false),
            ("a.p=(a.box.get(0));", false, false),
            ("a.p=true?a.box.get(0):a.direct();", false, false),
            ("a.take(a.box.get(0));", false, false),
            ("a.values[0]=a.box.get(0);", false, false),
            ("a.p=a.generic();", false, false),
            ("a.values=a.arrays.get(0);", true, true),
            ("a.box.get(0).toString();", false, false),
            ("Object value=a.box.get(0);", true, false),
            ("Object value=true?a.box.get(0):a.p;", true, false),
            ("a.p=a.p;", true, true),
            ("Object value=a.direct();", true, true),
            ("a.p=a.direct();", true, true),
            ("a.items.get(0);", true, true),
            ("Object value=(Object)a.items.get(0);", true, true),
            ("a.take(a.direct());", true, true),
            ("a.p=null;", true, true),
            ("a.p=true?a.direct():a.p;", true, true),
        ]
        .into_iter()
        .enumerate()
        {
            let class = format!("PrivateUse{index}");
            let file = dir.join(format!("{class}.java"));
            fs::write(&file,format!("public class {class}{{public static void main(String[]args){{pack.PrivateProvider a=new pack.PrivateProvider();{statement}System.out.println(a.p!=null);}}}}")).unwrap();
            let result = rust(&file, &output, version);
            assert_eq!(
                result.is_ok(),
                accepted,
                "{version} {statement}: {result:?}"
            );
            if !accepted && !statement.contains("toString") {
                assert!(
                    result
                        .as_ref()
                        .unwrap_err()
                        .iter()
                        .any(|error| error.contains("implicit cast")),
                    "{statement}: {result:?}"
                );
            }
            if let Some(home) = &jdk {
                assert_eq!(
                    javac(home, &file, &reference, version),
                    accepted,
                    "{version} {statement}"
                );
                if accepted {
                    let expected = run(home, &reference, &class);
                    if direct_runtime {
                        assert_eq!(run(home, &output, &class), expected);
                    }
                }
            }
        }
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn inaccessible_generic_results_execute_through_accessible_contexts() {
    for version in [8, 21] {
        let dir = directory();
        let provider = dir.join("PrivateProvider.java");
        let client = dir.join("PrivateContext.java");
        fs::write(&provider, PROVIDER).unwrap();
        fs::write(
            &client,
            r#"public class PrivateContext {
            static void accept(Object value){if(value==null)throw new AssertionError();}
            static void test(boolean flag){
                pack.PrivateProvider a=new pack.PrivateProvider();
                Object first=a.items.get(0);Object second=(a.items.get(0));
                Object third=flag?a.items.get(0):a.direct();
                Object arrayObject=a.nonnullArrays.get(0);Object[] arrayValue=a.nonnullArrays.get(0);
                accept(a.nonnullArrays.get(0));
                if(arrayObject!=arrayValue||arrayValue.length!=1)throw new AssertionError();
                if(first!=a.p||first!=second||first!=third)throw new AssertionError();
                System.out.println(first==third);
            }
            public static void main(String[] args){test(true);test(false);}
        }"#,
        )
        .unwrap();
        let output = dir.join("rust");
        rust(&provider, &output, version).unwrap();
        rust(&client, &output, version).unwrap();
        if let Some(home) = home(version) {
            let reference = dir.join("javac");
            assert!(javac(&home, &provider, &reference, version));
            assert!(javac(&home, &client, &reference, version));
            assert_eq!(
                run(&home, &output, "PrivateContext"),
                run(&home, &reference, "PrivateContext")
            );
        }
        fs::remove_dir_all(dir).unwrap();
    }
}
