use rusty_javac::{CompilerConfig, compile};
use std::{
    fs,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};
static NEXT: AtomicU64 = AtomicU64::new(0);
fn check(source: &str, reject: bool, version: u32) {
    let root = std::env::temp_dir().join(format!(
        "rusty-javac-local-annotations-{}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&root).unwrap();
    let source_file = root.join("LocalAnnotationProbe.java");
    fs::write(&source_file, source).unwrap();
    let home = PathBuf::from(std::env::var_os("JAVA_HOME").expect("JAVA_HOME required"));
    let native = Command::new(home.join("bin/javac.exe"))
        .args([
            "-encoding",
            "UTF-8",
            "-proc:none",
            "--release",
            &version.to_string(),
            "-d",
        ])
        .arg(root.join("native"))
        .arg(&source_file)
        .output()
        .unwrap();
    assert_eq!(
        !native.status.success(),
        reject,
        "javac: {}",
        String::from_utf8_lossy(&native.stderr)
    );
    let mut config = CompilerConfig::new();
    config.java_version = version;
    config.source_files = vec![source_file.to_string_lossy().into_owned()];
    config.output_dir = root.join("rust").to_string_lossy().into_owned();
    let rust = compile(config);
    if reject {
        assert!(rust.is_err(), "invalid Java accepted: {source}");
    } else {
        rust.unwrap_or_else(|errors| panic!("{}", errors.join("\n")));
        let runtime = if version == 8 {
            PathBuf::from(std::env::var_os("JAVA8_HOME").expect("JAVA8_HOME required"))
        } else {
            home
        };
        let run = |directory: &str| {
            let out = Command::new(runtime.join("bin/java.exe"))
                .args(["-Xverify:all", "-cp"])
                .arg(root.join(directory))
                .arg("LocalAnnotationProbe")
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{directory} JVM: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            out.stdout
        };
        assert_eq!(run("native"), run("rust"));
    }
    fs::remove_dir_all(root).unwrap();
}
#[test]
fn local_type_declaration_annotations_are_not_rechecked_as_type_uses() {
    for version in [8, 21] {
        check(
            r#"
import java.lang.annotation.*;
@Retention(RetentionPolicy.RUNTIME) @interface M{}
@Retention(RetentionPolicy.RUNTIME) @Target(ElementType.TYPE) @interface TypeOnly{}
public class LocalAnnotationProbe {
 public static void main(String[]args){@M class Local{} @TypeOnly class Other{} @M int value=3;
  if(Local.class.getAnnotation(M.class)==null||Other.class.getAnnotation(TypeOnly.class)==null||value!=3)throw new AssertionError();
  System.out.println("local-annotations-ok");}
}
"#,
            false,
            version,
        );
        for source in [
            "import java.lang.annotation.*;@Target(ElementType.METHOD)@interface M{} public class LocalAnnotationProbe{void test(){@M class Local{}}}",
            "@interface M{} public class LocalAnnotationProbe{Object value=new @M Object();}",
        ] {
            check(source, true, version);
        }
    }
}
#[test]
fn local_implicitly_static_type_annotations_keep_their_declaration_location() {
    check(
        r#"
import java.lang.annotation.*;
@Retention(RetentionPolicy.RUNTIME) @Target(ElementType.TYPE) @interface M{}
public class LocalAnnotationProbe {
 public static void main(String[]args){@M record R(int x){} @M enum E{ONE} @M interface I{}
  if(R.class.getAnnotation(M.class)==null||E.class.getAnnotation(M.class)==null||I.class.getAnnotation(M.class)==null)throw new AssertionError();System.out.println("static-local-annotations-ok");}
}
"#,
        false,
        21,
    );
}

#[test]
fn annotated_final_locals_ternary_for_inits_and_surrogate_char_literals_execute() {
    for version in [8, 21] {
        check(
            r#"
import java.lang.annotation.*;
@Retention(RetentionPolicy.SOURCE) @interface LocalTag {}
public class LocalAnnotationProbe {
    static boolean isSurrogateChar(char c) {
        return c >= '\uD800' && c <= '\uDFFF';
    }
    public static void main(String[] args) {
        @LocalTag
        final String label = "ok";
        @SuppressWarnings("rawtypes") final java.util.List list = java.util.Collections.singletonList(label);
        int sum = 0;
        int start = -3;
        for (int i = start < 0 ? 0 : start; i < 4; i++) {
            sum += i;
        }
        if (!"ok".equals(list.get(0)) || sum != 6 || !isSurrogateChar('\uD800') || !isSurrogateChar('\uDFFF') || isSurrogateChar('A')) {
            throw new AssertionError();
        }
        System.out.println(label + "-" + sum + "-" + (int) '\uD800' + "-" + (int) '\uDFFF');
    }
}
"#,
            false,
            version,
        );
    }
}
