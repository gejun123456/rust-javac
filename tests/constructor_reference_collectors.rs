use rusty_javac::{compile, CompilerConfig};
use std::{
    fs,
    path::PathBuf,
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

#[test]
fn constructor_results_constrain_collectors_before_interface_return_targets() {
    let home =
        PathBuf::from(std::env::var_os("JAVA_HOME").expect("JAVA_HOME must point to JDK 21"));
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "constructor-reference-collectors-{}-{stamp}",
        std::process::id()
    ));
    fs::create_dir_all(&root).unwrap();
    let source = root.join("CollectReceiverProbe.java");
    fs::write(&source, r#"import java.util.*;
import java.util.function.*;
import java.util.stream.*;
public class CollectReceiverProbe {
 static List<String> values(){
  return Stream.of("a","b").parallel().collect(ArrayList::new,(values,value)->values.add(value),ArrayList::addAll);
 }
 static Map<String,Integer> lengths(){
  return Stream.of("a","bb").parallel().collect(LinkedHashMap::new,(map,value)->map.put(value,value.length()),LinkedHashMap::putAll);
 }
 static <T>List<T> generic(Stream<T> stream){
  return stream.collect(ArrayList::new,(values,value)->values.add(value),ArrayList::addAll);
 }
 public static void main(String[] args){
  System.out.println(values());System.out.println(lengths());
  System.out.println(generic(Stream.of(2,3)));
 }
}"#).unwrap();
    for release in [8, 11, 21] {
        let native = root.join(format!("javac-{release}"));
        let rust = root.join(format!("rust-{release}"));
        let reference = Command::new(
            home.join("bin")
                .join(format!("javac{}", std::env::consts::EXE_SUFFIX)),
        )
        .args(["--release", &release.to_string(), "-proc:none", "-d"])
        .arg(&native)
        .arg(&source)
        .output()
        .unwrap();
        assert!(
            reference.status.success(),
            "javac: {}",
            String::from_utf8_lossy(&reference.stderr)
        );
        let mut config = CompilerConfig::new();
        config.java_version = release;
        config.source_files = vec![source.to_string_lossy().into_owned()];
        config.output_dir = rust.to_string_lossy().into_owned();
        compile(config).unwrap_or_else(|errors| panic!("{}", errors.join("\n")));
        for classes in [&native, &rust] {
            let run = Command::new(
                home.join("bin")
                    .join(format!("java{}", std::env::consts::EXE_SUFFIX)),
            )
            .args(["-Xverify:all", "-cp"])
            .arg(classes)
            .arg("CollectReceiverProbe")
            .output()
            .unwrap();
            assert!(
                run.status.success(),
                "{classes:?}: {}",
                String::from_utf8_lossy(&run.stderr)
            );
            assert_eq!(
                String::from_utf8(run.stdout).unwrap().replace("\r\n", "\n"),
                "[a, b]\n{a=1, bb=2}\n[2, 3]\n"
            );
        }
        let negative = root.join("FixedCollectorInput.java");
        fs::write(&negative, r#"import java.util.*;import java.util.function.*;
class FixedCollectorInput {
 static <R>R choose(R fixed,Supplier<R> create,BiConsumer<R,R> combine){return fixed;}
 static List<String> invalid(List<String> fixed){return choose(fixed,ArrayList::new,ArrayList::addAll);}
}"#).unwrap();
        let reference = Command::new(
            home.join("bin")
                .join(format!("javac{}", std::env::consts::EXE_SUFFIX)),
        )
        .args(["--release", &release.to_string(), "-proc:none", "-d"])
        .arg(&native)
        .arg(&negative)
        .output()
        .unwrap();
        assert!(
            !reference.status.success(),
            "javac must reject an incompatible fixed receiver input"
        );
        let mut config = CompilerConfig::new();
        config.java_version = release;
        config.source_files = vec![negative.to_string_lossy().into_owned()];
        config.output_dir = rust.to_string_lossy().into_owned();
        assert!(
            compile(config).is_err(),
            "an inferred constructor result must not override a fixed argument"
        );
    }
    fs::remove_dir_all(root).unwrap();
}
