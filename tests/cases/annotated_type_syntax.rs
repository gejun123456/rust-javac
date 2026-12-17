use rusty_javac::{compile, CompilerConfig};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
};
static NEXT: AtomicU64 = AtomicU64::new(0);

fn classes(root: &Path) -> Vec<PathBuf> {
    fn visit(root: &Path, current: &Path, result: &mut Vec<PathBuf>) {
        for entry in fs::read_dir(current).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                visit(root, &path, result);
            } else if path
                .extension()
                .is_some_and(|extension| extension == "class")
            {
                result.push(path.strip_prefix(root).unwrap().to_path_buf());
            }
        }
    }
    let mut result = Vec::new();
    visit(root, root, &mut result);
    result.sort();
    result
}

#[test]
fn annotated_array_dimensions_varargs_and_casts_keep_valid_java8_and_java21_behavior() {
    let source = r#"import java.lang.annotation.*;
@Target(ElementType.TYPE_USE) @Retention(RetentionPolicy.RUNTIME) @interface A {}
public class Probe {
    static int @A [] values=new int[]{3};
    static int sum(int @A ... input){int result=0;for(int value:input){result+=value;}return result;}
    public static void main(String[]args){Object value=(@A String) "cast";System.out.println(value);System.out.println(sum(1,2,3)+values[0]);}
}"#;
    check_positive(source);
}

#[test]
fn unannotated_class_literals_keep_valid_java8_and_java21_behavior() {
    check_positive(
        r#"public class Probe {
    public static void main(String[] args) {
        System.out.println(String.class.getName());
        System.out.println(java.lang.String.class.getName());
        System.out.println(int.class.getName());
        System.out.println(void.class.getName());
        System.out.println(int[][].class.getName());
        System.out.println(String[].class.getName());
    }
}"#,
    );
}

fn check_positive(source: &str) {
    for (version, key) in [(8, "JAVA8_HOME"), (21, "JAVA_HOME")] {
        let home =
            PathBuf::from(std::env::var_os(key).expect("JAVA8_HOME and JAVA_HOME are required"));
        let directory = std::env::temp_dir().join(format!(
            "rust-valid-type-annotations-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(directory.join("javac")).unwrap();
        let file = directory.join("Probe.java");
        fs::write(&file, source).unwrap();
        let mut javac = Command::new(home.join("bin/javac.exe"));
        javac.args(["-encoding", "UTF-8", "-proc:none"]);
        if version == 21 {
            javac.args(["--release", "21"]);
        }
        let reference = javac
            .arg("-d")
            .arg(directory.join("javac"))
            .arg(&file)
            .output()
            .unwrap();
        assert!(
            reference.status.success(),
            "{}",
            String::from_utf8_lossy(&reference.stderr)
        );
        let mut config = CompilerConfig::new();
        config.java_version = version;
        config.source_files = vec![file.to_string_lossy().into_owned()];
        config.output_dir = directory.join("rust").to_string_lossy().into_owned();
        compile(config).unwrap_or_else(|errors| panic!("{}", errors.join("\n")));
        assert_eq!(
            classes(&directory.join("rust")),
            classes(&directory.join("javac"))
        );
        let run = |classes: &str| {
            let output = Command::new(home.join("bin/java.exe"))
                .args(["-Xverify:all", "-cp"])
                .arg(directory.join(classes))
                .arg("Probe")
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            output.stdout
        };
        assert_eq!(run("rust"), run("javac"));
        fs::remove_dir_all(directory).unwrap();
    }
}
