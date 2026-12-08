use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

fn temp_dir(label: &str) -> PathBuf {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "rust-javac-cli-{label}-{}-{stamp}-{}",
        std::process::id(),
        NEXT_ID.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn cli_bin() -> &'static str {
    env!("CARGO_BIN_EXE_rust-javac")
}

#[test]
fn cli_version_and_help() {
    let ver = Command::new(cli_bin()).arg("--version").output().unwrap();
    assert!(ver.status.success());
    let stdout = String::from_utf8_lossy(&ver.stdout);
    assert!(stdout.contains("rust-javac 0.1.0"), "stdout={stdout}");

    let help = Command::new(cli_bin()).arg("--help").output().unwrap();
    assert!(help.status.success());
    let help_out = String::from_utf8_lossy(&help.stdout);
    assert!(help_out.contains("--release"), "help={help_out}");
}

#[test]
fn cli_compiles_direct_and_argfile_with_javac_flags() {
    let home = std::env::var_os("JAVA_HOME").expect("JAVA_HOME is required");
    let java_exe = PathBuf::from(home).join("bin").join("java.exe");
    let root = temp_dir("direct");

    // 1. Direct positional compilation with -d, --release, -parameters, -g, -Xlint, -J
    let src_dir = root.join("src");
    let out_dir = root.join("classes");
    fs::create_dir_all(&src_dir).unwrap();
    let helper = src_dir.join("Greeter.java");
    let main_file = src_dir.join("App.java");
    fs::write(
        &helper,
        r#"
public class Greeter {
    public String greet(String userName) {
        return "hello," + userName;
    }
}
"#,
    )
    .unwrap();
    fs::write(
        &main_file,
        r#"
import java.lang.reflect.Method;
public class App {
    public static void main(String[] args) throws Exception {
        Method m = Greeter.class.getDeclaredMethod("greet", String.class);
        System.out.println(new Greeter().greet("world") + "|" + m.getParameters()[0].getName());
    }
}
"#,
    )
    .unwrap();

    let compile_out = Command::new(cli_bin())
        .args([
            "-J-Dfile.encoding=UTF-8",
            "-Xlint:all",
            "-encoding",
            "UTF-8",
            "-proc:none",
            "--release",
            "21",
            "-parameters",
            "-g",
            "-d",
        ])
        .arg(&out_dir)
        .arg(&helper)
        .arg(&main_file)
        .output()
        .unwrap();
    assert!(
        compile_out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&compile_out.stderr)
    );

    let run = Command::new(&java_exe)
        .args(["-Xverify:all", "-cp"])
        .arg(&out_dir)
        .arg("App")
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "jvm stderr={}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "hello,world|userName");

    // 2. Compile second class via @argfile using -cp pointing to previous classes/ and -source 8 -target 8
    let src2 = root.join("Client.java");
    fs::write(
        &src2,
        r#"
public class Client {
    public static void main(String[] args) {
        System.out.println(new Greeter().greet("argfile"));
    }
}
"#,
    )
    .unwrap();
    let out2 = root.join("classes2");
    let argfile = root.join("compile.args");
    let q = |p: &PathBuf| format!("\"{}\"", p.to_string_lossy().replace('\\', "/"));
    fs::write(
        &argfile,
        format!(
            "# javac argfile comment\n-source 1.8\n-target 1.8\n-cp {}\n-d {}\n{}\n",
            q(&out_dir),
            q(&out2),
            q(&src2)
        ),
    )
    .unwrap();

    let compile2 = Command::new(cli_bin())
        .arg(format!("@{}", argfile.display()))
        .output()
        .unwrap();
    assert!(
        compile2.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&compile2.stderr)
    );

    let cp_joined = format!("{};{}", out2.display(), out_dir.display());
    let run2 = Command::new(&java_exe)
        .args(["-Xverify:all", "-cp", &cp_joined, "Client"])
        .output()
        .unwrap();
    assert!(
        run2.status.success(),
        "jvm stderr={}",
        String::from_utf8_lossy(&run2.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&run2.stdout).trim(), "hello,argfile");

    // 3. Reject Java 25 with clear message
    let bad_ver = Command::new(cli_bin())
        .args(["--release", "25"])
        .arg(&src2)
        .output()
        .unwrap();
    assert_eq!(bad_ver.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&bad_ver.stderr).contains("Java 25"),
        "stderr={}",
        String::from_utf8_lossy(&bad_ver.stderr)
    );

    // 4. Compile error returns exit code 1
    let bad_src = root.join("Broken.java");
    fs::write(&bad_src, "public class Broken { int x = \"oops\"; }\n").unwrap();
    let bad_compile = Command::new(cli_bin())
        .args(["--release", "21", "-d"])
        .arg(&out2)
        .arg(&bad_src)
        .output()
        .unwrap();
    assert_eq!(bad_compile.status.code(), Some(1));
    assert!(!bad_compile.stderr.is_empty());

    let _ = fs::remove_dir_all(&root);
}
