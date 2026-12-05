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
        "rusty-javac-private-overload-phases-{}-{stamp}-{}",
        std::process::id(),
        NEXT_TEMP_DIR.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&root).unwrap();
    let source_file = root.join("PrivateOverloadPhases.java");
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
            let runtime = if version == 8 {
                std::env::var_os("JAVA8_HOME").map(PathBuf::from)
                    .map(|home| home.join("bin/java.exe")).unwrap_or_else(|| java.join("java.exe"))
            } else { java.join("java.exe") };
            let out = Command::new(runtime)
                .args(["-Xverify:all", "-cp"])
                .arg(root.join(directory))
                .arg("PrivateOverloadPhases")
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
fn accessible_private_overloads_follow_phases_and_specificity_including_nestmates(){for version in [8,21]{
check(r#"
import java.util.function.*;
class Parent {public <T>T get(String key,Class<T> type,T fallback){throw new AssertionError("wrong inherited boxed overload");}}
public class PrivateOverloadPhases extends Parent {
 public<T>T get(String key,Class<T> type){return get(key,type,true);}
 private<T>T get(String key,Class<T> type,boolean flag){return null;}
 public String select(Object value){return "public";}
 private String select(String value){return "private";}
 public static String boxed(Object value){return "public-boxed";}
 private static String boxed(int value){return "private-primitive";}
 private static class Inner {String run(){return new PrivateOverloadPhases().select("inside-nest");}}
 public static void main(String[]args){PrivateOverloadPhases value=new PrivateOverloadPhases();System.out.println(value.get("key",String.class));System.out.println(value.select("direct"));System.out.println(value.select((Object)"object"));System.out.println(boxed(7));System.out.println(new Inner().run());Function<String,String> reference=value::select;System.out.println(reference.apply("reference"));}
}
"#,false,version);
check(r#"
class Other {public String pick(Object x){return "public";}private String pick(String x){throw new AssertionError("inaccessible private selected");}public static String box(Object x){return "public-boxed";}private static String box(int x){throw new AssertionError("private");}}
public class PrivateOverloadPhases {public static void main(String[]args){System.out.println(new Other().pick("outside"));System.out.println(Other.box(1));}}
"#,false,version);}}
#[test]
fn inaccessible_private_overloads_and_invariant_inherited_defaults_remain_rejected(){for version in [8,21]{
check(r#"class Other {private String pick(String s){return s;}}public class PrivateOverloadPhases {String bad(){return new Other().pick("bad");}}"#,true,version);
check(r#"class Other {private static int value(int n){return n;}}public class PrivateOverloadPhases {int bad(){return Other.value(1);}}"#,true,version);
check(r#"class Parent {public<T>T get(String k,Class<T>t,T value){return value;}}public class PrivateOverloadPhases extends Parent{<X>X bad(Class<X>t){return get("k",t,true);}}"#,true,version);
check(r#"public class PrivateOverloadPhases {private String f(Integer i){return "i";}private String f(Long l){return "l";}String bad(){return f(null);}}"#,true,version);
}}
