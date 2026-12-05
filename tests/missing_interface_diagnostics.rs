use rusty_javac::classfile::writer::AnnotationAttributeData;
use rusty_javac::classfile::{AnnotationMetadata, ClassFileWriter};
use rusty_javac::diagnostics::javac::DrawDiagnosticReport;
use std::{
    fs,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
};
static NEXT: AtomicU64 = AtomicU64::new(0);
#[derive(Clone, Copy)]
enum Shape {
    Plain,
    TwoInterfaces,
    ClassAttribute,
    GenericSignature,
    UnknownCode,
    WrongName,
    InvalidVersion,
}
fn binary(shape: Shape) -> Vec<u8> {
    let mut writer = ClassFileWriter::new();
    writer.visit(
        45,
        0x21,
        if matches!(shape, Shape::WrongName) {
            "Other"
        } else {
            "Fixture"
        },
        Some("java/lang/Object"),
        if matches!(shape, Shape::TwoInterfaces) {
            &["Missing", "Second"]
        } else {
            &["Missing"]
        },
    );
    writer.visit_source_file("Fixture.jasm");
    if matches!(shape, Shape::ClassAttribute) {
        writer.visit_annotation_attribute(
            None,
            "UnknownHint",
            AnnotationAttributeData::Annotations(Vec::<AnnotationMetadata>::new()),
        );
    }
    if matches!(shape, Shape::GenericSignature) {
        writer.visit_signature("Ljava/lang/Object;LMissing;");
    }
    let mut ctor = writer.visit_method(1, "<init>", "()V");
    ctor.visit_code();
    ctor.visit_var_insn(0x19, 0);
    ctor.visit_method_insn(0xb7, "java/lang/Object", "<init>", "()V", false);
    ctor.visit_insn(0xb1);
    ctor.visit_maxs(1, 1);
    ctor.visit_end(&mut writer);
    let mut method = writer.visit_method(1, "work", "()V");
    method.visit_code();
    if matches!(shape, Shape::UnknownCode) {
        method.visit_insn(0);
    }
    method.visit_insn(0xb1);
    method.visit_maxs(0, 1);
    method.visit_end(&mut writer);
    let mut bytes = writer.to_bytes().unwrap();
    if !matches!(shape, Shape::InvalidVersion) {
        bytes[4..6].copy_from_slice(&3u16.to_be_bytes());
    }
    bytes
}
struct Case {
    root: PathBuf,
    input: PathBuf,
    sources: Vec<(String, String)>,
}
impl Case {
    fn new(shape: Shape, sources: &[(&str, &str)]) -> Self {
        let root = std::env::temp_dir().join(format!(
            "rust-missing-interface-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let input = root.join("input");
        fs::create_dir_all(&input).unwrap();
        fs::write(input.join("Fixture.class"), binary(shape)).unwrap();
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
            input,
            sources,
        }
    }
    fn check(&self, complete: bool, failure: bool, parse_only: bool) {
        let home = PathBuf::from(std::env::var_os("JAVA_HOME").unwrap());
        let out = self.root.join("javac");
        fs::create_dir_all(&out).unwrap();
        let reference = Command::new(home.join("bin/javac.exe"))
            .args([
                "-J-Duser.language=en",
                "-J-Duser.country=US",
                "-proc:none",
                "-encoding",
                "UTF-8",
                "-XDrawDiagnostics",
                "-cp",
            ])
            .arg(&self.input)
            .arg("-d")
            .arg(out)
            .args(self.sources.iter().map(|(name, _)| name))
            .output()
            .unwrap();
        assert_eq!(
            !reference.status.success(),
            failure,
            "{}",
            String::from_utf8_lossy(&reference.stderr)
        );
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
        let cp = self.root.join("classpath.txt");
        fs::write(&cp, self.input.to_string_lossy().as_bytes()).unwrap();
        let report = self.root.join("report.json");
        let output = self.root.join("rust");
        let actual = Command::new(env!("CARGO_BIN_EXE_javac-comparison-driver"))
            .arg("--sources")
            .arg(requested)
            .arg("--classpath-file")
            .arg(cp)
            .args(["--release", "21", "--output-dir"])
            .arg(&output)
            .arg("--draw-diagnostics")
            .arg("--diagnostics-file")
            .arg(&report)
            .output()
            .unwrap();
        assert_eq!(
            !actual.status.success(),
            failure,
            "{}",
            String::from_utf8_lossy(&actual.stderr)
        );
        let serialized = fs::read_to_string(report).unwrap();
        assert!(
            serialized.contains(&format!("\"complete\":{complete}")),
            "{serialized}"
        );
        let direct = DrawDiagnosticReport::missing_interface_sources(
            &self.sources,
            &[self.input.to_string_lossy().into_owned()],
            output.to_str().unwrap(),
        );
        assert_eq!(direct.is_some(), complete);
        if complete || parse_only {
            assert_eq!(
                String::from_utf8_lossy(&actual.stderr).replace("\r\n", "\n"),
                String::from_utf8_lossy(&reference.stderr).replace("\r\n", "\n")
            );
        }
        if complete {
            let direct = direct.unwrap();
            assert_eq!(
                direct.output,
                String::from_utf8_lossy(&reference.stderr).replace("\r\n", "\n")
            );
            assert!(direct.output.ends_with("\n1 error\n"));
        }
        if parse_only {
            assert!(!serialized.contains("class.file.not.found"));
        }
    }
}
impl Drop for Case {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            let _ = fs::remove_dir_all(&self.root);
        }
    }
}
#[test]
fn inherited_missing_interface_reports_the_extends_type_after_all_literal_fields_are_proven() {
    for source in [
        "class Probe extends Fixture {}",
        "public class Probe extends Fixture {private String workdir=\"\";}",
        "class Probe extends Fixture {byte a=-128;short b=32767;int c=-2147483648;long d=-9223372036854775808L;float e=1.0f;double f=-1e2;boolean g=true;char h='A';String i=\"text\\n\";}",
        "class Probe extends Fixture {public static final long a=42L;private transient int b=+1;volatile String c=\"ok\";};",
        "// header\r\npublic class Probe\r\n\textends Fixture {String value=\"literal\";}\r\n",
    ] {
        Case::new(Shape::Plain, &[("Probe.java", source)]).check(true, true, false);
    }
}
#[test]
fn parse_errors_suppress_missing_interface_completion() {
    Case::new(
        Shape::Plain,
        &[(
            "Probe.java",
            "class Probe extends Fixture {int x=2147483648;}",
        )],
    )
    .check(false, true, true);
    Case::new(
        Shape::Plain,
        &[(
            "Probe.java",
            "public class Wrong extends Fixture {int x=2147483648;}",
        )],
    )
    .check(false, true, true);
}
#[test]
fn unknown_members_modifiers_values_filenames_and_sources_remain_incomplete() {
    for sources in [
        vec![(
            "Probe.java",
            "class Probe extends Fixture {MissingType value;}",
        )],
        vec![(
            "Probe.java",
            "class Probe extends Fixture {void f(){unknown();}}",
        )],
        vec![(
            "Probe.java",
            "class Probe extends Fixture {int x=unknown();}",
        )],
        vec![("Probe.java", "public class Wrong extends Fixture {}")],
        vec![(
            "Probe.java",
            "class Probe extends Fixture {int x=1;int x=2;}",
        )],
        vec![(
            "Probe.java",
            "class Probe extends Fixture {final volatile int x=1;}",
        )],
        vec![(
            "Probe.java",
            "class Probe extends Fixture {private protected int x=1;}",
        )],
        vec![("Probe.java", "class Probe extends Fixture {byte x=128;}")],
        vec![
            ("Probe.java", "class Probe extends Fixture {}"),
            ("Other.java", "class Other {}"),
        ],
    ] {
        Case::new(Shape::Plain, &sources).check(false, true, false);
    }
}
#[test]
fn classpath_source_and_string_shadows_and_existing_interfaces_are_not_certified() {
    let case = Case::new(
        Shape::Plain,
        &[(
            "Probe.java",
            "class Probe extends Fixture {String value=\"literal\";}",
        )],
    );
    let mut shadow = ClassFileWriter::new();
    shadow.visit(52, 0x21, "String", Some("java/lang/Object"), &[]);
    fs::write(case.input.join("String.class"), shadow.to_bytes().unwrap()).unwrap();
    case.check(false, true, false);
    Case::new(
        Shape::Plain,
        &[(
            "String.java",
            "class String extends Fixture {String value=\"literal\";}",
        )],
    )
    .check(false, true, false);
    let case = Case::new(
        Shape::Plain,
        &[("Probe.java", "class Probe extends Fixture {}")],
    );
    fs::write(case.root.join("Missing.java"), "interface Missing {}").unwrap();
    assert!(
        DrawDiagnosticReport::missing_interface_sources(
            &case.sources,
            &[case.input.to_string_lossy().into_owned()],
            case.root.join("rust").to_str().unwrap()
        )
        .is_none()
    );
    let case = Case::new(
        Shape::Plain,
        &[("Probe.java", "class Probe extends Fixture {}")],
    );
    let mut present = ClassFileWriter::new();
    present.visit(52, 0x601, "Missing", Some("java/lang/Object"), &[]);
    fs::write(
        case.input.join("Missing.class"),
        present.to_bytes().unwrap(),
    )
    .unwrap();
    case.check(false, false, false);
}
#[test]
fn unknown_binary_shapes_stay_incomplete_and_non_inheriting_uses_remain_legal() {
    for shape in [
        Shape::TwoInterfaces,
        Shape::ClassAttribute,
        Shape::GenericSignature,
        Shape::UnknownCode,
        Shape::WrongName,
        Shape::InvalidVersion,
    ] {
        Case::new(shape, &[("Probe.java", "class Probe extends Fixture {}")])
            .check(false, true, false);
    }
    Case::new(
        Shape::Plain,
        &[("Probe.java", "class Probe {Fixture value;}")],
    )
    .check(false, false, false);
    Case::new(
        Shape::Plain,
        &[("Probe.java", "class Probe {Object value=new Fixture();}")],
    )
    .check(false, false, false);
}
#[test]
fn native_java8_and_java21_have_distinct_positions_and_java8_certificates_remain_false() {
    let case = Case::new(
        Shape::Plain,
        &[(
            "Probe.java",
            "public class Probe extends Fixture {String value=\"\";}",
        )],
    );
    for (label, variable, column) in [("native8", "JAVA8_HOME", 8), ("native21", "JAVA_HOME", 28)] {
        let home = PathBuf::from(std::env::var_os(variable).unwrap());
        let out = case.root.join(label);
        fs::create_dir_all(&out).unwrap();
        let result = Command::new(home.join("bin/javac.exe"))
            .args([
                "-J-Duser.language=en",
                "-proc:none",
                "-XDrawDiagnostics",
                "-cp",
            ])
            .arg(&case.input)
            .arg("-d")
            .arg(out)
            .args(case.sources.iter().map(|(name, _)| name))
            .output()
            .unwrap();
        assert!(!result.status.success());
        assert!(
            String::from_utf8_lossy(&result.stderr).contains(&format!(
                "Probe.java:1:{column}: compiler.err.cant.access: Missing"
            )),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
    let requested = case.root.join("sources.txt");
    fs::write(&requested, &case.sources[0].0).unwrap();
    let cp = case.root.join("classpath.txt");
    fs::write(&cp, case.input.to_string_lossy().as_bytes()).unwrap();
    let report = case.root.join("report.json");
    let result = Command::new(env!("CARGO_BIN_EXE_javac-comparison-driver"))
        .arg("--sources")
        .arg(requested)
        .arg("--classpath-file")
        .arg(cp)
        .args(["--release", "8", "--output-dir"])
        .arg(case.root.join("rust8"))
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
