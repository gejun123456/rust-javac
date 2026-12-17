use rusty_javac::classfile::writer::AnnotationAttributeData;
use rusty_javac::classfile::{
    AnnotationElementMetadata, AnnotationElementValueMetadata, AnnotationMetadata, ClassFileWriter,
};
use rusty_javac::{CompilerConfig, compile};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
};
static NEXT: AtomicU64 = AtomicU64::new(0);

fn directory() -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "rust-binary-classpath-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(path.join("input")).unwrap();
    path
}
fn writer(name: &str, parent: &str) -> ClassFileWriter {
    let mut writer = ClassFileWriter::new();
    writer.visit(52, 0x21, name, Some(parent), &[]);
    writer
}
fn put(root: &Path, name: &str, writer: ClassFileWriter) {
    fs::write(
        root.join("input").join(format!("{name}.class")),
        writer.to_bytes().unwrap(),
    )
    .unwrap();
}
fn compare(root: &Path, label: &str, source: &str, expected: bool) {
    compare_modes(root, label, source, expected, false);
}
fn compare_native(root: &Path, label: &str, source: &str, expected: bool) {
    compare_modes(root, label, source, expected, true);
}
fn compare_modes(root: &Path, label: &str, source: &str, expected: bool, legacy: bool) {
    let file = root.join(format!("{label}.java"));
    fs::write(&file, source).unwrap();
    for (version, variable) in [
        (8, if legacy { "JAVA8_HOME" } else { "JAVA_HOME" }),
        (21, "JAVA_HOME"),
    ] {
        let home =
            PathBuf::from(std::env::var_os(variable).expect("JAVA_HOME and JAVA8_HOME required"));
        let out = root.join(format!("javac-{label}-{version}"));
        fs::create_dir_all(&out).unwrap();
        let mut command = Command::new(home.join("bin/javac.exe"));
        command.args(["-proc:none", "-XDrawDiagnostics"]);
        if !legacy {
            command.args(["--release", &version.to_string()]);
        }
        let result = command
            .arg("-cp")
            .arg(root.join("input"))
            .arg("-d")
            .arg(out)
            .arg(&file)
            .output()
            .unwrap();
        assert_eq!(
            result.status.success(),
            expected,
            "Java{version}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        let mut config = CompilerConfig::new();
        config.java_version = version;
        config.classpath = vec![root.join("input").to_string_lossy().into_owned()];
        config.source_files = vec![file.to_string_lossy().into_owned()];
        config.output_dir = root
            .join(format!("rust-{label}-{version}"))
            .to_string_lossy()
            .into_owned();
        let result = compile(config);
        assert_eq!(result.is_ok(), expected, "Rust Java{version}: {result:?}");
    }
}
#[test]
fn requested_malformed_members_fail_but_unused_and_source_shadows_remain_valid() {
    let root = directory();
    let mut field = writer("BadField", "java/lang/Object");
    field
        .visit_field(0x0006, "value", "I")
        .visit_end(&mut field);
    put(&root, "BadField", field);
    let mut method = writer("BadMethod", "java/lang/Object");
    method
        .visit_method(0x010d, "value", "()I")
        .visit_end(&mut method);
    put(&root, "BadMethod", method);
    compare(&root, "Unused", "class Unused {}", true);
    compare(
        &root,
        "FieldUse",
        "class FieldUse {int f(BadField x){return x.value;}}",
        false,
    );
    compare(
        &root,
        "MethodUse",
        "class MethodUse {int f(){return BadMethod.value();}}",
        false,
    );
    compare(
        &root,
        "Shadow",
        "class BadField {int value;} class Shadow {int f(BadField x){return x.value;}}",
        true,
    );
    fs::remove_dir_all(root).unwrap();
}
#[test]
fn missing_binary_parent_is_completed_in_extends_context() {
    let root = directory();
    let mut fixture = writer("Impl", "MissingBase");
    let mut ctor = fixture.visit_method(1, "<init>", "()V");
    ctor.visit_code();
    ctor.visit_var_insn(0x19, 0);
    ctor.visit_method_insn(0xb7, "MissingBase", "<init>", "()V", false);
    ctor.visit_insn(0xb1);
    ctor.visit_maxs(1, 1);
    ctor.visit_end(&mut fixture);
    put(&root, "Impl", fixture);
    compare_native(&root, "Unused", "class Unused {}", true);
    compare_native(&root, "Field", "class Field {Impl value;}", true);
    compare_native(
        &root,
        "Parameter",
        "class Parameter {void f(Impl value){}}",
        true,
    );
    compare_native(
        &root,
        "Return",
        "class Return {Impl f(){return null;}}",
        true,
    );
    compare_native(
        &root,
        "Create",
        "class Create {Object value=new Impl();}",
        true,
    );
    compare_native(&root, "Extends", "class Extends extends Impl {}", false);
    fs::remove_dir_all(root).unwrap();
}
#[test]
fn return_only_overloads_are_ambiguous_and_bridges_and_covariance_work() {
    let root = directory();
    let mut foo = writer("Foo", "java/lang/Object");
    foo.visit_method(0x0109, "m", "()Ljava/lang/Object;")
        .visit_end(&mut foo);
    foo.visit_method(0x0109, "m", "()Ljava/lang/String;")
        .visit_end(&mut foo);
    put(&root, "Foo", foo);
    compare(
        &root,
        "Ambiguous",
        "class Ambiguous {void f(){Foo.m();}}",
        false,
    );
    let mut bridge = writer("Bridge", "java/lang/Object");
    bridge
        .visit_method(0x0109, "m", "()Ljava/lang/String;")
        .visit_end(&mut bridge);
    bridge
        .visit_method(0x1149, "m", "()Ljava/lang/Object;")
        .visit_end(&mut bridge);
    put(&root, "Bridge", bridge);
    compare(
        &root,
        "Bridged",
        "class Bridged {String f(){return Bridge.m();}}",
        true,
    );
    let mut parent = writer("Parent", "java/lang/Object");
    parent
        .visit_method(0x0101, "m", "()Ljava/lang/Object;")
        .visit_end(&mut parent);
    put(&root, "Parent", parent);
    let mut child = writer("Child", "Parent");
    child
        .visit_method(0x0101, "m", "()Ljava/lang/String;")
        .visit_end(&mut child);
    put(&root, "Child", child);
    compare(
        &root,
        "Covariant",
        "class Covariant {String f(Child x){return x.m();}}",
        true,
    );
    fs::remove_dir_all(root).unwrap();
}
#[test]
fn unknown_imported_annotation_target_is_rejected_when_used() {
    let root = directory();
    for (name, target) in [("A", "NO_SUCH"), ("Good", "FIELD")] {
        let mut annotation = ClassFileWriter::new();
        annotation.visit(
            52,
            0x2601,
            name,
            Some("java/lang/Object"),
            &["java/lang/annotation/Annotation"],
        );
        annotation.visit_annotation_attribute(
            None,
            "RuntimeVisibleAnnotations",
            AnnotationAttributeData::Annotations(vec![AnnotationMetadata {
                descriptor: "Ljava/lang/annotation/Target;".into(),
                elements: vec![AnnotationElementMetadata {
                    name: "value".into(),
                    value: AnnotationElementValueMetadata::Array(vec![
                        AnnotationElementValueMetadata::Enum {
                            descriptor: "Ljava/lang/annotation/ElementType;".into(),
                            constant: target.into(),
                        },
                    ]),
                }],
            }]),
        );
        put(&root, name, annotation);
    }
    compare_native(&root, "Unused", "class Unused {}", true);
    compare_native(&root, "Unknown", "class Unknown {@A int field;}", false);
    compare_native(&root, "Known", "class Known {@Good int field;}", true);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn malformed_output_module_is_checked_before_codegen_with_complete_known_structure() {
    let root = directory();
    let home = PathBuf::from(std::env::var_os("JAVA_HOME").unwrap());
    let mut module = ClassFileWriter::new();
    module.visit(53, 0x8000, "module-info", Some("java/lang/Object"), &[]);
    let bytes = module.to_bytes().unwrap();
    for (label, source) in [
        ("Plain", "class Plain {}"),
        ("Overflow", "class Overflow {int x=2147483648;}"),
    ] {
        let file = root.join(format!("{label}.java"));
        fs::write(&file, source).unwrap();
        let mut rust_output = PathBuf::new();
        for compiler in ["javac", "rust"] {
            let out = root.join(format!("{compiler}-{label}"));
            fs::create_dir_all(&out).unwrap();
            fs::write(out.join("module-info.class"), &bytes).unwrap();
            if compiler == "javac" {
                let result = Command::new(home.join("bin/javac.exe"))
                    .args(["-proc:none", "-XDrawDiagnostics", "-d"])
                    .arg(&out)
                    .arg(&file)
                    .output()
                    .unwrap();
                assert!(
                    !result.status.success(),
                    "javac unexpectedly accepted malformed module"
                );
            } else {
                rust_output = out;
            }
        }
        let sources = root.join(format!("{label}-sources.txt"));
        fs::write(&sources, file.to_string_lossy().as_bytes()).unwrap();
        let report = root.join(format!("{label}-diagnostics.json"));
        let result = Command::new(env!("CARGO_BIN_EXE_javac-comparison-driver"))
            .arg("--sources")
            .arg(sources)
            .arg("--release")
            .arg("21")
            .arg("--output-dir")
            .arg(&rust_output)
            .arg("--draw-diagnostics")
            .arg("--diagnostics-file")
            .arg(&report)
            .output()
            .unwrap();
        assert!(!result.status.success());
        let report = fs::read_to_string(report).unwrap();
        assert!(report.contains("\"complete\":true"), "{report}");
        assert!(report.contains("module-info"), "{report}");
    }
    fs::remove_dir_all(root).unwrap();
}
