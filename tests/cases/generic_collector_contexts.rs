use rusty_javac::{compile, CompilerConfig};
use std::{
    fs,
    path::PathBuf,
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

#[test]
fn collectors_keep_declared_variables_and_parameterized_lambda_results() {
    let home =
        PathBuf::from(std::env::var_os("JAVA_HOME").expect("JAVA_HOME must point to JDK 21"));
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "generic-collector-contexts-{}-{stamp}",
        std::process::id()
    ));
    fs::create_dir_all(&root).unwrap();
    let source = root.join("GenericCollectorProbe.java");
    fs::write(
        &source,
        r#"import java.util.*;
import java.util.stream.*;
public class GenericCollectorProbe<T> {
 static class Registration<T> {
  final String handler;
  Registration(String handler){this.handler=handler;}
 }
 class Registry {
  final Map<T,Registration<T>> values=new HashMap<>();
  Map<T,Registration<T>> getRegistrations(){return values;}
 }
 private final Registry registry=new Registry();
 Map<T,String> handlers(){
  return registry.getRegistrations().entrySet().stream()
   .collect(Collectors.toUnmodifiableMap(Map.Entry::getKey,entry->entry.getValue().handler));
 }
 static <T>Map<T,String> methodVariables(Map<T,Registration<T>> input){
  return input.entrySet().stream()
   .collect(Collectors.toUnmodifiableMap(Map.Entry::getKey,entry->entry.getValue().handler));
 }
 static Set<Map.Entry<String,List<String>>> entries(Map<String,String[]> input){
  return input.entrySet().stream().map(entry->{
   List<String> value=Arrays.asList(entry.getValue());
   return new AbstractMap.SimpleImmutableEntry<>(entry.getKey(),value);
  }).collect(Collectors.toSet());
 }
 public static void main(String[] args){
  GenericCollectorProbe<String> probe=new GenericCollectorProbe<>();
  probe.registry.values.put("class",new Registration<String>("handler"));
  System.out.println(probe.handlers());
  Map<String,Registration<String>> methods=new HashMap<>();
  methods.put("method",new Registration<String>("other"));
  System.out.println(methodVariables(methods));
  Map<String,String[]> input=new HashMap<>();input.put("key",new String[]{"a","b"});
  System.out.println(entries(input));
 }
}"#,
    )
    .unwrap();
    for release in [11, 17, 21] {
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
            .arg("GenericCollectorProbe")
            .output()
            .unwrap();
            assert!(
                run.status.success(),
                "{classes:?}: {}",
                String::from_utf8_lossy(&run.stderr)
            );
            assert_eq!(
                String::from_utf8(run.stdout).unwrap().replace("\r\n", "\n"),
                "{class=handler}\n{method=other}\n[key=[a, b]]\n"
            );
        }
    }
    fs::remove_dir_all(root).unwrap();
}
