use rusty_javac::diagnostics::javac::DrawDiagnosticReport;
use std::{
    fs,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
};
static NEXT: AtomicU64 = AtomicU64::new(0);
fn u2(bytes: &mut Vec<u8>, value: u16) {
    bytes.extend(value.to_be_bytes());
}
fn utf8(bytes: &mut Vec<u8>, value: &str) {
    bytes.push(1);
    u2(bytes, value.len() as u16);
    bytes.extend(value.as_bytes());
}
fn index(bytes: &mut Vec<u8>, tag: u8, value: u16) {
    bytes.push(tag);
    u2(bytes, value);
}
#[derive(Clone, Copy)]
enum Shape {
    OldModule,
    NoAttribute,
    ModuleName,
    OutOfBounds,
    UnknownAttribute,
    UnknownPool,
}
fn fixture(shape: Shape) -> Vec<u8> {
    let mut bytes = 0xcafebabe_u32.to_be_bytes().to_vec();
    u2(&mut bytes, 0);
    u2(&mut bytes, 53);
    u2(
        &mut bytes,
        if matches!(shape, Shape::UnknownPool) {
            11
        } else {
            10
        },
    );
    utf8(&mut bytes, "owned/module-info");
    index(&mut bytes, 7, 1);
    utf8(&mut bytes, "java/lang/Object");
    index(&mut bytes, 7, 3);
    utf8(
        &mut bytes,
        if matches!(shape, Shape::UnknownAttribute) {
            "UnknownHint"
        } else {
            "Module"
        },
    );
    utf8(&mut bytes, "example");
    index(&mut bytes, 19, 6);
    utf8(&mut bytes, "java.base");
    index(&mut bytes, 19, 8);
    if matches!(shape, Shape::UnknownPool) {
        bytes.push(3);
        bytes.extend(1u32.to_be_bytes());
    }
    for value in [0x8000, 2, 4, 0, 0, 0] {
        u2(&mut bytes, value);
    }
    if matches!(shape, Shape::NoAttribute) {
        u2(&mut bytes, 0);
        return bytes;
    }
    u2(&mut bytes, 1);
    u2(&mut bytes, 5);
    bytes.extend(2u32.to_be_bytes());
    u2(
        &mut bytes,
        match shape {
            Shape::OldModule => 1,
            Shape::OutOfBounds => 99,
            _ => 7,
        },
    );
    bytes
}
struct Case {
    root: PathBuf,
    sources: Vec<(String, String)>,
    module: Vec<u8>,
}
impl Case {
    fn new(shape: Shape, sources: &[(&str, &str)]) -> Self {
        let root = std::env::temp_dir().join(format!(
            "rust-module-diagnostic-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&root).unwrap();
        let sources = sources
            .iter()
            .map(|(name, source)| {
                let path = root.join(name);
                fs::write(&path, source).unwrap();
                (path.to_string_lossy().into_owned(), (*source).into())
            })
            .collect();
        Self {
            root,
            sources,
            module: fixture(shape),
        }
    }
    fn output(&self, compiler: &str) -> PathBuf {
        let out = self.root.join(compiler);
        fs::create_dir_all(&out).unwrap();
        fs::write(out.join("module-info.class"), &self.module).unwrap();
        out
    }
    fn check(&self, complete: bool) {
        let home = PathBuf::from(std::env::var_os("JAVA_HOME").expect("JAVA_HOME must be JDK21"));
        let reference_out = self.output("javac");
        let mut javac = Command::new(home.join("bin/javac.exe"));
        javac
            .args([
                "-J-Duser.language=en",
                "-J-Duser.country=US",
                "-encoding",
                "UTF-8",
                "-proc:none",
                "-XDrawDiagnostics",
                "-d",
            ])
            .arg(&reference_out)
            .arg("-cp")
            .arg(&reference_out);
        javac.args(self.sources.iter().map(|(name, _)| name));
        let reference = javac.output().unwrap();
        assert!(!reference.status.success());
        let actual_out = self.output("rust");
        let requested = self.root.join("sources.txt");
        fs::write(
            &requested,
            self.sources
                .iter()
                .map(|(name, _)| name.as_str())
                .collect::<Vec<_>>()
                .join("\n"),
        )
        .unwrap();
        let report = self.root.join("report.json");
        let actual = Command::new(env!("CARGO_BIN_EXE_javac-comparison-driver"))
            .arg("--sources")
            .arg(requested)
            .args(["--release", "21", "--output-dir"])
            .arg(&actual_out)
            .arg("--draw-diagnostics")
            .arg("--diagnostics-file")
            .arg(&report)
            .output()
            .unwrap();
        assert!(!actual.status.success(), "Rust accepted invalid module");
        let serialized = fs::read_to_string(report).unwrap();
        assert!(
            serialized.contains(&format!("\"complete\":{complete}")),
            "{serialized}"
        );
        if complete {
            assert_eq!(
                String::from_utf8(actual.stderr)
                    .unwrap()
                    .replace("\r\n", "\n"),
                String::from_utf8_lossy(&reference.stderr).replace("\r\n", "\n")
            );
            let report = DrawDiagnosticReport::output_module_sources(
                &self.sources,
                actual_out.to_str().unwrap(),
            )
            .unwrap();
            assert!(report.complete);
            assert_eq!(
                report.output,
                String::from_utf8_lossy(&reference.stderr).replace("\r\n", "\n")
            );
        }
    }
}
impl Drop for Case {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}
#[test]
fn module_structures_keep_attribute_before_superclass_priority() {
    for shape in [
        Shape::OldModule,
        Shape::NoAttribute,
        Shape::ModuleName,
        Shape::OutOfBounds,
    ] {
        Case::new(shape, &[("Probe.java", "class Probe {}")]).check(true);
        Case::new(
            shape,
            &[("Wrong.java", "public class Probe {int x=2147483648;}")],
        )
        .check(true);
    }
}
#[test]
fn parsing_precedes_module_and_module_suppresses_enter_across_all_sources() {
    for sources in [
        vec![("Wrong.java", "public class Probe {}")],
        vec![("Probe.java", "class Probe {int x= ;}")],
        vec![(
            "Probe.java",
            "package pkg; import absent.Missing; class Probe {}",
        )],
        vec![("Probe.java", "")],
        vec![
            ("First.java", "class First {int x=2147483648;}"),
            ("Second.java", "class Second {long y=9223372036854775808L;}"),
        ],
        vec![
            ("First.java", "public class Wrong {}"),
            ("Second.java", "class Second {int value=unknown();}"),
        ],
        vec![
            ("First.java", "class Repeated {}"),
            ("Second.java", "class Repeated {}"),
        ],
        vec![(
            "Probe.java",
            "// header\r\nclass Probe {\r\n\tint value=2147483648;\r\n}",
        )],
    ] {
        Case::new(Shape::OldModule, &sources).check(true);
    }
}
#[test]
fn unknown_source_and_binary_structures_keep_incomplete_certificates() {
    Case::new(
        Shape::OldModule,
        &[(
            "Probe.java",
            "class Probe {void f(){switch(null){case null -> unknown();}}}",
        )],
    )
    .check(false);
    Case::new(
        Shape::OldModule,
        &[
            ("First.java", "class First {int x=2147483648;}"),
            (
                "Second.java",
                "class Second {void f(){for(;;){unknown();}}}",
            ),
        ],
    )
    .check(false);
    Case::new(
        Shape::OldModule,
        &[("Probe.java", "class Probe {void f(){if( }}")],
    )
    .check(false);
    let many = format!(
        "class Probe {{{}}}",
        (0..100)
            .map(|index| format!("int x{index}=2147483648;"))
            .collect::<String>()
    );
    Case::new(Shape::OldModule, &[("Probe.java", many.as_str())]).check(false);
    for shape in [Shape::UnknownAttribute, Shape::UnknownPool] {
        Case::new(shape, &[("Probe.java", "class Probe {int x=2147483648;}")]).check(false);
    }
}
#[test]
fn native_java8_and_release8_ignore_output_modules_and_remain_uncertified() {
    let case = Case::new(Shape::OldModule, &[("Probe.java", "class Probe {}")]);
    for (mode, variable) in [("native8", "JAVA8_HOME"), ("release8", "JAVA_HOME")] {
        let home = PathBuf::from(std::env::var_os(variable).unwrap());
        let out = case.output(mode);
        let mut command = Command::new(home.join("bin/javac.exe"));
        command.args(["-proc:none", "-d"]).arg(&out);
        if mode == "release8" {
            command.args(["--release", "8", "-Xlint:-options"]);
        }
        let result = command
            .args(case.sources.iter().map(|(name, _)| name))
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
    let out = case.output("rust8");
    let requested = case.root.join("sources.txt");
    fs::write(&requested, &case.sources[0].0).unwrap();
    let report = case.root.join("report8.json");
    let result = Command::new(env!("CARGO_BIN_EXE_javac-comparison-driver"))
        .arg("--sources")
        .arg(requested)
        .args(["--release", "8", "--output-dir"])
        .arg(out)
        .arg("--draw-diagnostics")
        .arg("--diagnostics-file")
        .arg(&report)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(
        fs::read_to_string(report)
            .unwrap()
            .contains("\"complete\":false")
    );
}
#[test]
fn explicit_module_source_overrides_output_binary_without_a_certificate() {
    let case = Case::new(
        Shape::OldModule,
        &[
            ("module-info.java", "module replacement {}"),
            ("Probe.java", "class Probe {}"),
        ],
    );
    let out = case.output("javac");
    let home = PathBuf::from(std::env::var_os("JAVA_HOME").unwrap());
    let result = Command::new(home.join("bin/javac.exe"))
        .args(["-proc:none", "-d"])
        .arg(out)
        .args(case.sources.iter().map(|(name, _)| name))
        .output()
        .unwrap();
    assert!(result.status.success());
    let out = case.output("rust");
    assert!(
        DrawDiagnosticReport::output_module_sources(&case.sources, out.to_str().unwrap()).is_none()
    );
    let requested = case.root.join("sources.txt");
    fs::write(
        &requested,
        case.sources
            .iter()
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>()
            .join("\n"),
    )
    .unwrap();
    let report = case.root.join("report.json");
    let result = Command::new(env!("CARGO_BIN_EXE_javac-comparison-driver"))
        .arg("--sources")
        .arg(requested)
        .args(["--release", "21", "--output-dir"])
        .arg(out)
        .arg("--draw-diagnostics")
        .arg("--diagnostics-file")
        .arg(&report)
        .output()
        .unwrap();
    assert!(!String::from_utf8_lossy(&result.stderr).contains("bad.class.file.header"));
    assert!(
        fs::read_to_string(report)
            .unwrap()
            .contains("\"complete\":false")
    );
}

#[test]
fn archive_io_context_cannot_receive_a_module_certificate() {
    let case = Case::new(
        Shape::OldModule,
        &[("Probe.java", "class Probe {int x=2147483648;}")],
    );
    let archive = case.root.join("broken.jar");
    fs::write(&archive, b"invalid archive").unwrap();
    let out = case.output("javac");
    let home = PathBuf::from(std::env::var_os("JAVA_HOME").unwrap());
    let result = Command::new(home.join("bin/javac.exe"))
        .args([
            "-J-Duser.language=en",
            "-proc:none",
            "-XDrawDiagnostics",
            "-cp",
        ])
        .arg(&archive)
        .arg("-d")
        .arg(&out)
        .args(case.sources.iter().map(|(name, _)| name))
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("compiler.err.error.reading.file"));
    let out = case.output("rust");
    let requested = case.root.join("sources.txt");
    fs::write(&requested, &case.sources[0].0).unwrap();
    let classpath = case.root.join("classpath.txt");
    fs::write(&classpath, archive.to_string_lossy().as_bytes()).unwrap();
    let report = case.root.join("report.json");
    let result = Command::new(env!("CARGO_BIN_EXE_javac-comparison-driver"))
        .arg("--sources")
        .arg(requested)
        .arg("--classpath-file")
        .arg(classpath)
        .args(["--release", "21", "--output-dir"])
        .arg(out)
        .arg("--draw-diagnostics")
        .arg("--diagnostics-file")
        .arg(&report)
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(
        fs::read_to_string(report)
            .unwrap()
            .contains("\"complete\":false")
    );
}
