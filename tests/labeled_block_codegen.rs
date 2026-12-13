use rusty_javac::{compile, CompilerConfig};
use std::{
    fs,
    path::PathBuf,
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

#[test]
fn breaks_from_nested_loops_complete_their_labeled_block() {
    let home =
        PathBuf::from(std::env::var_os("JAVA_HOME").expect("JAVA_HOME must point to JDK 21"));
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "labeled-block-codegen-{}-{stamp}",
        std::process::id()
    ));
    fs::create_dir_all(&root).unwrap();
    let source = root.join("LabeledBlockProbe.java");
    fs::write(
        &source,
        r#"public class LabeledBlockProbe {
 static int scan(int n) {
  int sum=0;
  while(true) {
   action: { while(true) { if(n-- <= 0) break action; sum++; } }
   if(n<0)return sum;
  }
 }
 static int forLoop() {
  int sum=0;
  done: { for(;;) { sum++; if(sum==3)break done; } }
  return sum;
 }
 static int doLoop() {
  int sum=0;
  done: { do { sum++; if(sum==2)break done; } while(true); }
  return sum;
 }
 static int switchInLoop(int n) {
  done: { while(true) { switch(n) { case 0: break done; default: n--; } } }
  return n;
 }
 static int nestedLabels(int mode) {
  int sum=0;
  outer: {
   inner: { while(true) { sum++; if(mode==0)break inner; break outer; } }
   sum+=10;
  }
  return sum;
 }
 static int cleanup() {
  int sum=0;
  done: { while(true) { try { break done; } finally { sum+=7; } } }
  return sum;
 }
 static int terminal(int value) {
  done: { while(true) { if(value>0)return value; throw new IllegalArgumentException(); } }
 }
 public static void main(String[] args) {
  System.out.println(scan(4));System.out.println(scan(0));
  System.out.println(forLoop());System.out.println(doLoop());
  System.out.println(switchInLoop(3));
  System.out.println(nestedLabels(0));System.out.println(nestedLabels(1));
  System.out.println(cleanup());System.out.println(terminal(9));
 }
}"#,
    )
    .unwrap();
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
            .arg("LabeledBlockProbe")
            .output()
            .unwrap();
            assert!(
                run.status.success(),
                "{classes:?}: {}",
                String::from_utf8_lossy(&run.stderr)
            );
            assert_eq!(
                String::from_utf8(run.stdout).unwrap().replace("\r\n", "\n"),
                "4\n0\n3\n2\n0\n11\n1\n7\n9\n"
            );
        }
    }
    fs::remove_dir_all(root).unwrap();
}
