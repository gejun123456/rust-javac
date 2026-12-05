use rusty_javac::{CompilerConfig, compile};
use std::sync::atomic::{AtomicU64, Ordering};
static NEXT_TEMP_DIR: AtomicU64 = AtomicU64::new(0);
use std::{fs, path::PathBuf, process::Command, time::{SystemTime, UNIX_EPOCH}};

fn check(source: &str, reject: bool, version: u32) {
    let home = std::env::var_os("JAVA_HOME").expect("JAVA_HOME is required for javac comparison");
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let root = std::env::temp_dir().join(format!("rusty-javac-raw-inference-{}-{stamp}-{}", std::process::id(), NEXT_TEMP_DIR.fetch_add(1, Ordering::Relaxed)));
    fs::create_dir_all(&root).unwrap();
    let source_file = root.join("RawInference.java");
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
                .arg(root.join(directory)).arg("RawInference").output().unwrap();
            assert!(out.status.success(), "JVM: {}", String::from_utf8_lossy(&out.stderr));
            out.stdout
        };
        assert_eq!(run("rust"), run("javac"));
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn raw_arguments_preserve_existing_invariant_inference_constraints() {
    for version in [8, 21] {
        check(r#"
import java.util.*;
public class RawInference {
    static class Box<T>{T value;Box(T value){this.value=value;}void set(T value){this.value=value;}T get(){return value;}}
    static<T>List<T> keep(List<T> values,T value){return values;}
    static<T>T choose(T first,T second){return first;}
    public static void main(String[] args){
        Box<String> typed=new Box<String>("value");Box raw=new Box("raw");
        List<Box<String>> values=keep(Arrays.asList(typed),raw);System.out.println(values.get(0).get().length());
        choose(typed,raw).set(7);System.out.println(raw.get());
    }
}
"#,false,version);
        check(r#"
import java.util.*;
class RawInference {
    static<T>void keep(List<T> values,T value){}
    void test(List<String> strings){keep(strings,23);}
}
"#,true,version);
    }
}
