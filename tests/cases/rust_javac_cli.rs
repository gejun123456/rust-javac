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

fn jdk_tool(name: &str) -> PathBuf {
    PathBuf::from(std::env::var_os("JAVA_HOME").expect("JAVA_HOME is required"))
        .join("bin")
        .join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
}

#[test]
fn cli_version_and_help() {
    let ver = Command::new(cli_bin()).arg("--version").output().unwrap();
    assert!(ver.status.success());
    let stdout = String::from_utf8_lossy(&ver.stdout);
    assert!(stdout.contains(concat!("rust-javac ", env!("CARGO_PKG_VERSION"))), "stdout={stdout}");

    let help = Command::new(cli_bin()).arg("--help").output().unwrap();
    assert!(help.status.success());
    let help_out = String::from_utf8_lossy(&help.stdout);
    assert!(help_out.contains("--release"), "help={help_out}");
}

#[test]
fn cli_version_supports_build_tool_detection() {
    let oracle = Command::new(jdk_tool("javac"))
        .arg("-version")
        .output()
        .unwrap();
    assert!(oracle.status.success());
    let oracle_text = format!(
        "{}{}",
        String::from_utf8_lossy(&oracle.stdout),
        String::from_utf8_lossy(&oracle.stderr)
    );
    assert!(oracle_text.lines().any(|line| line.starts_with("javac ")));

    let version = Command::new(cli_bin())
        .env("JAVA_HOME", "not-a-jdk")
        .arg("-version")
        .output()
        .unwrap();
    assert!(version.status.success());
    let text = String::from_utf8_lossy(&version.stdout);
    // Plexus Compiler 2.17 parses this prefix and the compatibility level.
    let line = text
        .lines()
        .find(|line| line.starts_with("javac "))
        .expect("build tools must detect the compiler compatibility level");
    assert_eq!(line.split_whitespace().nth(1), Some("21"));
    assert!(text.contains(concat!("rust-javac ", env!("CARGO_PKG_VERSION"))));
}

#[test]
fn cli_accepts_gradle_symbol_table_option_and_empty_sourcepath() {
    let root = temp_dir("gradle-args");
    let source = root.join("GradleProbe.java");
    fs::write(
        &source,
        "public class GradleProbe { public static void main(String[] args) { System.out.println(\"gradle-ok\"); } }\n",
    )
    .unwrap();
    let quote = |path: &std::path::Path| {
        format!("\"{}\"", path.to_string_lossy().replace('\\', "/"))
    };
    let mut outputs = Vec::new();
    for rust in [false, true] {
        let classes = root.join(if rust { "rust classes" } else { "javac classes" });
        let args = root.join(if rust { "rust.args" } else { "javac.args" });
        fs::write(
            &args,
            format!(
                "--release\n17\n-encoding\nUTF-8\n-g\n-sourcepath\n\"\"\n-proc:none\n-s\n{}\n-XDuseUnsharedTable=true\n-d\n{}\n{}\n",
                quote(&root.join("generated sources")), quote(&classes), quote(&source),
            ),
        )
        .unwrap();
        let compile = Command::new(if rust { PathBuf::from(cli_bin()) } else { jdk_tool("javac") })
            .arg(format!("@{}", args.display()))
            .env_remove("CLASSPATH")
            .output()
            .unwrap();
        assert!(compile.status.success(), "rust={rust}: {}", String::from_utf8_lossy(&compile.stderr));
        let run = Command::new(jdk_tool("java"))
            .args(["-Xverify:all", "-cp"])
            .arg(&classes)
            .arg("GradleProbe")
            .output()
            .unwrap();
        assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stderr));
        outputs.push(run.stdout);
    }
    assert_eq!(outputs[0], outputs[1]);
    assert_eq!(String::from_utf8_lossy(&outputs[1]).trim(), "gradle-ok");

    // Other -XD options may affect generated code and remain unsupported.
    let unknown = Command::new(cli_bin())
        .args(["--release", "17", "-XDstringConcat=inline"])
        .arg(&source)
        .output()
        .unwrap();
    assert!(!unknown.status.success());
    assert!(String::from_utf8_lossy(&unknown.stderr).contains("-XDstringConcat=inline"));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn cli_compiles_direct_and_argfile_with_javac_flags() {
    let java_exe = jdk_tool("java");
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
    assert_eq!(
        String::from_utf8_lossy(&run.stdout).trim(),
        "hello,world|userName"
    );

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

    let cp_joined = std::env::join_paths([&out2, &out_dir]).unwrap();
    let run2 = Command::new(&java_exe)
        .args(["-Xverify:all", "-cp"])
        .arg(&cp_joined)
        .arg("Client")
        .output()
        .unwrap();
    assert!(
        run2.status.success(),
        "jvm stderr={}",
        String::from_utf8_lossy(&run2.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&run2.stdout).trim(),
        "hello,argfile"
    );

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

#[test]
fn cli_rejects_conflicting_levels_and_unimplemented_output_modes() {
    let root = temp_dir("invalid-modes");
    let source = root.join("Probe.java");
    fs::write(&source, "public class Probe {}\n").unwrap();
    let cases: &[&[&str]] = &[
        &["--release", "7"],
        &["-source", "7"],
        &["-target", "6"],
        &["--release", "8", "-source", "8"],
        &["--release=8", "--target=8"],
        &["-source", "8", "-target", "21"],
        &["-source", "21", "-target", "8"],
        &["-source", "8"],
        &["-target", "8"],
        &["--source=17"],
        &["--target=17"],
        &["-source", "21"],
        &["-target", "21"],
        &["-encoding", "UTF-16"],
        &["-encoding", "NO-SUCH-ENCODING"],
        &["-g:none"],
        &["-g:vars"],
        &["-g:source"],
        &["-g:lines"],
        &["-g:bogus"],
        &["-g:"],
        &["-Werror"],
        &["--enable-preview"],
    ];
    for args in cases {
        let output_dir = root.join("classes");
        let result = Command::new(cli_bin())
            .args(*args)
            .arg("-d")
            .arg(&output_dir)
            .arg(&source)
            .output()
            .unwrap();
        assert_eq!(
            result.status.code(),
            Some(2),
            "args={args:?}, stderr={}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(
            !output_dir.exists(),
            "invalid options must not create output: {args:?}"
        );
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn cli_rejects_processing_plugins_and_unimplemented_platform_options() {
    let root = temp_dir("unsupported-options");
    let source = root.join("Probe.java");
    fs::write(&source, "public class Probe {}\n").unwrap();
    let cases: &[&[&str]] = &[
        &["-proc:only"],
        &["-proc:full"],
        &["-proc:bogus"],
        &["-processor", "SomeProcessor"],
        &["-processorpath", "."],
        &["-Akey=value"],
        &["-Xplugin:Missing"],
        &["-h", "headers"],
        &["-s", "generated"],
        &["-bootclasspath", "."],
        &["--system", "none"],
        &["-p", "."],
        &["--module-path=modules"],
        &["--add-exports", "java.base/java.lang=ALL-UNNAMED"],
        &["--patch-module=java.base=patch"],
        &["-implicit:class"],
        &["-implicit:bogus"],
        &["-Xprefer:source"],
        &["-XlintInvalid"],
        &["-J"],
    ];
    for args in cases {
        let result = Command::new(cli_bin())
            .args(*args)
            .arg(&source)
            .output()
            .unwrap();
        assert_eq!(
            result.status.code(),
            Some(2),
            "args={args:?}, stderr={}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(!result.stderr.is_empty());
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn cli_accepts_generated_sources_directory_only_with_explicit_proc_none() {
    let root = temp_dir("maven-generated-sources");
    let source = root.join("Probe.java");
    fs::write(&source, "public class Probe { public static void main(String[] args) { System.out.println(\"ok\"); } }\n").unwrap();
    let generated = root.join("generated sources");
    for mode in 0..3 {
        for (flavor, compiler) in [("rust", PathBuf::from(cli_bin())), ("javac", jdk_tool("javac"))] {
            let output = root.join(format!("{flavor}-{mode}"));
            let mut args = vec!["--release".to_owned(), "8".to_owned(), "-d".to_owned(), output.to_string_lossy().into_owned()];
            if mode == 1 { args.push("-proc:none".to_owned()); }
            args.extend(["-s".to_owned(), generated.to_string_lossy().into_owned()]);
            if mode != 1 { args.push("-proc:none".to_owned()); }
            args.push(source.to_string_lossy().into_owned());
            let mut command = Command::new(&compiler);
            if mode == 2 {
                let argfile = root.join(format!("{flavor}.args"));
                fs::write(&argfile, args.iter().map(|arg| format!("\"{}\"\n", arg.replace('\\', "/"))).collect::<String>()).unwrap();
                command.arg(format!("@{}", argfile.display()));
            } else {
                command.args(&args);
            }
            let result = command.output().unwrap();
            assert!(result.status.success(), "{flavor}, mode {mode}: {}", String::from_utf8_lossy(&result.stderr));
            let bytes = fs::read(output.join("Probe.class")).unwrap();
            assert_eq!(u16::from_be_bytes([bytes[6], bytes[7]]), 52);
            let run = Command::new(jdk_tool("java")).args(["-Xverify:all", "-cp"]).arg(&output).arg("Probe").output().unwrap();
            assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stderr));
            assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "ok");
        }
    }
    for processing in ["-proc:only", "-proc:full"] {
        let result = Command::new(cli_bin()).args(["-proc:none", "-s"]).arg(&generated).arg(processing).arg(&source).output().unwrap();
        assert_eq!(result.status.code(), Some(2));
    }
    let missing = Command::new(cli_bin()).args(["-proc:none", "-s"]).output().unwrap();
    assert_eq!(missing.status.code(), Some(2));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn cli_honors_classpath_environment_and_last_explicit_classpath() {
    let root = temp_dir("classpath-env");
    let dependency = root.join("Dependency.java");
    let application = root.join("App.java");
    fs::write(
        &dependency,
        "public class Dependency { public static String value() { return \"dependency\"; } }\n",
    )
    .unwrap();
    fs::write(&application, "public class App { public static void main(String[] args) { System.out.println(Dependency.value()); } }\n").unwrap();
    let deps = root.join("deps");
    let native = Command::new(jdk_tool("javac"))
        .args(["--release", "8", "-d"])
        .arg(&deps)
        .arg(&dependency)
        .output()
        .unwrap();
    assert!(
        native.status.success(),
        "{}",
        String::from_utf8_lossy(&native.stderr)
    );
    for explicit in [false, true] {
        let out = root.join(if explicit { "explicit" } else { "environment" });
        let mut command = Command::new(cli_bin());
        command
            .args([
                "--release",
                "8",
                "-implicit:none",
                "-encoding",
                "utf8",
                "-g:source,lines",
                "-d",
            ])
            .arg(&out);
        if explicit {
            command
                .env("CLASSPATH", root.join("missing-environment"))
                .arg("-cp")
                .arg(root.join("missing-earlier-option"))
                .arg("--class-path")
                .arg(&deps);
        } else {
            command.env("CLASSPATH", &deps);
        }
        let result = command.arg(&application).output().unwrap();
        assert!(
            result.status.success(),
            "explicit={explicit}, stderr={}",
            String::from_utf8_lossy(&result.stderr)
        );
        let cp = std::env::join_paths([&out, &deps]).unwrap();
        let run = Command::new(jdk_tool("java"))
            .args(["-Xverify:all", "-cp"])
            .arg(cp)
            .arg("App")
            .output()
            .unwrap();
        assert!(
            run.status.success(),
            "{}",
            String::from_utf8_lossy(&run.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "dependency");
        assert!(!out.join("Dependency.class").exists());
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn cli_jdk_detection_rejects_invalid_homes_and_skips_path_stubs() {
    let root = temp_dir("jdk-detection");
    let source = root.join("Probe.java");
    fs::write(&source, "public class Probe {}\n").unwrap();
    let invalid = root.join("not-a-jdk");
    let result = Command::new(cli_bin())
        .env("JAVA_HOME", &invalid)
        .arg(&source)
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&result.stderr).contains("JDK platform metadata"));
    let version = Command::new(cli_bin())
        .env("JAVA_HOME", &invalid)
        .arg("--version")
        .output()
        .unwrap();
    assert!(version.status.success(), "--version must not require a JDK");

    let stub = root.join("stub/bin");
    fs::create_dir_all(&stub).unwrap();
    fs::write(
        stub.join(format!("javac{}", std::env::consts::EXE_SUFFIX)),
        [],
    )
    .unwrap();
    let no_jdk = Command::new(cli_bin())
        .env_remove("JAVA_HOME")
        .env("PATH", &stub)
        .arg(&source)
        .output()
        .unwrap();
    assert_eq!(no_jdk.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&no_jdk.stderr).contains("set JAVA_HOME"));

    let real_bin = jdk_tool("javac").parent().unwrap().to_path_buf();
    let path = std::env::join_paths([&stub, &real_bin]).unwrap();
    let out = root.join("classes");
    let detected = Command::new(cli_bin())
        .env_remove("JAVA_HOME")
        .env("PATH", path)
        .args(["--release", "21", "-d"])
        .arg(&out)
        .arg(&source)
        .output()
        .unwrap();
    assert!(
        detected.status.success(),
        "{}",
        String::from_utf8_lossy(&detected.stderr)
    );
    assert!(out.join("Probe.class").is_file());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn cli_source_target_uses_host_apis_while_release_restricts_them() {
    let root = temp_dir("source-target-platform");
    let source = root.join("HostApi.java");
    fs::write(
        &source,
        "public class HostApi { public static void main(String[] args) { System.out.println(\" \".isBlank()); } }\n",
    )
    .unwrap();
    for release_mode in [false, true] {
        let mut outputs = Vec::new();
        for rust in [false, true] {
            let out = root.join(format!(
                "{}-{release_mode}",
                if rust { "rust" } else { "javac" }
            ));
            let mut command = Command::new(if rust {
                PathBuf::from(cli_bin())
            } else {
                jdk_tool("javac")
            });
            command.env_remove("CLASSPATH");
            if release_mode {
                command.args(["--release", "8"]);
            } else {
                command.args(["-source", "8", "-target", "8"]);
            }
            let compile = command.arg("-d").arg(&out).arg(&source).output().unwrap();
            assert_eq!(
                compile.status.success(),
                !release_mode,
                "rust={rust}, release_mode={release_mode}, stderr={}",
                String::from_utf8_lossy(&compile.stderr)
            );
            if !release_mode {
                let bytes = fs::read(out.join("HostApi.class")).unwrap();
                assert_eq!(u16::from_be_bytes([bytes[6], bytes[7]]), 52);
                let run = Command::new(jdk_tool("java"))
                    .args(["-Xverify:all", "-cp"])
                    .arg(&out)
                    .arg("HostApi")
                    .output()
                    .unwrap();
                assert!(
                    run.status.success(),
                    "{}",
                    String::from_utf8_lossy(&run.stderr)
                );
                outputs.push(run.stdout);
            } else {
                assert!(!out.join("HostApi.class").exists());
            }
        }
        if !release_mode {
            assert_eq!(outputs[0], outputs[1]);
            assert_eq!(String::from_utf8_lossy(&outputs[0]).trim(), "true");
        }
    }
    fs::remove_dir_all(root).unwrap();
}
