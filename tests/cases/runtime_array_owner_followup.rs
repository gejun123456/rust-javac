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
        "rust-array-owner-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&path).unwrap();
    path
}
fn rust(file: &Path, output: &Path, version: u32) -> Result<(), Vec<String>> {
    let mut config = CompilerConfig::new();
    config.java_version = version;
    config.source_files = vec![file.to_string_lossy().into_owned()];
    config.output_dir = output.to_string_lossy().into_owned();
    compile(config)
}
fn home(version: u32) -> Option<PathBuf> {
    (if version == 8 {
        std::env::var_os("JAVA8_HOME").or_else(|| std::env::var_os("JAVA_HOME"))
    } else {
        std::env::var_os("JAVA_HOME")
    })
    .map(PathBuf::from)
}
fn javac(home: &Path, file: &Path, output: &Path, version: u32) -> bool {
    fs::create_dir_all(output).unwrap();
    let mut command = Command::new(home.join("bin/javac.exe"));
    command.args(["-proc:none"]);
    if version == 8 && std::env::var_os("JAVA8_HOME").is_some() {
        command.args(["-source", "8", "-target", "8"]);
    } else {
        command.args(["--release", &version.to_string()]);
    }
    command
        .arg("-d")
        .arg(output)
        .arg(file)
        .output()
        .unwrap()
        .status
        .success()
}
fn run(home: &Path, output: &Path) -> Vec<u8> {
    let result = Command::new(home.join("bin/java.exe"))
        .args(["-Xverify:all", "-cp"])
        .arg(output)
        .arg("ArrayOwner")
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    result.stdout
}

#[test]
fn member_array_components_require_reifiable_enclosing_types() {
    for version in [8, 21] {
        for (component, accepted) in [
            ("Outer<?>.Inner<?>.Leaf", true),
            ("Outer<?>.Inner<Object>.Leaf", false),
            ("Outer<Object>.Inner<?>.Leaf", false),
            ("Outer.Inner.Leaf", true),
            ("Outer<? extends Object>.Inner<?>.Leaf", true),
            ("Sub<?>.Inner<?>.Leaf", false),
            ("SubPlain.Inner<?>.Leaf", false),
            ("Sub.Inner.Leaf", true),
            ("SubPlain.Inner.Leaf", true),
            ("Through<?>.Inner<?>.Leaf", true),
            ("Outer.Static<?>.Leaf", true),
            ("Outer.Static<Object>.Leaf", false),
            ("java.util.List<? extends Object>", true),
            ("java.util.List<? super Object>", false),
        ] {
            let dir = directory();
            let file = dir.join("ArrayOwner.java");
            fs::write(&file,format!(r#"
            class Outer<T>{{class Inner<U>{{class Leaf{{}}}}static class Static<U>{{class Leaf{{}}}}}}
            class Sub<T> extends Outer<String>{{}}class SubPlain extends Outer<String>{{}}
            class Through<T> extends Outer<T>{{}}
            public class ArrayOwner{{public static void main(String[] args){{Object value=new {component}[2];System.out.println(java.lang.reflect.Array.getLength(value));}}}}
        "#)).unwrap();
            let output = dir.join("rust");
            let result = rust(&file, &output, version);
            assert_eq!(
                result.is_ok(),
                accepted,
                "{version} {component}: {result:?}"
            );
            if let Some(home) = home(version) {
                let reference = dir.join("javac");
                let mut reference_accepted = javac(&home, &file, &reference, version);
                // Older JDK8 compilers do not normalize ? extends Object to ?.
                // A modern compiler can still provide the Java8 classfile oracle.
                if !reference_accepted
                    && accepted
                    && version == 8
                    && component.contains("? extends Object")
                    && let Ok(modern) = std::env::var("JAVA_HOME")
                {
                    reference_accepted = javac(Path::new(&modern), &file, &reference, version);
                }
                assert_eq!(reference_accepted, accepted, "{version} {component}");
                if accepted {
                    assert_eq!(run(&home, &output), run(&home, &reference));
                }
            }
            fs::remove_dir_all(dir).unwrap();
        }
    }
}

#[test]
fn simple_member_array_names_keep_implicit_enclosing_parameters_and_raw_erasure() {
    for version in [8, 21] {
        for (members, expression, accepted) in [
            ("class Inner<U>{}", "new Inner<?>[2]", false),
            ("class Inner<U>{}", "new Inner[2]", true),
            ("class Inner{}", "new Inner[2]", false),
            (
                "class Inner<U>{class Leaf{}}",
                "new Inner<?>.Leaf[2]",
                false,
            ),
            ("class Inner<U>{class Leaf{}}", "new Inner.Leaf[2]", true),
            (
                "static class Inner<U>{class Leaf{}}",
                "new Inner<?>.Leaf[2]",
                true,
            ),
        ] {
            let dir = directory();
            let file = dir.join("ArrayOwner.java");
            fs::write(&file,format!("public class ArrayOwner<T>{{{members}Object value(){{return {expression};}}public static void main(String[] args){{System.out.println(java.lang.reflect.Array.getLength(new ArrayOwner<String>().value()));}}}}")).unwrap();
            let output = dir.join("rust");
            let result = rust(&file, &output, version);
            assert_eq!(
                result.is_ok(),
                accepted,
                "{version} {members} / {expression}: {result:?}"
            );
            if let Some(home) = home(version) {
                let reference = dir.join("javac");
                assert_eq!(javac(&home, &file, &reference, version), accepted);
                if accepted {
                    assert_eq!(run(&home, &output), run(&home, &reference));
                }
            }
            fs::remove_dir_all(dir).unwrap();
        }
    }
}
