use rusty_javac::{CompilerConfig, compile};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

static NEXT_DIRECTORY: AtomicU64 = AtomicU64::new(0);

fn java_tool(home: &Path, name: &str) -> PathBuf {
    home.join("bin")
        .join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
}

fn check(source: &str, minimum: u32) {
    check_source(source, Some(minimum));
}

fn check_source(source: &str, minimum: Option<u32>) {
    let home =
        PathBuf::from(std::env::var_os("JAVA_HOME").expect("JAVA_HOME must point to JDK 21"));
    for release in [8, 11, 17, 21] {
        let accepted = minimum.is_some_and(|minimum| release >= minimum);
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "rust-javac-source-version-{}-{stamp}-{}",
            std::process::id(),
            NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&root).unwrap();
        let file = root.join("VersionProbe.java");
        fs::write(&file, source).unwrap();
        let native_dir = root.join("javac");
        let rust_dir = root.join("rust");
        let native = Command::new(java_tool(&home, "javac"))
            .args(["--release", &release.to_string(), "-proc:none", "-d"])
            .arg(&native_dir)
            .arg(&file)
            .output()
            .unwrap();
        assert_eq!(
            native.status.success(),
            accepted,
            "javac release {release}: {}\n{source}",
            String::from_utf8_lossy(&native.stderr)
        );
        let mut config = CompilerConfig::new();
        config.java_version = release;
        config.source_files = vec![file.to_string_lossy().into_owned()];
        config.output_dir = rust_dir.to_string_lossy().into_owned();
        let result = compile(config);
        assert_eq!(
            result.is_ok(),
            accepted,
            "Rust release {release}: {result:?}\n{source}"
        );
        if accepted {
            for entry in fs::read_dir(&rust_dir).unwrap() {
                let path = entry.unwrap().path();
                if path
                    .extension()
                    .is_some_and(|extension| extension == "class")
                {
                    let bytes = fs::read(path).unwrap();
                    assert_eq!(
                        u16::from_be_bytes([bytes[6], bytes[7]]),
                        (release + 44) as u16
                    );
                }
            }
            let mut runtimes = vec![home.clone()];
            if release == 8 {
                runtimes.push(PathBuf::from(
                    std::env::var_os("JAVA8_HOME").expect("JAVA8_HOME is required"),
                ));
            }
            for runtime in runtimes {
                let run = |output: &Path| {
                    let result = Command::new(java_tool(&runtime, "java"))
                        .args(["-Xverify:all", "-cp"])
                        .arg(output)
                        .arg("VersionProbe")
                        .output()
                        .unwrap();
                    assert!(
                        result.status.success(),
                        "JVM {runtime:?}, {output:?}: {}\n{source}",
                        String::from_utf8_lossy(&result.stderr)
                    );
                    result.stdout
                };
                assert_eq!(
                    run(&rust_dir),
                    run(&native_dir),
                    "runtime output mismatch at release {release}\n{source}"
                );
            }
        } else {
            assert!(!rust_dir.join("VersionProbe.class").exists());
        }
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn inferred_locals_loops_and_resources_require_java10() {
    check(
        r#"
public class VersionProbe {
    public static void main(String[] args) {
        var text = "value";
        for (var i = 0; i < 2; i++) System.out.println(text.length() + i);
        for (var number : new int[] { 3, 4 }) System.out.println(number);
    }
}
"#,
        10,
    );
    check(
        r#"
public class VersionProbe {
    public static void main(String[] args) throws Exception {
        try (var input = new java.io.ByteArrayInputStream(new byte[] { 7 })) {
            System.out.println(input.read());
        }
    }
}
"#,
        10,
    );
}

#[test]
fn switch_expressions_rules_and_grouped_labels_require_java14() {
    for method in [
        "static int f(int n) { return switch(n) { case 0 -> 1; default -> 2; }; }",
        "static int f(int n) { return switch(n) { case 0: yield 1; default: yield 2; }; }",
        "static int f(int n) { int result; switch(n) { case 0 -> result = 1; default -> result = 2; } return result; }",
        "static int f(int n) { switch(n) { case 0, 1: return 1; default: return 2; } }",
    ] {
        check(
            &format!(
                "public class VersionProbe {{ {method} public static void main(String[] args) {{ System.out.println(f(0) + f(2)); }} }}"
            ),
            14,
        );
    }
}

#[test]
fn private_interface_instance_and_static_methods_require_java9() {
    check(
        r#"
interface Feature {
    private int first() { return 2; }
    private static int second() { return 3; }
    default int value() { return first() + second(); }
}
public class VersionProbe implements Feature {
    public static void main(String[] args) {
        System.out.println(new VersionProbe().value());
    }
}
"#,
        9,
    );
}

#[test]
fn existing_variable_and_field_resources_require_java9() {
    check(
        r#"
public class VersionProbe {
    static final AutoCloseable FIELD = () -> System.out.println("field closed");
    public static void main(String[] args) throws Exception {
        AutoCloseable resource = () -> System.out.println("local closed");
        try (resource) { System.out.println("local body"); }
        try (FIELD) { System.out.println("field body"); }
    }
}
"#,
        9,
    );
}

#[test]
fn static_declarations_in_inner_classes_require_java16() {
    for (declaration, action) in [
        (
            "static int number = 2;",
            "System.out.println(Inner.number);",
        ),
        (
            "static int value() { return 3; }",
            "System.out.println(Inner.value());",
        ),
        (
            "static { System.out.println(\"initialized\"); }",
            "new VersionProbe().new Inner();",
        ),
        (
            "static final Integer BOXED = 4;",
            "System.out.println(Inner.BOXED);",
        ),
        (
            "static class Nested {}",
            "System.out.println(Inner.Nested.class.getName());",
        ),
        (
            "interface Nested {}",
            "System.out.println(Inner.Nested.class.getName());",
        ),
        (
            "enum Nested { ONE }",
            "System.out.println(Inner.Nested.class.getName());",
        ),
    ] {
        check(
            &format!(
                "public class VersionProbe {{ class Inner {{ {declaration} }} public static void main(String[] args) {{ {action} }} }}"
            ),
            16,
        );
    }
}

#[test]
fn local_and_anonymous_classes_in_static_context_still_require_java16_for_static_members() {
    check(
        r#"
public class VersionProbe {
    public static void main(String[] args) {
        class Local { static int value = 2; }
        System.out.println(Local.value);
        Object instance = new Object() { static int value = 3; };
        System.out.println(instance != null);
    }
}
"#,
        16,
    );
}

#[test]
fn constant_inner_fields_and_static_nested_classes_remain_valid_on_java8() {
    check(
        r#"
public class VersionProbe {
    class Inner {
        static final int NUMBER = 1 + 2;
        static final String TEXT = "con" + "stant";
    }
    static class Nested {
        static int number = 4;
        static { number++; }
        static int value() { return number; }
    }
    public static void main(String[] args) {
        System.out.println(Inner.NUMBER + Inner.TEXT);
        System.out.println(Nested.value());
        class Local { static final int NUMBER = 6; }
        System.out.println(Local.NUMBER);
    }
}
"#,
        8,
    );
    check(
        r#"
interface Container {
    class Nested { static int value() { return 7; } }
}
public class VersionProbe {
    public static void main(String[] args) { System.out.println(Container.Nested.value()); }
}
"#,
        8,
    );
}

#[test]
fn var_lambda_parameters_require_java11() {
    check(
        r#"
public class VersionProbe {
    public static void main(String[] args) {
        java.util.function.Function<String, Integer> length = (var text) -> text.length();
        System.out.println(length.apply("value"));
    }
}
"#,
        11,
    );
}

#[test]
fn anonymous_diamond_requires_java9() {
    check(
        r#"
public class VersionProbe {
    public static void main(String[] args) {
        java.util.List<String> values = new java.util.ArrayList<>() {};
        values.add("value");
        System.out.println(values.get(0));
    }
}
"#,
        9,
    );
}

#[test]
fn unused_record_and_sealed_declarations_still_require_their_source_levels() {
    check(
        r#"
public class VersionProbe {
    public static void main(String[] args) {
        if (false) { record Local(int value) {} }
        System.out.println("ok");
    }
}
"#,
        16,
    );
    check(
        r#"
public class VersionProbe {
    static sealed class Parent permits Child {}
    static final class Child extends Parent {}
    public static void main(String[] args) { System.out.println("ok"); }
}
"#,
        17,
    );
}

#[test]
fn local_enum_declarations_require_java16() {
    check(
        r#"
public class VersionProbe {
    public static void main(String[] args) {
        enum Local { ONE }
        System.out.println(Local.ONE);
    }
}
"#,
        16,
    );
}

#[test]
fn local_interface_declarations_require_java16() {
    check(
        r#"
public class VersionProbe {
    public static void main(String[] args) {
        interface Local { int value(); }
        Local instance = () -> 1;
        System.out.println(instance.value());
    }
}
"#,
        16,
    );
}

#[test]
fn inferred_for_and_local_declarations_reject_invalid_inference_forms() {
    for declaration in [
        "var i = 0, j = 1",
        "var[] i = new int[] { 1 }",
        "var i[] = new int[] { 1 }",
        "var i = null",
        "var i",
        "var i = () -> {}",
        "var i = String::trim",
        "var i = { 1, 2 }",
        "var i = System.gc()",
    ] {
        check_source(
            &format!(
                "public class VersionProbe {{ public static void main(String[] args) {{ for ({declaration}; ; ) {{ break; }} }} }}"
            ),
            None,
        );
    }
    for declaration in [
        "var x = null",
        "var first = 1, second = 2",
        "var[] x = new int[] { 1 }",
    ] {
        check_source(
            &format!(
                "public class VersionProbe {{ public static void main(String[] args) {{ {declaration}; }} }}"
            ),
            None,
        );
    }
    // A cast supplies a standalone type, even when its value is null or a
    // lambda. These declarations remain legal inference inputs.
    check(
        r#"
public class VersionProbe {
    public static void main(String[] args) {
        var text = (String) null;
        var function = (java.util.function.Function<String, Integer>) value -> value.length();
        var values = new int[] { 1, 2 };
        System.out.println(text == null);
        System.out.println(function.apply("value"));
        System.out.println(values.length);
    }
}
"#,
        10,
    );
}
