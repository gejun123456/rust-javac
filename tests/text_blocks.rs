use std::{fs, path::{Path, PathBuf}, process::{Command, Output}, sync::atomic::{AtomicU64, Ordering}};

static NEXT: AtomicU64 = AtomicU64::new(0);
struct Fixture(PathBuf);
impl Fixture {
    fn new(source: &str) -> Self {
        let path = std::env::temp_dir().join(format!("rust-text-blocks-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        fs::create_dir_all(&path).unwrap();
        fs::write(path.join("Probe.java"), source).unwrap();
        fs::write(path.join("sources.txt"), path.join("Probe.java").to_string_lossy().as_bytes()).unwrap();
        Self(path)
    }
    fn rust(&self, release: &str) -> Output {
        Command::new(env!("CARGO_BIN_EXE_javac-comparison-driver"))
            .arg("--sources").arg(self.0.join("sources.txt"))
            .args(["--release", release, "--output-dir"]).arg(self.0.join(format!("rust{release}")))
            .output().unwrap()
    }
    fn javac(&self, home: &str, release: Option<&str>, dir: &str) -> Output {
        let mut command = Command::new(Path::new(home).join("bin/javac.exe"));
        command.args(["-J-Dfile.encoding=UTF-8", "-encoding", "UTF-8", "-proc:none"]);
        if let Some(release) = release { command.args(["--release", release]); }
        fs::create_dir_all(self.0.join(dir)).unwrap();
        command.arg("-d").arg(self.0.join(dir)).arg(self.0.join("Probe.java")).output().unwrap()
    }
    fn run(&self, home: &str, dir: &str) -> Output {
        Command::new(Path::new(home).join("bin/java.exe"))
            .args(["-Xverify:all", "-Dfile.encoding=UTF-8", "-cp"]).arg(self.0.join(dir)).arg("Probe")
            .output().unwrap()
    }
}
impl Drop for Fixture { fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); } }

fn classes(path: &Path) -> Vec<PathBuf> {
    fn visit(root: &Path, path: &Path, result: &mut Vec<PathBuf>) {
        if !path.exists() { return; }
        for entry in fs::read_dir(path).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() { visit(root, &path, result); }
            else if path.extension().is_some_and(|extension| extension == "class") { result.push(path.strip_prefix(root).unwrap().to_path_buf()); }
        }
    }
    let mut result = Vec::new();
    visit(path, path, &mut result);
    result.sort(); result
}

#[test]
fn text_block_values_match_javac_and_verify_on_java21() {
    let block = |body: &str| format!("\"\"\"\n{body}\"\"\"");
    let mut values = vec![
        block(""), block("    abc\n    "), block("    abc\n"), block("    abc"),
        block("    abc  \t\u{000c}\n    def\t \n    "),
        block("  \n    abc\n \n      def\n    "),
        block(" \tabc\n\t  def\n  "),
        block("    \\sabc\\s\n    abc\\s\\s  \n    "),
        block("    one\\\n    two\n    "),
        block("    one\\\\\n    two\n    "),
        block("    \\123\\400\\0\\77\\377\n    "),
        block("    \\u2022 \\uD83D\\uDE00\n    "),
        block("    abc\\u0020\\u0009\n    "),
        block("    a\\u000ab\n    "),
        block("    a\\u000d\\u000ab\n    "),
        block("    \u{4e2d}\u{6587}\u{1f600}\n    "),
        block("    \\\"\"\"\n    \"\\\"\"\n    \"\"\\\"\n    "),
        block("\u{2003}\u{2003}unicode\n\u{2003}\u{2003}"),
        block("\u{00a0} nonbreaking\n    "),
        block("\n\n    "), block("    \n    "),
        "\"\"\"\r\n    crlf\r\n    \"\"\"".to_owned(),
        "\"\"\"\r    cr\r    \"\"\"".to_owned(),
        "\"\"\"\t\u{000c}\n    header\n    \"\"\"".to_owned(),
        "\"\"\"\r\n    one\\\r\n    two\r\n    \"\"\"".to_owned(),
    ];
    values.push("FIELD".to_owned()); values.push("method()".to_owned());
    values.push(format!("(String){}", block("    cast\n    ")));
    let source = format!("public class Probe {{ static final String FIELD={}; static String method(){{return {};}} public static void main(String[] args){{String[] values={{{}}}; for(String value:values){{System.out.println(value.length());System.out.println(value.hashCode());System.out.println(value);}}}}}}",
        block("    field\\s\n    "), block("    method\n    "), values.join(","));
    let fixture = Fixture::new(&source);
    let compiled = fixture.rust("21");
    assert!(compiled.status.success(), "{}", String::from_utf8_lossy(&compiled.stderr));
    assert!(compiled.stdout.is_empty()); assert!(compiled.stderr.is_empty());
    let Some(home) = std::env::var("JAVA_HOME").ok() else { return; };
    let reference = fixture.javac(&home, Some("21"), "javac21");
    assert!(reference.status.success(), "{}", String::from_utf8_lossy(&reference.stderr));
    assert!(reference.stdout.is_empty()); assert!(reference.stderr.is_empty());
    assert_eq!(classes(&fixture.0.join("rust21")), classes(&fixture.0.join("javac21")));
    for class in classes(&fixture.0.join("rust21")) {
        let bytes = fs::read(fixture.0.join("rust21").join(class)).unwrap();
        assert_eq!(&bytes[..4], &[0xca, 0xfe, 0xba, 0xbe]);
        assert_eq!(u16::from_be_bytes([bytes[6], bytes[7]]), 65);
    }
    let actual = fixture.run(&home, "rust21"); let expected = fixture.run(&home, "javac21");
    assert!(actual.status.success(), "{}", String::from_utf8_lossy(&actual.stderr));
    assert!(expected.status.success(), "{}", String::from_utf8_lossy(&expected.stderr));
    assert!(actual.stderr.is_empty()); assert!(expected.stderr.is_empty());
    assert_eq!(actual.stdout, expected.stdout);
}

#[test]
fn text_blocks_are_rejected_for_real_java8_target_without_class_artifacts() {
    let fixture = Fixture::new("public class Probe {static final String value=\"\"\"\n    text\n    \"\"\"; public static void main(String[] args){System.out.println(value);}}");
    let actual = fixture.rust("8");
    assert_eq!(actual.status.code(), Some(1)); assert!(actual.stdout.is_empty());
    assert!(String::from_utf8_lossy(&actual.stderr).contains("Java 15"));
    assert!(classes(&fixture.0.join("rust8")).is_empty());
    if let Ok(home) = std::env::var("JAVA_HOME") {
        let reference = fixture.javac(&home, Some("8"), "javac21target8");
        assert!(!reference.status.success()); assert!(reference.stdout.is_empty());
        assert!(classes(&fixture.0.join("javac21target8")).is_empty());
    }
    if let Ok(home) = std::env::var("JAVA8_HOME") {
        let reference = fixture.javac(&home, None, "javac8");
        assert!(!reference.status.success()); assert!(reference.stdout.is_empty());
        assert!(classes(&fixture.0.join("javac8")).is_empty());
    }
}

#[test]
fn space_escapes_require_java15_in_literals_annotations_and_unreachable_code() {
    let home = std::env::var("JAVA_HOME").expect("JAVA_HOME must point to JDK 21");
    let home8 = std::env::var("JAVA8_HOME").expect("JAVA8_HOME must point to JDK 8");
    for source in [
        r#"public class Probe {static final String value="a\sb";public static void main(String[] args){System.out.println(value);}}"#,
        r#"public class Probe {static final char value='\s';public static void main(String[] args){System.out.println((int)value);}}"#,
        r#"public class Probe {static String unused(){return "\s";}public static void main(String[] args){System.out.println("unused");}}"#,
        r#"public class Probe {public static void main(String[] args){if(false){System.out.println("\s");}System.out.println("unreachable");}}"#,
        r#"@interface A {String value();}@A("\s")public class Probe {public static void main(String[] args){System.out.println("annotation");}}"#,
        r#"@interface A {String value()default"\s";}public class Probe {public static void main(String[] args){System.out.println("default");}}"#,
        r#"public class Probe {static final String value="\u005cs";public static void main(String[] args){System.out.println(value);}}"#,
        r#"public class Probe {static final char value='\u005cs';public static void main(String[] args){System.out.println((int)value);}}"#,
        r#"public class Probe {static final String value="\\\s";public static void main(String[] args){System.out.println(value);}}"#,
    ] {
        let fixture = Fixture::new(source);
        for release in ["8", "14", "15", "21"] {
            let valid = matches!(release, "15" | "21");
            let actual = fixture.rust(release);
            assert_eq!(actual.status.success(), valid, "Rust {release}: {}\n{source}", String::from_utf8_lossy(&actual.stderr));
            let reference_dir = format!("javac{release}");
            let reference = fixture.javac(&home, Some(release), &reference_dir);
            assert_eq!(reference.status.success(), valid, "javac {release}: {}\n{source}", String::from_utf8_lossy(&reference.stderr));
            if valid {
                let actual_run = fixture.run(&home, &format!("rust{release}"));
                let expected_run = fixture.run(&home, &reference_dir);
                assert!(actual_run.status.success(), "{}", String::from_utf8_lossy(&actual_run.stderr));
                assert!(expected_run.status.success(), "{}", String::from_utf8_lossy(&expected_run.stderr));
                assert_eq!(actual_run.stdout, expected_run.stdout);
                assert_eq!(classes(&fixture.0.join(format!("rust{release}"))), classes(&fixture.0.join(&reference_dir)));
            } else {
                assert!(String::from_utf8_lossy(&actual.stderr).contains("Java 15"));
                assert!(classes(&fixture.0.join(format!("rust{release}"))).is_empty());
                assert!(classes(&fixture.0.join(&reference_dir)).is_empty());
            }
        }
        let reference8 = fixture.javac(&home8, None, "native8");
        assert!(!reference8.status.success(), "native Java 8 unexpectedly accepted {source}");
        assert!(classes(&fixture.0.join("native8")).is_empty());
    }
}

#[test]
fn escaped_backslashes_and_comment_text_remain_legal_for_java8() {
    let fixture = Fixture::new(r#"public class Probe {
        // \s and \u005cs in comments are not literal escapes.
        static final String first="\\s", second="\\u005cs", third="\\\\s";
        public static void main(String[]args){System.out.println(first);System.out.println(second);System.out.println(third);System.out.println((int)'\\');}
    }"#);
    let home = std::env::var("JAVA_HOME").expect("JAVA_HOME must point to JDK 21");
    let home8 = std::env::var("JAVA8_HOME").expect("JAVA8_HOME must point to JDK 8");
    for release in ["8", "21"] {
        let actual = fixture.rust(release);
        assert!(actual.status.success(), "{}", String::from_utf8_lossy(&actual.stderr));
        let reference_dir = format!("javac{release}");
        let reference = fixture.javac(&home, Some(release), &reference_dir);
        assert!(reference.status.success(), "{}", String::from_utf8_lossy(&reference.stderr));
        let runtime = if release == "8" { &home8 } else { &home };
        let actual_run = fixture.run(runtime, &format!("rust{release}"));
        let expected_run = fixture.run(runtime, &reference_dir);
        assert!(actual_run.status.success(), "{}", String::from_utf8_lossy(&actual_run.stderr));
        assert!(expected_run.status.success(), "{}", String::from_utf8_lossy(&expected_run.stderr));
        assert_eq!(actual_run.stdout, expected_run.stdout);
    }
    let native = fixture.javac(&home8, None, "native8");
    assert!(native.status.success(), "{}", String::from_utf8_lossy(&native.stderr));
    let actual_run = fixture.run(&home8, "rust8"); let native_run = fixture.run(&home8, "native8");
    assert!(native_run.status.success()); assert_eq!(actual_run.stdout, native_run.stdout);
}
