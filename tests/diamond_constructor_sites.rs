use rusty_javac::{CompilerConfig, compile};
use std::{
    fs,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
};
static NEXT: AtomicU64 = AtomicU64::new(0);
fn check(source: &str, accepted: bool, run: bool) {
    check_versions(source, accepted, run, &[8, 21]);
}
fn check_versions(source: &str, accepted: bool, run: bool, versions: &[u32]) {
    for &version in versions {
        let variable = if version == 8 {
            "JAVA8_HOME"
        } else {
            "JAVA_HOME"
        };
        let root = std::env::temp_dir().join(format!(
            "rust-diamond-constructor-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(root.join("native")).unwrap();
        let file = root.join("Probe.java");
        fs::write(&file, source).unwrap();
        let home = PathBuf::from(std::env::var_os(variable).unwrap());
        let native = Command::new(home.join("bin/javac.exe"))
            .args(["-proc:none", "-encoding", "UTF-8", "-d"])
            .arg(root.join("native"))
            .arg(&file)
            .output()
            .unwrap();
        assert_eq!(
            native.status.success(),
            accepted,
            "native{version}: {}\n{source}",
            String::from_utf8_lossy(&native.stderr)
        );
        let mut config = CompilerConfig::new();
        config.java_version = version;
        config.source_files = vec![file.to_string_lossy().into_owned()];
        config.output_dir = root.join("rust").to_string_lossy().into_owned();
        let result = compile(config);
        assert_eq!(
            result.is_ok(),
            accepted,
            "Rust{version}: {result:?}\n{source}"
        );
        if run {
            let mut outputs = Vec::new();
            for compiler in ["native", "rust"] {
                let result = Command::new(home.join("bin/java.exe"))
                    .args(["-Xverify:all", "-cp"])
                    .arg(root.join(compiler))
                    .arg("Probe")
                    .output()
                    .unwrap();
                assert!(
                    result.status.success(),
                    "{compiler}{version}: {}",
                    String::from_utf8_lossy(&result.stderr)
                );
                outputs.push(result.stdout);
            }
            assert_eq!(outputs[0], outputs[1]);
        }
        fs::remove_dir_all(root).unwrap();
    }
}
#[test]
fn diamond_receiver_constructor_arguments_anchor_method_reference_and_getter_types() {
    check(
        r#"
import java.util.function.*;
class Probe<X>{
 static class Format<E>{final E value;Format(E value){this.value=value;}E value(){return value;}}
 static class Factory<E>{final Class<E>type;final E value;Factory(Class<E>type,E value,Consumer<Format<E>>callback){this.type=type;this.value=value;if(callback!=null)callback.accept(new Format<>(value));}E get(){return type.cast(value);}Factory<E>duplicate(){return new Factory<>(type,value,null);}}
 void strings(Format<String>format){System.out.println(format.value().toUpperCase());}
 String create(){return new Factory<>(String.class,"event",this::strings).get();}
 <X>X caller(Class<X>type,X value){return new Factory<>(type,value,format->{System.out.println(format.value().toString());}).get();}
 public static void main(String[]args){Probe<Integer>p=new Probe<>();System.out.println(p.create());System.out.println(p.caller(String.class,"caller"));System.out.println(p.caller(Integer.class,7));System.out.println(new Factory<>(String.class,"copy",null).duplicate().get().length());System.out.println((new Factory<>(String.class,"paren",null)).get().length());Supplier<String>s=new Factory<>(String.class,"reference",null)::get;System.out.println(s.get());}}
"#,
        true,
        true,
    );
}
const PREFIX: &str = "import java.util.function.*;class Probe{static class Format<E>{}static class Factory<E>{Factory(Class<E>type,Consumer<Format<E>>callback){}E get(){return null;}}void strings(Format<String>f){}void integers(Format<Integer>f){}";
#[test]
fn inferred_receivers_do_not_erase_invariant_constraints_or_rigid_caller_variables() {
    for body in [
        "void f(){new Factory<>(String.class,this::integers);}",
        "void f(){new Factory<Integer>(String.class,this::integers);}",
        "Integer f(){return new Factory<>(String.class,this::strings).get();}",
        "<T>String f(Class<T>type){return new Factory<>(type,null).get();}",
        "void f(){Factory<Integer>x=new Factory<>(String.class,this::strings);}",
    ] {
        check(&format!("{PREFIX}{body}}}"), false, false);
    }
    check(
        "class Probe{static class B<T extends Number>{B(Class<T>type){}}void f(){new B<>(String.class);}}",
        false,
        false,
    );
    check(
        "class Probe{static class B<T>{B(){}T get(){return null;}}String f(){return new B<>().get();}}",
        false,
        false,
    );
}
#[test]
fn unconstrained_inner_factories_do_not_become_rigid_receiver_arguments() {
    check(
        "class Probe{String f(){return new java.util.ArrayList<>(java.util.Collections.emptyList()).get(0);}}",
        false,
        false,
    );
    check(
        "class Probe{static class B<T>{B(java.util.Collection<? extends T>x){}T get(){return null;}}String f(){return new B<>(java.util.Collections.emptyList()).get();}}",
        false,
        false,
    );
}

#[test]
fn assignment_supertype_context_remains_available_for_diamond_construction() {
    check(
        r#"
import java.util.*;
class Probe{static class Factory<T>{final T value;<T extends CharSequence>Factory(Class<T>type,T value){this.value=null;}Object get(){return value;}}
static<T>List<T>copy(Collection<? extends T>source){List<T>result=new ArrayList<>(source);return result;}
static Set<Class<?>>types(){return new HashSet<>(Arrays.asList(String.class,Integer.class));}
public static void main(String[]args){System.out.println(copy(Arrays.asList("a","b")));System.out.println(types().size());System.out.println(new Factory<>(String.class,"ctor-method-variable").get());}}
"#,
        true,
        true,
    );
}
#[test]
fn constructor_applicability_eliminates_failed_generic_bounds_before_overload_selection() {
    check(
        r#"
class Probe{
static class B<T>{<U extends Comparable<U>>B(Class<U>type){System.out.println("generic");}B(Object value){System.out.println("object");}}
public static void main(String[]args){new B<>(Object.class);new B<>(String.class);new B<>(Integer.class);}}
"#,
        true,
        true,
    );
}

#[test]
fn anonymous_diamond_keeps_the_bound_checked_constructor_choice() {
    check_versions(
        r#"
class Probe{
static class B<T>{<U extends Comparable<U>>B(Class<U>type){System.out.println("generic");}B(Object value){System.out.println("object");}}
public static void main(String[]args){B<Object>a=new B<>(Object.class){};B<String>b=new B<>(String.class){};}}
"#,
        true,
        true,
        &[21],
    );
}

#[test]
fn nested_poly_targets_and_contravariant_wildcards_preserve_proper_diamond_bounds() {
    check(
        r#"
import java.util.*;
class Probe{
    interface I<T>{}
    static class Box<V> implements I<V>{final V value;Box(V value){this.value=value;}}
    static<T>Set<T>compute(Set<T>t){return t;}
    static<T>T join(Set<T>t1,Set<T>t2){return null;}
    static int takeSuper(I<? super String>b){return 1;}
    public static void main(String[]args){
        String s=join(compute(compute(compute(new HashSet<>()))),compute(compute(compute(new HashSet<String>()))));
        System.out.println(s==null);
        System.out.println(takeSuper(new Box<>(new StringBuilder())));
        System.out.println(takeSuper(new Box<>(0)));
    }
}
"#,
        true,
        true,
    );
}
