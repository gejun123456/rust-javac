//! Version-boundary regressions for syntax and contextual identifiers.
use rusty_javac::{CompilerConfig, compile};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
};

static NEXT: AtomicU64 = AtomicU64::new(0);

fn tool(home: &Path, name: &str) -> PathBuf {
    home.join("bin")
        .join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
}

fn check(source: &str, accepted_versions: &[u32]) {
    check_releases(source, accepted_versions, &[8, 11, 17, 21]);
}

fn check_releases(source: &str, accepted_versions: &[u32], releases: &[u32]) {
    let home = PathBuf::from(std::env::var_os("JAVA_HOME").expect("JAVA_HOME must identify JDK21"));
    for &version in releases {
        let root = std::env::temp_dir().join(format!(
            "source-version-followup-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&root).unwrap();
        let file = root.join("VersionProbe.java");
        fs::write(&file, source).unwrap();
        let native_dir = root.join("javac");
        let rust_dir = root.join("rust");
        let expected = accepted_versions.contains(&version);
        let native = Command::new(tool(&home, "javac"))
            .args([
                "--release",
                &version.to_string(),
                "-proc:none",
                "-encoding",
                "UTF-8",
                "-d",
            ])
            .arg(&native_dir)
            .arg(&file)
            .output()
            .unwrap();
        assert_eq!(
            native.status.success(),
            expected,
            "oracle/source mismatch for release {version}: {}\n{source}",
            String::from_utf8_lossy(&native.stderr)
        );
        let mut config = CompilerConfig::new();
        config.java_version = version;
        config.source_files = vec![file.to_string_lossy().into_owned()];
        config.output_dir = rust_dir.to_string_lossy().into_owned();
        let result = compile(config);
        assert_eq!(
            result.is_ok(),
            expected,
            "Rust/source-version mismatch for release {version}: {result:?}\n{source}"
        );
        if expected {
            let bytes = fs::read(rust_dir.join("VersionProbe.class")).unwrap();
            assert_eq!(
                u16::from_be_bytes([bytes[6], bytes[7]]),
                version as u16 + 44
            );
            let mut runtimes = vec![home.clone()];
            if version == 8 {
                runtimes.push(PathBuf::from(
                    std::env::var_os("JAVA8_HOME").expect("JAVA8_HOME is required"),
                ));
            }
            for runtime in runtimes {
                let run = |classes: &Path| {
                    let output = Command::new(tool(&runtime, "java"))
                        .args(["-Xverify:all", "-cp"])
                        .arg(classes)
                        .arg("VersionProbe")
                        .output()
                        .unwrap();
                    assert!(
                        output.status.success(),
                        "JVM {runtime:?}, {classes:?}: {}\n{source}",
                        String::from_utf8_lossy(&output.stderr)
                    );
                    output.stdout
                };
                assert_eq!(
                    run(&rust_dir),
                    run(&native_dir),
                    "runtime mismatch at release {version}"
                );
            }
        } else {
            assert!(!rust_dir.join("VersionProbe.class").exists());
        }
        fs::remove_dir_all(root).unwrap();
    }
}

fn program(body: &str) -> String {
    format!(
        "public class VersionProbe {{ {body} public static void main(String[] args) {{ System.out.println(\"ok\"); }} }}"
    )
}

#[test]
fn qualified_enum_statement_labels_require_java21() {
    check(
        &program(
            "enum E { A, B } int f(E e) { switch(e) { case E.A: return 1; default: return 2; } }",
        ),
        &[21],
    );
    check(
        &program(
            "int f(java.time.DayOfWeek e) { switch(e) { case java.time.DayOfWeek.MONDAY: return 1; default: return 2; } }",
        ),
        &[21],
    );
}

#[test]
fn qualified_enum_expression_labels_require_java21() {
    check(
        &program(
            "enum E { A, B } int f(E e) { return switch(e) { case E.A -> 1; default -> 2; }; }",
        ),
        &[21],
    );
}

#[test]
fn unqualified_yield_invocations_are_rejected_in_modern_sources() {
    check(
        &program("static int yield() { return 1; } int f() { return yield(); }"),
        &[8, 11],
    );
    check(
        &program(
            "static int yield() { return 1; } java.util.function.IntSupplier f = () -> yield();",
        ),
        &[8, 11],
    );
}

#[test]
fn qualified_yield_invocations_remain_legal() {
    check(
        &program("static int yield() { return 1; } int f() { return VersionProbe.yield(); }"),
        &[8, 11, 17, 21],
    );
}

#[test]
fn var_type_names_remain_legal_in_java8() {
    check(
        &format!("class var {{}} {}", program("var value = new var();")),
        &[8],
    );
    check(
        &program("<var> var identity(var value) { return value; }"),
        &[8],
    );
    check(
        &program("void f() { class var {} var value = new var(); }"),
        &[8],
    );
}

#[test]
fn record_type_parameter_names_remain_legal_before_java16() {
    check(
        &program("<record> record identity(record value) { return value; }"),
        &[8, 11],
    );
}

#[test]
fn yield_type_names_remain_legal_before_java14() {
    check(
        &format!("class yield {{}} {}", program("yield value = new yield();")),
        &[8, 11],
    );
    check(
        &program("<yield> yield identity(yield value) { return value; }"),
        &[8, 11],
    );
}

#[test]
fn sealed_type_names_remain_legal_in_older_sources() {
    check(
        &format!(
            "class sealed {{}} {}",
            program("sealed value = new sealed();")
        ),
        &[8, 11],
    );
    check(
        &program("<sealed> sealed identity(sealed value) { return value; }"),
        &[8, 11],
    );
}

#[test]
fn permits_type_names_remain_legal_in_older_sources() {
    check(
        &format!(
            "class permits {{}} {}",
            program("permits value = new permits();")
        ),
        &[8, 11],
    );
    check(
        &program("<permits> permits identity(permits value) { return value; }"),
        &[8, 11],
    );
}

#[test]
fn underscore_identifiers_remain_legal_in_java8() {
    for body in [
        "int f() { int _ = 1; return _; }",
        "int _ = 1;",
        "int f(int _) { return _; }",
    ] {
        check(&program(body), &[8]);
    }
    check(&format!("class _ {{}} {}", program("")), &[8]);
}

#[test]
fn underscore_lambda_parameters_remain_illegal_even_in_java8() {
    for body in [
        "java.util.function.IntUnaryOperator f = _ -> 1;",
        "java.util.function.IntUnaryOperator f = (_) -> 1;",
        "java.util.function.IntUnaryOperator f = (int _) -> 1;",
    ] {
        let source = program(body);
        // JDK21 --release8 accepts this with a warning; real JDK8 and
        // JDK17 --release8 reject it. Use the actual Java8 oracle here.
        let root = std::env::temp_dir().join(format!(
            "underscore-lambda-java8-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let native_dir = root.join("javac");
        fs::create_dir_all(&native_dir).unwrap();
        let file = root.join("VersionProbe.java");
        fs::write(&file, &source).unwrap();
        let home = PathBuf::from(std::env::var_os("JAVA8_HOME").expect("JAVA8_HOME is required"));
        let native = Command::new(tool(&home, "javac"))
            .args(["-proc:none", "-encoding", "UTF-8", "-d"])
            .arg(&native_dir)
            .arg(&file)
            .output()
            .unwrap();
        assert!(
            !native.status.success(),
            "actual javac8 must reject underscore lambda parameters"
        );
        let mut config = CompilerConfig::new();
        config.java_version = 8;
        config.source_files = vec![file.to_string_lossy().into_owned()];
        config.output_dir = root.join("rust").to_string_lossy().into_owned();
        assert!(
            compile(config).is_err(),
            "Rust must reject underscore lambda parameters in Java8"
        );
        fs::remove_dir_all(root).unwrap();
        check_releases(&source, &[], &[11, 17, 21]);
    }
}

#[test]
fn contextual_type_names_follow_exact_transition_releases() {
    for (name, before, restricted) in [
        ("var", 9, 10),
        ("yield", 13, 14),
        ("record", 15, 16),
        ("sealed", 16, 17),
        ("permits", 16, 17),
    ] {
        check_releases(
            &format!("class {name} {{}} {}", program("")),
            &[before],
            &[before, restricted],
        );
    }
}

#[test]
fn local_enum_gates_include_initializers_and_lambdas() {
    for body in [
        "{ enum Local { A } }",
        "static { enum Local { A } }",
        "Runnable f = () -> { enum Local { A } }; ",
    ] {
        check(&program(body), &[17, 21]);
    }
}

#[test]
fn local_interface_gates_include_initializers_and_lambdas() {
    for body in [
        "{ interface Local {} }",
        "static { interface Local {} }",
        "Runnable f = () -> { interface Local {} }; ",
    ] {
        check(&program(body), &[17, 21]);
    }
}

#[test]
fn member_enums_and_interfaces_remain_legal_in_java8() {
    check(
        &program("enum E { A } interface I { int value(); }"),
        &[8, 11, 17, 21],
    );
}

#[test]
fn qualified_integer_and_string_switch_constants_remain_legal_in_java8() {
    check(
        &program(
            "static final int NUMBER = 1; static final String TEXT = \"one\"; int f(int x) { switch(x) { case VersionProbe.NUMBER: return 1; default: return 0; } } int f(String x) { switch(x) { case VersionProbe.TEXT: return 1; default: return 0; } }",
        ),
        &[8, 11, 17, 21],
    );
}

#[test]
fn anonymous_reparsing_preserves_legacy_identifiers_and_annotated_type_names() {
    check(
        r#"import java.lang.annotation.*;
@Target(ElementType.TYPE_USE) @interface Mark {}
class record {}
public class VersionProbe {
    static Object value = new @Mark record() {
        int _ = 7;
        public String toString() { return String.valueOf(_); }
    };
    public static void main(String[] args) { System.out.println(value.toString()); }
}"#,
        &[8],
    );
    check(
        r#"import java.lang.annotation.*;
@Target(ElementType.TYPE_USE) @interface Mark {}
public class VersionProbe {
    static Object value = new @Mark Object() {
        <record> record identity(record value) { return value; }
    };
    public static void main(String[] args) { System.out.println("ok"); }
}"#,
        &[8, 11],
    );
}
