use rusty_javac::{CompilerConfig, compile};
use std::{fs, path::PathBuf, process::Command, sync::atomic::{AtomicU64, Ordering}, time::{SystemTime, UNIX_EPOCH}};
static NEXT: AtomicU64 = AtomicU64::new(0);
fn check(source: &str, reject: bool, version: u32) {
    let root=std::env::temp_dir().join(format!("rusty-javac-local-modifiers-{}-{}-{}",std::process::id(),SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos(),NEXT.fetch_add(1,Ordering::Relaxed)));
    fs::create_dir_all(&root).unwrap();
    let source_file=root.join("LocalModifierProbe.java");fs::write(&source_file,source).unwrap();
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
            let out=Command::new(runtime.join("bin/java.exe")).args(["-Xverify:all","-cp"]).arg(root.join(directory)).arg("LocalModifierProbe").output().unwrap();
            assert!(out.status.success(),"{directory} JVM: {}",String::from_utf8_lossy(&out.stderr));out.stdout
        };
        assert_eq!(run("native"),run("rust"));
    }
    fs::remove_dir_all(root).unwrap();
}
#[test]
fn local_type_modifiers_reach_validation_classfiles_and_reflection() {
 for version in [8,21] {
 check(r#"
public class LocalModifierProbe {
 private int base=5;
 static void ck(boolean value){if(!value)throw new AssertionError();}
 int captured(int argument){final class Capture{int get(){return base+argument;}}ck(java.lang.reflect.Modifier.isFinal(Capture.class.getModifiers()));return new Capture().get();}
 public static void main(String[]args){
  final class FinalType{}
  abstract class AbstractType{abstract int value();}
  class Concrete extends AbstractType{int value(){return 7;}}
  final class Box<T>{final T value;Box(T value){this.value=value;}T get(){return value;}}
  ck(java.lang.reflect.Modifier.isFinal(FinalType.class.getModifiers()));
  ck(java.lang.reflect.Modifier.isAbstract(AbstractType.class.getModifiers()));AbstractType value=new Concrete();ck(value.value()==7);
  ck(new AbstractType(){int value(){return 9;}}.value()==9);
  ck(new Box<String>("ok").get().equals("ok"));ck(java.lang.reflect.Modifier.isFinal(Box.class.getModifiers()));
  ck(new LocalModifierProbe().captured(4)==9);System.out.println("local-modifiers-ok");
 }
}
"#,false,version);
 }
}
#[test]
fn local_final_and_abstract_constraints_are_not_erased() {
 for version in [8,21] {
  for source in [
   "public class LocalModifierProbe{void test(){final class A{} class B extends A{}}}",
   "public class LocalModifierProbe{void test(){abstract class A{} Object value=new A();}}",
   "public class LocalModifierProbe{void test(){final abstract class A{}}}",
   "public class LocalModifierProbe{void test(){abstract class A{abstract int value();}class B extends A{}}}",
   "public class LocalModifierProbe{void test(){final class A{} Object value=new A(){};}}",
  ]{check(source,true,version);}
 }
}
