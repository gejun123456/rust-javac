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
        "rusty-javac-receiver-factory-defaults-{}-{stamp}-{}",
        std::process::id(),
        NEXT_TEMP_DIR.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&root).unwrap();
    let source_file = root.join("ReceiverFactoryDefaults.java");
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
                .arg("ReceiverFactoryDefaults")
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
fn lambda_scopes_keep_provisional_inputs_distinct_from_closed_factory_inputs() {
    for version in [8,21] {
        check(r#"import java.util.function.*;public class ReceiverFactoryDefaults{
            static class B<T>{static<T>B<T>of(Object hint){return new B<T>();}void with(Supplier<T>s){System.out.println(s.get());}}
            public static void main(String[]args){Supplier<Object>s=()->"value";Consumer<String>c=x->B.of("hint").with(s);c.accept("unused");}
        }"#,false,version);
        check(r#"import java.util.function.*;public class ReceiverFactoryDefaults{
            static class B<T>{final T value;B(T value){this.value=value;}static<T>B<T>of(T value){return new B<T>(value);}T get(){return value;}}
            public static void main(String[]args){Function<String,String>f=x->B.of(x).get().trim();System.out.println(f.apply(" value "));}
        }"#,false,version);
        check(r#"import java.util.function.*;public class ReceiverFactoryDefaults{
            static class B<T>{static<T>B<T>of(Object hint){return null;}void with(Supplier<T>s){}}
            static<T>void bad(Supplier<T>s){Consumer<String>c=x->B.of("hint").with(s);}
        }"#,true,version);
    }
}



#[test]
fn standalone_factory_receivers_minimize_unanchored_variables_after_proper_inputs(){for version in [8,21]{check(r#"
import java.util.function.*;
public class ReceiverFactoryDefaults{
 static class Box<T>{final String label;Box(String label){this.label=label;}static<T>Box<T>of(Object hint){return new Box<T>(hint.toString());}Box<T>with(Supplier<T>s){System.out.println(label+":"+s.get());return this;}}
 static class Anchored<T>{static<T>Anchored<T>of(Class<T>type){return new Anchored<T>();}void with(Supplier<T>s){System.out.println(s.get());}}
 static<T>void explicit(Supplier<T>s){Box.<T>of("explicit").with(s);}
 static<T>void proper(Class<T>type,Supplier<T>s){Anchored.of(type).with(s);}
 public static void main(String[]args){Supplier<Object>value=()->"value";Box.of("plain").with(value);(Box.of("parentheses")).with(value);explicit(()->"fixed");proper(String.class,()->"anchored");}
}
"#,false,version);}}
#[test]
fn member_arguments_do_not_infer_standalone_receivers_or_override_type_anchors(){for version in [8,21]{check(r#"import java.util.function.*;public class ReceiverFactoryDefaults{static class B<T>{static<T>B<T>of(Object hint){return null;}void with(Supplier<T>s){}}static<T>void bad(Supplier<T>s){B.of("hint").with(s);}}"#,true,version);check(r#"import java.util.function.*;public class ReceiverFactoryDefaults{static class B<T>{static<T>B<T>of(Class<T>type){return null;}void with(Supplier<T>s){}}static void bad(Supplier<Integer>s){B.of(String.class).with(s);}}"#,true,version);check(r#"import java.util.function.*;public class ReceiverFactoryDefaults{static class B<T>{static<T>B<T>of(Object hint){return null;}void with(Supplier<T>s){}}static void bad(Supplier<Integer>s){B.<String>of("hint").with(s);}}"#,true,version);}}
