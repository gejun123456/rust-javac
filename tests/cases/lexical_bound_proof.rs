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
        "rusty-javac-lexical-bound-proof-{}-{stamp}-{}",
        std::process::id(),
        NEXT_TEMP_DIR.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&root).unwrap();
    let source_file = root.join("LexicalBoundProof.java");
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
                .arg("LexicalBoundProof")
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
fn lexical_enclosing_variables_constrain_implicit_and_this_method_invocations() {
    for version in [8,21] {
        for call in ["take(1)", "this.take(1)", "(this).take(1)", "this.<Integer>take(null)"] {
            check(&format!("class LexicalBoundProof<S>{{class Inner{{<T extends S>void take(T value){{}}void f(){{{call};}}}}}}"),true,version);
        }
        check("class LexicalBoundProof<S>{class Mid<U>{class Deep<V>{<T extends S>void take(T value){}void f(){take(1);}}}}",true,version);
        check("class LexicalBoundProof<S extends Number>{class Inner{<T extends S>void take(T value){}void f(){take(1);}}}",true,version);
    }
}

#[test]
fn lexical_bound_checks_preserve_proper_variables_method_shadowing_and_raw_external_receivers() {
    for version in [8,21] {
        check(r#"public class LexicalBoundProof {
            static class Outer<S>{
                class Inner{
                    <T extends S>void take(T value){System.out.println(value);}
                    <S,T extends S>void shadow(T value){System.out.println(value);}
                    void proper(S value){take(value);this.<S>take(value);(this).take(value);shadow(1);}
                    <X extends S>void bounded(X value){take(value);}
                }
                class Mid<U>{class Deep<V>{<T extends S>void take(T value){}void proper(S value){take(value);}}}
            }
            // This valid body requires an Object overload. Its lexical
            // overload selection remains a separate inference issue.
            static class Choice<S extends Number>{class Inner{
                <T extends S>String choose(T value){return "typed";}
                String choose(Object value){return "object";}
                void compileOnly(){choose(1);}
            }}
            static void raw(Outer.Inner value){value.take(1);}
            public static void main(String[]args){
                Outer<String> outer=new Outer<String>();Outer<String>.Inner inner=outer.new Inner();
                inner.proper("proper");inner.bounded("bounded");raw(inner);
            }
        }"#,false,version);
    }
}
