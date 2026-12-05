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
        "rusty-javac-constructor-poly-inputs-{}-{stamp}-{}",
        std::process::id(),
        NEXT_TEMP_DIR.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&root).unwrap();
    let source_file = root.join("ConstructorPolyInputs.java");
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
                .arg("ConstructorPolyInputs")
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
fn proper_constructor_parameters_contextualize_nested_wildcard_copies(){
 for version in [8,21]{
  check(r#"import java.util.*;public class ConstructorPolyInputs {
   final Set<String> values;ConstructorPolyInputs(Set<String> values){this.values=values;}
   static<T>Set<T> copy(Collection<? extends T> values){Set<T> result=new LinkedHashSet<T>();for(T value:values)result.add(value);return result;}
   static<T>Set<T> append(Set<T> previous,Iterable<? extends T> values){Set<T> result=new LinkedHashSet<T>();if(previous!=null)result.addAll(previous);for(T value:values)result.add(value);return result;}
   static class Parent{final Set<String> values;Parent(Set<String> values){this.values=values;}}
   static class ObjectSink{final Set<Object> values;ObjectSink(Set<Object> values){this.values=values;}}
   static<X>int widened(Collection<X> values){return new ObjectSink(copy(values)).values.size();}
   static class Child extends Parent{Child(Collection<? extends String> values){super(copy(values));}}
   static class Overloaded{final String label;Overloaded(Set<String> values,String label){this.label=label+values.size();}Overloaded(List<Integer> values,Integer count){label=\"other\";}}
   public static void main(String[]args){Collection<? extends String> values=Arrays.asList(\"a\",\"b\");
    System.out.println(new ConstructorPolyInputs(copy(values)).values.size());
    System.out.println(new ConstructorPolyInputs(append(null,values)).values.size());
    System.out.println(new Child(values).values.size());
    System.out.println(widened(values));
    System.out.println(new Overloaded(copy(values),\"set\").label);
   }
  }"#.replace("\\\"","\"").as_str(),false,version);
 }
}
#[test]
fn constructor_contexts_preserve_invariant_fixed_variables_and_declared_bounds(){
 for version in [8,21]{for source in [
  "import java.util.*;class ConstructorPolyInputs{ConstructorPolyInputs(Set<String> values){}static<T>Set<T> copy(Collection<? extends T> values){return null;}void bad(Collection<Integer> values){new ConstructorPolyInputs(copy(values));}}",
  "import java.util.*;class ConstructorPolyInputs{ConstructorPolyInputs(Set<String> values){}static<T>Set<T> copy(Collection<? extends T> values){return null;}<X>void bad(Collection<X> values){new ConstructorPolyInputs(copy(values));}}",
  "import java.util.*;class ConstructorPolyInputs{ConstructorPolyInputs(Set<String> values){}static<T>Set<T> copy(Collection<? extends T> values){return null;}<T>void bad(Collection<T> values){new ConstructorPolyInputs(copy(values));}}",
  "import java.util.*;class ConstructorPolyInputs{ConstructorPolyInputs(Set<String> values){}static<T extends Number>Set<T> copy(Collection<? extends T> values){return null;}void bad(Collection<Integer> values){new ConstructorPolyInputs(copy(values));}}",
  "class ConstructorPolyInputs{ConstructorPolyInputs(String value){}static<X>X identity(X value){return value;}<Y>void bad(Y value){new ConstructorPolyInputs(identity(value));}}",
  "import java.util.*;class ConstructorPolyInputs{static class B<S extends Number>{<U extends S>B(List<U>a,List<U>b){}}void bad(){new B<Double>(Arrays.asList(1),Arrays.asList(2.0));}}",
 ]{check(source,true,version);}}
}
