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
        "rusty-javac-bounded-result-targets-{}-{stamp}-{}",
        std::process::id(),
        NEXT_TEMP_DIR.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&root).unwrap();
    let source_file = root.join("BoundedResultTargets.java");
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
                .arg("BoundedResultTargets")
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
fn bounded_factory_results_preserve_collection_context_under_object_assignment(){
for version in [8,21]{check(r#"
import java.util.*;import java.util.function.*;import java.util.stream.*;
public class BoundedResultTargets {
 static<T,C extends Collection<T>>C make(Supplier<C>s){return s.get();}
 static Object collected(List<?> values){return values.stream().filter(Objects::nonNull).map(x->x.toString()).collect(Collectors.toCollection(ArrayList::new));}
 static Object makeList(){return make(ArrayList::new);}
 static <X> Object generic(List<X> values){return values.stream().collect(Collectors.toCollection(ArrayList::new));}
 static class Holder<X>{<C extends Collection<X>>C create(Supplier<C>s){return s.get();}Object result(){return create(ArrayList::new);}}
 public static void main(String[]args){
  Object result=collected(Arrays.asList(1,null,2));System.out.println(result.getClass().getName()+":"+result);
  Collection<?> empty=(Collection<?>)makeList();System.out.println(empty.getClass().getName()+":"+empty.size());
  System.out.println(generic(Arrays.asList("a","b")));ArrayList<Integer> typed=make(ArrayList::new);System.out.println(typed.getClass().getName());
  Object exact=make(()->new ArrayList<String>());System.out.println(exact.getClass().getName());
  System.out.println(new Holder<String>().result().getClass().getName());
 }
}
"#,false,version);}
}
#[test]
fn broad_result_targets_do_not_discard_collection_element_or_caller_bounds(){
for version in [8,21]{
check(r#"import java.util.*;import java.util.function.*;public class BoundedResultTargets {static<C extends Collection<String>>C make(Supplier<C>s){return s.get();}static Object bad(){return make(String::new);}}"#,true,version);
check(r#"import java.util.*;import java.util.function.*;public class BoundedResultTargets {static<C extends Collection<Number>>C make(Supplier<C>s){return s.get();}static Object bad(){return make(()->new ArrayList<String>());}}"#,true,version);
check(r#"import java.util.*;import java.util.function.*;public class BoundedResultTargets {static<T extends Number,C extends Collection<T>>C make(Supplier<C>s){return s.get();}static Object bad(){return make(()->new ArrayList<String>());}}"#,true,version);
check(r#"import java.util.*;import java.util.stream.*;public class BoundedResultTargets {static List<String> bad(List<Integer>xs){return xs.stream().collect(Collectors.toCollection(ArrayList::new));}}"#,true,version);
check(r#"import java.util.*;import java.util.function.*;public class BoundedResultTargets {static<X>Collection<X> bad(Supplier<ArrayList<String>>s){return make(s);}static<T,C extends Collection<T>>C make(Supplier<C>s){return s.get();}}"#,true,version);
check(r#"import java.util.*;import java.util.stream.*;public class BoundedResultTargets {static Object bad(List<String>xs){return xs.stream().collect(Collectors.<Integer,ArrayList<Integer>>toCollection(ArrayList::new));}}"#,true,version);
}
}
