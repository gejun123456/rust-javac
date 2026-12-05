use rusty_javac::{CompilerConfig, compile};
use std::sync::atomic::{AtomicU64, Ordering};
static NEXT_TEMP_DIR: AtomicU64 = AtomicU64::new(0);
use std::{fs, path::PathBuf, process::Command, time::{SystemTime, UNIX_EPOCH}};

fn check(source: &str, reject: bool, version: u32) {
    let home = std::env::var_os("JAVA_HOME").expect("JAVA_HOME is required for javac comparison");
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let root = std::env::temp_dir().join(format!("rusty-javac-collector-inference-{}-{stamp}-{}", std::process::id(), NEXT_TEMP_DIR.fetch_add(1, Ordering::Relaxed)));
    fs::create_dir_all(&root).unwrap();
    let source_file = root.join("CollectorInference.java");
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
                .arg(root.join(directory)).arg("CollectorInference").output().unwrap();
            assert!(out.status.success(), "JVM: {}", String::from_utf8_lossy(&out.stderr));
            out.stdout
        };
        assert_eq!(run("rust"), run("javac"));
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn collector_method_references_infer_concrete_keys_on_java8_and_java21() {
    for version in [8, 21] {
        check(r#"
import java.util.*;
import java.util.function.*;
import java.util.stream.*;
public class CollectorInference {
    static class Item {
        final String name;
        Item(String name){this.name=name;}
        String key(){return name;}
        String group(){return "same";}
    }
    public static void main(String[] args){
        List<Item> items=Arrays.asList(new Item("first"),new Item("second"));
        Map<String,List<Item>> grouped=items.stream().collect(Collectors.groupingBy(Item::group));
        Map<String,Item> mapped=items.stream().collect(Collectors.toMap(Item::key,Function.identity()));
        Map<String,List<Item>> lambdas=items.stream().collect(Collectors.groupingBy(item->item.group()));
        System.out.println(grouped.get("same").size()+":"+mapped.get("first").name+":"+lambdas.size());
        Function<? extends Number,String> explicit=(Integer value)->value.toString();
        Function<? extends Number,String> implicit=value->value.toString();
        System.out.println(explicit!=null && implicit!=null);
    }
}
"#, false, version);
    }
}

#[test]
fn ground_function_targets_still_reject_incompatible_explicit_parameters() {
    for version in [8, 21] {
        for source in [
            "class CollectorInference {java.util.function.Function<? extends Number,String> f=(String value)->value;}",
            "class CollectorInference {java.util.function.Function<? super String,Object> f=(Integer value)->value;}",
        ] {check(source, true, version);}
    }
}

#[test]
fn capture_diagnostics_have_stable_expression_names() {
    let stamp=SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let root=std::env::temp_dir().join(format!("capture-display-{}-{stamp}",std::process::id()));
    fs::create_dir_all(&root).unwrap();
    let source=root.join("Invalid.java");
    fs::write(&source,"class Invalid {void f(java.util.List<? extends Number> list){list.add(1);}}").unwrap();
    let mut observed=Vec::new();
    for pass in 0..2 {
        let mut config=CompilerConfig::new();
        config.source_files=vec![source.to_string_lossy().into_owned()];
        config.output_dir=root.join(format!("pass{pass}")).to_string_lossy().into_owned();
        observed.push(compile(config).expect_err("capture write was accepted").join("\n"));
    }
    assert_eq!(observed[0],observed[1]);
    assert!(observed[0].contains("captured type #"));
    assert!(!observed[0].contains("<captured:"));
    fs::remove_dir_all(root).unwrap();
}
