use rusty_javac::{
    classfile::{AnnotationMetadata, ClassFileWriter, writer::AnnotationAttributeData},
    diagnostics::javac::DrawDiagnosticReport,
};
use std::{
    fs,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
};
static NEXT: AtomicU64 = AtomicU64::new(0);
#[derive(Clone, Copy)]
enum Shape {
    Native(u16, &'static str, &'static str),
    Code,
    ClassAttribute,
    Bridge,
    Parameter,
    Duplicate,
    ExtraMethod,
    ExtraField,
    Throws,
}
fn binary(shape: Shape) -> Vec<u8> {
    let mut w = ClassFileWriter::new();
    w.visit(52, 0x21, "Fixture", Some("java/lang/Object"), &[]);
    w.visit_source_file("Fixture.java");
    if matches!(shape, Shape::ClassAttribute) {
        w.visit_annotation_attribute(
            None,
            "ExtraHint",
            AnnotationAttributeData::Annotations(Vec::<AnnotationMetadata>::new()),
        );
    }
    if matches!(shape, Shape::ExtraField) {
        w.visit_field(1, "extra", "I").visit_end(&mut w);
    }
    let mut ctor = w.visit_method(1, "<init>", "()V");
    ctor.visit_code();
    ctor.visit_var_insn(0x19, 0);
    ctor.visit_method_insn(0xb7, "java/lang/Object", "<init>", "()V", false);
    ctor.visit_insn(0xb1);
    ctor.visit_maxs(1, 1);
    ctor.visit_end(&mut w);
    let (flags, first, second) = match shape {
        Shape::Native(f, a, b) => (f, a, b),
        Shape::Code => (1, "()V", "()Ljava/lang/String;"),
        _ => (0x101, "()D", "()J"),
    };
    for (index, desc) in [first, second].into_iter().enumerate() {
        let desc = if index == 1 && matches!(shape, Shape::Duplicate) {
            first
        } else if index == 1 && matches!(shape, Shape::Parameter) {
            "(I)J"
        } else {
            desc
        };
        let flags = if index == 1 && matches!(shape, Shape::Bridge) {
            flags | 0x1040
        } else {
            flags
        };
        let mut m = w.visit_method(flags, "choose", desc);
        if matches!(shape, Shape::Throws) {
            m.visit_exception("java/io/IOException");
        }
        if matches!(shape, Shape::Code) {
            m.visit_code();
            if index == 0 {
                m.visit_insn(0xb1);
            } else {
                m.visit_ldc_insn_string("sample constant");
                m.visit_insn(0xb0);
            }
            m.visit_maxs(index as u16, 1);
        }
        m.visit_end(&mut w);
    }
    if matches!(shape, Shape::ExtraMethod) {
        w.visit_method(0x101, "other", "()V").visit_end(&mut w);
    }
    w.to_bytes().unwrap()
}
struct Case {
    root: PathBuf,
    input: PathBuf,
    sources: Vec<(String, String)>,
}
impl Case {
    fn new(shape: Shape, sources: &[(&str, &str)]) -> Self {
        let root = std::env::temp_dir().join(format!(
            "rust-ambiguous-return-{}-{}",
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
                (path.to_string_lossy().into_owned(), (*source).to_owned())
            })
            .collect();
        Self {
            root,
            input,
            sources,
        }
    }
    fn direct(&self) -> Option<DrawDiagnosticReport> {
        DrawDiagnosticReport::ambiguous_return_sources(
            &self.sources,
            &[self.input.to_string_lossy().into_owned()],
            self.root.join("rust").to_str().unwrap(),
        )
    }
    fn check(&self, complete: bool, parse_only: bool) {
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
        assert!(
            !reference.status.success(),
            "{}",
            String::from_utf8_lossy(&reference.stderr)
        );
        let manifest = self.root.join("sources.txt");
        fs::write(
            &manifest,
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
        let actual = Command::new(env!("CARGO_BIN_EXE_javac-comparison-driver"))
            .arg("--sources")
            .arg(manifest)
            .arg("--classpath-file")
            .arg(cp)
            .args(["--release", "21", "--output-dir"])
            .arg(self.root.join("rust"))
            .arg("--draw-diagnostics")
            .arg("--diagnostics-file")
            .arg(&report)
            .output()
            .unwrap();
        assert!(
            !actual.status.success(),
            "{}",
            String::from_utf8_lossy(&actual.stderr)
        );
        let serialized = fs::read_to_string(report).unwrap();
        assert!(
            serialized.contains(&format!("\"complete\":{}", complete || parse_only)),
            "{serialized}"
        );
        let direct = self.direct();
        assert_eq!(direct.is_some(), complete);
        if complete || parse_only {
            assert_eq!(
                String::from_utf8_lossy(&actual.stderr).replace("\r\n", "\n"),
                String::from_utf8_lossy(&reference.stderr).replace("\r\n", "\n")
            );
        }
        if complete {
            assert_eq!(
                direct.unwrap().output,
                String::from_utf8_lossy(&reference.stderr).replace("\r\n", "\n")
            );
            assert!(!self.root.join("rust/Probe.class").exists());
        }
    }
}
impl Drop for Case {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.root).unwrap();
    }
}
const BASIC: &str = "class Probe {void test(Fixture value){value.choose();}}";
#[test]
fn native_and_constant_code_return_only_pairs_match_native21_exactly() {
    for shape in [
        Shape::Native(0x101, "()D", "()J"),
        Shape::Native(0x100, "()V", "()Ljava/lang/String;"),
        Shape::Native(0x109, "()Ljava/lang/Object;", "()Ljava/lang/String;"),
        Shape::Native(0x108, "()Z", "()I"),
        Shape::Code,
    ] {
        Case::new(shape, &[("Probe.java", BASIC)]).check(true, false);
    }
}
#[test]
fn repeated_calls_and_distinct_source_methods_keep_javac_positions_and_order() {
    Case::new(Shape::Code,&[("Probe.java","public class Probe {\n private void alpha(Fixture input) {\n input /* whitespace */ . choose();input.choose();\n } public static void beta(Fixture next){next.choose();}\n};")]).check(true,false);
}
#[test]
fn independent_errors_and_unknown_source_shapes_never_claim_completeness() {
    for source in [
        "class Probe {Missing field;void test(Fixture value){value.choose();}}",
        "class Probe {void test(Fixture value){unknown();value.choose();}}",
        "class Probe {void test(Fixture value){value.choose();unknown();}}",
        "public class Other {void test(Fixture value){value.choose();}}",
        "class Probe {void test(Fixture value){return value.choose();}}",
        "class Probe {void test(Fixture value){int x=value.choose();}}",
        "class Probe {void test(Fixture value) throws Exception {value.choose();}}",
    ] {
        Case::new(
            Shape::Native(0x101, "()V", "()I"),
            &[("Probe.java", source)],
        )
        .check(false, false);
    }
    for source in [
        "class Probe {int x=2147483648;void test(Fixture value){value.choose();}}",
        "class Probe {void test(Fixture value){value.choose();}int x=2147483648;}",
    ] {
        Case::new(Shape::Code, &[("Probe.java", source)]).check(false, true);
    }
    Case::new(
        Shape::Code,
        &[
            ("Probe.java", BASIC),
            ("Other.java", "class Other {Missing field;}"),
        ],
    )
    .check(false, false);
}
#[test]
fn extra_binary_semantics_and_source_shadows_do_not_grant_a_certificate() {
    for shape in [
        Shape::ClassAttribute,
        Shape::Bridge,
        Shape::Parameter,
        Shape::Duplicate,
        Shape::ExtraMethod,
        Shape::ExtraField,
        Shape::Throws,
    ] {
        assert!(
            Case::new(shape, &[("Probe.java", BASIC)])
                .direct()
                .is_none()
        );
    }
    let shadow = Case::new(Shape::Code, &[("Probe.java", BASIC)]);
    fs::write(shadow.root.join("Fixture.java"), "class Fixture {} ").unwrap();
    assert!(shadow.direct().is_none());
    let shadow = Case::new(Shape::Code, &[("Probe.java", BASIC)]);
    fs::write(shadow.input.join("Fixture.java"), "class Fixture {} ").unwrap();
    assert!(shadow.direct().is_none());
    let shadow = Case::new(Shape::Code, &[("Probe.java", BASIC)]);
    fs::write(shadow.input.join("String.class"), b"unknown").unwrap();
    assert!(shadow.direct().is_none());
    let module = Case::new(Shape::Code, &[("Probe.java", BASIC)]);
    fs::create_dir_all(module.root.join("rust")).unwrap();
    fs::write(module.root.join("rust/module-info.class"), b"unknown").unwrap();
    assert!(module.direct().is_none());
}
#[test]
fn java8_historical_acceptance_does_not_receive_a_java21_certificate() {
    let case = Case::new(Shape::Code, &[("Probe.java", BASIC)]);
    let home = PathBuf::from(std::env::var_os("JAVA8_HOME").unwrap());
    let out = case.root.join("javac8");
    fs::create_dir_all(&out).unwrap();
    let reference = Command::new(home.join("bin/javac.exe"))
        .args(["-proc:none", "-XDrawDiagnostics", "-cp"])
        .arg(&case.input)
        .arg("-d")
        .arg(out)
        .arg(&case.sources[0].0)
        .output()
        .unwrap();
    assert!(
        reference.status.success(),
        "{}",
        String::from_utf8_lossy(&reference.stderr)
    );
    let manifest = case.root.join("sources.txt");
    fs::write(&manifest, &case.sources[0].0).unwrap();
    let cp = case.root.join("cp.txt");
    fs::write(&cp, case.input.to_string_lossy().as_bytes()).unwrap();
    let report = case.root.join("report8.json");
    let _actual = Command::new(env!("CARGO_BIN_EXE_javac-comparison-driver"))
        .arg("--sources")
        .arg(manifest)
        .arg("--classpath-file")
        .arg(cp)
        .args(["--release", "8", "--output-dir"])
        .arg(case.root.join("rust8"))
        .arg("--diagnostics-file")
        .arg(&report)
        .output()
        .unwrap();
    assert!(
        fs::read_to_string(report)
            .unwrap()
            .contains("\"complete\":false")
    );
}
