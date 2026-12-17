use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

static NEXT_DIRECTORY: AtomicU64 = AtomicU64::new(0);

fn directory() -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "rust-javac-missing-cp-{}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
        NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed),
    ));
    fs::create_dir_all(&root).unwrap();
    root
}

fn tool(name: &str) -> PathBuf {
    PathBuf::from(std::env::var_os("JAVA_HOME").expect("JAVA_HOME is required"))
        .join("bin")
        .join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
}

fn compile(
    rust: bool,
    input: &Path,
    output: &Path,
    classpath: &std::ffi::OsStr,
) -> std::process::Output {
    Command::new(if rust {
        PathBuf::from(env!("CARGO_BIN_EXE_rust-javac"))
    } else {
        tool("javac")
    })
    .env_remove("CLASSPATH")
    .args(["--release", "21", "-proc:none", "-cp"])
    .arg(classpath)
    .arg("-d")
    .arg(output)
    .arg(input)
    .output()
    .unwrap()
}

#[test]
fn public_cli_ignores_nonexistent_classpath_directories_and_jars() {
    let root = directory();
    let input = root.join("Program.java");
    fs::write(&input, "public class Program { public static void main(String[] args) { System.out.println(\"optional outputs are absent\"); } }").unwrap();
    let missing = [root.join("classes/kotlin/main"), root.join("optional.jar")];
    let cp = std::env::join_paths(&missing).unwrap();
    let mut results = Vec::new();
    for rust in [false, true] {
        let output = root.join(if rust { "rust" } else { "javac" });
        let result = compile(rust, &input, &output, &cp);
        assert!(
            result.status.success(),
            "rust={rust}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        let run = Command::new(tool("java"))
            .args(["-Xverify:all", "-cp"])
            .arg(&output)
            .arg("Program")
            .output()
            .unwrap();
        assert!(
            run.status.success(),
            "{}",
            String::from_utf8_lossy(&run.stderr)
        );
        results.push(run.stdout);
    }
    assert_eq!(results[0], results[1]);
    assert_eq!(
        String::from_utf8_lossy(&results[0]).trim(),
        "optional outputs are absent"
    );
    assert!(
        missing.iter().all(|path| !path.exists()),
        "compilation must not create optional classpath entries"
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn missing_dependencies_and_existing_corrupt_jars_are_still_rejected() {
    let root = directory();
    let input = root.join("Program.java");
    let missing_cp =
        std::env::join_paths([root.join("missing-classes"), root.join("missing.jar")]).unwrap();
    fs::write(
        &input,
        "public class Program { missing.Dependency dependency; }",
    )
    .unwrap();
    for rust in [false, true] {
        let output = root.join(if rust {
            "missing-rust"
        } else {
            "missing-javac"
        });
        let result = compile(rust, &input, &output, &missing_cp);
        assert!(
            !result.status.success(),
            "rust={rust} accepted a genuinely missing dependency"
        );
        assert!(!output.join("Program.class").exists());
    }

    let corrupt = root.join("corrupt.jar");
    fs::write(&corrupt, "this exists but is not a ZIP/JAR archive").unwrap();
    fs::write(&input, "public class Program {}").unwrap();
    for rust in [false, true] {
        let output = root.join(if rust {
            "corrupt-rust"
        } else {
            "corrupt-javac"
        });
        let result = compile(rust, &input, &output, corrupt.as_os_str());
        assert!(
            !result.status.success(),
            "rust={rust} silently ignored a corrupt existing JAR"
        );
        assert!(!output.join("Program.class").exists());
        if rust {
            assert!(
                String::from_utf8_lossy(&result.stderr).contains("failed to read jar"),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
        }
    }
    fs::remove_dir_all(root).unwrap();
}
