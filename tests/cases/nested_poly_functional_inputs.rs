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
        "rusty-nested-functional-{}-{stamp}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(root.join("javac")).unwrap();
    let file = root.join("NestedFunctionalInputs.java");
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
                .arg("NestedFunctionalInputs")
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
fn nested_generic_calls_propagate_functional_input_context_from_assignments_and_invocations() {
    let source=r#"import java.util.*;import java.util.function.*;import java.util.stream.*;
public class NestedFunctionalInputs {
    <P>List<List<P>> perm(List<P> values){return Arrays.asList(values);}
    void use(List<List<UnaryOperator<IntStream>>> values){System.out.println(values.get(0).get(0).apply(IntStream.of(2,1)).findFirst().getAsInt());}
    List<List<UnaryOperator<IntStream>>> returned(){return perm(Arrays.asList(stream->stream.sorted()));}
    void test(){List<List<UnaryOperator<IntStream>>> values=perm(Arrays.asList(stream->stream.sorted()));use(values);use(perm(Arrays.asList(stream->stream.sorted())));use(this.perm(Arrays.asList(IntStream::sorted)));use(perm(Arrays.asList(stream->stream.sorted(),IntStream::sorted)));use(returned());}
    public static void main(String[]args){new NestedFunctionalInputs().test();}
}"#;
    for version in [8,21] {check(source,false,version);}
}

#[test]
fn nested_identity_calls_propagate_checked_function_targets_from_field_initializers() {
    let source=r#"public class NestedFunctionalInputs {
        java.util.concurrent.Callable<Number> value=id(id(()->{if(true)throw new java.io.IOException();return 0;}));
        static<Z>Z id(Z value){return value;}
        public static void main(String[]args)throws Exception{try{new NestedFunctionalInputs().value.call();throw new AssertionError();}catch(java.io.IOException expected){System.out.println("checked");}}
    }"#;
    for version in [8,21] {check(source,false,version);}
}

#[test]
fn deferred_contexts_still_validate_lambda_results_and_checked_exceptions() {
    for version in [8,21] {
        check("class NestedFunctionalInputs{<T>java.util.List<java.util.List<T>> wrap(java.util.List<T> value){return null;}void test(){java.util.List<java.util.List<java.util.function.Function<String,Integer>>> values=wrap(java.util.Arrays.asList(value->value));}}",true,version);
        check("class NestedFunctionalInputs{<Z>Z id(Z value){return value;}Runnable value=id(id(()->{throw new java.io.IOException();}));}",true,version);
        check("class NestedFunctionalInputs{interface A{String apply(String value);}interface B{Integer apply(Integer value);}void choose(A value){}void choose(B value){}<Z>Z id(Z value){return value;}void test(){choose(id(id(value->value)));}}",true,version);
    }
}
