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
        "rusty-platform-sam-{}-{stamp}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(root.join("javac")).unwrap();
    let file = root.join("PlatformSamInputs.java");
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
                .arg("PlatformSamInputs")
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
fn platform_operator_interfaces_keep_their_inherited_generic_abstract_methods() {
    let source=r#"public class PlatformSamInputs {
    static int plus(int x,int y){return x+y;}
    static int increment(int value){return value+1;}
    static String join(String a,String b){return a+b;}
    static<T>T reduce(T a,T b,java.util.function.BinaryOperator<T> op){return op.apply(a,b);}
    public static void main(String[]args){
        java.util.function.BinaryOperator<Integer> sum=PlatformSamInputs::plus;
        java.util.function.BinaryOperator<String> join=PlatformSamInputs::join;
        java.util.function.UnaryOperator<Integer> inc=PlatformSamInputs::increment;
        java.util.function.UnaryOperator<String> lambda=value->value+"!";
        System.out.println(sum.apply(2,3));System.out.println(join.apply("a","b"));System.out.println(inc.apply(6));System.out.println(lambda.apply("ok"));
        System.out.println(reduce("left","right",PlatformSamInputs::join));System.out.println(reduce(3,4,(x,y)->x+y));
    }
}"#;
    for version in [8,21] {check(source,false,version);}
}

#[test]
fn nested_generic_operator_arguments_receive_their_functional_descriptors() {
    let source=r#"import java.util.*;import java.util.function.*;import java.util.stream.*;
public class PlatformSamInputs {
    <P>List<List<P>> perm(List<P> list){return Arrays.asList(list);}
    void use(List<List<UnaryOperator<IntStream>>> values){System.out.println(values.get(0).get(0).apply(IntStream.of(2,1)).findFirst().getAsInt());}
    <R>void accept(Function<Integer,R> collector){System.out.println(collector.apply(3));}
    <T,D>Function<T,Integer> factory(D value,BinaryOperator<D> reducer){return ignored->5;}
    void test(){UnaryOperator<IntStream> sort=stream->stream.sorted();List<UnaryOperator<IntStream>> operators=Arrays.asList(sort);use(perm(operators));accept(factory((Integer)null,(x,y)->1));}
    public static void main(String[]args){new PlatformSamInputs().test();}
}"#;
    for version in [8,21] {check(source,false,version);}
}

#[test]
fn private_static_overloads_do_not_obscure_applicable_unbound_operator_references() {
    let source=r#"import java.util.function.*;
class OperatorReceiver{final String value;OperatorReceiver(String value){this.value=value;}OperatorReceiver combine(OperatorReceiver other){return new OperatorReceiver(value+other.value);}private static void combine(OperatorReceiver a,OperatorReceiver b){throw new AssertionError();}}
public class PlatformSamInputs{
    static<T>T reduce(T a,T b,BinaryOperator<T> combine){return combine.apply(a,b);}
    public static void main(String[]args){OperatorReceiver value=reduce(new OperatorReceiver("a"),new OperatorReceiver("b"),OperatorReceiver::combine);System.out.println(value.value);}
}"#;
    for version in [8,21] {check(source,false,version);}
}

#[test]
fn inherited_operator_descriptors_still_validate_abstract_method_count_and_results() {
    for version in [8,21] {
        check("class PlatformSamInputs{interface Bad<T>extends java.util.function.BinaryOperator<T>{T other(T a,T b);}Bad<String> bad=(a,b)->a+b;}",true,version);
        check(r#"class PlatformSamInputs{java.util.function.UnaryOperator<Integer> bad=value->"wrong";}"#,true,version);
        check(r#"class PlatformSamInputs{static String value(Integer a,Integer b){return "wrong";}java.util.function.BinaryOperator<Integer> bad=PlatformSamInputs::value;}"#,true,version);
    }
}
