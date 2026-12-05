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
        "rusty-contextual-reference-{}-{stamp}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(root.join("javac")).unwrap();
    let file = root.join("ContextualReferenceInputs.java");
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
                .arg("ContextualReferenceInputs")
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
fn other_invocation_inputs_provide_context_through_nested_conditional_references() {
    let source=r#"import java.util.function.*;
public class ContextualReferenceInputs {
    <Z>void consume(Consumer<Z> action,Z value){action.accept(value);}
    <T>T identity(T value){return value;}
    void method(String value){System.out.println("string:"+value);}
    void method(Integer value){throw new AssertionError();}
    void test(boolean first,boolean second){
        consume(first?identity(second?this::method:this::method):this::method,"argument");
        consume(identity(first?identity(second?this::method:this::method):this::method),"deep");
    }
    public static void main(String[]args){ContextualReferenceInputs receiver=new ContextualReferenceInputs();receiver.test(true,true);receiver.test(true,false);receiver.test(false,true);receiver.test(false,false);}
}"#;
    for version in [8,21] {
        // Native javac 8 predates JDK-8176714. Explicit reference targets give
        // it a valid oracle while javac 21 exercises the deferred input context.
        let source=if version==8 {source.replace("this::method", "(Consumer<String>)this::method")} else {source.to_owned()};
        check(&source,false,version);
    }
}

#[test]
fn lambda_results_constrain_nested_reference_wrappers_and_transitive_variables() {
    let source=r#"import java.util.*;import java.util.function.*;
public class ContextualReferenceInputs {
    static final class Sink{void info(String value){System.out.println(value);}void info(Supplier<String> value){throw new AssertionError();}}
    static<T1,T2>Procedure<T1,T2> bind(Consumer<T2> delegate,Function<? super T1,T2> function){return new Procedure<T1,T2>(delegate,function);}
    static<C>Consumer<C> cast(Consumer<C> value){return value;}
    static<T1,T2,U extends T2>Procedure<T1,T2> bindTransitive(Consumer<U> delegate,Function<? super T1,T2> function){Consumer<T2> lifted=value->delegate.accept((U)value);return new Procedure<T1,T2>(lifted,function);}
    static<C>C castTransitive(C value){return value;}
    static final class Procedure<X1,X2>implements Consumer<X1>{final Consumer<X2> delegate;final Function<? super X1,X2> function;Procedure(Consumer<X2> delegate,Function<? super X1,X2> function){this.delegate=delegate;this.function=function;}public void accept(X1 value){delegate.accept(function.apply(value));}}
    public static void main(String[]args){Sink sink=new Sink();List<List<String>> values=Arrays.asList(Arrays.asList("item"));values.forEach(ContextualReferenceInputs.bind(cast(sink::info),value->"direct"));values.forEach(ContextualReferenceInputs.bindTransitive(castTransitive(sink::info),value->"transitive"));}
}"#;
    for version in [8,21] {
        let source=if version==8 {source.replace("sink::info", "(Consumer<String>)sink::info")} else {source.to_owned()};
        check(&source,false,version);
    }
}

#[test]
fn named_caller_variables_remain_proper_context_for_overloaded_references() {
    let source=r#"import java.util.function.*;
public class ContextualReferenceInputs{
    <Z>void consume(Consumer<Z> action,Z value){action.accept(value);}
    <T>T identity(T value){return value;}
    void method(CharSequence value){System.out.println("named:"+value);}void method(Integer value){throw new AssertionError();}
    <T extends CharSequence>void test(T value,boolean flag){consume(identity(flag?this::method:this::method),value);}
    public static void main(String[]args){new ContextualReferenceInputs().test("source",true);new ContextualReferenceInputs().test("variable",false);}
}"#;
    for version in [8,21] {
        let source=if version==8 {source.replace("this::method", "(Consumer<T>)this::method")}
            else {source.replace("<T>T identity(T value)", "<R>R identity(R value)")};
        check(&source,false,version);
    }
}

#[test]
fn recovered_contexts_still_reject_wrong_reference_inputs_and_lambda_outputs() {
    for version in [8,21] {
        check("class ContextualReferenceInputs{<Z>void consume(java.util.function.Consumer<Z> action,Z value){}<T>T identity(T value){return value;}void method(String value){}void test(boolean flag){consume(flag?identity(flag?this::method:this::method):this::method,1);}}",true,version);
        check("import java.util.function.*;class ContextualReferenceInputs{static class Sink{void info(String value){}void info(Supplier<String> value){}}static<T1,T2>Consumer<T1> bind(Consumer<T2> delegate,Function<? super T1,T2> function){return null;}static<C>Consumer<C> cast(Consumer<C> value){return value;}void test(Sink sink){Consumer<Object> result=bind(cast(sink::info),value->7);}}",true,version);
        check("class ContextualReferenceInputs{<Z>Z identity(Z value){return value;}<T>void consume(java.util.function.Function<T,T> action,T value){}void test(){consume(identity(value->value.toString()),1);}}",true,version);
    }
}

#[test]
fn proper_caller_targets_survive_exact_reference_input_hints() {
    let source=r#"import java.util.function.*;
public class ContextualReferenceInputs {
    void consume(Object value){System.out.println(value);}
    static<C>Consumer<C> cast(Consumer<C> value){return value;}
    <R>Consumer<R> forward(){return cast(this::consume);}
    public static void main(String[]args){new ContextualReferenceInputs().<String>forward().accept("proper");}
}"#;
    for version in [8,21] {check(source,false,version);}
}

#[test]
fn proper_caller_targets_cannot_accept_incompatible_exact_reference_inputs() {
    for version in [8,21] {
        check("import java.util.function.*;class ContextualReferenceInputs{void consume(String value){}static<C>Consumer<C> cast(Consumer<C> value){return value;}<R>Consumer<R> forward(){return cast(this::consume);}}",true,version);
    }
}

#[test]
fn constructor_reference_lower_bounds_survive_broad_outer_result_targets() {
    for version in [8, 21] {
        check(r#"public class ContextualReferenceInputs {
          interface Supplier<D>{D make();}
          static void m(Object value){System.out.println("object");}
          static void m(char[] value){throw new AssertionError();}
          static <C extends java.util.Collection<?>>C g(Supplier<C> maker){return maker.make();}
          public static void main(String[]args){m(g(java.util.LinkedList<Double>::new));}
        }"#,false,version);
        check(r#"class ContextualReferenceInputs {
          interface Supplier<D>{D make();}
          static <C extends java.util.Collection<?>>C g(Supplier<C> maker){return maker.make();}
          void test(){g(String::new);}
        }"#,true,version);
    }
}
