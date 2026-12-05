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
    Field(u16),
    Method(u16),
    ReferenceDescriptor,
    ParameterDescriptor,
    ClassAttribute,
    FieldAttribute,
    LongConstructor,
    Mixed,
    WrongName,
}
fn bytes(shape: Shape, version: u16) -> Vec<u8> {
    let mut writer = ClassFileWriter::new();
    writer.visit(
        version,
        0x21,
        if matches!(shape, Shape::WrongName) {
            "Other"
        } else {
            "Fixture"
        },
        Some("java/lang/Object"),
        &[],
    );
    writer.visit_source_file("Fixture.java");
    if matches!(shape, Shape::ClassAttribute) {
        writer.visit_annotation_attribute(
            None,
            "UnknownHint",
            AnnotationAttributeData::Annotations(Vec::<AnnotationMetadata>::new()),
        );
    }
    if !matches!(
        shape,
        Shape::Method(_) | Shape::ReferenceDescriptor | Shape::ParameterDescriptor
    ) {
        let flags = if let Shape::Field(flags) = shape {
            flags
        } else {
            6
        };
        let mut field = writer.visit_field(flags, "value", "I");
        if matches!(shape, Shape::FieldAttribute) {
            field.visit_constant(rusty_javac::hir::constant::ConstantValue::Int(3));
        }
        field.visit_end(&mut writer);
    }
    let mut ctor = writer.visit_method(1, "<init>", "()V");
    ctor.visit_code();
    if matches!(shape, Shape::LongConstructor) {
        ctor.visit_insn(0);
    }
    ctor.visit_var_insn(0x19, 0);
    ctor.visit_method_insn(0xb7, "java/lang/Object", "<init>", "()V", false);
    ctor.visit_insn(0xb1);
    ctor.visit_maxs(1, 1);
    ctor.visit_end(&mut writer);
    if matches!(
        shape,
        Shape::Method(_) | Shape::ReferenceDescriptor | Shape::ParameterDescriptor | Shape::Mixed
    ) {
        let flags = if let Shape::Method(flags) = shape {
            flags
        } else {
            0x105
        };
        writer
            .visit_method(
                flags,
                "call",
                if matches!(shape, Shape::ReferenceDescriptor) {
                    "()Ljava/lang/String;"
                } else if matches!(shape, Shape::ParameterDescriptor) {
                    "(I)I"
                } else {
                    "()I"
                },
            )
            .visit_end(&mut writer);
    }
    writer.to_bytes().unwrap()
}
struct Case {
    root: PathBuf,
    sources: Vec<(String, String)>,
    input: PathBuf,
}
impl Case {
    fn new(shape: Shape, sources: &[(&str, &str)]) -> Self {
        let root = std::env::temp_dir().join(format!(
            "rust-bad-member-diagnostic-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let input = root.join("input");
        fs::create_dir_all(&input).unwrap();
        fs::write(input.join("Fixture.class"), bytes(shape, 63)).unwrap();
        let sources = sources
            .iter()
            .map(|(name, source)| {
                let file = root.join(name);
                fs::write(&file, source).unwrap();
                (file.to_string_lossy().into_owned(), (*source).to_owned())
            })
            .collect();
        Self {
            root,
            sources,
            input,
        }
    }
    fn check(&self, expected_complete: bool, expected_failure: bool) {
        let home = PathBuf::from(std::env::var_os("JAVA_HOME").unwrap());
        let out = self.root.join("javac");
        fs::create_dir_all(&out).unwrap();
        let reference = Command::new(home.join("bin/javac.exe"))
            .args([
                "-J-Duser.language=en",
                "-J-Duser.country=US",
                "-proc:none",
                "-XDrawDiagnostics",
                "-encoding",
                "UTF-8",
                "--release",
                "21",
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
            expected_failure,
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
            expected_failure,
            "{}",
            String::from_utf8_lossy(&actual.stderr)
        );
        let serialized = fs::read_to_string(report).unwrap();
        assert!(
            serialized.contains(&format!("\"complete\":{expected_complete}")),
            "{serialized}"
        );
        let direct = DrawDiagnosticReport::bad_member_sources(
            &self.sources,
            &[self.input.to_string_lossy().into_owned()],
            output.to_str().unwrap(),
        );
        assert_eq!(
            direct.is_some(),
            expected_complete,
            "binary/source structure unexpectedly changed certificate status"
        );
        if expected_complete {
            let expected = String::from_utf8_lossy(&reference.stderr).replace("\r\n", "\n");
            assert_eq!(
                String::from_utf8_lossy(&actual.stderr).replace("\r\n", "\n"),
                expected
            );
            let direct = direct.unwrap();
            assert!(direct.complete);
            assert_eq!(direct.output, expected);
            assert!(direct.output.ends_with("\n1 error\n"));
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
fn illegal_field_and_method_flags_have_shared_exact_draw_rendering() {
    for flags in [6, 0x50, 0xc6, 0x5f] {
        Case::new(
            Shape::Field(flags),
            &[(
                "Probe.java",
                "public class Probe {{System.out.println(new Fixture().value);}}",
            )],
        )
        .check(true, true);
    }
    for flags in [0x105, 0x107, 0x10b] {
        Case::new(
            Shape::Method(flags),
            &[("Probe.java", "public class Probe {{new Fixture().call();}}")],
        )
        .check(true, true);
    }
    Case::new(
        Shape::Mixed,
        &[(
            "Probe.java",
            "class Probe {{System.out.println(new Fixture().value);}}",
        )],
    )
    .check(true, true);
}
#[test]
fn repeated_bad_class_completion_reports_only_first_access_with_original_positions() {
    Case::new(Shape::Field(6),&[("Probe.java","// source\r\nclass Probe {\r\n\t{System.out.println(new Fixture().value);\r\nSystem.out.println(new Fixture().value);}\r\n}")]).check(true,true);
    Case::new(
        Shape::Method(0x105),
        &[(
            "Probe.java",
            "class Probe {{;new Fixture().call();new Fixture().call();;new Fixture().call();}};",
        )],
    )
    .check(true, true);
}
#[test]
fn extra_calls_sources_and_filename_errors_cannot_claim_complete() {
    for sources in [
        vec![(
            "Probe.java",
            "class Probe {{unknown();new Fixture().call();}}",
        )],
        vec![(
            "Probe.java",
            "class Probe {{new Fixture().call();unknown();}}",
        )],
        vec![("Probe.java", "public class Wrong {{new Fixture().call();}}")],
        vec![
            ("Probe.java", "class Probe {{new Fixture().call();}}"),
            ("Other.java", "class Other {}"),
        ],
        vec![(
            "Probe.java",
            "class Probe {{new Fixture().call();}void other(){unknown();}}",
        )],
    ] {
        Case::new(Shape::Method(0x105), &sources).check(false, true);
    }
}
#[test]
fn unknown_attributes_descriptors_code_and_class_names_cannot_claim_complete() {
    for shape in [
        Shape::ClassAttribute,
        Shape::FieldAttribute,
        Shape::LongConstructor,
        Shape::WrongName,
    ] {
        Case::new(
            shape,
            &[(
                "Probe.java",
                "class Probe {{System.out.println(new Fixture().value);}}",
            )],
        )
        .check(false, true);
    }
    Case::new(
        Shape::ReferenceDescriptor,
        &[("Probe.java", "class Probe {{new Fixture().call();}}")],
    )
    .check(false, true);
    Case::new(
        Shape::ParameterDescriptor,
        &[("Probe.java", "class Probe {{new Fixture().call();}}")],
    )
    .check(false, true);
}
#[test]
fn classpath_shadows_unused_binaries_and_source_shadows_keep_certificates_incomplete() {
    Case::new(Shape::Field(6), &[("Probe.java", "class Probe {}")]).check(false, false);
    Case::new(
        Shape::Field(6),
        &[(
            "Probe.java",
            "class Fixture {int value;} class Probe {{System.out.println(new Fixture().value);}}",
        )],
    )
    .check(false, false);
    Case::new(
        Shape::Field(6),
        &[(
            "System.java",
            "class System {{System.out.println(new Fixture().value);}}",
        )],
    )
    .check(false, true);
    let case = Case::new(
        Shape::Field(6),
        &[(
            "Probe.java",
            "class Probe {{System.out.println(new Fixture().value);}}",
        )],
    );
    let mut system = ClassFileWriter::new();
    system.visit(63, 0x21, "System", Some("java/lang/Object"), &[]);
    fs::write(case.input.join("System.class"), system.to_bytes().unwrap()).unwrap();
    case.check(false, true);
}
#[test]
fn native8_version_errors_and_release8_flags_errors_remain_uncertified() {
    let case = Case::new(
        Shape::Method(0x105),
        &[("Probe.java", "class Probe {{new Fixture().call();}}")],
    );
    for (label, variable) in [("native8", "JAVA8_HOME"), ("release8", "JAVA_HOME")] {
        let home = PathBuf::from(std::env::var_os(variable).unwrap());
        let out = case.root.join(label);
        fs::create_dir_all(&out).unwrap();
        let mut javac = Command::new(home.join("bin/javac.exe"));
        javac
            .args([
                "-J-Duser.language=en",
                "-proc:none",
                "-XDrawDiagnostics",
                "-cp",
            ])
            .arg(&case.input)
            .arg("-d")
            .arg(out);
        if label == "release8" {
            javac.args(["--release", "8", "-Xlint:-options"]);
        }
        let result = javac
            .args(case.sources.iter().map(|(name, _)| name))
            .output()
            .unwrap();
        assert!(!result.status.success());
        assert!(
            String::from_utf8_lossy(&result.stderr).contains(if label == "native8" {
                "compiler.misc.wrong.version"
            } else {
                "compiler.misc.illegal.flag.combo"
            })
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
