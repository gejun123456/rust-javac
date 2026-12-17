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
        "rusty-contextual-factory-{}-{stamp}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(root.join("javac")).unwrap();
    let file = root.join("ContextualFactoryCaptures.java");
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
                .arg("ContextualFactoryCaptures")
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
fn downstream_result_targets_reach_collector_factories_through_captured_streams() {
    let source=r#"import java.util.*;import java.util.stream.*;
public class ContextualFactoryCaptures {
 static class A<K,V>{String getval(){return "key";}}
 public static void main(String[]args){
  List<? extends A<?,?>> input=Arrays.asList(new A<Integer,String>(),new A<String,Integer>());
  Map<String,List<A<?,?>>> result=input.stream().collect(Collectors.groupingBy(A::getval,Collectors.toList()));
  Map<String,List<A<?,?>>> lambda=input.stream().collect(Collectors.groupingBy(value->value.getval(),Collectors.toList()));
  System.out.println(result.get("key").size()+":"+lambda.get("key").size());
 }
}"#;
    for version in [8,21] {check(source,false,version);}
}

#[test]
fn capture_context_does_not_unify_distinct_factory_invocations_or_rigid_accumulators() {
    for version in [8,21] {
        check("import java.util.*;import java.util.stream.*;class ContextualFactoryCaptures{static<X>void same(Collector<Integer,X,List<Integer>> left,Collector<Integer,X,List<Integer>> right){}void test(){same(Collectors.<Integer>toList(),Collectors.<Integer>toList());}}",true,version);
        check("import java.util.*;import java.util.stream.*;class ContextualFactoryCaptures{<X>Collector<Integer,X,List<Integer>> test(){return Collectors.toList();}}",true,version);
        check("import java.util.*;import java.util.stream.*;class ContextualFactoryCaptures{static<X>void same(Collector<Integer,X,List<Integer>> left,Collector<Integer,X,List<Integer>> right){}void test(){Runnable run=()->same(Collectors.toList(),Collectors.toList());}}",true,version);
        check("import java.util.*;import java.util.function.*;import java.util.stream.*;class ContextualFactoryCaptures{<X>Function<String,Collector<Integer,X,List<Integer>>> test(){return value->Collectors.toList();}}",true,version);
        check("import java.util.*;import java.util.stream.*;class ContextualFactoryCaptures{void test(List<? extends Number> values){Map<String,List<String>> result=values.stream().collect(Collectors.groupingBy(Object::toString,Collectors.toList()));}}",true,version);
    }
}

#[test]
fn factory_context_preserves_declared_bounds_and_checked_exceptions() {
    for version in [8,21] {
        check("import java.util.*;import java.util.function.*;class ContextualFactoryCaptures{static<T extends Number>List<T> factory(){return null;}void test(){Function<String,List<String>> function=value->factory();}}",true,version);
        check("import java.util.*;import java.util.function.*;class ContextualFactoryCaptures{static<E>List<E> factory()throws java.io.IOException{return null;}void test(){Function<String,List<java.io.IOException>> function=value->factory();}}",true,version);
    }
}

#[test]
fn raw_generic_owner_references_remain_inexact_even_with_independent_results() {
    for version in [8,21] {
        check("class ContextualFactoryCaptures{static class A<T>{String getval(){return \"s\";}}interface F<T>{T apply(A<?> value);}interface G<T>extends F<T>{}static void choose(F<String> f){}static void choose(G<Integer> g){}void test(){choose(A::getval);}}",true,version);
    }
}

#[test]
fn recursive_bounds_and_nested_rigid_receivers_keep_valid_factory_targets() {
    let source=r#"import java.util.function.*;
public class ContextualFactoryCaptures {
 static class Box<S>{final S value;Box(S value){this.value=value;}<Unused>S read(){return value;}
 Supplier<Box<S>> deferred(Box<Box<S>> holder){return ()->holder.read();}}
 static<U extends Comparable<? super U>>U bounded(U value){return value;}
 public static void main(String[]args){Box<String>first=new Box<String>("receiver");Box<Box<String>>holder=new Box<Box<String>>(first);
 System.out.println(first.deferred(holder).get().value);Supplier<String>a=()->bounded("bound");Supplier<Integer>b=()->bounded(7);System.out.println(a.get());System.out.println(b.get());}
}"#;
    for version in [8,21]{check(source,false,version);}
}
#[test]
fn bounded_factory_results_cannot_replace_rigid_caller_variables() {
    let source="import java.util.function.*;class ContextualFactoryCaptures{static<U extends Comparable<? super U>>U bounded(U value){return value;}<X extends Comparable<X>>Supplier<X> bad(){return ()->bounded(\"x\");}}";
    for version in [8,21]{check(source,true,version);}
}

#[test]
fn recursive_invocations_cannot_solve_a_caller_variable_as_its_own_container() {
    for version in [8,21] {
        check("import java.util.*;class ContextualFactoryCaptures{static<T>T cycle(T value){return cycle(Collections.singletonList(value));}}",true,version);
        check("import java.util.*;class ContextualFactoryCaptures{static<T>T cycle(List<T> value){return cycle(Collections.singletonList(value));}}",true,version);
    }
}
