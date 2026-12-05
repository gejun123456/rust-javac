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
        "rusty-javac-generic-bound-applicability-{}-{stamp}-{}",
        std::process::id(),
        NEXT_TEMP_DIR.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&root).unwrap();
    let source_file = root.join("GenericBoundApplicability.java");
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
            let runtime = if version == 8 {
                std::env::var_os("JAVA8_HOME").map(PathBuf::from)
                    .map(|home| home.join("bin/java.exe")).unwrap_or_else(|| java.join("java.exe"))
            } else { java.join("java.exe") };
            let out = Command::new(runtime)
                .args(["-Xverify:all", "-cp"])
                .arg(root.join(directory))
                .arg("GenericBoundApplicability")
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
fn incompatible_argument_equalities_exclude_generic_overload_candidates() {
    for version in [8,21] {
        check(r#"import java.util.*;public class GenericBoundApplicability {
            static<T,U extends List<T>>String choose(List<? super T>a,U b,Class<Object>c){return "typed";}
            static String choose(Object a,Object b,Object c){return "object";}
            static class Methods<Q>{
                <T extends Q,U extends List<T>>String choose(List<? super T>a,U b,Class<Object>c){return "typed";}
                String choose(Object a,Object b,Object c){return "object";}
            }
            @SuppressWarnings("unchecked")public static void main(String[]args){
                List<Integer> integers=new ArrayList<Integer>();List<String> strings=new ArrayList<String>();Class raw=Object.class;
                System.out.println(choose(integers,strings,raw));
                System.out.println(choose(integers,integers,Object.class));
                Methods<Number> methods=new Methods<Number>();
                System.out.println(methods.choose(integers,strings,raw));
                System.out.println(methods.choose(integers,integers,Object.class));
                Methods rawMethods=methods;System.out.println(rawMethods.choose(integers,strings,raw));
            }
        }"#,false,version);
    }
}

#[test]
fn nested_wildcards_are_not_proper_solutions_of_invariant_bound_variables() {
    for version in [8,21] {
        check("import java.util.*;class GenericBoundApplicability{<Z,U extends List<Z>>void take(List<U> values){}void test(List<List<?>> values){take(values);}}",true,version);
        check("class GenericBoundApplicability{static class Box<S extends Number>{<T extends S>void take(T value){}}void test(Box raw){raw.take(\"bad\");}}",true,version);
        check(r#"import java.util.*;public class GenericBoundApplicability {
            static<Z,U extends List<Z>>String take(List<U> values){return "typed";}
            static String take(Object values){return "object";}
            static<Z,U extends List<? extends Z>>void covariant(List<U> values){}
            static void raw(List values){take(values);}
            static<X extends List<String>>void bounded(List<X> values){take(values);}
            public static void main(String[]args){
                List<List<?>> unknown=new ArrayList<List<?>>();
                List<List<String>> known=new ArrayList<List<String>>();
                System.out.println(take(unknown));System.out.println(take(known));
                raw(unknown);bounded(known);covariant(unknown);
            }
        }"#,false,version);
    }
}

#[test]
fn instance_varargs_keep_fixed_prefix_array_invocations_and_bound_fallbacks() {
    for version in [8,21] {
        check(r#"public class GenericBoundApplicability {
            String pick(int prefix,String...tail){return "var"+tail.length;}
            String pick(Object prefix,Object tail){return "fixed";}
            <T extends Number>String bounded(String prefix,T...tail){return "number";}
            String bounded(String prefix,Object...tail){return "object";}
            public static void main(String[]args){GenericBoundApplicability m=new GenericBoundApplicability();
                if(!m.pick(1).equals("var0")||!m.pick(1,new String[]{"a","b"}).equals("var2")
                    ||!m.pick(1,"a","b").equals("var2")||!m.pick(1,"a").equals("fixed")
                    ||!m.bounded("x",1,2).equals("number")
                    ||!m.bounded("x","bad",true).equals("object"))throw new AssertionError();
            }
        }"#,false,version);
        check("class GenericBoundApplicability{void pick(int prefix,String...tail){}void test(){pick();}}",true,version);
        check("class GenericBoundApplicability{<T extends Number>void pick(int prefix,T...tail){}void test(){pick(1,\"bad\");}}",true,version);
    }
}
