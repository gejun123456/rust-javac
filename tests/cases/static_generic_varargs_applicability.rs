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
            "rust-static-generic-varargs-{}-{}",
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

const MAP: &str = "@SafeVarargs static<K,V>Map<K,List<V>>append(Map<K,List<V>>m,K k,V...values){System.out.println(values==null?\"map:null\":\"map:\"+values.getClass().getComponentType().getName()+\":\"+values.length+\":\"+(values==input));return m;}";
const SET: &str =
    "static<T>Set<T>append(Set<T>a,Iterable<? extends T>b){System.out.println(\"set\");return a;}";
#[test]
fn unrelated_overloads_preserve_fixed_and_variable_arity_in_constructor_arguments() {
    for overload in ["", SET] {
        check(
            &format!(
                "import java.util.*;class Probe{{static Object input;{MAP}{overload}Probe(Map<String,List<String>>m){{System.out.println(\"ctor\");}}static Map<String,List<String>>returned(Map<String,List<String>>m,String[]v){{return append(m,\"key\",v);}}static Probe create(Map<String,List<String>>m,String[]v){{return new Probe(append(m,\"key\",v));}}public static void main(String[]x){{Map<String,List<String>>m=new HashMap<>();String[]v={{\"a\",\"b\"}};input=v;append(m,\"key\",v);returned(m,v);create(m,v);append(m,\"key\",\"one\",\"two\");append(m,\"key\");append(m,\"key\",(String[])null);append(m,\"key\",(String)null);}}}}"
            ),
            true,
            true,
        );
    }
}
#[test]
fn generic_varargs_distinguish_reference_primitive_and_multidimensional_arrays() {
    check(
        &format!(
            "import java.util.*;class Probe{{static Object input;{MAP}{SET}public static void main(String[]x){{Map<String,List<int[]>>m=new HashMap<>();int[]v={{1,2}};input=v;append(m,\"key\",v);int[][]vv={{v}};input=vv;append(m,\"key\",vv);Map<String,List<String[]>>n=new HashMap<>();String[]s={{\"a\"}};input=s;append(n,\"key\",s);String[][]ss={{s}};input=ss;append(n,\"key\",ss);}}}}"
        ),
        true,
        true,
    );
}
#[test]
fn applicability_inference_preserves_declaration_specificity_bounds_and_descriptors() {
    check(
        &format!(
            "import java.util.*;class Probe{{static Object input;{MAP}{SET}static Object append(Object a,Object b,Object[]c){{System.out.println(\"object-map\");return a;}}static<T>void pick(T value){{System.out.println(\"generic\");}}static void pick(String value){{System.out.println(\"string\");}}static void pick(long value){{System.out.println(\"long\");}}@SafeVarargs static<T extends Number>void numeric(T...values){{System.out.println(\"number:\"+values.getClass().getComponentType().getName());}}static void numeric(Object value){{System.out.println(\"object\");}}public static void main(String[]x)throws Exception{{Map<String,List<String>>m=new HashMap<>();String[]v={{\"a\"}};input=v;append(m,\"key\",v);append(new Object(),new Object(),new Object[0]);append(new HashSet<String>(),Arrays.asList(\"set\"));pick(\"x\");pick(new Object());pick(1);numeric(new Integer[]{{1}});numeric(new String[]{{\"outsideNumber\"}});numeric(Integer.valueOf(1));numeric(1);numeric(1,2);numeric();System.out.println(Probe.class.getDeclaredMethod(\"append\",Map.class,Object.class,Object[].class).getReturnType().getName());System.out.println(Probe.class.getDeclaredMethod(\"append\",Map.class,Object.class,Object[].class).isVarArgs());}}}}"
        ),
        true,
        true,
    );
}
#[test]
fn invariant_argument_equalities_and_rigid_caller_variables_still_reject() {
    for body in [
        "void f(Map<String,List<String>>m,String[]v){new Probe(append(m,1,v));}",
        "void f(Map<String,List<String>>m,Integer[]v){new Probe(append(m,\"key\",v));}",
        "<T>void f(Map<String,List<T>>m,String[]v){append(m,\"key\",v);}",
    ] {
        check(
            &format!(
                "import java.util.*;class Probe{{static Object input;{MAP}{SET}Probe(Map<String,List<String>>m){{}}{body}}}"
            ),
            false,
            false,
        );
    }
    check(
        "import java.util.*;class Probe{@SafeVarargs static<K,V extends Number>void append(Map<K,List<V>>m,K k,V...v){}static<T>Set<T>append(Set<T>a,Iterable<? extends T>b){return a;}void f(Map<String,List<String>>m,String[]v){append(m,\"key\",v);}}",
        false,
        false,
    );
    check(
        "class Probe{@SafeVarargs static<T extends Number>void n(T...x){}static void n(Object x){}void f(){n(\"a\",\"b\");}}",
        false,
        false,
    );
}
#[test]
fn static_inheritance_and_same_spelling_caller_variables_keep_their_identity() {
    check(
        "import java.util.*;class Probe<T>{static class Base<T>{@SafeVarargs static<K,V>Map<K,List<V>>append(Map<K,List<V>>m,K k,V...v){System.out.println(v.getClass().getComponentType().getName());return m;}}static class Child<T>extends Base<T>{static<T>Set<T>append(Set<T>s,Iterable<? extends T>v){System.out.println(\"set\");return s;}}static<T>Map<String,List<T>>call(Map<String,List<T>>m,T[]v){return Child.append(m,\"key\",v);}public static void main(String[]x){call(new HashMap<String,List<String>>(),new String[]{\"x\"});Child.append(new HashSet<String>(),Arrays.asList(\"x\"));}}",
        true,
        true,
    );
}

#[test]
fn covariant_prefix_inputs_do_not_fix_varargs_elements() {
    check(
        "import java.util.*;class Probe{static Object input;@SafeVarargs static<T>void scalar(T first,T...rest){System.out.println(rest.getClass().getComponentType().getName()+\":\"+(rest==input));}@SafeVarargs static<T>void covariant(Collection<? extends T>first,T...rest){System.out.println(rest.getClass().getComponentType().getName()+\":\"+(rest==input));}@SafeVarargs static<T>void array(T[]first,T...rest){System.out.println(rest.getClass().getComponentType().getName()+\":\"+(rest==input));}public static void main(String[]x){Object[]tail={new Object()};input=tail;scalar(\"prefix\",tail);covariant(Arrays.asList(\"prefix\"),tail);array(new String[]{\"prefix\"},tail);}}",
        true,
        true,
    );
}
