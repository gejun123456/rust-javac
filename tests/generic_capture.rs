use rusty_javac::{CompilerConfig, compile};
use std::sync::atomic::{AtomicU64, Ordering};
static NEXT_TEMP_DIR: AtomicU64 = AtomicU64::new(0);
use std::{fs, path::PathBuf, process::Command, time::{SystemTime, UNIX_EPOCH}};

fn check(source: &str, reject: bool) {
    let home = std::env::var_os("JAVA_HOME").expect("JAVA_HOME is required for javac comparison");
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let root = std::env::temp_dir().join(format!("rusty-javac-generic-capture-{}-{stamp}-{}", std::process::id(), NEXT_TEMP_DIR.fetch_add(1, Ordering::Relaxed)));
    fs::create_dir_all(&root).unwrap();
    let source_file = root.join("GenericCapture.java");
    fs::write(&source_file, source).unwrap();
    let java = PathBuf::from(home).join("bin");
    let javac = Command::new(java.join("javac.exe")).args(["-encoding", "UTF-8", "-proc:none", "--release", "21", "-d"])
        .arg(root.join("javac")).arg(&source_file).output().unwrap();
    assert_eq!(!javac.status.success(), reject, "javac: {}", String::from_utf8_lossy(&javac.stderr));
    let mut config = CompilerConfig::new();
    config.source_files = vec![source_file.to_string_lossy().into_owned()];
    config.output_dir = root.join("rust").to_string_lossy().into_owned();
    let result = compile(config);
    if reject { assert!(result.is_err(), "invalid Java was accepted"); }
    else {
        result.unwrap_or_else(|errors| panic!("{}", errors.join("\n")));
        let mut directories = vec![root.join("rust")];
        while let Some(directory) = directories.pop() {
            for file in fs::read_dir(directory).unwrap() {
                let path = file.unwrap().path();
                if path.is_dir() { directories.push(path); }
                else if path.extension().is_some_and(|extension| extension == "class") {
                    assert!(!fs::read(path).unwrap().windows(b"<captured:".len()).any(|bytes| bytes == b"<captured:"),
                        "an internal capture name escaped into a classfile");
                }
            }
        }
        let run = |directory: &str| {
            let out = Command::new(java.join("java.exe")).args(["-Xverify:all", "-cp"])
                .arg(root.join(directory)).arg("GenericCapture").output().unwrap();
            assert!(out.status.success(), "JVM: {}", String::from_utf8_lossy(&out.stderr));
            out.stdout
        };
        assert_eq!(run("rust"), run("javac"));
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn f_bounded_capture_keeps_its_self_reference() {
    check(r#"
public class GenericCapture {
    static class Box<T>{}
    interface Source<X extends Comparable<X>> {Box<X> get();}
    interface Multi<X extends Comparable<X> & java.io.Serializable> {Box<X> get();}
    static <Z extends Comparable<? super Z>>void accept(Box<Z> box){}
    static void capture(Source<?> source){accept(source.get());}
    static void captureMulti(Multi<?> source){accept(source.get());}
    public static void main(String[] args){
        Source<String> source=()->new Box<String>();capture(source);
        Multi<String> multi=()->new Box<String>();captureMulti(multi);
        System.out.println("captured");
    }
}
"#, false);
}

#[test]
fn capture_identity_and_upper_bounds_do_not_allow_writes() {
    for source in [
        "class GenericCapture {void f(java.util.List<?> a,java.util.List<?> b){a.set(0,b.get(0));}}",
        "class GenericCapture {void f(java.util.List<?> a){a.set(0,a.get(0));}}",
        "class GenericCapture {void f(java.util.List<?> list){var copy=list;copy.set(0,copy.get(0));}}",
        "class GenericCapture {<T>void same(java.util.List<T> a,java.util.List<T> b){}void f(java.util.List<?> a,java.util.List<?> b){same(a,b);}}",
        "class GenericCapture {void f(java.util.List<? extends Number> a){a.add(1);}}",
        "class GenericCapture {void f(java.util.List<? extends Number> a,Number n){a.add(n);}}",
        "class GenericCapture {void f(java.util.List<? super Integer> a){a.add(2.0);}}",
        "class GenericCapture {void f(java.util.Stack<?> stack){String value=stack.pop();}}",
        "class GenericCapture {static class E<T>{E<T> get(){return null;}void put(E<T> e){}}void f(E<? extends String> e){e.put(e.get());}}",
        "class GenericCapture {static class X<T>{}<T>void take(X<X<T>> x){}void f(X<X<? extends Number>> x){take(x);}}",
        "class GenericCapture {static class Holder<T>{T value;}void f(Holder<?> h){h.value=\"bad\";}}",
        "class GenericCapture {interface I<T>{}interface W<T>{I<T> get();}<T>T m(I<? super T> arg){return null;}void f(W<? super String> w){m(w.get()).substring(0);}}",
        "class GenericCapture {static class D<T>{void take(T t){}static<T>D<T>make(Class<? extends T> type){return new D<T>();}}void f(Object o){D.make(o.getClass()).take(o);}}",
        "class GenericCapture {static class Box<T>{} <Z extends Comparable<? super Z>>void m(Box<Z> b){} void f(Box<Comparable<?>> b){m(b);}}",
        "class GenericCapture {<E extends Number>void take(java.util.List<? super E> list){} void f(java.util.List<String> list){take(list);}}",
        "class GenericCapture {static class C<T>{}<T extends Number>T take(C<? super T> value){return null;}void f(C<?> value){boolean b=take(value);}}",
    ] { check(source, true); }
}

#[test]
fn capture_lower_bounds_allow_boxing_null_and_generic_helpers() {
    check(r#"
public class GenericCapture {
    static <T>void same(java.util.List<T> list){list.set(0,list.get(0));}
    public static void main(String[] args){
        java.util.List<? super Integer> values=new java.util.ArrayList<Number>();
        values.add(17);values.add(null);same(values);
        java.util.List<? extends Number> readonly=new java.util.ArrayList<Integer>();readonly.add(null);
        System.out.println(values.get(0)+":"+values.size()+":"+readonly.size());
        java.util.List<?> reassigned=values;reassigned=java.util.Arrays.asList("changed");
        java.util.List<?>[] array=new java.util.List<?>[1];array[0]=java.util.Arrays.asList(23);
        System.out.println(reassigned.get(0)+":"+array[0].get(0));
    }
}
"#, false);
}

#[test]
fn contravariant_constraints_include_declared_upper_bounds() {
    check(r#"
public class GenericCapture {
    interface Box<T>{T get();}
    static <I>Box<I> glb(Box<? super I> a,Box<? super I> b){return null;}
    static <E extends Cloneable>void take(Box<? super E> box){}
    static <E extends Cloneable>void takeList(java.util.List<? super E> list){}
    static void compileList(java.util.List<String> list){takeList(list);}
    static <T>void compile(Box<T> first,Box<Cloneable> second,Box<? super T> third){
        T value=glb(first,second).get();take(third);
    }
    public static void main(String[] args){System.out.println("intersection");}
}
"#, false);
}

#[test]
fn var_projection_erases_capture_names_and_keeps_usable_upper_bounds() {
    check(r#"
import java.util.*;
public class GenericCapture {
    static void projected(List<? extends Number> values){var item=values.get(0);item=23;System.out.println(item);}
    static class C<T>{}
    static <T>C<T> upper(C<? extends T> value){return null;}
    static void targeted(C<? extends Number> argument){C<Number> value=upper(argument);}
    interface A<T>{}
    static <T>T glb(A<? super T> a,A<? super T> b){return null;}
    static Exception[] array(A<? super Exception[]> a,A<? super Throwable[]> b){return glb(a,b);}
    static void string(A<? super String> a,A<? super CharSequence> b){glb(a,b).substring(1);}
    public static void main(String[] args){projected(Arrays.asList(17));}
}
"#, false);
}

#[test]
fn typed_signatures_remain_more_specific_than_raw_inherited_signatures() {
    check(r#"
import java.util.*;
public class GenericCapture {
    interface Raw{List values();}
    interface Typed<T>{List<T> values();}
    interface Combined<T> extends Raw,Typed<T>{}
    static class Value implements Combined<String>{public List<String> values(){return Arrays.asList("value");}}
    interface TypedMethod<K,V>{List<V> values(Map<K,V> map);}
    interface RawMethod{ArrayList values(Map map);}
    interface CombinedMethod<K,V> extends TypedMethod<K,V>,RawMethod{}
    static class MethodValue implements CombinedMethod<Number,String>{
        public ArrayList<String> values(Map map){ArrayList<String> list=new ArrayList<String>();list.add("method");return list;}
    }
    public static void main(String[] args){
        Combined<String> value=new Value();String text=value.values().get(0);System.out.println(text);
        CombinedMethod<Number,String> method=new MethodValue();String other=method.values(new HashMap<Number,String>()).get(0);System.out.println(other);
    }
}
"#, false);
}
