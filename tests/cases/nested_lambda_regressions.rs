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
        "rusty-javac-nested-lambda-regressions-{}-{stamp}-{}",
        std::process::id(),
        NEXT_TEMP_DIR.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&root).unwrap();
    let source_file = root.join("NestedLambdaRegressions.java");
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
                .arg("NestedLambdaRegressions")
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
fn void_expression_lambdas_keep_runnable_overloads_applicable() {
    for version in [8, 21] {
        check(
            r#"
import java.util.concurrent.*;
public class NestedLambdaRegressions {
    interface Action<E extends Throwable> { void run() throws E; }
    static <E extends Throwable> void run(Action<E> action) throws E { action.run(); }
    public static void main(String[] args) throws Exception {
        ExecutorService service=Executors.newSingleThreadExecutor();
        try { service.submit(() -> run(() -> {})).get(); }
        finally { service.shutdown(); }
        System.out.println("runnable");
    }
}
"#,
            false,
            version,
        );
    }
}

#[test]
fn nested_anonymous_diamond_results_keep_parameterized_assignment_context() {
    for version in [11, 21] {
        check(
            r#"
import java.util.*;
import java.util.concurrent.*;
import java.util.function.*;
public class NestedLambdaRegressions {
    static class Bar<T> { protected Bar() {} }
    static <U> CompletableFuture<U> future(Supplier<U> supplier) {
        return CompletableFuture.completedFuture(supplier.get());
    }
    static <T> List<T> list(Supplier<List<T>> supplier,Bar<T> value) { return new ArrayList<T>(); }
    static <T extends List<String>> T boundedFactory() { return (T) Arrays.asList("bounded"); }
    public static void main(String[] args) {
        CompletableFuture<List<String>> value=future(() -> list(null,new Bar<>() {}));
        value=future(() -> list(null,new Bar<>() {}));
        System.out.println(value.join().size());
        System.out.println(boundedFactory().get(0).length());
    }
}
"#,
            false,
            version,
        );
    }
}

#[test]
fn explicit_lambda_parameters_must_fit_contravariant_generic_bounds() {
    for version in [8, 21] {
        check(
            r#"
import java.util.*;
import java.util.stream.*;
class NestedLambdaRegressions {
    void invalid(Stream<Map.Entry<Long,List<String>>> stream) {
        stream.sorted(Map.Entry.comparingByKey()
            .thenComparing((Map.Entry<Long,List<String>> entry) -> entry.getValue().hashCode())).count();
    }
}
"#,
            true,
            version,
        );
        check(
            r#"
import java.util.*;
import java.util.function.*;
public class NestedLambdaRegressions {
    public static void main(String[] args) {
        List<Map.Entry<Long,List<String>>> values=new ArrayList<>();
        values.add(new AbstractMap.SimpleEntry<>(2L,Arrays.asList("second")));
        values.add(new AbstractMap.SimpleEntry<>(1L,Arrays.asList("first")));
        values.sort(Map.Entry.<Long,List<String>>comparingByKey()
            .thenComparing((Map.Entry<Long,List<String>> entry) -> entry.getValue().hashCode()));
        System.out.println(values.get(0).getKey());
        Function<? super String,Object> function=(Object value) -> value;
        System.out.println(function.apply("lower"));
    }
}
"#,
            false,
            version,
        );
    }
}
