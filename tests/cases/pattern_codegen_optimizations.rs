use rusty_javac::{CompilerConfig, compile};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

static NEXT: AtomicU64 = AtomicU64::new(0);

fn tool(name: &str) -> PathBuf {
    PathBuf::from(std::env::var_os("JAVA_HOME").expect("JAVA_HOME must point to JDK21"))
        .join("bin")
        .join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
}

fn compile_pair(source: &str, accepted: bool, locals: bool) -> PathBuf {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "rust-pattern-codegen-{}-{stamp}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&root).unwrap();
    let file = root.join("PatternCodegen.java");
    fs::write(&file, source).unwrap();
    let mut command = Command::new(tool("javac"));
    command.args(["--release", "21", "-proc:none"]);
    if locals {
        command.arg("-g");
    }
    let native = command
        .arg("-d")
        .arg(root.join("javac"))
        .arg(&file)
        .output()
        .unwrap();
    assert_eq!(
        native.status.success(),
        accepted,
        "javac: {}\n{source}",
        String::from_utf8_lossy(&native.stderr)
    );
    let mut config = CompilerConfig::new();
    config.java_version = 21;
    config.debug_locals = locals;
    config.source_files = vec![file.to_string_lossy().into_owned()];
    config.output_dir = root.join("rust").to_string_lossy().into_owned();
    let result = compile(config);
    assert_eq!(result.is_ok(), accepted, "Rust: {result:?}\n{source}");
    if accepted {
        let execute = |output: &Path| {
            let result = Command::new(tool("java"))
                .args(["-Xverify:all", "-cp"])
                .arg(output)
                .arg("PatternCodegen")
                .output()
                .unwrap();
            assert!(
                result.status.success(),
                "JVM {output:?}: {}",
                String::from_utf8_lossy(&result.stderr)
            );
            result.stdout
        };
        assert_eq!(
            execute(&root.join("rust")),
            execute(&root.join("javac")),
            "runtime mismatch\n{source}"
        );
    }
    root
}

fn instructions(classes: &Path, method: &str) -> Vec<String> {
    let output = Command::new(tool("javap"))
        .args(["-p", "-c", "-classpath"])
        .arg(classes)
        .arg("PatternCodegen")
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
        .position(|line| line.contains(&format!("{method}(")))
        .expect("method");
    let mut instructions = Vec::new();
    for line in lines.iter().skip(start + 1) {
        if line.starts_with("  ") && !line.starts_with("    ") && !line.trim().is_empty() {
            break;
        }
        if let Some((pc, instruction)) = line.trim().split_once(':')
            && pc.parse::<u16>().is_ok()
        {
            instructions.push(instruction.split_whitespace().next().unwrap().to_owned());
        }
    }
    instructions
}

#[test]
fn simple_pattern_boolean_return_uses_direct_control_flow() {
    let source = r#"public class PatternCodegen {
 boolean test(Object value) { return value instanceof String text && text.isEmpty(); }
 public static void main(String[] args) {
  PatternCodegen instance = new PatternCodegen();
  for (Object value : new Object[] { null, "", "text", Integer.valueOf(1) }) System.out.println(instance.test(value));
 }
}
"#;
    let expected = [
        "aload_1",
        "instanceof",
        "ifeq",
        "aload_1",
        "checkcast",
        "astore_2",
        "aload_2",
        "invokevirtual",
        "ifeq",
        "iconst_1",
        "goto",
        "iconst_0",
        "ireturn",
    ];
    for locals in [false, true] {
        let root = compile_pair(source, true, locals);
        let native = instructions(&root.join("javac"), "test");
        let actual = instructions(&root.join("rust"), "test");
        assert_eq!(native, expected);
        assert_eq!(actual, native);
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn pattern_branches_preserve_scopes_and_evaluate_nonlocals_once() {
    let root = compile_pair(
        r#"public class PatternCodegen {
 static volatile Object field;
 static int reads;
 static Object receiver() { reads++; return field; }
 boolean and(Object value) { return value instanceof String text && text.isEmpty(); }
 boolean or(Object value) { return !(value instanceof String text) || text.isEmpty(); }
 boolean negated(Object value) { if (!(value instanceof String text)) return false; return !text.isEmpty(); }
 boolean repeated(Object value) { return (value instanceof String text && text.isEmpty()) || (value instanceof String other && other.length() > 1); }
 boolean changes(Object value) { return value instanceof String text && ((value = null) == null) && text.isEmpty(); }
 boolean fieldBranch() { return field instanceof String text && text.isEmpty(); }
 boolean receiverBranch() { return receiver() instanceof String text && text.isEmpty(); }
 public static void main(String[] args) {
  PatternCodegen instance = new PatternCodegen();
  for (Object value : new Object[] { null, "", "text", Integer.valueOf(1) }) {
   field = value; reads = 0;
   System.out.println(instance.and(value)); System.out.println(instance.or(value)); System.out.println(instance.negated(value)); System.out.println(instance.repeated(value));
   System.out.println(instance.changes(value));
   System.out.println(instance.fieldBranch()); System.out.println(instance.receiverBranch()); System.out.println(reads);
   if (reads != 1) throw new AssertionError("operand evaluated more than once");
  }
 }
}
"#,
        true,
        true,
    );
    assert_eq!(
        instructions(&root.join("rust"), "fieldBranch")
            .iter()
            .filter(|op| op.as_str() == "getstatic")
            .count(),
        1
    );
    assert_eq!(
        instructions(&root.join("rust"), "receiverBranch")
            .iter()
            .filter(|op| op.as_str() == "invokestatic")
            .count(),
        1
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn direct_returns_preserve_wide_values_and_all_cleanup_kinds() {
    let root = compile_pair(
        r#"public class PatternCodegen {
 static int events;
 static final Object LOCK = new Object();
 static long wide(long value) { return value + 1; }
 static double floating(double value) { return value * 2; }
 static boolean withFinally(Object value) {
  try { return value instanceof String text && text.isEmpty(); }
  finally { events++; }
 }
 static class Resource implements AutoCloseable {
  public void close() { events += 10; }
 }
 static String withResource() {
  try (Resource resource = new Resource()) { return "resource"; }
 }
 static String withMonitor() {
  synchronized (LOCK) { return "monitor"; }
 }
 static int suppressed() {
  try { return 1; } finally { return 2; }
 }
 static int fails() { throw new IllegalStateException("expression"); }
 static int withThrownFinally() {
  try { return fails(); } finally { events += 100; }
 }
 static class FailingResource implements AutoCloseable {
  public void close() { throw new IllegalStateException("close"); }
 }
 static int withThrowingClose() {
  try (FailingResource resource = new FailingResource()) { return 1; }
 }
 public static void main(String[] args) {
  System.out.println(wide(Long.MAX_VALUE)); System.out.println(floating(-0.0d));
  System.out.println(withFinally("")); System.out.println(withFinally(null)); System.out.println(events);
  System.out.println(withResource()); System.out.println(events);
  System.out.println(withMonitor()); System.out.println(Thread.holdsLock(LOCK));
  System.out.println(suppressed());
  try { withThrownFinally(); } catch (IllegalStateException ex) { System.out.println(ex.getMessage()); }
  System.out.println(events);
  try { withThrowingClose(); } catch (IllegalStateException ex) { System.out.println(ex.getMessage()); }
 }
}
"#,
        true,
        true,
    );
    assert!(
        !instructions(&root.join("rust"), "wide")
            .iter()
            .any(|op| op.starts_with("lstore"))
    );
    assert!(
        !instructions(&root.join("rust"), "floating")
            .iter()
            .any(|op| op.starts_with("dstore"))
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn pattern_control_flow_optimizations_do_not_relax_definite_assignment() {
    for method in [
        "boolean test(Object value) { return value instanceof String text || text.isEmpty(); }",
        "boolean test(Object value) { boolean match = value instanceof String text; return text.isEmpty(); }",
        "boolean test(Object value) { if (!(value instanceof String text)) {} return text.isEmpty(); }",
    ] {
        let root = compile_pair(
            &format!("public class PatternCodegen {{ {method} }}"),
            false,
            false,
        );
        fs::remove_dir_all(root).unwrap();
    }
}
