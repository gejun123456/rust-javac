use rusty_javac::{compile, CompilerConfig};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
};

static NEXT: AtomicU64 = AtomicU64::new(0);
const SOURCE: &str = r#"public class Probe {
    static void parameter(String[] input) {
        try { System.out.println(input.length); }
        catch (NullPointerException error) { System.out.println(error.getMessage()); }
    }
    public static void main(String[] args) {
        parameter(null);
        String[] values=null;
        try { System.out.println(values.length); }
        catch (NullPointerException error) { System.out.println(error.getMessage()); }
    }
}
interface Holder { class Nested { static void touch(int value) { System.out.println(value); } } }
"#;

fn check_attributes(home: &Path, path: &Path, locals: bool) {
    let output = Command::new(home.join("bin/javap.exe"))
        .arg("-v")
        .arg(path)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("SourceFile:"), "missing SourceFile: {path:?}");
    assert!(
        text.contains("LineNumberTable:"),
        "missing LineNumberTable: {path:?}"
    );
    assert_eq!(text.contains("LocalVariableTable:"), locals, "{path:?}");
}

fn run(home: &Path, classes: &Path) -> Vec<u8> {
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
    assert!(
        output.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}

#[test]
fn default_and_full_debug_match_javac_metadata_and_raw_npe_messages_including_incremental_mode_changes(
) {
    for (version, key) in [(8, "JAVA8_HOME"), (21, "JAVA_HOME")] {
        let home =
            PathBuf::from(std::env::var_os(key).expect("JAVA8_HOME and JAVA_HOME are required"));
        let directory = std::env::temp_dir().join(format!(
            "rust-debug-metadata-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(directory.join("javac")).unwrap();
        let file = directory.join("Probe.java");
        fs::write(&file, SOURCE).unwrap();
        for locals in [false, true, false, true] {
            let mut reference = Command::new(home.join("bin/javac.exe"));
            reference.args(["-encoding", "UTF-8", "-proc:none"]);
            if version == 21 {
                reference.args(["--release", "21"]);
            }
            if locals {
                reference.arg("-g");
            }
            let output = reference
                .arg("-d")
                .arg(directory.join("javac"))
                .arg(&file)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            let mut config = CompilerConfig::new();
            config.java_version = version;
            config.debug_locals = locals;
            config.incremental = true;
            config.source_files = vec![file.to_string_lossy().into_owned()];
            config.output_dir = directory.join("rust").to_string_lossy().into_owned();
            compile(config).unwrap_or_else(|errors| panic!("{}", errors.join("\n")));
            for compiler in ["rust", "javac"] {
                check_attributes(&home, &directory.join(compiler).join("Probe.class"), locals);
                check_attributes(
                    &home,
                    &directory.join(compiler).join("Holder$Nested.class"),
                    locals,
                );
            }
            assert_eq!(
                run(&home, &directory.join("rust")),
                run(&home, &directory.join("javac")),
                "Java {version}, debug_locals={locals}"
            );
        }
        fs::remove_dir_all(directory).unwrap();
    }
}

#[test]
fn comparison_driver_propagates_explicit_local_debug_mode() {
    let home = PathBuf::from(std::env::var_os("JAVA_HOME").expect("JAVA_HOME is required"));
    let directory = std::env::temp_dir().join(format!(
        "rust-driver-debug-metadata-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&directory).unwrap();
    let file = directory.join("Probe.java");
    fs::write(&file, SOURCE).unwrap();
    let manifest = directory.join("sources.txt");
    fs::write(&manifest, file.to_string_lossy().as_bytes()).unwrap();
    for locals in [false, true] {
        let classes = directory.join(if locals { "debug" } else { "default" });
        let mut driver = Command::new(env!("CARGO_BIN_EXE_javac-comparison-driver"));
        driver
            .arg("--sources")
            .arg(&manifest)
            .args(["--release", "21", "--output-dir"])
            .arg(&classes);
        if locals {
            driver.arg("--debug-locals");
        }
        let output = driver.output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        check_attributes(&home, &classes.join("Probe.class"), locals);
        assert!(!run(&home, &classes).is_empty());
    }
    fs::remove_dir_all(directory).unwrap();
}
