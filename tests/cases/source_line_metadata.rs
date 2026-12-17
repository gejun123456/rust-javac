use rusty_javac::{CompilerConfig, compile};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
};
static NEXT: AtomicU64 = AtomicU64::new(0);

fn versions() -> Vec<(u32, PathBuf)> {
    let mut versions = vec![
        (
            8,
            PathBuf::from(std::env::var_os("JAVA8_HOME").expect("JAVA8_HOME is required")),
        ),
        (
            21,
            PathBuf::from(std::env::var_os("JAVA_HOME").expect("JAVA_HOME is required")),
        ),
    ];
    if let Some(home) = std::env::var_os("JAVA17_HOME") {
        versions.push((17, PathBuf::from(home)));
    }
    versions
}
fn root() -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "rust-source-lines-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&root).unwrap();
    root
}
fn compile_pair(root: &Path, source: &str, version: u32, home: &Path, locals: bool) {
    let input = root.join("LineMetadata.java");
    fs::write(&input, source).unwrap();
    fs::create_dir_all(root.join("javac")).unwrap();
    let mut command = Command::new(home.join("bin/javac.exe"));
    command.args(["-encoding", "UTF-8", "-proc:none"]);
    if version == 8 {
        command.args(["-source", "8", "-target", "8"]);
    } else {
        command.args(["--release", &version.to_string()]);
    }
    if locals {
        command.arg("-g");
    }
    let native = command
        .arg("-d")
        .arg(root.join("javac"))
        .arg(&input)
        .output()
        .unwrap();
    assert!(
        native.status.success(),
        "javac: {}",
        String::from_utf8_lossy(&native.stderr)
    );
    let mut config = CompilerConfig::new();
    config.java_version = version;
    config.debug_locals = locals;
    config.source_files = vec![input.to_string_lossy().into_owned()];
    config.output_dir = root.join("rust").to_string_lossy().into_owned();
    compile(config).unwrap_or_else(|errors| panic!("{}", errors.join("\n")));
}
fn run(home: &Path, classes: &Path) -> Vec<u8> {
    let output = Command::new(home.join("bin/java.exe"))
        .args(["-Xverify:all", "-cp"])
        .arg(classes)
        .arg("LineMetadata")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "JVM: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}
fn constructor_lines(home: &Path, classes: &Path, name: &str) -> (Vec<(u16, u16)>, String) {
    let output = Command::new(home.join("bin/javap.exe"))
        .args(["-v", "-p", "-classpath"])
        .arg(classes)
        .arg(name)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "javap: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    let constructor = text
        .lines()
        .position(|line| {
            line.trim_start().starts_with(&format!("{name}("))
                || line.trim_start().starts_with(&format!("public {name}("))
        })
        .expect("constructor");
    let mut lines = vec![];
    for line in text.lines().skip(constructor + 1) {
        if line.starts_with("  ") && !line.starts_with("    ") && !line.trim().is_empty() {
            break;
        }
        if let Some(line) = line.trim().strip_prefix("line ")
            && let Some((source, pc)) = line.split_once(':')
        {
            lines.push((source.trim().parse().unwrap(), pc.trim().parse().unwrap()));
        }
    }
    (lines, text)
}

#[test]
fn default_named_member_and_local_constructors_retain_declaration_positions_and_debug_options() {
    let source = r#"@Deprecated
public
class LineMetadata {
 static
 class Empty {}
 class Member {}
 static class Explicit {
  Explicit() {
  }
 }
 static Class<?> local(int captured) {
  class Local {int value(){return captured;}}
  return Local.class;
 }
 public static void main(String[] args) {
  LineMetadata owner=new LineMetadata();new Empty();owner.new Member();new Explicit();
  System.out.println(local(7).getSimpleName());
  Runnable anonymous=new Runnable(){public void run(){System.out.println("anonymous");}};
  anonymous.run();
 }
}
"#;
    for (version, home) in versions() {
        for locals in [false, true] {
            let root = root();
            compile_pair(&root, source, version, &home, locals);
            assert_eq!(
                run(&home, &root.join("rust")),
                run(&home, &root.join("javac"))
            );
            for name in [
                "LineMetadata",
                "LineMetadata$Empty",
                "LineMetadata$Member",
                "LineMetadata$1Local",
            ] {
                let (native, _) = constructor_lines(&home, &root.join("javac"), name);
                let (actual, attributes) = constructor_lines(&home, &root.join("rust"), name);
                assert_eq!(actual, native, "{name}, Java{version}, locals={locals}");
                assert!(!actual.is_empty());
                assert_eq!(attributes.contains("LocalVariableTable:"), locals);
                assert!(attributes.contains("SourceFile:"));
            }
            let (native, _) =
                constructor_lines(&home, &root.join("javac"), "LineMetadata$Explicit");
            let (actual, _) = constructor_lines(&home, &root.join("rust"), "LineMetadata$Explicit");
            assert_eq!(actual.first(), native.first(), "explicit constructor start");
            fs::remove_dir_all(root).unwrap();
        }
    }
}

#[test]
fn null_bound_references_use_qualifier_positions_while_java8_keeps_its_native_profile() {
    let source = r#"import java.util.function.*;
public class LineMetadata {
 static class Holder {String value;}
 static void field(){
  Holder holder=new Holder();
  Predicate<String> p =
    holder
      .value
        ::equals;
 }
 static String receiver(){return null;}
 static void call(){
  Predicate<String> p =
    receiver
      ()
       ::equals;
 }
 static void parentheses(){
  String value=null;
  Predicate<String> p =
    (
     value)
       ::equals;
 }
 static void array(){
  String[] values={null};
  Predicate<String> p =
    values
       [0]
         ::equals;
 }
 static void chain(){
  String first="",second=null;
  java.util.stream.Stream.of("x")
   .filter(first::equals)
   .filter(second::equals)
   .count();
 }
 public static void main(String[]args){for(int i=0;i<5;i++){try{if(i==0)field();if(i==1)call();if(i==2)parentheses();if(i==3)array();if(i==4)chain();}catch(NullPointerException error){for(StackTraceElement frame:error.getStackTrace())if(frame.getClassName().equals("LineMetadata")){System.out.println(frame.getMethodName()+":"+frame.getLineNumber());break;}}}}
}
"#;
    for (version, home) in versions() {
        let root = root();
        compile_pair(&root, source, version, &home, false);
        let native = run(&home, &root.join("javac"));
        assert_eq!(native.iter().filter(|byte| **byte == b'\n').count(), 5);
        assert_eq!(run(&home, &root.join("rust")), native, "Java{version}");
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn bound_receiver_evaluation_and_nonnull_invocation_remain_unchanged() {
    let source = r#"import java.util.function.*;
public class LineMetadata {
 static int count;static String receiver(){count++;return "value";}
 public static void main(String[]args){Supplier<String>ref=receiver()::toString;System.out.println(count);System.out.println(ref.get());System.out.println(ref.get());System.out.println(count);}
}
"#;
    for (version, home) in versions() {
        let root = root();
        compile_pair(&root, source, version, &home, true);
        assert_eq!(
            run(&home, &root.join("rust")),
            run(&home, &root.join("javac"))
        );
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn multiline_conditional_values_and_boolean_branches_retain_each_executed_line() {
    let source = r#"public class LineMetadata {
 static String choose(int field) {
  String text = field % 2 == 0 ?
   (field == 0 ? "zero"
    : "even" + field) :
   "odd" + field;
  return text;
 }
 static boolean selected(int field) {
  return field == 0 ?
   field < 2 :
   field > 2;
 }
 static boolean branched(int field) {
  if (field == 0 ?
   field < 2 :
   field > 2) return true;
  return false;
 }
 static boolean negated(int field) {
  if (!(field == 0 ?
   field < 2 :
   field > 2)) return true;
  return false;
 }
 static int throwing(boolean selected) {
  return selected ?
   ((String) null).length() :
   "ok".length();
 }
 public static void main(String[] args) {
  System.out.println(choose(0)); System.out.println(choose(2)); System.out.println(choose(3));
  if (selected(0)) System.out.println("selected");
  System.out.println(branched(0)); System.out.println(branched(2));
  System.out.println(negated(0)); System.out.println(negated(2));
  try { throwing(true); } catch (NullPointerException ex) { System.out.println(ex.getStackTrace()[0].getLineNumber()); }
 }
}
"#;
    fn method_lines(home: &Path, classes: &Path, signature: &str) -> Vec<(u16, u16)> {
        let output = Command::new(
            home.join("bin")
                .join(format!("javap{}", std::env::consts::EXE_SUFFIX)),
        )
        .args(["-p", "-l", "-classpath"])
        .arg(classes)
        .arg("LineMetadata")
        .output()
        .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let text = String::from_utf8_lossy(&output.stdout);
        let lines: Vec<_> = text.lines().collect();
        let start = lines
            .iter()
            .position(|line| line.trim().starts_with(signature))
            .expect("method signature");
        let mut entries = Vec::new();
        for line in lines.iter().skip(start + 1) {
            if line.starts_with("  ") && !line.starts_with("    ") && !line.trim().is_empty() {
                break;
            }
            if let Some(value) = line.trim().strip_prefix("line ")
                && let Some((source, pc)) = value.split_once(':')
            {
                entries.push((source.trim().parse().unwrap(), pc.trim().parse().unwrap()));
            }
        }
        entries
    }
    for (version, home) in versions() {
        for locals in [false, true] {
            let root = root();
            compile_pair(&root, source, version, &home, locals);
            assert_eq!(
                run(&home, &root.join("rust")),
                run(&home, &root.join("javac"))
            );
            for signature in [
                "static java.lang.String choose(",
                "static boolean selected(",
                "static boolean branched(",
                "static boolean negated(",
                "static int throwing(",
            ] {
                let native = method_lines(&home, &root.join("javac"), signature);
                let actual = method_lines(&home, &root.join("rust"), signature);
                assert!(!actual.is_empty());
                assert!(actual.windows(2).all(|entries| entries[0].1 < entries[1].1));
                assert_eq!(
                    actual.iter().map(|entry| entry.0).collect::<Vec<_>>(),
                    native.iter().map(|entry| entry.0).collect::<Vec<_>>(),
                    "{signature}, Java{version}, locals={locals}"
                );
                if version > 8 && signature.contains("choose(") {
                    assert_eq!(actual.len(), 5);
                    assert!(
                        actual
                            .windows(2)
                            .all(|entries| entries[1].0 == entries[0].0 + 1)
                    );
                }
            }
            fs::remove_dir_all(root).unwrap();
        }
    }
}
