use rusty_javac::{CompilerConfig, compile};
use std::sync::atomic::{AtomicU64, Ordering};
static NEXT_TEMP_DIR: AtomicU64 = AtomicU64::new(0);
use std::{fs, path::PathBuf, process::Command, time::{SystemTime, UNIX_EPOCH}};

fn check(source: &str, reject: bool, version: u32) {
    let home = std::env::var_os("JAVA_HOME").expect("JAVA_HOME is required for javac comparison");
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let root = std::env::temp_dir().join(format!("rusty-javac-capture-regression-{}-{stamp}-{}", std::process::id(), NEXT_TEMP_DIR.fetch_add(1, Ordering::Relaxed)));
    fs::create_dir_all(&root).unwrap();
    let source_file = root.join("CaptureRegression.java");
    fs::write(&source_file, source).unwrap();
    let java = PathBuf::from(home).join("bin");
    let javac = Command::new(java.join("javac.exe")).args(["-encoding", "UTF-8", "-proc:none", "--release", &version.to_string(), "-d"])
        .arg(root.join("javac")).arg(&source_file).output().unwrap();
    assert_eq!(!javac.status.success(), reject, "javac: {}", String::from_utf8_lossy(&javac.stderr));
    let mut config = CompilerConfig::new();
    config.java_version = version;
    config.source_files = vec![source_file.to_string_lossy().into_owned()];
    config.output_dir = root.join("rust").to_string_lossy().into_owned();
    let result = compile(config);
    if reject { assert!(result.is_err(), "invalid Java was accepted"); }
    else {
        result.unwrap_or_else(|errors| panic!("{}", errors.join("\n")));
        let run = |directory: &str| {
            let out = Command::new(java.join("java.exe")).args(["-Xverify:all", "-cp"])
                .arg(root.join(directory)).arg("CaptureRegression").output().unwrap();
            assert!(out.status.success(), "JVM: {}", String::from_utf8_lossy(&out.stderr));
            out.stdout
        };
        assert_eq!(run("rust"), run("javac"));
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn abstract_class_methods_keep_more_specific_interface_return_types() {
    for version in [8, 21] {
        check(r#"
public class CaptureRegression {
    interface A{default String m(){return null;}}
    static abstract class B{public abstract Object m();}
    static abstract class C extends B implements A{int length(){return m().length();}}
    static class D extends C{public String m(){return "value";}}
    public static void main(String[] args){System.out.println(new D().length());}
}
"#,false,version);
    }
}

#[test]
fn a_capture_above_object_is_exactly_object() {
    for version in [8, 21] {
        check(r#"
import java.util.*;
public class CaptureRegression<T> {
    final List<? super T> queue=new ArrayList<>();
    public static void main(String[] args){
        CaptureRegression<Object> receiver=new CaptureRegression<>();
        List<Object> exact=receiver.queue;exact.add("value");
        System.out.println(exact.get(0));
    }
}
"#,false,version);
    }
}

#[test]
fn incomparable_generic_function_overloads_remain_ambiguous() {
    for version in [8, 21] {
        for descriptors in [
            "interface F1<T>{<X extends T>Object apply(T value);}interface F2{<Y extends Number>String apply(Integer value);}",
            "interface F1<T>{<X extends T>Object apply(Integer value);}interface F2{<Y extends Class<Y>>String apply(Integer value);}",
            "interface F1<T>{<X>Object apply(Class<T> value);}interface F2{<Y>String apply(Class<Y> value);}",
            "interface F1<T>{<X extends Iterable<T>&Runnable>Object apply(T value);}interface F2{<Y extends Iterable<Number>&Runnable>String apply(Integer value);}",
        ] {
            let source=format!("class CaptureRegression{{{descriptors}static<T>T select(F1<T> function){{return null;}}static Object select(F2 function){{return null;}}static String text(Object value){{return null;}}void test(){{select(CaptureRegression::text);}}}}");
            check(&source,true,version);
        }
    }
}

#[test]
fn distinct_capture_arguments_merge_at_their_shared_symbolic_upper_bound() {
    for version in [8, 21] {
        check(r#"
public class CaptureRegression {
    static<T>T choose(boolean value,T first,T second){return value?first:second;}
    static<T>Class<? extends T> upper(Class<T> value){return value;}
    static<T>Class<? extends T> merge(Class<? extends T> type){
        Class<? extends T> result=choose(type.isInterface(),upper(type),type);return result;
    }
    public static void main(String[] args){System.out.println(merge(String.class).getName());}
}
"#,false,version);
    }
}

#[test]
fn capture_lower_bounds_preserve_nested_parameterized_constraints() {
    for version in [8, 21] {
        check(r#"class CaptureRegression{<T>void m(T value,java.util.List<? super java.util.List<T>> target){}void test(java.util.List<? super java.util.List<? extends Number>> list){m("",list);}}"#,true,version);
    }
}

#[test]
fn unbound_method_references_keep_captured_receivers() {
    for version in [8, 21] {
        check(r#"
public class CaptureRegression {
    interface Func<S,T>{T apply(S argument);}
    interface Box<T>{T get();<R>Box<R> map(Func<T,R> function);}
    void test(Box<? extends Box<? extends Number>> value){
        Number first=value.map(Box::get).get();Number second=value.<Number>map(Box::get).get();
    }
    public static void main(String[] args){System.out.println("ok");}
}
"#,false,version);
    }
}

#[test]
fn generic_factory_references_use_the_function_result_upper_bound() {
    for version in [8, 21] {
        check(r#"
import java.util.function.*;
public class CaptureRegression {
    interface Node<K,V>{}
    <K,V>Node<K,V> create(){return null;}
    static<M extends Node<String,Integer>>void consume(Supplier<M> supplier){}
    void test(){consume(this::create);}
    public static void main(String[] args){new CaptureRegression().test();System.out.println("ok");}
}
"#,false,version);
    }
}

#[test]
fn generic_factory_bindings_follow_inferred_collector_arguments() {
    for version in [8, 21] {
        for factory in ["<K,V>Node<K,V>","<A,B>Node<A,B>"] {
            let source=format!(r#"
import java.util.*;import java.util.function.*;import java.util.stream.*;import java.util.concurrent.*;
public abstract class CaptureRegression {{
    interface Node<K,V>{{Stream<V> values();}}
    abstract {factory} create();
    abstract<T,K,V,M extends Node<K,V>>Collector<T,?,M> collect(Function<? super T,? extends K> key,Function<? super T,? extends Stream<? extends V>> value,Supplier<M> factory);
    void test(Map<String,Node<?,?>> nodes,ExecutorService executor){{
        executor.submit(()->nodes.entrySet().parallelStream().collect(collect(Map.Entry::getKey,e->e.getValue().values(),this::create)));
    }}
    public static void main(String[] args){{System.out.println("ok");}}
}}
"#);
            check(&source,false,version);
        }
    }
}

#[test]
fn variable_receiver_bounds_capture_array_components_before_member_lookup() {
    for version in [8, 21] {
        for declaration in ["B<?> value", "X value"] {
            let parameters = if declaration.starts_with("X ") {"<X extends B<?>>"} else {""};
            check(&format!("class CaptureRegression{{interface A<T>{{void put(T value);}}interface B<T>extends A<T[]>{{}}{parameters}void f({declaration},String[] values){{value.put(values);}}}}"),true,version);
        }
        check("class CaptureRegression{interface A<T>{void put(T[] value);} <X extends A<?>>void f(X value,String[] values){value.put(values);}}",true,version);
        check("class CaptureRegression{interface A<T>{void put(T[] value);} <Y,X extends A<?>>void f(X value,Y[] values){value.put(values);}}",true,version);
        check("class CaptureRegression{interface A<T>{void put(T value);}interface B<T>extends A<T[]>{}<X extends B<?> & Runnable>void f(X value,String[] values){value.put(values);}}",true,version);
        check("class CaptureRegression{interface A<T>{}void f(A<String[]> a){A<Integer[]> b=(A<Integer[]>)a;}}",true,version);
        check(r#"public class CaptureRegression{
            interface A<T>{void put(T value);T get();}interface B<T>extends A<T[]>{}
            static<Z>void helper(B<Z> value){value.put(value.get());}
            static<X extends B<?>>void use(X value){value.put(null);Object[] elements=value.get();helper((B<?>)value);}
            static class Strings implements B<String>{String[] value;public void put(String[] value){this.value=value;}public String[] get(){return value;}}
            public static void main(String[]args){Strings strings=new Strings();use(strings);System.out.println(strings.get()==null);}
        }"#,false,version);
    }
}

#[test]
fn field_selection_through_a_dependent_capture_captures_its_upper_bound() {
    for version in [8,21] {
        check("class CaptureRegression{static class Box<X extends Box<?,?>,T extends X>{T value;Box<X,T> same;}static class A extends Box<A,A>{}static class B extends Box<B,B>{}void test(){Box<?,?> box=new Box<Box<A,A>,Box<A,A>>();box.value.same=new Box<B,B>();}}",true,version);
        check(r#"public class CaptureRegression {
            static class Box<X extends Box<?,?>,T extends X>{T value;Box<X,T> same;}
            static class A extends Box<A,A>{}
            public static void main(String[]args){
                Box<A,A> box=new Box<A,A>();A value=new A();value.value=value;value.same=box;
                box.value=value;box.same=box;Box<?,?> opaque=box;
                Object read=opaque.value.same.value;System.out.println(read==value);
                opaque.value.same=null;System.out.println(value.same==null);
            }
        }"#,false,version);
    }
}
