use rusty_javac::{CompilerConfig, compile};
use std::{
    fs,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
};

static NEXT: AtomicU64 = AtomicU64::new(0);

fn check(source: &str, release: u32, expected: Option<&str>) {
    let home =
        PathBuf::from(std::env::var_os("JAVA_HOME").expect("JAVA_HOME must point to JDK 21"));
    let root = std::env::temp_dir().join(format!(
        "rust-scope-finality-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&root).unwrap();
    let input = root.join("CaptureProbe.java");
    fs::write(&input, source).unwrap();
    let native = root.join("javac");
    let rust = root.join("rust");
    let result = Command::new(
        home.join("bin")
            .join(format!("javac{}", std::env::consts::EXE_SUFFIX)),
    )
    .args(["--release", &release.to_string(), "-proc:none", "-d"])
    .arg(&native)
    .arg(&input)
    .output()
    .unwrap();
    assert_eq!(
        result.status.success(),
        expected.is_some(),
        "javac: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    let mut config = CompilerConfig::new();
    config.java_version = release;
    config.source_files = vec![input.to_string_lossy().into_owned()];
    config.output_dir = rust.to_string_lossy().into_owned();
    let compiled = compile(config);
    assert_eq!(
        compiled.is_ok(),
        expected.is_some(),
        "rust-javac: {compiled:?}"
    );
    if let Some(expected) = expected {
        let mut runtimes = vec![home];
        if release == 8 {
            if let Some(java8) = std::env::var_os("JAVA8_HOME") {
                runtimes.push(PathBuf::from(java8));
            }
        }
        for runtime in runtimes {
            for classes in [&native, &rust] {
                let result = Command::new(
                    runtime
                        .join("bin")
                        .join(format!("java{}", std::env::consts::EXE_SUFFIX)),
                )
                .args(["-Xverify:all", "-cp"])
                .arg(classes)
                .arg("CaptureProbe")
                .output()
                .unwrap();
                assert!(
                    result.status.success(),
                    "JVM: {}",
                    String::from_utf8_lossy(&result.stderr)
                );
                assert_eq!(
                    String::from_utf8(result.stdout)
                        .unwrap()
                        .replace("\r\n", "\n"),
                    expected
                );
            }
        }
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn branch_facts_preserve_nested_captures_shadowing_and_precise_rethrow() {
    let source = r#"public class CaptureProbe {
 interface Read { int value(); }
 static int branch(boolean flag) {
  int base;
  if (flag) base=4; else base=7;
  Read first=()->base;
  int sum=0;
  for (int i=0;i<2;i++) { int x=i+1; Read second=()->first.value()+x; sum+=second.value(); }
  { int item=11; class Local {int get(){return item;}} sum+=new Local().get(); }
  { int item=13; Read third=()->{int own=2;if(flag)own++;return item+own;}; sum+=third.value(); }
  return sum;
 }
 static void rethrow() throws java.io.IOException {
  try {throw new java.io.IOException("ok");}
  catch (Exception ex) {if(ex.getMessage()!=null)throw ex;}
 }
 public static void main(String[] args) {
  System.out.println(branch(true));System.out.println(branch(false));
  try {rethrow();}catch(java.io.IOException ex){System.out.println(ex.getMessage());}
 }
}"#;
    for release in [8, 21] {
        check(source, release, Some("38\n43\nok\n"));
    }
}

#[test]
fn branch_clones_still_reject_writes_to_captured_locals() {
    let bodies = [
        "int n=1;Runnable r=()->System.out.println(n);if(flag)n=2;",
        "int n=1;if(flag)n++;class Local{int get(){return n;}}new Local().get();",
        "int n=1;Runnable r=new Runnable(){public void run(){System.out.println(n);}};n=2;",
        "java.util.function.IntFunction<Runnable> f=n->{if(flag)n++;return ()->System.out.println(n);};",
        "Runnable r=()->{int n=1;Runnable inner=()->System.out.println(n);n++;};",
        "{int n=1;Runnable a=()->System.out.println(n);}{int n=2;if(flag)n++;Runnable b=()->System.out.println(n);}",
    ];
    for release in [8, 21] {
        for body in bodies {
            check(
                &format!("public class CaptureProbe {{static void test(boolean flag){{{body}}}}}"),
                release,
                None,
            );
        }
    }
}

#[test]
fn shared_facts_preserve_guard_and_resource_finality_checks() {
    check(
        r#"public class CaptureProbe {
 static int test(Object o){int n=1;switch(o){case String s when n>0:return s.length();default:return 0;} }
 public static void main(String[] args){System.out.println(test("guard"));}
}"#,
        21,
        Some("5\n"),
    );
    for body in [
        "int n=1;n++;return switch(o){case String s when n>0->s.length();default->0;};",
        "int n=1;return switch(o){case String s when ++n>0->s.length();default->0;};",
        "java.io.StringReader reader=new java.io.StringReader(\"a\");if(o!=null)reader=new java.io.StringReader(\"b\");try(reader){return reader.read();}",
    ] {
        check(
            &format!(
                "public class CaptureProbe {{static int test(Object o)throws Exception{{{body}}}}}"
            ),
            21,
            None,
        );
    }
}

#[test]
fn shared_imports_preserve_static_imports_ambiguity_and_local_shadowing() {
    let source = r#"import java.util.*;
import java.util.List;
import static java.util.Collections.singletonList;
import static java.util.Collections.*;
import static java.util.Map.*;
public class CaptureProbe {
 static class Shadow {static class List{} <List>List id(List value){return value;}}
 public static void main(String[] args){
  List<String> xs=singletonList("import");
  Entry<String,Integer> entry=new AbstractMap.SimpleEntry<String,Integer>(xs.get(0),7);
  System.out.println(entry.getKey());System.out.println(entry.getValue());
  {class List{String name(){return "local";}}System.out.println(new List().name());}
  List<String> after=emptyList();System.out.println(after.isEmpty());
  String value=new Shadow().id("parameter");System.out.println(value);
 }
}"#;
    for release in [8, 21] {
        check(source, release, Some("import\n7\nlocal\ntrue\nparameter\n"));
        check(
            "import java.util.*;import java.awt.*;public class CaptureProbe{List value;}",
            release,
            None,
        );
        check(
            "import java.util.List;import java.awt.List;public class CaptureProbe{}",
            release,
            None,
        );
    }
}

#[test]
fn ordinary_methods_keep_assignment_and_checked_exception_checks() {
    let source = r#"public class CaptureProbe {
 static int ordinary(boolean flag){
  int n;if(flag)n=3;else n=5;n++;
  for(int i=0;i<2;i++)n+=i;return n;
 }
 static void narrow() throws java.io.IOException {
  try{throw new java.io.IOException("narrow");}
  catch(Exception ex){if(ex.getMessage()!=null)throw ex;}
 }
 public static void main(String[] args){
  System.out.println(ordinary(true));System.out.println(ordinary(false));
  try{narrow();}catch(java.io.IOException ex){System.out.println(ex.getMessage());}
 }
}"#;
    for release in [8, 21] {
        check(source, release, Some("5\n7\nnarrow\n"));
        for body in [
            "final int n=1;n=2;",
            "int n;System.out.println(n);",
            "final int n;if(flag)n=1;else n=2;n=3;",
            "try{throw new java.io.IOException();}catch(Exception ex){ex=new Exception();throw ex;}",
        ] {
            check(
                &format!(
                    "public class CaptureProbe{{static void test(boolean flag)throws java.io.IOException{{{body}}}}}"
                ),
                release,
                None,
            );
        }
    }
}
