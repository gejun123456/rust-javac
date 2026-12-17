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
    let home = std::env::var_os(if version == 8 {
        "JAVA8_HOME"
    } else {
        "JAVA_HOME"
    })
    .unwrap();
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "rusty-ground-inference-{}-{stamp}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(root.join("javac")).unwrap();
    let file = root.join("GroundInferenceInputs.java");
    fs::write(&file, source).unwrap();
    let bin = PathBuf::from(home).join("bin");
    let mut command = Command::new(bin.join("javac.exe"));
    command.args(["-encoding", "UTF-8", "-proc:none"]);
    if version == 8 {
        command.args(["-source", "8", "-target", "8"]);
    } else {
        command.args(["--release", &version.to_string()]);
    }
    let reference = command
        .arg("-d")
        .arg(root.join("javac"))
        .arg(&file)
        .output()
        .unwrap();
    assert_eq!(
        !reference.status.success(),
        reject,
        "source: {source}\njavac: {}",
        String::from_utf8_lossy(&reference.stderr)
    );
    let mut config = CompilerConfig::new();
    config.java_version = version;
    config.source_files = vec![file.to_string_lossy().into_owned()];
    config.output_dir = root.join("rust").to_string_lossy().into_owned();
    let result = compile(config);
    if reject {
        assert!(result.is_err(), "invalid Java accepted: {source}");
    } else {
        result.unwrap_or_else(|errors| panic!("source: {source}\n{}", errors.join("\n")));
        let run = |directory: &str| {
            let output = Command::new(bin.join("java.exe"))
                .args(["-Xverify:all", "-cp"])
                .arg(root.join(directory))
                .arg("GroundInferenceInputs")
                .output()
                .unwrap();
            assert!(output.status.success(), "{directory} JVM: {}", String::from_utf8_lossy(&output.stderr));
            output.stdout
        };
        assert_eq!(run("rust"), run("javac"), "source: {source}");
    }
    fs::remove_dir_all(root).unwrap();
}


#[test]
fn wildcard_ground_targets_preserve_variables_until_lambda_results_are_inferred() {
    let source=r#"import java.util.function.*;
public class GroundInferenceInputs{
    static<A,R>R transform(A value,Function<? super A,? extends R> fn){return fn.apply(value);}
    static<A,R>java.util.List<R> wrap(A value,Function<? super A,? extends R> fn){return java.util.Arrays.asList(fn.apply(value));}
    public static void main(String[]args){String result=transform(123,value->value.toString());java.util.List<String> list=wrap(456,value->value.toString());System.out.println(result+":"+list.get(0));}
}"#;
    for version in [8,21] {check(source,false,version);}
}

#[test]
fn ground_intersections_keep_declared_type_variables_and_their_variable_bound_chains() {
    let source=r#"import java.util.function.*;
public class GroundInferenceInputs{
    static<T>Function<T,T> identity(){Function<? super T,? extends T> fn=value->value;return value->fn.apply(value);}
    static<S,T extends S>Function<T,S> upcast(){Function<? super T,? extends S> fn=value->value;return value->fn.apply(value);}
    static<T extends Number>Function<T,Number> number(){Function<? super T,? extends T> fn=value->value;return value->fn.apply(value);}
    public static void main(String[]args){System.out.println(GroundInferenceInputs.<String>identity().apply("identity"));System.out.println(GroundInferenceInputs.<CharSequence,String>upcast().apply("bound"));System.out.println(GroundInferenceInputs.<Integer>number().apply(7));}
}"#;
    for version in [8,21] {check(source,false,version);}
}

