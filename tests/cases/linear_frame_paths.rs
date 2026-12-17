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
        "rust-linear-frames-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&root).unwrap();
    let input = root.join("LinearProbe.java");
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
                .arg("LinearProbe")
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
fn straight_line_frames_preserve_constructors_wide_values_and_invocations() {
    let source = r#"import java.util.function.*;
public class LinearProbe {
 long value;double fraction;
 LinearProbe(long value,double fraction){this.value=value;this.fraction=fraction;}
 long bump(){return value++;}
 double mix(long x,double y){return x+y+fraction;}
 static Object[] array(Object x){return new Object[]{x,new LinearProbe(2L,0.5)};}
 static String call(Supplier<String> supplier){return supplier.get().trim();}
 static void fail(){throw new IllegalArgumentException("terminal");}
 public static void main(String[] args){
  LinearProbe probe=new LinearProbe(7L,0.5);
  System.out.println(probe.bump());System.out.println(probe.value);
  System.out.println(probe.mix(4L,2.0));
  Object[] values=array("array");System.out.println((String)values[0]);
  System.out.println(call(()->" call "));
  try{fail();}catch(IllegalArgumentException ex){System.out.println(ex.getMessage());}
 }
}"#;
    for release in [8, 21] {
        check(source, release, Some("7\n8\n6.5\narray\ncall\nterminal\n"));
    }
}

#[test]
fn branching_handlers_and_wide_locals_keep_the_general_frame_path() {
    let locals = (1..=300)
        .map(|i| format!("int a{i}=a{}+1;", i - 1))
        .collect::<String>();
    let source = format!(
        r#"public class LinearProbe {{
 static int wide(int a0){{{locals}return a300;}}
 static int branch(int x){{
  try{{
   if(x<0)throw new IllegalArgumentException();
   switch(x){{case 0:return 7;case 1:return 11;default:int n=0;for(int i=0;i<x;i++)n+=i;return n;}}
  }}catch(IllegalArgumentException ex){{return -1;}}finally{{System.out.print("finally:");}}
 }}
 public static void main(String[] args){{System.out.println(wide(3));System.out.println(branch(0));System.out.println(branch(4));System.out.println(branch(-1));}}
}}"#
    );
    for release in [8, 21] {
        check(
            &source,
            release,
            Some("303\nfinally:7\nfinally:6\nfinally:-1\n"),
        );
    }
}

#[test]
fn malformed_linear_code_still_reports_missing_return_and_stack_underflow() {
    use rusty_javac::classfile::ClassFileWriter;
    for (instructions, diagnostic) in [
        (vec![4], "missing instruction"),   // iconst_1 without a return
        (vec![96, 172], "stack underflow"), // iadd; ireturn without operands
    ] {
        let mut writer = ClassFileWriter::new();
        writer.visit(52, 1, "BadLinearFrame", Some("java/lang/Object"), &[]);
        let mut method = writer.visit_method(9, "value", "()I");
        method.visit_code();
        for instruction in instructions {
            method.visit_insn(instruction);
        }
        method.visit_maxs(0, 0);
        method.visit_end(&mut writer);
        let error = writer
            .to_bytes()
            .expect_err("malformed code must fail frame analysis");
        assert!(error.contains(diagnostic), "{error}");
    }
}
