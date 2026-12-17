//! A null sibling leaves one method variable without a lower bound. The
//! anonymous subclass still needs a parameterized supertype for its bridge.
use rusty_javac::{CompilerConfig, compile};
use std::{fs, path::PathBuf, process::Command};

const SOURCE: &str = r#"public class Probe {
    interface Notifier<T, A> { void invoke(T value, A data); }

    static abstract class Handler<T, A> implements Notifier<T, A> {
        public void invoke(T value, A data) { done(value, data); }
        public void done(T value, A data) { System.out.println("base"); }
    }

    interface Future<T> {
        <A> void listen(Notifier<? super T, A> listener, A data);
    }

    static class Source implements Future<String> {
        public <A> void listen(Notifier<? super String, A> listener, A data) {
            listener.invoke("handled", data);
        }
    }

    static void register(Future<String> f) {
        Runnable task = () -> {
            Future<String> local = f;
            local.listen(new Handler<>() {
                @Override public void done(String value, Object data) {
                    System.out.println(value);
                }
            }, null);
        };
        task.run();
    }

    public static void main(String[] args) { register(new Source()); }
}"#;

fn check(case: &str, source: &str, valid: bool) {
    let root = std::env::temp_dir().join(format!(
        "rusty-javac-anon-null-{}-{case}",
        std::process::id()
    ));
    fs::create_dir_all(&root).unwrap();
    let file = root.join("Probe.java");
    fs::write(&file, source).unwrap();
    let classes = root.join("out");
    let mut config = CompilerConfig::new();
    config.java_version = 17;
    config
        .source_files
        .push(file.to_string_lossy().into_owned());
    config.output_dir = classes.to_string_lossy().into_owned();
    let result = compile(config);
    if valid {
        result.unwrap_or_else(|errors| panic!("{case}: {}", errors.join("\n")));
        let home =
            PathBuf::from(std::env::var_os("JAVA_HOME").expect("JAVA_HOME must identify JDK 21"));
        let run = Command::new(
            home.join("bin")
                .join(format!("java{}", std::env::consts::EXE_SUFFIX)),
        )
        .args(["-Xverify:all", "-cp"])
        .arg(&classes)
        .arg("Probe")
        .output()
        .unwrap();
        assert!(run.status.success(), "{case}: {run:?}");
        // A missing bridge dispatches to Handler.done and prints "base".
        assert_eq!(
            String::from_utf8(run.stdout).unwrap().trim(),
            "handled",
            "{case}"
        );
    } else {
        let errors = result.unwrap_err().join("\n");
        assert!(
            errors.contains("method done does not override"),
            "{case}: {errors}"
        );
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn null_argument_keeps_receiver_type_and_uses_declared_upper_bound() {
    check("unbounded", SOURCE, true);
    let bounded = SOURCE.replace("<A> void listen", "<A extends Number> void listen");
    check(
        "bounded",
        &bounded.replace("Object data", "Number data"),
        true,
    );
    let non_null = SOURCE.replace("}, null);", "}, 12);");
    check(
        "non-null",
        &non_null.replace("Object data", "Integer data"),
        true,
    );
}

#[test]
fn override_cannot_pick_its_own_type_or_erase_other_constraints() {
    check(
        "wrong-receiver",
        &SOURCE.replace("done(String value", "done(Integer value"),
        false,
    );
    let narrower = SOURCE
        .replace("Object data", "String data")
        .replace("@Override ", "");
    check("implicit-override", &narrower, false);
    check(
        "wrong-bound",
        &SOURCE.replace("<A> void listen", "<A extends Number> void listen"),
        false,
    );
    check(
        "wrong-non-null",
        &SOURCE.replace("}, null);", "}, 12);"),
        false,
    );
}
