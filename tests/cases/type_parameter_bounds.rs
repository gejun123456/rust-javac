use rusty_javac::{CompilerConfig, compile};
use std::sync::atomic::{AtomicU64, Ordering};
static NEXT_TEMP_DIR: AtomicU64 = AtomicU64::new(0);
use std::{
    fs,
    path::PathBuf,
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

fn check(source: &str, reject: bool, version: u32) {
    let home = std::env::var_os("JAVA_HOME").expect("JAVA_HOME is required for javac comparison");
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "rusty-javac-type-parameter-bounds-{}-{stamp}-{}",
        std::process::id(),
        NEXT_TEMP_DIR.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&root).unwrap();
    let source_file = root.join("TypeParameterBounds.java");
    fs::write(&source_file, source).unwrap();
    let java = PathBuf::from(home).join("bin");
    let javac = Command::new(java.join("javac.exe"))
        .args([
            "-encoding",
            "UTF-8",
            "-proc:none",
            "--release",
            &version.to_string(),
            "-d",
        ])
        .arg(root.join("javac"))
        .arg(&source_file)
        .output()
        .unwrap();
    assert_eq!(
        !javac.status.success(),
        reject,
        "javac: {}",
        String::from_utf8_lossy(&javac.stderr)
    );
    let mut config = CompilerConfig::new();
    config.java_version = version;
    config.source_files = vec![source_file.to_string_lossy().into_owned()];
    config.output_dir = root.join("rust").to_string_lossy().into_owned();
    let result = compile(config);
    if reject {
        assert!(result.is_err(), "invalid Java was accepted");
    } else {
        result.unwrap_or_else(|errors| panic!("{}", errors.join("\n")));
        let run = |directory: &str| {
            let out = Command::new(java.join("java.exe"))
                .args(["-Xverify:all", "-cp"])
                .arg(root.join(directory))
                .arg("TypeParameterBounds")
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "JVM: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            out.stdout
        };
        assert_eq!(run("rust"), run("javac"));
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn intersection_bounds_cannot_inherit_distinct_arguments_of_one_generic_type() {
    for version in [8, 21] {
        for source in [
            "class TypeParameterBounds<T extends String & Comparable<Integer>>{}",
            "interface I<T>{}interface Left extends I<String>{}interface Right extends I<Integer>{}class TypeParameterBounds<T extends Left & Right>{}",
            "interface I<T>{}interface Left<X> extends I<X>{}interface Right<Y> extends I<Y>{}class TypeParameterBounds{<T extends Left<String> & Right<Integer>>void method(){}}",
        ] {
            check(source, true, version);
        }
        check(
            r#"
import java.util.*;
public class TypeParameterBounds<T extends String & Comparable<String>> {
    interface I<T>{}interface Left<X> extends I<X>{}interface Right<Y> extends I<Y>{}
    <X,T extends Left<X> & Right<X>>void method(){}
    static class Lists<T extends ArrayList<String> & List<String>>{}
    public static void main(String[] args){System.out.println("ok");}
}
"#,
            false,
            version,
        );
    }
}

#[test]
fn dependent_wildcard_bounds_preserve_capture_glb_components() {
    for version in [8,21] {
        for (first,second,reject) in [
            ("? extends Number","? extends Integer",true),
            ("?","? extends Integer",true),
            ("? extends Number","? extends Number",false),
            ("? extends Integer","? extends Integer",false),
            ("? super Integer","? extends Integer",false),
            ("? extends Number","?",false),
            ("? extends Number","? extends Runnable",false),
            ("? extends Runnable","? extends Integer",true),
            ("? extends Runnable","? extends Number",true),
        ] {
            check(&format!("class Pair<T,U extends T>{{}}public class TypeParameterBounds{{Pair<{first},{second}> value;public static void main(String[]args){{}}}}"),reject,version);
        }
        check("interface I{}interface J{}class A{}class B extends A implements I,J{}class Pair<T extends A & J,U extends T>{}class TypeParameterBounds{Pair<? extends I,? extends B> value;}",true,version);
        check("interface I{}interface J{}class Pair<T extends I & J,U extends T>{}public class TypeParameterBounds{Pair<? extends I,? extends J> value;public static void main(String[]args){}}",false,version);
    }
}

#[test]
fn intersection_member_returns_capture_each_wildcard_bound_independently() {
    for version in [8,21] {
        for (left,right,reject) in [("?","?",true),("? extends Number","Integer",true),("String","CharSequence",false),("String","String",false)] {
            check(&format!("interface A<T>{{T value();}}interface B<T>{{T value();}}public class TypeParameterBounds<X extends A<{left}>&B<{right}>>{{public static void main(String[]args){{}}}}"),reject,version);
        }
        check("interface A<T>{T value();}interface B<T>{T value();}public class TypeParameterBounds<Y,X extends A<Y>&B<Y>>{public static void main(String[]args){}}",false,version);
    }
}
