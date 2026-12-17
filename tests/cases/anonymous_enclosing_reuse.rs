use rusty_javac::{CompilerConfig,compile};
use std::{fs,path::PathBuf,process::Command,sync::atomic::{AtomicU64,Ordering},time::{SystemTime,UNIX_EPOCH}};
static NEXT:AtomicU64=AtomicU64::new(0);
fn compare(source:&str,version:u32){
 let root=std::env::temp_dir().join(format!("rusty-javac-anon-outer-reuse-{}-{}-{}",std::process::id(),SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos(),NEXT.fetch_add(1,Ordering::Relaxed)));fs::create_dir_all(&root).unwrap();let file=root.join("EnclosingReuse.java");fs::write(&file,source).unwrap();let home=PathBuf::from(std::env::var_os("JAVA_HOME").expect("JAVA_HOME required"));
 let native=Command::new(home.join("bin/javac.exe")).args(["-encoding","UTF-8","-proc:none","-parameters","--release",&version.to_string(),"-d"]).arg(root.join("native")).arg(&file).output().unwrap();assert!(native.status.success(),"javac: {}",String::from_utf8_lossy(&native.stderr));
 let mut config=CompilerConfig::new();config.java_version=version;config.emit_parameter_names=true;config.source_files=vec![file.to_string_lossy().into_owned()];config.output_dir=root.join("rust").to_string_lossy().into_owned();compile(config).unwrap_or_else(|errors|panic!("{}",errors.join("\n")));
 let runtime=if version==8{PathBuf::from(std::env::var_os("JAVA8_HOME").expect("JAVA8_HOME required"))}else{home};let run=|dir:&str|{let out=Command::new(runtime.join("bin/java.exe")).args(["-Xverify:all","-cp"]).arg(root.join(dir)).arg("EnclosingReuse").output().unwrap();assert!(out.status.success(),"{dir} JVM: {}",String::from_utf8_lossy(&out.stderr));out.stdout};assert_eq!(run("native"),run("rust"));fs::remove_dir_all(root).unwrap();
}
#[test]
fn anonymous_local_subclasses_reuse_identical_implicit_outer_parameters(){
 for version in [8,21]{compare(r#"
import java.lang.reflect.*;
public class EnclosingReuse {
 interface Read{String get();}
 String id="root";
 Read inheritedCapture(final String message){class Local implements Read{int n;public Local(final int localparam){n=localparam;}public String get(){return message+":"+n+":"+EnclosingReuse.this.id;}}return new Local(3){public String get(){return super.get();}};}
 Read ownCapture(final String message){class Local implements Read{int n;public Local(final int localparam){n=localparam;}public String get(){return n+":"+EnclosingReuse.this.id;}}return new Local(4){public String get(){return message+":"+super.get();}};}
 static class Generic<T>{Read make(final String message){class Local implements Read{public Local(final int localparam){}public String get(){return "base";}}return new Local(5){public String get(){return message;}};}}
 static class Base{Read value;Base(Read value){this.value=value;}}
 // Pre-super contexts capture the initialized outer as a local in javac.
 // Check their arity and execution here; parameter order/flags are a separate existing convention.
 Read constructorArgument(final String message){class Local implements Read{int n;Local(final int localparam){n=localparam;}public String get(){return message+":"+n+":"+id;}}class Child extends Base{Child(){super(new Local(6){});}}return new Child().value;}
 static void ck(boolean b){if(!b)throw new AssertionError();}
 static void shape(Read read,Class<?> outer){Parameter[] p=read.getClass().getDeclaredConstructors()[0].getParameters();ck(p.length==3);ck(p[0].getType()==outer&&p[1].getType()==int.class&&p[2].getType()==String.class);ck(p[0].isImplicit()&&p[0].getModifiers()==(Modifier.FINAL|0x8000));ck(p[1].getName().equals("localparam")&&p[1].getModifiers()==Modifier.FINAL);ck(p[2].getName().equals("val$message")&&p[2].isSynthetic());}
 public static void main(String[]args){EnclosingReuse o=new EnclosingReuse();Read a=o.inheritedCapture("a"),b=o.ownCapture("b"),c=new Generic<String>().make("c"),d=o.constructorArgument("d");shape(a,EnclosingReuse.class);shape(b,EnclosingReuse.class);shape(c,Generic.class);ck(d.getClass().getDeclaredConstructors()[0].getParameterCount()==3);ck(a.get().equals("a:3:root")&&b.get().equals("b:4:root")&&c.get().equals("c")&&d.get().equals("d:6:root"));System.out.println("same-outer-parameters-ok");}
}
"#,version);}
}
#[test]
fn subtype_and_explicit_qualifiers_keep_distinct_outer_objects_and_evaluation(){
 for version in [8,21]{compare(r#"
public class EnclosingReuse {
 interface Read{String get();}String id;static int evaluations;
 EnclosingReuse(String id){this.id=id;}
 Read subtype(){class Local implements Read{int n;Local(int n){this.n=n;}public String get(){return EnclosingReuse.this.id+":"+n;}}class Derived extends EnclosingReuse{Derived(){super("derived");}Read make(){return new Local(7){public String get(){return super.get()+":"+Derived.this.id;}};}}return new Derived().make();}
 Read nested(){class Local implements Read{public String get(){return EnclosingReuse.this.id;}}class Holder{String label="holder";Read make(){return new Local(){public String get(){return super.get()+":"+Holder.this.label;}};}}return new Holder().make();}
 class Member implements Read{int n;public Member(int n){this.n=n;}public String get(){return id+":"+n;}}
 static EnclosingReuse qualify(EnclosingReuse value){evaluations++;return value;}
 Read explicit(EnclosingReuse given){return qualify(given).new Member(8){public String get(){return super.get()+":"+EnclosingReuse.this.id;}};}
 static void ck(boolean b){if(!b)throw new AssertionError();}
 public static void main(String[]args){EnclosingReuse owner=new EnclosingReuse("owner"),foreign=new EnclosingReuse("foreign");ck(owner.subtype().get().equals("owner:7:derived"));ck(owner.nested().get().equals("owner:holder"));Read read=owner.explicit(foreign);ck(read.get().equals("foreign:8:owner"));ck(read.getClass().getDeclaredConstructors()[0].getParameterCount()==3);ck(evaluations==1);Read same=owner.explicit(owner);ck(same.get().equals("owner:8:owner"));ck(same.getClass().getDeclaredConstructors()[0].getParameterCount()==3);ck(evaluations==2);try{owner.explicit(null);throw new AssertionError();}catch(NullPointerException expected){}ck(evaluations==3);System.out.println("distinct-outers-ok");}
}
"#,version);}
}
