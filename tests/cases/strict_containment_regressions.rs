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
        "rusty-javac-strict-containment-{}-{stamp}-{}",
        std::process::id(),
        NEXT_TEMP_DIR.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&root).unwrap();
    let source_file = root.join("StrictContainment.java");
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
                .arg("StrictContainment")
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
fn capture_bounded_sam_returns_remain_functional() {
    for version in [8, 21] {
        for factory in ["<K,V> Node<K,V>", "<A,B> Node<A,B>"] {
            let source = format!(
                r#"
import java.util.*;import java.util.function.*;import java.util.stream.*;import java.util.concurrent.*;
public abstract class StrictContainment {{
    interface Node<K,V>{{Stream<V> values();}}
    abstract {factory} create();
    abstract<T,K,V,M extends Node<K,V>>Collector<T,?,M> collect(Function<? super T,? extends K> key,Function<? super T,? extends Stream<? extends V>> value,Supplier<M> factory);
    void test(Map<String,Node<?,?>> nodes,ExecutorService executor){{
        executor.submit(()->nodes.entrySet().parallelStream().collect(collect(Map.Entry::getKey,e->e.getValue().values(),this::create)));
    }}
    public static void main(String[] args){{System.out.println("capture");}}
}}
"#
            );
            check(&source, false, version);
        }
    }
}

#[test]
fn raw_upper_bounds_do_not_establish_parameterized_wildcard_subtyping() {
    for version in [8, 21] {
        for (expected, actual, valid) in [
            ("Class<?>", "Class", true),
            ("Class<? extends Object>", "Class", true),
            ("Class<? extends Number>", "Class", true),
            ("Class<String>", "Class", true),
            ("Class<? extends Class<?>>", "Class<? extends Class>", false),
            (
                "Class<? extends Class<String>>",
                "Class<? extends Class>",
                false,
            ),
            ("Class<? super Class<?>>", "Class<? super Class>", true),
            ("Class<? super Class>", "Class<? super Class<?>>", false),
            ("Class<? extends Class<?>>", "Class<Class<String>>", true),
            (
                "Class<? extends Class<String>[]>",
                "Class<? extends Class[]>",
                false,
            ),
        ] {
            check(
                &format!(
                    "public class StrictContainment{{void f({actual} a){{{expected} b=a;}}public static void main(String[]args){{}}}}"
                ),
                !valid,
                version,
            );
        }
        check(
            "class StrictContainment{void f(){Class<? extends Class<StrictContainment>> x=StrictContainment.class.getClass();}}",
            true,
            version,
        );
        check(
            "public class StrictContainment{void f(){Class<? extends Class> x=StrictContainment.class.getClass();}public static void main(String[]args){}}",
            false,
            version,
        );
    }
}
