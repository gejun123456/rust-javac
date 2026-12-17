use std::fs::{self, File, FileTimes};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

fn tool(name: &str) -> PathBuf {
    PathBuf::from(std::env::var_os("JAVA_HOME").expect("JAVA_HOME required"))
        .join("bin")
        .join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
}
fn assert_ok(output: Output) -> Output {
    assert!(
        output.status.success(),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    output
}
struct Worker {
    child: Child,
    endpoint: String,
    root: PathBuf,
}
impl Worker {
    fn new(label: &str) -> Self {
        Self::start(label, None)
    }
    fn start(label: &str, relative_jdk: Option<&Path>) -> Self {
        let root = std::env::temp_dir().join(format!(
            "rust-javac-worker-{label}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        let mut command = Command::new(env!("CARGO_BIN_EXE_rust-javac"));
        if let Some(home) = relative_jdk {
            command
                .current_dir(home.parent().unwrap())
                .env("JAVA_HOME", home.file_name().unwrap());
        } else {
            command.current_dir(&root);
        }
        let mut child = command
            .arg("--worker")
            .env_remove("RUST_JAVAC_WORKER")
            .stdout(Stdio::piped())
            .stderr(File::create(root.join("worker.log")).unwrap())
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let endpoint = line
            .trim()
            .strip_prefix("RUST_JAVAC_WORKER=")
            .expect("worker ready line")
            .to_owned();
        Self {
            child,
            endpoint,
            root,
        }
    }
    fn command(&self, cwd: &Path) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_rust-javac"));
        command
            .current_dir(cwd)
            .env("RUST_JAVAC_WORKER", &self.endpoint)
            .env_remove("CLASSPATH");
        command
    }
    fn compile(&self, args: &[&str]) -> Output {
        self.command(&self.root).args(args).output().unwrap()
    }
    fn run(&self, classpath: &str, class: &str) -> String {
        let out = assert_ok(
            Command::new(tool("java"))
                .current_dir(&self.root)
                .args(["-Xverify:all", "-cp", classpath, class])
                .output()
                .unwrap(),
        );
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[test]
fn worker_matches_javac_for_repeated_generic_compiles_and_release_errors() {
    let w = Worker::new("javac-parity");
    fs::write(w.root.join("App.java"), "public class App { static <T> T pick(T value) { return value; } public static void main(String[] a) { System.out.println(pick(java.util.List.of(\"x\").get(0))); } }").unwrap();
    for release in ["17", "8", "21", "17"] {
        let native = Command::new(tool("javac"))
            .current_dir(&w.root)
            .args([
                "--release",
                release,
                "-proc:none",
                "-d",
                "javac",
                "App.java",
            ])
            .output()
            .unwrap();
        let rust = w.compile(&["--release", release, "-proc:none", "-d", "rust", "App.java"]);
        assert_eq!(
            rust.status.success(),
            native.status.success(),
            "release={release}: javac={} rust={}",
            String::from_utf8_lossy(&native.stderr),
            String::from_utf8_lossy(&rust.stderr)
        );
        assert_eq!(rust.status.success(), release != "8");
        if rust.status.success() {
            assert_eq!(w.run("rust", "App"), w.run("javac", "App"));
        }
    }
}

#[test]
fn worker_rereads_sources_and_recovers_after_compile_errors() {
    let w = Worker::new("sources");
    let source = w.root.join("App.java");
    for value in [1, 2] {
        fs::write(&source, format!("public class App {{ public static void main(String[] a) {{ System.out.println({value}); }} }}")).unwrap();
        assert_ok(w.compile(&["--release", "17", "-d", "classes", "App.java"]));
        assert_eq!(w.run("classes", "App"), value.to_string());
    }
    fs::write(&source, "public class App { broken syntax }").unwrap();
    assert_eq!(
        w.compile(&["-d", "classes", "App.java"]).status.code(),
        Some(1)
    );
    fs::write(
        &source,
        "public class App { public static void main(String[] a) { System.out.println(3); } }",
    )
    .unwrap();
    assert_ok(w.compile(&["-d", "classes", "App.java"]));
    assert_eq!(w.run("classes", "App"), "3");
}

#[test]
fn worker_handles_parallel_clients_in_separate_directories() {
    let w = Worker::new("parallel");
    let mut children = Vec::new();
    for value in 1..=4 {
        let directory = w.root.join(format!("project {value}"));
        fs::create_dir_all(&directory).unwrap();
        fs::write(directory.join("App.java"), format!("public class App {{ public static void main(String[] a) {{ System.out.println({value}); }} }}")).unwrap();
        children.push(
            w.command(&directory)
                .args(["--release", "17", "-d", "classes", "App.java"])
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap(),
        );
    }
    for child in children {
        assert_ok(child.wait_with_output().unwrap());
    }
    for value in 1..=4 {
        let output = assert_ok(
            Command::new(tool("java"))
                .current_dir(w.root.join(format!("project {value}")))
                .args(["-Xverify:all", "-cp", "classes", "App"])
                .output()
                .unwrap(),
        );
        assert_eq!(
            String::from_utf8_lossy(&output.stdout).trim(),
            value.to_string()
        );
    }
}

#[test]
fn worker_reloads_source_archives_across_releases_and_content_changes() {
    let w = Worker::new("source-archives");
    fs::write(w.root.join("App.java"), "public class App { public static void main(String[] a) { System.out.println(new Lib<String>().value()); } }").unwrap();
    for (return_type, literal, expected) in [("int", "1", "1"), ("String", "\"two\"", "two")] {
        fs::write(w.root.join("Lib.java"), format!("public class Lib<T> {{ public {return_type} value() {{ return {literal}; }} public T identity(T v) {{ return v; }} }}")).unwrap();
        assert_ok(
            Command::new(tool("javac"))
                .current_dir(&w.root)
                .args(["--release", "8", "-d", "lib", "Lib.java"])
                .output()
                .unwrap(),
        );
        assert_ok(
            Command::new(tool("jar"))
                .current_dir(&w.root)
                .args([
                    "--create",
                    "--no-compress",
                    "--file",
                    "sources.jar",
                    "Lib.java",
                ])
                .output()
                .unwrap(),
        );
        for release in ["8", "17", "8", "21"] {
            assert_ok(w.compile(&[
                "--release",
                release,
                "-cp",
                "sources.jar",
                "-d",
                "classes",
                "App.java",
            ]));
            let classpath = if cfg!(windows) {
                "classes;lib"
            } else {
                "classes:lib"
            };
            assert_eq!(w.run(classpath, "App"), expected);
            assert!(
                !w.root.join("classes/Lib.class").exists(),
                "sourcepath metadata must not become implicit output"
            );
        }
    }
}

fn library(w: &Worker, value: i32) {
    fs::write(
        w.root.join("Lib.java"),
        format!("public class Lib {{ public static final int VALUE = {value}; }}"),
    )
    .unwrap();
    assert_ok(
        Command::new(tool("javac"))
            .current_dir(&w.root)
            .args(["--release", "17", "-d", "lib", "Lib.java"])
            .output()
            .unwrap(),
    );
    assert_ok(
        Command::new(tool("jar"))
            .current_dir(&w.root)
            .args([
                "--create",
                "--no-compress",
                "--file",
                "lib.jar",
                "-C",
                "lib",
                "Lib.class",
            ])
            .output()
            .unwrap(),
    );
}

#[test]
fn worker_invalidates_archives_even_with_identical_size_and_timestamp() {
    let w = Worker::new("archives");
    fs::write(w.root.join("App.java"), "public class App { public static void main(String[] a) { System.out.println(Lib.VALUE); } }").unwrap();
    library(&w, 1);
    let jar = w.root.join("lib.jar");
    let metadata = fs::metadata(&jar).unwrap();
    let original = fs::read(&jar).unwrap();
    let args = [
        "--release",
        "17",
        "-cp",
        "lib.jar",
        "-d",
        "classes",
        "App.java",
    ];
    assert_ok(w.compile(&args));
    assert_eq!(w.run("classes", "App"), "1");
    library(&w, 2);
    assert_eq!(fs::metadata(&jar).unwrap().len(), metadata.len());
    File::options()
        .write(true)
        .open(&jar)
        .unwrap()
        .set_times(FileTimes::new().set_modified(metadata.modified().unwrap()))
        .unwrap();
    assert_ok(w.compile(&args));
    assert_eq!(w.run("classes", "App"), "2");
    // Repacking with a resource before Lib.class shifts its ZIP entry index.
    // Retained class names must not reuse the previous entry position.
    fs::write(w.root.join("prefix.txt"), "not a class file").unwrap();
    assert_ok(
        Command::new(tool("jar"))
            .current_dir(&w.root)
            .args([
                "--create",
                "--no-compress",
                "--file",
                "lib.jar",
                "prefix.txt",
                "-C",
                "lib",
                "Lib.class",
            ])
            .output()
            .unwrap(),
    );
    assert_ok(w.compile(&args));
    assert_eq!(w.run("classes", "App"), "2");
    fs::write(&jar, b"not a zip archive").unwrap();
    assert_eq!(w.compile(&args).status.code(), Some(1));
    fs::remove_file(&jar).unwrap();
    assert_eq!(w.compile(&args).status.code(), Some(1));
    fs::write(&jar, original).unwrap();
    assert_ok(w.compile(&args));
    assert_eq!(w.run("classes", "App"), "1");
}

#[test]
fn worker_revalidates_late_jar_bytes_after_in_place_overwrite() {
    let w = Worker::new("in-place");
    fs::write(w.root.join("App.java"), "public class App { public static void main(String[] a) { System.out.println(Lib.VALUE); } }").unwrap();
    // Put the changed class beyond the first comparison window and fix all
    // ZIP timestamps so the archive prefixes are genuinely identical.
    fs::write(w.root.join("padding"), vec![0; 1_048_576]).unwrap();
    let archive = |value| {
        library(&w, value);
        assert_ok(
            Command::new(tool("jar"))
                .current_dir(&w.root)
                .args([
                    "--create",
                    "--no-compress",
                    "--date=2022-01-01T00:00:00Z",
                    "--file",
                    "lib.jar",
                    "padding",
                    "-C",
                    "lib",
                    "Lib.class",
                ])
                .output()
                .unwrap(),
        );
        fs::read(w.root.join("lib.jar")).unwrap()
    };
    let first = archive(1);
    let second = archive(2);
    assert_eq!(first.len(), second.len());
    assert_eq!(first[..1_048_576], second[..1_048_576]);
    let path = w.root.join("lib.jar");
    let modified = fs::metadata(&path).unwrap().modified().unwrap();
    for (bytes, expected) in [(&second, "2"), (&first, "1"), (&second, "2")] {
        let mut file = File::options().write(true).open(&path).unwrap();
        file.write_all(bytes).unwrap();
        file.set_times(FileTimes::new().set_modified(modified))
            .unwrap();
        drop(file);
        assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), modified);
        assert_ok(w.compile(&[
            "--release",
            "17",
            "-cp",
            "lib.jar",
            "-d",
            "classes",
            "App.java",
        ]));
        assert_eq!(w.run("classes", "App"), expected);
    }
}

#[test]
fn worker_keeps_cached_syntax_independent_of_paths_and_release() {
    let w = Worker::new("syntax");
    let text = r#"public class App { String s = "\u005cs"; }"#;
    for file in ["App.java", "Other.java"] {
        fs::write(w.root.join(file), text).unwrap();
    }
    let compile =
        |release: &str, file: &str| w.compile(&["--release", release, "-d", "classes", file]);
    assert_ok(compile("17", "App.java"));
    let wrong_name = compile("17", "Other.java");
    assert_eq!(wrong_name.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&wrong_name.stderr).contains("Other.java"));
    for _ in 0..2 {
        let old_release = compile("8", "App.java");
        assert_eq!(old_release.status.code(), Some(1));
        assert!(String::from_utf8_lossy(&old_release.stderr).contains("Java 15"));
    }
    assert_ok(compile("17", "App.java"));
}

#[test]
fn worker_rechecks_classpath_order_and_source_overrides() {
    let w = Worker::new("index-priority");
    fs::write(w.root.join("App.java"), "public class App { public static void main(String[] a) { System.out.println(Lib.VALUE); } }").unwrap();
    library(&w, 1);
    fs::copy(w.root.join("lib.jar"), w.root.join("first.jar")).unwrap();
    library(&w, 2);
    fs::copy(w.root.join("lib.jar"), w.root.join("second.jar")).unwrap();
    let cp = |first: &str, second: &str| {
        std::env::join_paths([first, second])
            .unwrap()
            .into_string()
            .unwrap()
    };
    for (classpath, expected) in [
        (cp("first.jar", "second.jar"), "1"),
        (cp("second.jar", "first.jar"), "2"),
        (cp("first.jar", "second.jar"), "1"),
    ] {
        let native = w.root.join("oracle");
        assert_ok(
            Command::new(tool("javac"))
                .current_dir(&w.root)
                .args(["--release", "17", "-cp", &classpath, "-d"])
                .arg(&native)
                .arg("App.java")
                .output()
                .unwrap(),
        );
        assert_ok(w.compile(&[
            "--release",
            "17",
            "-cp",
            &classpath,
            "-d",
            "classes",
            "App.java",
        ]));
        assert_eq!(w.run("classes", "App"), w.run("oracle", "App"));
        assert_eq!(w.run("classes", "App"), expected);
    }
    fs::write(
        w.root.join("Lib.java"),
        "public class Lib { public static final int VALUE = 3; }",
    )
    .unwrap();
    assert_ok(w.compile(&[
        "--release",
        "17",
        "-cp",
        "first.jar",
        "-d",
        "classes",
        "App.java",
        "Lib.java",
    ]));
    assert_eq!(w.run("classes", "App"), "3");
    // The following request must see binary constants again, even with the
    // previous source's Lib.class still present in the output directory.
    assert_ok(w.compile(&[
        "--release",
        "17",
        "-cp",
        "first.jar",
        "-d",
        "classes",
        "App.java",
    ]));
    assert_eq!(w.run("classes", "App"), "1");
}

#[test]
fn worker_rechecks_dependencies_after_many_classpath_switches() {
    let w = Worker::new("index-eviction");
    fs::write(w.root.join("App.java"), "public class App { public static void main(String[] a) { System.out.println(Lib.VALUE); } }").unwrap();
    library(&w, 1);
    let first = fs::read(w.root.join("lib.jar")).unwrap();
    library(&w, 2);
    let second = fs::read(w.root.join("lib.jar")).unwrap();
    assert_eq!(first.len(), second.len());
    for index in 0..12 {
        let name = format!("dependency-{index}.jar");
        let directory = format!("directory-{index}");
        fs::create_dir_all(w.root.join(&directory)).unwrap();
        fs::copy(
            w.root.join("lib/Lib.class"),
            w.root.join(&directory).join("Lib.class"),
        )
        .unwrap();
        let classpath = std::env::join_paths([&name, &directory])
            .unwrap()
            .into_string()
            .unwrap();
        fs::write(w.root.join(&name), &first).unwrap();
        assert_ok(w.compile(&[
            "--release",
            "17",
            "-cp",
            &classpath,
            "-d",
            "classes",
            "App.java",
        ]));
        assert_eq!(w.run("classes", "App"), "1");
    }
    // Revisit both older and recent classpaths after exceeding the retained
    // index capacity. Content replacement must be observed in either case.
    for index in [0, 5, 11, 0] {
        let name = format!("dependency-{index}.jar");
        let directory = format!("directory-{index}");
        let classpath = std::env::join_paths([&name, &directory])
            .unwrap()
            .into_string()
            .unwrap();
        let path = w.root.join(&name);
        let modified = fs::metadata(&path).unwrap().modified().unwrap();
        fs::write(&path, &second).unwrap();
        File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_times(FileTimes::new().set_modified(modified))
            .unwrap();
        assert_ok(w.compile(&[
            "--release",
            "17",
            "-cp",
            &classpath,
            "-d",
            "classes",
            "App.java",
        ]));
        assert_eq!(w.run("classes", "App"), "2");
    }
}

#[test]
fn worker_rereads_directory_classes_and_observes_deletions() {
    let w = Worker::new("directories");
    fs::write(w.root.join("App.java"), "public class App { public static void main(String[] a) { System.out.println(Lib.VALUE); } }").unwrap();
    for value in [1, 2] {
        library(&w, value);
        assert_ok(w.compile(&["--release", "17", "-cp", "lib", "-d", "classes", "App.java"]));
        assert_eq!(w.run("classes", "App"), value.to_string());
    }
    fs::remove_file(w.root.join("lib/Lib.class")).unwrap();
    assert_eq!(
        w.compile(&["--release", "17", "-cp", "lib", "-d", "classes", "App.java"])
            .status
            .code(),
        Some(1)
    );
}

#[test]
fn worker_keeps_release_platform_and_debug_policies_separate() {
    let w = Worker::new("policies");
    fs::write(
        w.root.join("Api.java"),
        "public class Api { Object list = java.util.List.of(1); }",
    )
    .unwrap();
    for release in ["21", "8", "17", "8", "11"] {
        let output = w.compile(&["--release", release, "-d", "classes", "Api.java"]);
        assert_eq!(
            output.status.success(),
            release != "8",
            "release={release}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    assert_ok(w.compile(&["-source", "8", "-target", "8", "-d", "classes", "Api.java"]));
    assert_eq!(
        w.compile(&["--release", "8", "-d", "classes", "Api.java"])
            .status
            .code(),
        Some(1)
    );
    fs::write(w.root.join("Param.java"), "public class Param { public static void method(int number) {} public static void main(String[] a) throws Exception { System.out.println(Param.class.getMethod(\"method\", int.class).getParameters()[0].isNamePresent()); } }").unwrap();
    for parameters in [true, false, true] {
        let mut args = vec!["--release", "17", "-d", "classes"];
        if parameters {
            args.extend(["-parameters", "-g"]);
        }
        args.push("Param.java");
        assert_ok(w.compile(&args));
        assert_eq!(w.run("classes", "Param"), parameters.to_string());
    }
}

#[test]
fn worker_releases_client_directories_after_success_and_error() {
    let w = Worker::new("release-cwd");
    let project = w.root.join("temporary project");
    for (step, source, code) in [
        (1, "class App {}", 0),
        (2, "class App { int value = ; }", 1),
        (3, "class App { int value = 3; }", 0),
    ] {
        fs::create_dir(&project).unwrap();
        fs::write(project.join("App.java"), source).unwrap();
        let output = w.command(&project).arg("App.java").output().unwrap();
        assert_eq!(
            output.status.code(),
            Some(code),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(project.join("App.class").exists(), code == 0);
        // A lingering process cwd prevents this move on Windows.
        fs::rename(&project, w.root.join(format!("finished-{step}"))).unwrap();
    }
}

#[test]
fn worker_resolves_relative_java_home_from_its_launch_directory() {
    let home = fs::canonicalize(std::env::var_os("JAVA_HOME").unwrap()).unwrap();
    let w = Worker::start("relative-java-home", Some(&home));
    fs::write(
        w.root.join("App.java"),
        "class App { java.util.List<String> values = java.util.Collections.emptyList(); }",
    )
    .unwrap();
    for release in ["8", "21", "8"] {
        assert_ok(w.compile(&["--release", release, "-d", release, "App.java"]));
        assert!(w.root.join(release).join("App.class").is_file());
    }
}

#[test]
fn worker_resolves_argfiles_classpaths_and_sources_in_each_clients_directory() {
    let w = Worker::new("cwd");
    for (directory, value) in [("project one", 1), ("project two", 2), ("project one", 3)] {
        let directory = w.root.join(directory);
        fs::create_dir_all(&directory).unwrap();
        for (name, constant) in [("JarLib", value), ("DirLib", value * 10)] {
            fs::write(
                directory.join(format!("{name}.java")),
                format!("public class {name} {{ public static final int VALUE = {constant}; }}"),
            )
            .unwrap();
        }
        assert_ok(
            Command::new(tool("javac"))
                .current_dir(&directory)
                .args(["--release", "17", "-d", "lib", "JarLib.java", "DirLib.java"])
                .output()
                .unwrap(),
        );
        assert_ok(
            Command::new(tool("jar"))
                .current_dir(&directory)
                .args(["--create", "--file", "dep.jar", "-C", "lib", "JarLib.class"])
                .output()
                .unwrap(),
        );
        fs::remove_file(directory.join("lib/JarLib.class")).unwrap();
        fs::write(directory.join("App.java"), "public class App { public static void main(String[] a) { System.out.println(JarLib.VALUE + DirLib.VALUE); } }").unwrap();
        let classpath = if cfg!(windows) {
            "dep.jar;lib"
        } else {
            "dep.jar:lib"
        };
        fs::write(
            directory.join("compile.args"),
            format!(
                "--release 17 -sourcepath \"\" -cp \"{classpath}\" -d \"out classes\" App.java"
            ),
        )
        .unwrap();
        assert_ok(w.command(&directory).arg("@compile.args").output().unwrap());
        let out = assert_ok(
            Command::new(tool("java"))
                .current_dir(&directory)
                .args(["-Xverify:all", "-cp", "out classes", "App"])
                .output()
                .unwrap(),
        );
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).trim(),
            (value * 11).to_string()
        );
    }
}

#[test]
fn large_method_batches_keep_anonymous_and_local_class_numbers_and_method_order() {
    let w = Worker::new("method-order");
    let mut body = String::new();
    for i in 0..200 {
        if i == 65 || i == 135 {
            body.push_str(&format!(
                "static String names{i}() {{
                    class Local {{}}
                    return new Object() {{}}.getClass().getName() + new Local().getClass().getName();
                }}\n"
            ));
        }
        body.push_str(&format!("static int m{i}(int x) {{ return x + {i}; }}\n"));
    }
    body.push_str("public static void main(String[] a) { System.out.print(names65() + names135() + m199(1)); }");
    let mut baseline = None;
    for (out, padding) in [("small", 0), ("large", 50_000), ("repeat", 50_000)] {
        // Cross the parallel threshold without changing any source line numbers.
        // A public child of a package-private class also emits synthetic
        // visibility bridges. Their order affects constant pool indices.
        let parent = "class Parent { public void z() {} public void a() {} public void c() {}
            public void b() {} public void e() {} public void d() {} }";
        let source = format!("{parent}\npublic class App extends Parent {{ /*{}*/\n{body}\n}}", " ".repeat(padding));
        fs::write(w.root.join("App.java"), source).unwrap();
        assert_ok(w.compile(&["--release", "8", "-g", "-d", out, "App.java"]));
        assert_eq!(w.run(out, "App"), "App$1App$1LocalApp$2App$2Local200");
        let files = fs::read_dir(w.root.join(out)).unwrap().map(|entry| {
            let entry = entry.unwrap();
            (entry.file_name(), fs::read(entry.path()).unwrap())
        }).collect::<std::collections::BTreeMap<_, _>>();
        assert_eq!(files.len(), 6);
        assert!(baseline.get_or_insert_with(|| files.clone()) == &files);
    }
}

#[test]
fn idle_connection_allows_cli_clients_and_reauthenticates_each_frame() {
    fn send(stream: &mut TcpStream, token: &str, op: u32, root: &Path) -> u32 {
        fn string(dst: &mut Vec<u8>, value: &str) {
            dst.extend((value.len() as u32).to_be_bytes());
            dst.extend(value.as_bytes());
        }
        let mut frame = Vec::new();
        string(&mut frame, "rust-javac-worker-v1");
        string(&mut frame, token);
        frame.extend(op.to_be_bytes());
        if op == 1 {
            let home = fs::canonicalize(std::env::var_os("JAVA_HOME").unwrap()).unwrap();
            string(&mut frame, home.to_str().unwrap());
            string(&mut frame, root.to_str().unwrap());
            frame.extend(17u32.to_be_bytes());
            frame.extend(0u32.to_be_bytes());
            string(&mut frame, "out");
            frame.extend(0u32.to_be_bytes());
            frame.extend(1u32.to_be_bytes());
            string(&mut frame, "App.java");
            frame.extend([0; 16]); // packages, incremental, locals, parameter names
        }
        stream.write_all(&(frame.len() as u32).to_be_bytes()).unwrap();
        stream.write_all(&frame).unwrap();
        let mut len = [0; 4];
        stream.read_exact(&mut len).unwrap();
        let mut response = vec![0; u32::from_be_bytes(len) as usize];
        stream.read_exact(&mut response).unwrap();
        u32::from_be_bytes(response[..4].try_into().unwrap())
    }

    let w = Worker::new("persistent");
    let (address, token) = w.endpoint.split_once('/').unwrap();
    let mut stream = TcpStream::connect(address).unwrap();
    stream.set_read_timeout(Some(std::time::Duration::from_secs(30))).unwrap();
    let source = w.root.join("App.java");
    fs::write(&source, "public class App { int i = missing; }").unwrap();
    assert_eq!(send(&mut stream, token, 1, &w.root), 1);
    fs::write(&source, "public class App {}").unwrap();
    assert_ok(w.compile(&["--release", "17", "-d", "other", "App.java"]));
    assert_eq!(send(&mut stream, token, 2, &w.root), 0);
    assert_eq!(send(&mut stream, token, 1, &w.root), 0);
    assert!(w.root.join("out/App.class").is_file());
    assert_eq!(send(&mut stream, "wrong", 1, &w.root), 2);
    assert_eq!(stream.read(&mut [0]).unwrap(), 0);
    let mut idle = TcpStream::connect(address).unwrap();
    assert_eq!(send(&mut idle, token, 2, &w.root), 0);
    assert_ok(w.compile(&["--worker-stop"]));
}

#[test]
fn worker_rejects_invalid_protocol_jdk_and_stops_explicitly() {
    let mut w = Worker::new("protocol");
    let address = w.endpoint.split('/').next().unwrap();
    // Oversized frame and malformed protocol must not terminate the worker.
    for bytes in [&(17u32 * 1024 * 1024).to_be_bytes()[..], &[0, 0, 0, 0][..]] {
        let mut socket = TcpStream::connect(address).unwrap();
        socket.write_all(bytes).unwrap();
        let mut response = Vec::new();
        socket.read_to_end(&mut response).unwrap();
        assert!(!response.is_empty());
    }
    fs::write(w.root.join("App.java"), "public class App {}").unwrap();
    let fake = w.root.join("different-jdk");
    fs::create_dir_all(fake.join("jmods")).unwrap();
    fs::write(fake.join("jmods/java.base.jmod"), []).unwrap();
    let mismatch = w
        .command(&w.root)
        .env("JAVA_HOME", &fake)
        .arg("App.java")
        .output()
        .unwrap();
    assert_eq!(mismatch.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&mismatch.stderr).contains("JAVA_HOME differs"));
    let rejected = w
        .command(&w.root)
        .env("RUST_JAVAC_WORKER", format!("{address}/{}", "0".repeat(64)))
        .arg("App.java")
        .output()
        .unwrap();
    assert_eq!(rejected.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("authentication failed"));
    assert_ok(w.compile(&["--release", "17", "App.java"]));
    assert_ok(w.compile(&["--worker-stop"]));
    assert!(w.child.wait().unwrap().success());
    assert_eq!(w.compile(&["App.java"]).status.code(), Some(2));
}
