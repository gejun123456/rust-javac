use rusty_javac::{CompilerConfig, compile};
use std::{
    fs,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
};
static NEXT: AtomicU64 = AtomicU64::new(0);
fn check(source: &str, accepted: bool) {
    for (version, variable) in [(8, "JAVA8_HOME"), (21, "JAVA_HOME")] {
        let home = PathBuf::from(std::env::var_os(variable).unwrap());
        let root = std::env::temp_dir().join(format!(
            "rust-deferred-arity-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let file = root.join("DeferredArity.java");
        fs::create_dir_all(root.join("javac")).unwrap();
        fs::write(&file, source).unwrap();
        let mut command = Command::new(home.join("bin/javac.exe"));
        command.args(["-encoding", "UTF-8", "-proc:none"]);
        if version == 21 {
            command.args(["--release", "21"]);
        } else {
            command.args(["-source", "8", "-target", "8"]);
        }
        let reference = command
            .arg("-d")
            .arg(root.join("javac"))
            .arg(&file)
            .output()
            .unwrap();
        assert_eq!(
            reference.status.success(),
            accepted,
            "native Java{version}: {}",
            String::from_utf8_lossy(&reference.stderr)
        );
        let mut config = CompilerConfig::new();
        config.java_version = version;
        config.source_files = vec![file.to_string_lossy().into_owned()];
        config.output_dir = root.join("rust").to_string_lossy().into_owned();
        let actual = compile(config);
        assert_eq!(actual.is_ok(), accepted, "Rust Java{version}: {actual:?}");
        if accepted {
            let mut outputs = Vec::new();
            for compiler in ["javac", "rust"] {
                let result = Command::new(home.join("bin/java.exe"))
                    .args(["-Xverify:all", "-cp"])
                    .arg(root.join(compiler))
                    .arg("DeferredArity")
                    .output()
                    .unwrap();
                assert!(
                    result.status.success(),
                    "{compiler}: {}",
                    String::from_utf8_lossy(&result.stderr)
                );
                assert!(result.stderr.is_empty());
                outputs.push(result.stdout);
            }
            assert_eq!(outputs[0], outputs[1]);
        }
        fs::remove_dir_all(root).unwrap();
    }
}
#[test]
fn stream_sorted_zero_input_overload_does_not_block_nested_comparing_array_input() {
    check(
        r#"import java.util.*;import java.util.stream.*;
public class DeferredArity {
 static class Item{int key;Item(int key){this.key=key;}int sort(){return key;}}
 List<Object[]> fields=new ArrayList<Object[]>();
 void sort(){fields=fields.stream().sorted(Comparator.comparing(objects->((Item)objects[1]).sort())).collect(Collectors.toList());}
 public static void main(String[]args){DeferredArity value=new DeferredArity();value.fields.add(new Object[]{"third",new Item(3)});value.fields.add(new Object[]{"first",new Item(1)});value.fields.add(new Object[]{"second",new Item(2)});value.sort();for(Object[] row:value.fields)System.out.println(row[0]);}
}"#,
        true,
    );
}
#[test]
fn fixed_and_varargs_declarations_filter_by_possible_arity_before_nested_context() {
    check(
        r#"import java.util.function.*;
public class DeferredArity {
 static <T>Function<T,Integer> key(Function<T,Integer> function){return function;}
 static class Sink<T>{T value;Sink(T value){this.value=value;}void accept(){}void accept(Function<T,Integer> function){System.out.println(function.apply(value));}}
 static class VariableSink<T>{T value;VariableSink(T value){this.value=value;}void accept(){}void accept(Function<T,Integer> function,String... labels){System.out.println(function.apply(value));}}
 public static void main(String[]args){Sink<Object[]> fixed=new Sink<Object[]>(new Object[]{"length"});fixed.accept(key(row->((String)row[0]).length()));VariableSink<Object[]> variable=new VariableSink<Object[]>(new Object[]{"array"});variable.accept(key(row->((String)row[0]).length()));}
}"#,
        true,
    );
}
#[test]
fn same_arity_deferred_overloads_still_cannot_choose_from_lambda_bodies() {
    check(
        r#"import java.util.function.*;
public class DeferredArity {
 interface Left<T>{int apply(T value);}interface Right<T>{int apply(T value);}
 static <T>Left<T> key(Left<T> function){return function;}static <T>Right<T> key(Right<T> function){return function;}
 static void accept(Left<Object[]> function){}static void accept(Right<Object[]> function){}
 void run(){accept(key(row->row.length));}
}"#,
        false,
    );
}
