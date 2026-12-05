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
        "rusty-javac-recursive-capture-arguments-{}-{stamp}-{}",
        std::process::id(),
        NEXT_TEMP_DIR.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&root).unwrap();
    let source_file = root.join("RecursiveCaptureArguments.java");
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
                std::env::var_os("JAVA8_HOME")
                    .map(PathBuf::from)
                    .map(|home| home.join("bin/java.exe"))
                    .unwrap_or_else(|| java.join("java.exe"))
            } else {
                java.join("java.exe")
            };
            let out = Command::new(runtime)
                .args(["-Xverify:all", "-cp"])
                .arg(root.join(directory))
                .arg("RecursiveCaptureArguments")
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
fn recursive_generic_invocations_infer_from_capture_upper_bounds_without_rebinding_the_caller() {
    for version in [8, 21] {
        check(
            r#"
import java.util.*;
public class RecursiveCaptureArguments {
 static String seen="";
 static <E> void iterate(Iterable<E> values,int depth){if(depth==0){seen+=values.iterator().next().getClass().getSimpleName()+":";return;}Iterable<? extends Iterable<? extends Object>> x=Arrays.asList(Arrays.asList(42));iterate(x.iterator().next(),0);}
 static <E extends Number> void bounded(Iterable<E>values,int depth){if(depth==0){seen+=values.iterator().next().getClass().getSimpleName()+":";return;}Iterable<? extends Iterable<? extends Integer>> x=Arrays.asList(Arrays.asList(43));bounded(x.iterator().next(),0);}
 static <E> void dependent(Iterable<E>values,int depth){if(depth==0){seen+=values.iterator().next().getClass().getSimpleName()+":";return;}Iterable<? extends Iterable<? extends E>> x=Collections.singletonList(values);dependent(x.iterator().next(),0);}
 static <V> V identity(V value){return value;}
 static <E> void nested(Iterable<E>values,int depth){if(depth==0){seen+=values.iterator().next().getClass().getSimpleName()+":";return;}Iterable<? extends Iterable<? extends Long>> x=Arrays.asList(Arrays.asList(44L));nested(identity(x.iterator().next()),0);}
 static <E> void lower(Iterable<E>values,int depth){if(depth==0){seen+=values.iterator().next().getClass().getSimpleName()+":";return;}Iterable<? extends Iterable<? super Integer>> x=Arrays.asList(Arrays.<Object>asList(45));lower(x.iterator().next(),0);}
 static class C{<T>C(Iterable<T>values){seen+=values.iterator().next().getClass().getSimpleName()+":";}}
 static<E>void construct(Iterable<E>values){Iterable<? extends Iterable<? extends E>>nested=Collections.singletonList(values);new C(nested.iterator().next());}
 static class Holder<E>{<V>void consume(Iterable<V>values){seen+=values.iterator().next().getClass().getSimpleName()+":";}void invoke(Iterable<? extends Iterable<? extends E>> values){consume(values.iterator().next());}}
 public static void main(String[]args){RecursiveCaptureArguments.<String>iterate(Arrays.asList("outer"),1);RecursiveCaptureArguments.<Double>bounded(Arrays.asList(1.5),1);dependent(Arrays.asList("same-caller"),1);RecursiveCaptureArguments.<String>nested(Arrays.asList("outer"),1);RecursiveCaptureArguments.<String>lower(Arrays.asList("outer"),1);new Holder<String>().invoke(Arrays.asList(Arrays.asList("holder")));construct(Arrays.asList("constructor"));if(!seen.equals("Integer:Integer:String:Long:Integer:String:String:"))throw new AssertionError(seen);System.out.println(seen);}
}
"#,
            false,
            version,
        );
    }
}
#[test]
fn capture_upper_views_do_not_erase_invariant_or_explicit_caller_type_constraints() {
    for version in [8, 21] {
        for source in [
            r#"import java.util.*;public class RecursiveCaptureArguments{<E>void iterate(Iterable<E>v){}<E>void bad(Iterable<? extends Iterable<?>>x){this.<String>iterate(x.iterator().next());}}"#,
            r#"import java.util.*;public class RecursiveCaptureArguments{static<T>void same(Iterable<T>a,Iterable<T>b){}void bad(Iterable<? extends Iterable<Integer>>x){same(x.iterator().next(),Arrays.asList("wrong"));}}"#,
            r#"import java.util.*;public class RecursiveCaptureArguments{static<T>void same(Iterable<T>a,Iterable<T>b){}<E>void bad(Iterable<? extends Iterable<? extends E>>x,Iterable<String>s){same(x.iterator().next(),s);}}"#,
            r#"import java.util.*;public class RecursiveCaptureArguments{static<T>void recursive(List<List<T>>v,List<? extends List<List<?>>>x){recursive(x.get(0),x);}}"#,
            r#"import java.util.*;import java.util.function.*;public class RecursiveCaptureArguments{static<X>Collection<X>bad(Supplier<ArrayList<String>>s){return make(s);}static<T,C extends Collection<T>>C make(Supplier<C>s){return s.get();}}"#,
            r#"import java.util.*;public class RecursiveCaptureArguments{static<T>void same(List<T>a,List<T>b){}static void bad(List<? extends List<?>>input){input.forEach(x->same(x,x));}}"#,
            r#"public class RecursiveCaptureArguments{static class C{<T extends Number>C(Iterable<T>v){}}void bad(Iterable<? extends Iterable<String>>x){new C(x.iterator().next());}}"#,
            r#"public class RecursiveCaptureArguments{static class C{<T>C(Iterable<T>v){}}void bad(Iterable<? extends Iterable<?>>x){new <String>C(x.iterator().next());}}"#,
        ] {
            check(source, true, version);
        }
    }
}
