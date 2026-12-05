use rusty_javac::{compile, CompilerConfig};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
};
static NEXT: AtomicU64 = AtomicU64::new(0);

fn check(source: &str) {
    for (version, key) in [(8, "JAVA8_HOME"), (21, "JAVA_HOME")] {
        let home =
            PathBuf::from(std::env::var_os(key).expect("JAVA8_HOME and JAVA_HOME are required"));
        let directory = std::env::temp_dir().join(format!(
            "rust-local-slot-scopes-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(directory.join("javac")).unwrap();
        let file = directory.join("Probe.java");
        fs::write(&file, source).unwrap();
        for debug_locals in [false, true] {
            let mut javac = Command::new(home.join("bin/javac.exe"));
            javac.args(["-encoding", "UTF-8", "-proc:none"]);
            if version == 21 {
                javac.args(["--release", "21"]);
            }
            if debug_locals {
                javac.arg("-g");
            }
            let reference = javac
                .arg("-d")
                .arg(directory.join("javac"))
                .arg(&file)
                .output()
                .unwrap();
            assert!(
                reference.status.success(),
                "{}",
                String::from_utf8_lossy(&reference.stderr)
            );
            let mut config = CompilerConfig::new();
            config.java_version = version;
            config.debug_locals = debug_locals;
            config.source_files = vec![file.to_string_lossy().into_owned()];
            config.output_dir = directory.join("rust").to_string_lossy().into_owned();
            compile(config).unwrap_or_else(|errors| panic!("{}", errors.join("\n")));
            let run = |classes: &Path| {
                let output = Command::new(home.join("bin/java.exe"))
                    .args(["-Xverify:all", "-cp"])
                    .arg(classes)
                    .arg("Probe")
                    .output()
                    .unwrap();
                assert!(
                    output.status.success(),
                    "{}",
                    String::from_utf8_lossy(&output.stderr)
                );
                assert!(output.stderr.is_empty());
                output.stdout
            };
            assert_eq!(
                run(&directory.join("rust")),
                run(&directory.join("javac")),
                "Java {version}, debug_locals={debug_locals}"
            );
        }
        fs::remove_dir_all(directory).unwrap();
    }
}

#[test]
fn completed_try_and_lexical_blocks_reuse_slots_for_raw_npe_messages() {
    check(
        r#"class Holder {int[] data=null;}
public class Probe {
    public static void main(String[] args) {
        int[] array=null; int index=0;
        try {int value=array[index=7];} catch(Exception error) {System.out.println(error);}
        try {Holder value=new Holder();int result=value.data[index=7];} catch(Exception error) {System.out.println(error);}
        try {Holder value=new Holder();int result=value.data[index=7];} catch(Exception error) {System.out.println(error);}
        {long wide=1;System.out.println(wide);}
        {Holder value=new Holder();try {int result=value.data[0];} catch(Exception error) {System.out.println(error);}}
        System.out.println(index);
    }
}"#,
    );
}

#[test]
fn scope_reuse_keeps_finally_return_resource_cleanup_and_outer_values_live() {
    check(
        r#"class Resource implements AutoCloseable {public void close(){System.out.println("closed");}}
public class Probe {
    static long f(boolean fail) {
        long outer=40;
        try {try(Resource resource=new Resource()) {if(fail)throw new RuntimeException();return outer+2;}}
        catch(RuntimeException error){return outer+3;}
        finally {System.out.println(outer);}
    }
    public static void main(String[] args) {
        System.out.println(f(false));System.out.println(f(true));
        long outer=50;
        try {long local=outer+1;System.out.println(local);}finally {System.out.println(outer);}
        {double wide=2.5;System.out.println(wide);} {int narrow=3;System.out.println(narrow);}
        System.out.println(outer);
    }
}"#,
    );
}
