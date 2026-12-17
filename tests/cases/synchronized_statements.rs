use rusty_javac::{CompilerConfig, compile};
use std::{fs, path::PathBuf, process::Command, sync::atomic::{AtomicU64, Ordering}, time::{SystemTime, UNIX_EPOCH}};
static NEXT: AtomicU64 = AtomicU64::new(0);
fn check(source: &str, reject: bool, version: u32) {
    let root=std::env::temp_dir().join(format!("rusty-javac-monitor-{}-{}-{}",std::process::id(),SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos(),NEXT.fetch_add(1,Ordering::Relaxed)));
    fs::create_dir_all(&root).unwrap();
    let source_file=root.join("MonitorProbe.java");fs::write(&source_file,source).unwrap();
    let home=PathBuf::from(std::env::var_os("JAVA_HOME").expect("JAVA_HOME required"));
    let native=Command::new(home.join("bin/javac.exe")).args(["-encoding","UTF-8","-proc:none","--release",&version.to_string(),"-d"]).arg(root.join("native")).arg(&source_file).output().unwrap();
    assert_eq!(!native.status.success(),reject,"javac: {}",String::from_utf8_lossy(&native.stderr));
    let mut config=CompilerConfig::new();config.java_version=version;config.source_files=vec![source_file.to_string_lossy().into_owned()];config.output_dir=root.join("rust").to_string_lossy().into_owned();
    let rust=compile(config);
    if reject { assert!(rust.is_err(),"invalid Java accepted: {source}"); }
    else {
        rust.unwrap_or_else(|errors|panic!("{}",errors.join("\n")));
        let runtime=if version==8 {PathBuf::from(std::env::var_os("JAVA8_HOME").expect("JAVA8_HOME required"))}else{home};
        let run=|directory:&str|{
            let out=Command::new(runtime.join("bin/java.exe")).args(["-Xverify:all","-cp"]).arg(root.join(directory)).arg("MonitorProbe").output().unwrap();
            assert!(out.status.success(),"{directory} JVM: {}",String::from_utf8_lossy(&out.stderr));out.stdout
        };
        assert_eq!(run("native"),run("rust"));
    }
    fs::remove_dir_all(root).unwrap();
}
#[test]
fn synchronized_bodies_execute_and_release_monitors_on_every_control_transfer() {
 for version in [8,21] {
 check(r#"
public class MonitorProbe {
 static final Object a=new Object(),b=new Object();static int evaluations;
 static void ck(boolean yes){if(!yes)throw new AssertionError();}
 static Object lock(){evaluations++;return a;}
 static int value(){synchronized(lock()){ck(Thread.holdsLock(a));return 7;}}
 static long wide(){synchronized(a){return 1234567890123L;}}
 static double decimal(){synchronized(a){return 3.25;}}
 static String reference(){synchronized(a){return "reference";}}
 static void empty(){synchronized(a){}}
 static int branch(boolean yes){synchronized(a){if(yes)return 11;}return 12;}
 static int nested(){synchronized(a){synchronized(a){ck(Thread.holdsLock(a));}ck(Thread.holdsLock(a));synchronized(b){ck(Thread.holdsLock(a)&&Thread.holdsLock(b));return 13;}}}
 static int outerFinally(){try{synchronized(a){return 14;}}finally{ck(!Thread.holdsLock(a));throw new IllegalStateException("outer");}}
 static int innerFinally(){synchronized(a){try{return 15;}finally{ck(Thread.holdsLock(a));throw new IllegalArgumentException("inner");}}}
 static int jumps(){int n=0;outer:for(int i=0;i<6;i++){synchronized(a){ck(Thread.holdsLock(a));if(i<2)continue;n++;if(i==3)break outer;}}return n;}
 static void innerJump(){synchronized(a){for(int i=0;i<3;i++){break;}ck(Thread.holdsLock(a));}}
 static int assigned(){final int x;synchronized(a){x=16;}return x;}
 static void exceptional(){synchronized(a){throw new UnsupportedOperationException("body");}}
 public static void main(String[]args){
  ck(value()==7&&evaluations==1&&!Thread.holdsLock(a));ck(wide()==1234567890123L);ck(decimal()==3.25);ck(reference().equals("reference"));empty();
  ck(branch(true)==11&&branch(false)==12);ck(nested()==13&&!Thread.holdsLock(a)&&!Thread.holdsLock(b));
  try{outerFinally();throw new AssertionError();}catch(IllegalStateException ex){ck(ex.getMessage().equals("outer"));}
  try{innerFinally();throw new AssertionError();}catch(IllegalArgumentException ex){ck(ex.getMessage().equals("inner"));}
  ck(jumps()==2);innerJump();ck(assigned()==16);try{exceptional();throw new AssertionError();}catch(UnsupportedOperationException ex){ck(ex.getMessage().equals("body"));}
  try{synchronized((Object)null){throw new AssertionError();}}catch(NullPointerException expected){}
  java.util.function.Supplier<Integer> supplier=()->{synchronized(a){return 17;}};ck(supplier.get()==17);
  ck(!Thread.holdsLock(a)&&!Thread.holdsLock(b));System.out.println("monitors-ok");
 }
}
"#,false,version);
 }
}
#[test]
fn synchronized_statements_preserve_validation_and_definite_assignment() {
 for version in [8,21] {
  for source in [
   "public class MonitorProbe{void f(){synchronized(1){}}}",
   "public class MonitorProbe{static void nothing(){} void f(){synchronized(nothing()){}}}",
   "public class MonitorProbe{int f(Object lock,boolean b){synchronized(lock){if(b)return 1;}}}",
   "public class MonitorProbe{void f(Object lock){synchronized(lock){missing();}}}",
   "public class MonitorProbe{int f(Object lock,boolean b){int x;synchronized(lock){if(b)x=1;}return x;}}",
   "public class MonitorProbe{void f(Object lock){synchronized(lock){int local=1;}System.out.println(local);}}",
   "public class MonitorProbe{int f(Object lock){synchronized(lock){return 1;}return 2;}}",
  ] {check(source,true,version);}
 }
}
