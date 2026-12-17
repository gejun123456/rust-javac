use rusty_javac::{CompilerConfig, compile};
use std::{fs, path::PathBuf, process::Command, sync::atomic::{AtomicU64, Ordering}, time::{SystemTime, UNIX_EPOCH}};
static NEXT: AtomicU64 = AtomicU64::new(0);
fn check(source: &str, reject: bool, version: u32) {
    let root=std::env::temp_dir().join(format!("rusty-javac-assert-branch-{}-{}-{}",std::process::id(),SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos(),NEXT.fetch_add(1,Ordering::Relaxed)));
    fs::create_dir_all(&root).unwrap();
    let source_file=root.join("AssertionProbe.java");fs::write(&source_file,source).unwrap();
    let home=PathBuf::from(std::env::var_os("JAVA_HOME").expect("JAVA_HOME required"));
    let native=Command::new(home.join("bin/javac.exe")).args(["-encoding","UTF-8","-proc:none","--release",&version.to_string(),"-d"]).arg(root.join("native")).arg(&source_file).output().unwrap();
    assert_eq!(!native.status.success(),reject,"javac: {}",String::from_utf8_lossy(&native.stderr));
    let mut config=CompilerConfig::new();config.java_version=version;config.source_files=vec![source_file.to_string_lossy().into_owned()];config.output_dir=root.join("rust").to_string_lossy().into_owned();
    let rust=compile(config);
    if reject { assert!(rust.is_err(),"invalid Java accepted: {source}"); }
    else {
        rust.unwrap_or_else(|errors|panic!("{}",errors.join("\n")));
        let runtime=if version==8 {PathBuf::from(std::env::var_os("JAVA8_HOME").expect("JAVA8_HOME required"))}else{home};
        let run=|directory:&str, assertion_flag:&str|{
            let out=Command::new(runtime.join("bin/java.exe")).args(["-Xverify:all",assertion_flag,"-cp"]).arg(root.join(directory)).arg("AssertionProbe").output().unwrap();
            assert!(out.status.success(),"{directory} JVM: {}",String::from_utf8_lossy(&out.stderr));out.stdout
        };
        for flag in ["-da","-ea"] { assert_eq!(run("native",flag),run("rust",flag)); }
    }
    fs::remove_dir_all(root).unwrap();
}
#[test]
fn assertions_remain_in_their_if_loop_and_label_branches() {
 for version in [8,21] {
 check(r#"
public class AssertionProbe {
 static int checks;static boolean tick(){checks++;return true;}
 static void ck(boolean b){if(!b)throw new AssertionError("test failed");}
 public static void main(String[]args){
  boolean enabled=false;assert enabled=true;
  StringBuilder out=new StringBuilder();
  if(false)assert tick();else out.append("A");
  if(true)out.append("B");else assert tick();
  if(false)assert false;else assert tick();
  if(true){assert tick();}else assert false;
  int i=0;while(i++<1)assert tick();
  for(int j=0;j<1;j++)assert tick();
  do assert tick();while(false);
  label:assert tick();
  int x=0;if(true)assert x++==0;else x+=10;
  try{if(false)out.append("bad");else assert false:"boom";out.append("D");}
  catch(AssertionError expected){ck(expected.getMessage().equals("boom"));out.append("C");}
  ck(x==(enabled?1:0));ck(checks==(enabled?6:0));ck(out.toString().equals(enabled?"ABC":"ABD"));
  System.out.println(enabled+":"+out+":"+checks);
 }
}
"#,false,version);
 }
}
#[test]
fn assertion_conditions_and_details_are_checked_even_when_not_executed() {
 for version in [8,21] {
  for source in [
   "public class AssertionProbe{static void f(){if(false)assert 1;else System.out.println(1);}}",
   "public class AssertionProbe{static void nothing(){} static void f(){assert true:nothing();}}",
   "public class AssertionProbe{static void nothing(){} static void f(){if(true)System.out.println(1);else assert false:nothing();}}",
   "public class AssertionProbe{static void nothing(){} static void f(){label:assert nothing();}}",
  ]{check(source,true,version);}
 }
}
