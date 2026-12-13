//! A catch parameter may occupy the second slot of a dead long or double.
//! The shared finally handler must not retain either half of that stale value.
use rusty_javac::{CompilerConfig, compile};
use std::{fs, path::PathBuf, process::Command};

#[test]
fn catch_store_invalidates_overlapping_wide_local_at_finally_handler() {
    let home =
        PathBuf::from(std::env::var_os("JAVA_HOME").expect("JAVA_HOME must identify JDK 21"));
    let root = std::env::temp_dir().join(format!("rusty-javac-catch-slots-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    let file = root.join("ExceptionFrameLocals.java");
    // Without local-variable debug tables, the inner block releases its two
    // slots. The normal-path copy of finally reserves one of them, so the
    // catch parameter is stored over the second one. Exercise astore_1,
    // astore with an explicit index and wide astore.
    for (index, declaration) in [
        (0, "long old = 1L;"),
        (18, "double old = 1.5;"),
        (255, "long old = 1L;"),
    ] {
        let prefix = (0..index)
            .map(|n| format!("int v{n} = 0;"))
            .collect::<String>();
        let source = format!(
            r#"public class ExceptionFrameLocals {{
    static void fail() {{ throw new IllegalArgumentException("caught"); }}
    static void probe() {{
        {prefix}
        {{ {declaration} }}
        try {{ fail(); }}
        catch (RuntimeException e) {{ System.out.println(e.getMessage()); }}
        finally {{ int cleanup = 1; System.out.println(cleanup); }}
    }}
    public static void main(String[] args) {{ probe(); }}
}}"#
        );
        fs::write(&file, &source).unwrap();
        let classes = root.join(index.to_string());
        let mut config = CompilerConfig::new();
        config.java_version = 11;
        config
            .source_files
            .push(file.to_string_lossy().into_owned());
        config.output_dir = classes.to_string_lossy().into_owned();
        compile(config).unwrap();
        let run = Command::new(
            home.join("bin")
                .join(format!("java{}", std::env::consts::EXE_SUFFIX)),
        )
        .args(["-Xverify:all", "-cp"])
        .arg(&classes)
        .arg("ExceptionFrameLocals")
        .output()
        .unwrap();
        assert!(run.status.success(), "slot {index}: {run:?}");
        assert_eq!(
            String::from_utf8(run.stdout).unwrap().replace("\r\n", "\n"),
            "caught\n1\n"
        );
    }
    fs::remove_dir_all(root).unwrap();
}
