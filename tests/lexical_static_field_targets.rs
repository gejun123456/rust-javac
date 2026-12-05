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
        "rusty-javac-lexical-static-field-targets-{}-{stamp}-{}",
        std::process::id(),
        NEXT_TEMP_DIR.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&root).unwrap();
    let source_file = root.join("LexicalStaticFieldTargets.java");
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
                std::env::var_os("JAVA8_HOME")
                    .map(PathBuf::from)
                    .map(|home| home.join("bin/java.exe"))
                    .unwrap_or_else(|| java.join("java.exe"))
            } else {
                java.join("java.exe")
            };
            let out = Command::new(runtime)
                .args(["-Xverify:all", "-cp"])
                .arg(root.join(directory))
                .arg("LexicalStaticFieldTargets")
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
fn static_nested_fields_supply_lambda_inputs_and_use_real_private_access() {
 for version in [8,21] {check(r#"
import java.util.function.*;
public class LexicalStaticFieldTargets {
 private static final String FEATURE="literal";private static String dynamic="dynamic";private static long wide=1234567890123L;
 static String events="";
 static void accept(String key,Consumer<StringBuilder> action){StringBuilder b=new StringBuilder();action.accept(b);events+=key+":"+b+";";}
 static final class Nested{void run(){accept(FEATURE,b->{b.append("first");});accept(dynamic,b->{b.append(wide);});}}
 static final class Middle{static final class Deep{static void run(){accept(FEATURE,b->{b.append("deep");});}}}
 public static void main(String[]args){new Nested().run();Middle.Deep.run();if(!events.equals("literal:first;dynamic:1234567890123;literal:deep;"))throw new AssertionError(events);System.out.println(events);}
}
"#,false,version);}
}

#[test]
fn current_members_and_local_variables_shadow_lexical_static_fields() {
 for version in [8,21] {check(r#"
import java.util.function.*;
public class LexicalStaticFieldTargets {
 private static final String KEY="outer";static String events="";
 static void accept(String key,Consumer<StringBuilder> action){StringBuilder b=new StringBuilder();action.accept(b);events+="S"+key+":"+b+";";}
 static void accept(int key,Consumer<StringBuffer> action){StringBuffer b=new StringBuffer();action.accept(b);events+="I"+key+":"+b+";";}
 static class Base{protected static int KEY=9;}
 static class Own{static int KEY=7;void run(){accept(KEY,b->{b.append("own");});}void local(){String KEY="local";accept(KEY,b->{b.append("local");});}}
 static class Inherited extends Base{void run(){accept(KEY,b->{b.append("inherited");});}}
 public static void main(String[]args){new Own().run();new Own().local();new Inherited().run();if(!events.equals("I7:own;Slocal:local;I9:inherited;"))throw new AssertionError(events);System.out.println(events);}
}
"#,false,version);}
}

#[test]
fn lexical_lookup_needs_metadata_instance_and_compatible_consumer_types() {
 let sources=[
 r#"import java.util.function.*;public class LexicalStaticFieldTargets{static String KEY="outer";static void accept(String k,Consumer<StringBuilder>c){}static class Middle{String KEY="instance";static class Deep{void bad(){accept(KEY,b->b.append("bad"));}}}}"#,
 r#"import java.util.function.*;public class LexicalStaticFieldTargets{static void accept(String k,Consumer<StringBuilder>c){}static class Inner{String key="instance";static void bad(){accept(key,b->b.append("bad"));}}}"#,
 r#"import java.util.function.*;public class LexicalStaticFieldTargets{static String KEY="outer";static void accept(String k,Consumer<StringBuilder>c){}static class Inner{void bad(){accept(KEY,(Integer value)->{});}}}"#,
 r#"import java.util.function.*;class Host{private static String KEY="hidden";static void accept(String k,Consumer<StringBuilder>c){}}class Host$Pretender{void bad(){Host.accept(KEY,b->b.append("bad"));}}public class LexicalStaticFieldTargets{}"#,
 r#"import java.util.function.*;class Other{private static String KEY="hidden";}public class LexicalStaticFieldTargets{static void accept(String k,Consumer<StringBuilder>c){}static class Inner{void bad(){accept(Other.KEY,b->b.append("bad"));}}}"#,
 ];
 for version in [8,21]{for source in sources{check(source,true,version);}}
}
