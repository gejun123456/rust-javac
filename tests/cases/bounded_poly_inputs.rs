use rusty_javac::{CompilerConfig, compile};
use std::{fs, path::PathBuf, process::Command, sync::atomic::{AtomicU64,Ordering}};
static NEXT:AtomicU64=AtomicU64::new(0);

fn check(source:&str,valid:bool,version:u32) {
    let dir=std::env::temp_dir().join(format!("javac-bounded-poly-input-{}-{}",std::process::id(),NEXT.fetch_add(1,Ordering::Relaxed)));
    fs::create_dir_all(&dir).unwrap();let file=dir.join("BoundedPolyInputs.java");fs::write(&file,source).unwrap();
    let jdk=PathBuf::from(std::env::var_os("JAVA_HOME").expect("JAVA_HOME required"));
    let out=dir.join("javac");fs::create_dir_all(&out).unwrap();
    let oracle=Command::new(jdk.join("bin/javac.exe")).args(["-proc:none","--release",&version.to_string(),"-d"])
        .arg(&out).arg(&file).output().unwrap();
    assert_eq!(oracle.status.success(),valid,"oracle: {}\n{source}",String::from_utf8_lossy(&oracle.stderr));
    let mut config=CompilerConfig::new();config.java_version=version;config.source_files=vec![file.to_string_lossy().into_owned()];
    config.output_dir=dir.join("rust").to_string_lossy().into_owned();let result=compile(config);
    assert_eq!(result.is_ok(),valid,"Rust: {result:?}\n{source}");
    if valid {
        let mut logs=Vec::new();
        for compiler in ["javac","rust"] {
            let run=Command::new(jdk.join("bin/java.exe")).args(["-Xverify:all","-cp"]).arg(dir.join(compiler)).arg("BoundedPolyInputs").output().unwrap();
            assert!(run.status.success(),"{compiler}: {}",String::from_utf8_lossy(&run.stderr));logs.push(run.stdout);
        }
        assert_eq!(logs[0],logs[1]);
    }
    fs::remove_dir_all(dir).unwrap();
}


#[test]
fn nested_invocations_infer_intersections_from_result_bounds_and_reference_inputs() {
    for version in [8,21] {
        check(r#"public class BoundedPolyInputs {
            interface Signed{}interface Word{}static class Both implements Signed,Word{}
            @SuppressWarnings("unchecked")static<S extends Signed>S signed(int offset){return (S)new Both();}
            @SuppressWarnings("unchecked")static<W extends Word>W read(Word word,String name){return (W)word;}
            static<W extends Word>W read(int offset,String name){throw new AssertionError();}
            static<R extends Word>R test(){return read(signed(10),"ok");}
            public static void main(String[]args){Word word=test();System.out.println(word instanceof Both);}
        }"#,true,version);
        check("class BoundedPolyInputs{interface Signed{}interface Word{}static<S extends Signed>S signed(int n){return null;}static void take(Word w){}void test(){take(BoundedPolyInputs.<Signed>signed(10));}}",false,version);
        check("class BoundedPolyInputs{interface Signed{}interface Word{}static<S extends Signed>S same(S s){return s;}static void take(Word w){}void test(Signed s){take(same(s));}}",false,version);
        check("class BoundedPolyInputs{interface Signed{}interface Word{}static void take(Word w){}<S extends Signed>void test(S s){take(s);}}",false,version);
        check("class BoundedPolyInputs{interface Signed{}interface Word{}static<S extends Signed>S same(S s){return s;}static void take(Word w){}<S extends Signed>void test(S s){take(same(s));}}",false,version);
    }
}
