use rusty_javac::{compile, CompilerConfig};
use std::{
    fs,
    path::PathBuf,
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

#[test]
fn nested_captures_follow_inferred_enclosing_lambda_parameters() {
    let home =
        PathBuf::from(std::env::var_os("JAVA_HOME").expect("JAVA_HOME must point to JDK 21"));
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "nested-lambda-capture-{}-{stamp}",
        std::process::id()
    ));
    fs::create_dir_all(&root).unwrap();
    let source = root.join("NestedCaptureProbe.java");
    fs::write(&source, r#"import java.util.Optional;
import java.util.function.*;
public class NestedCaptureProbe {
 static class Flow<T> {
  final T value;
  Flow(T value) { this.value=value; }
  static <T>Flow<T> just(T value) { return new Flow<T>(value); }
  static <T>Flow<T> defer(Supplier<? extends Flow<? extends T>> supplier) { return new Flow<T>(supplier.get().value); }
  static <T>Flow<T> fromSupplier(Supplier<? extends T> supplier) { return new Flow<T>(supplier.get()); }
  <R>Flow<R> map(Function<? super T, ? extends R> mapper) { return new Flow<R>(mapper.apply(value)); }
  <R>Flow<R> flatMap(Function<? super T, ? extends Flow<? extends R>> mapper) { return new Flow<R>(mapper.apply(value).value); }
  Flow<T> defaultIfEmpty(T fallback) { return value==null ? new Flow<T>(fallback) : this; }
  T block() { return value; }
 }
 static Flow<Object> chain(Object value) {
  return Flow.just(value).flatMap(outer -> Flow.just(outer)
   .map(Optional::of).defaultIfEmpty(Optional.empty())
   .flatMap(optional -> Flow.defer(() -> Flow.just(optional.orElse(null)))));
 }
 static Flow<String> boundReference(String value) {
  return Flow.just(value).map(Optional::of)
   .flatMap(optional -> Flow.defer(() -> Flow.fromSupplier(optional::get)));
 }
 static <T>Flow<T> callerVariable(T value) {
  return Flow.just(value).flatMap(outer -> Flow.defer(() -> Flow.just(outer)));
 }
 public static void main(String[] args) {
  System.out.println(chain("lambda").block());
  System.out.println(boundReference("reference").block());
  System.out.println(callerVariable(Integer.valueOf(42)).block().intValue());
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
            .arg("NestedCaptureProbe")
            .output()
            .unwrap();
            assert!(
                run.status.success(),
                "{classes:?}: {}",
                String::from_utf8_lossy(&run.stderr)
            );
            assert_eq!(
                String::from_utf8(run.stdout).unwrap().replace("\r\n", "\n"),
                "lambda\nreference\n42\n"
            );
        }
    }
    fs::remove_dir_all(root).unwrap();
}
