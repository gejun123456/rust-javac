use rusty_javac::{CompilerConfig, compile};
use std::{
    fs,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
};
static NEXT: AtomicU64 = AtomicU64::new(0);
fn check(source: &str, accepted: bool, runtime: bool) {
    for (version, variable) in [(8, "JAVA8_HOME"), (21, "JAVA_HOME")] {
        let root = std::env::temp_dir().join(format!(
            "rust-boxed-generic-conversion-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(root.join("javac")).unwrap();
        let file = root.join("Probe.java");
        fs::write(&file, source).unwrap();
        let home = PathBuf::from(std::env::var_os(variable).unwrap());
        let reference = Command::new(home.join("bin/javac.exe"))
            .args([
                "-J-Duser.language=en",
                "-J-Duser.country=US",
                "-proc:none",
                "-XDrawDiagnostics",
                "-d",
            ])
            .arg(root.join("javac"))
            .arg(&file)
            .output()
            .unwrap();
        assert_eq!(
            reference.status.success(),
            accepted,
            "native{version}: {}\n{source}",
            String::from_utf8_lossy(&reference.stderr)
        );
        let mut config = CompilerConfig::new();
        config.java_version = version;
        config.source_files = vec![file.to_string_lossy().into_owned()];
        config.output_dir = root.join("rust").to_string_lossy().into_owned();
        let result = compile(config);
        assert_eq!(
            result.is_ok(),
            accepted,
            "Rust{version}: {result:?}\n{source}"
        );
        if runtime {
            let mut values = Vec::new();
            for compiler in ["javac", "rust"] {
                let run = Command::new(home.join("bin/java.exe"))
                    .args(["-Xverify:all", "-cp"])
                    .arg(root.join(compiler))
                    .arg("Probe")
                    .output()
                    .unwrap();
                assert!(
                    run.status.success(),
                    "{compiler} Java{version}: {}",
                    String::from_utf8_lossy(&run.stderr)
                );
                values.push(run.stdout);
            }
            assert_eq!(values[0], values[1]);
        }
        fs::remove_dir_all(root).unwrap();
    }
}
#[test]
fn boxing_preserves_generic_supertype_arguments_for_fields_locals_returns_and_calls() {
    for source in [
        "class Probe {Comparable<Short> field=1;}",
        "class Probe {void f(int value){Comparable<Short> local=value;}}",
        "class Probe {static Comparable<Short> f(int value){return value;}}",
        "class Probe {void take(Comparable<Short> value){}void f(int value){take(value);}}",
        "class Probe {static Comparable<Byte> f(){return 127;}}",
        "class Probe {static Comparable<? super Short> f(int value){return value;}}",
    ] {
        check(source, false, false);
    }
}
#[test]
fn primitive_boxing_casts_cannot_discard_provably_distinct_generic_arguments() {
    for source in [
        "class Probe {static Comparable<Short> f(int value){return (Comparable<Short>)value;}}",
        "class Probe {static Comparable<Long> f(int value){return (Comparable<Long>)value;}}",
        "class Probe {static Comparable<Integer> f(short value){return (Comparable<Integer>)value;}}",
    ] {
        check(source, false, false);
    }
}
#[test]
fn legal_boxing_wildcards_raw_targets_and_exact_casts_keep_runtime_behavior() {
    check(
        r#"class Probe {
static Comparable<Integer> box(int value){return value;}
static Comparable<? extends Number> upper(int value){return value;}
static Comparable<? super Integer> lower(int value){return value;}
static Comparable<?> any(int value){return value;}
static Comparable raw(int value){return value;}
static Comparable<Integer> cast(int value){return (Comparable<Integer>)value;}
public static void main(String[]args){
System.out.println(box(3).compareTo(4));System.out.println(lower(3).compareTo(4));
System.out.println(upper(3));System.out.println(any(3));System.out.println(raw(3));
System.out.println(cast(3).compareTo(4));}}
"#,
        true,
        true,
    );
    check(
        "class Probe {Byte value=127;Character letter=65;Long wide=12L;Float real=3F;}",
        true,
        false,
    );
}
