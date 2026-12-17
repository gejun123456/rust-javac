use rusty_javac::{compile, CompilerConfig};
use std::{
    fs,
    path::PathBuf,
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

#[test]
fn inferred_resources_follow_contextual_lambda_parameter_types() {
    let home =
        PathBuf::from(std::env::var_os("JAVA_HOME").expect("JAVA_HOME must point to JDK 21"));
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "contextual-resource-{}-{stamp}",
        std::process::id()
    ));
    fs::create_dir_all(&root).unwrap();
    let source = root.join("ResourceLambdaProbe.java");
    fs::write(&source, r#"import java.io.*;
public class ResourceLambdaProbe {
 static String trace="";
 static class Response implements AutoCloseable {
  final ByteArrayInputStream body=new ByteArrayInputStream(new byte[]{7});
  public void close(){trace+="C";}
 }
 interface Exchange<T>{T apply(Response response) throws IOException;}
 static <T>T exchange(Exchange<T> function) throws IOException{return function.apply(new Response());}
 static String existing() throws IOException {
  return exchange(response -> {try(response){trace+="B";return "existing";}});
 }
 static String inferred() throws IOException {
  return exchange(response -> {try(var alias=response){trace+="V";return "var";}});
 }
 static int field() throws IOException {
  return exchange(response -> {try(response.body){return response.body.read();}});
 }
 static String declared() throws IOException {
  return exchange(response -> {try(Response alias=response){trace+="E";return "declared";}});
 }
 static String local() throws IOException {
  return exchange(response -> {Response alias=response;try(alias){trace+="L";return "local";}});
 }
 public static void main(String[] args) throws Exception {
  System.out.println(existing());System.out.println(inferred());
  System.out.println(field());System.out.println(declared());System.out.println(local());System.out.println(trace);
 }
}"#).unwrap();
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
            .arg("ResourceLambdaProbe")
            .output()
            .unwrap();
            assert!(
                run.status.success(),
                "{classes:?}: {}",
                String::from_utf8_lossy(&run.stderr)
            );
            assert_eq!(
                String::from_utf8(run.stdout).unwrap().replace("\r\n", "\n"),
                "existing\nvar\n7\ndeclared\nlocal\nBCVCECLC\n"
            );
        }
        let negative = root.join("BadResource.java");
        fs::write(&negative, "import java.util.function.*;class BadResource {Function<Object,Integer> f=resource->{try(resource){return 1;}};}").unwrap();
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
            "javac must reject a non-closeable resource"
        );
        let mut config = CompilerConfig::new();
        config.java_version = release;
        config.source_files = vec![negative.to_string_lossy().into_owned()];
        config.output_dir = rust.to_string_lossy().into_owned();
        assert!(
            compile(config).is_err(),
            "resource inference must preserve the AutoCloseable check"
        );
    }
    fs::remove_dir_all(root).unwrap();
}
