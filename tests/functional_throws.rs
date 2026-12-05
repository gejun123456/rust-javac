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
        "rusty-javac-functional-throws-{}-{stamp}-{}",
        std::process::id(),
        NEXT_TEMP_DIR.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&root).unwrap();
    let source_file = root.join("FunctionalThrows.java");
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
            let out = Command::new(java.join("java.exe"))
                .args(["-Xverify:all", "-cp"])
                .arg(root.join(directory))
                .arg("FunctionalThrows")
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
fn covariant_functional_returns_keep_all_inherited_throws_constraints() {
    for version in [8, 21] {
        let prelude = r#"
import java.io.*;
public class FunctionalThrows<X extends Throwable> {
    interface A { Integer m() throws Throwable; }
    interface B<X extends Throwable> { Object m() throws X; }
    interface E<T extends Throwable> extends A, B<T> {}
"#;
        for method in [
            "E<X> invalid() { return () -> { throw new Throwable(); }; }",
            "E<IOException> invalid() { return () -> { throw new Exception(); }; }",
            "<Y extends Throwable> void invalid() throws Y { throw new Throwable(); }",
            "<Y extends X> void invalid(X value) throws Y { throw value; }",
        ] {
            check(&format!("{prelude}{method}\n}}"), true, version);
        }
        check(
            &format!(
                r#"{prelude}
    B<X> allowed(X value) {{ return () -> {{ throw value; }}; }}
    E<X> noThrow() {{ return () -> 1; }}
    interface EA extends A, B<Exception> {{}}
    EA allowed() {{ return () -> {{ throw new IOException(); }}; }}
    <Y extends X> void dependent(Y value) throws X {{ throw value; }}
    interface Narrow extends A, B<Exception> {{ Integer m() throws IOException; }}
    Narrow narrow() {{ return () -> {{ throw new FileNotFoundException(); }}; }}
    public static void main(String[] args) throws Throwable {{
        FunctionalThrows<IOException> test = new FunctionalThrows<>();
        try {{ test.allowed(new IOException("first")).m(); }}
        catch (IOException e) {{ System.out.println(e.getMessage()); }}
        try {{ test.allowed().m(); }}
        catch (IOException e) {{ System.out.println("second"); }}
        try {{ test.narrow().m(); }}
        catch (IOException e) {{ System.out.println("third"); }}
    }}
}}
"#
            ),
            false,
            version,
        );
    }
}
