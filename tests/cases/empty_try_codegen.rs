use rusty_javac::{CompilerConfig, compile};
use std::{fs, path::{Path, PathBuf}, process::Command, time::{SystemTime, UNIX_EPOCH}};

fn tool(home: &Path, name: &str) -> PathBuf {
    home.join("bin").join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
}

#[test]
fn empty_and_nested_empty_try_emit_finally_once_without_dropping_effectful_scopes() {
    let home = PathBuf::from(std::env::var_os("JAVA_HOME").expect("JAVA_HOME required"));
    for release in [8, 21] {
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let root = std::env::temp_dir().join(format!("empty-try-codegen-{}-{stamp}-{release}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        let source = root.join("EmptyTry.java");
        fs::write(&source, r#"public class EmptyTry {
 static String trace = "";
 static void mark(String text) { trace += text + ";"; }
 static void empty() {
  try { ; { ; } } catch (Exception e) { mark("UNREACHABLE"); }
  finally { mark("EMPTY_FINALLY"); }
 }
 static void nested() {
  try { try { ; } catch (Exception e) { mark("UNREACHABLE"); } finally { { ; } } }
  finally { mark("NESTED_FINALLY"); }
 }
 static int returning() { try { return 7; } finally { mark("RETURN"); } }
 static void throwing() { try { throw new IllegalStateException(); } finally { mark("THROW"); } }
 static void resources() throws Exception {
  try (AutoCloseable resource = () -> mark("CLOSE")) { ; }
  finally { mark("RESOURCE_FINALLY"); }
 }
 static void monitor() {
  try { synchronized ((Object)null) { ; } }
  catch (NullPointerException expected) { mark("MONITOR_NULL"); }
  finally { mark("MONITOR_FINALLY"); }
 }
 static void effectfulNestedFinally() {
  try { try { ; } finally { mark("INNER_EFFECT"); } }
  finally { mark("OUTER_FINALLY"); }
 }
 public static void main(String[] args) throws Exception {
  empty(); nested();
  if (returning() != 7) throw new AssertionError();
  try { throwing(); } catch (IllegalStateException expected) { mark("CAUGHT"); }
  resources(); monitor(); effectfulNestedFinally();
  System.out.println(trace);
 }
}"#).unwrap();
        let rust = root.join("rust");
        let native = root.join("javac");
        let mut config = CompilerConfig::new();
        config.java_version = release;
        config.output_dir = rust.to_string_lossy().into_owned();
        config.source_files = vec![source.to_string_lossy().into_owned()];
        compile(config).unwrap();
        let reference = Command::new(tool(&home, "javac"))
            .args(["--release", &release.to_string(), "-proc:none", "-d"])
            .arg(&native).arg(&source).output().unwrap();
        assert!(reference.status.success(), "{}", String::from_utf8_lossy(&reference.stderr));
        let mut expected = None;
        for classes in [&native, &rust] {
            let disassembly = Command::new(tool(&home, "javap"))
                .args(["-c", "-p", "-classpath"]).arg(classes).arg("EmptyTry").output().unwrap();
            assert!(disassembly.status.success());
            let listing = String::from_utf8_lossy(&disassembly.stdout);
            for marker in ["EMPTY_FINALLY", "NESTED_FINALLY"] {
                assert_eq!(listing.lines().filter(|line| line.contains("ldc") && line.trim_end().ends_with(&format!("// String {marker}"))).count(), 1,
                    "{classes:?}: finally for a structurally empty try must occur once: {listing}");
            }
            let run = Command::new(tool(&home, "java"))
                .args(["-Xverify:all", "-cp"]).arg(classes).arg("EmptyTry").output().unwrap();
            assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stderr));
            let output = String::from_utf8_lossy(&run.stdout).trim().to_owned();
            assert_eq!(output, "EMPTY_FINALLY;NESTED_FINALLY;RETURN;THROW;CAUGHT;CLOSE;RESOURCE_FINALLY;MONITOR_NULL;MONITOR_FINALLY;INNER_EFFECT;OUTER_FINALLY;");
            if let Some(expected) = &expected { assert_eq!(&output, expected); } else { expected = Some(output); }
        }
        fs::remove_dir_all(root).unwrap();
    }
}
