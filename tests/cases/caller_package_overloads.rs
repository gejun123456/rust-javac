use rusty_javac::{CompilerConfig, compile};
use std::{fs,path::PathBuf,process::Command,sync::atomic::{AtomicU64,Ordering},time::{SystemTime,UNIX_EPOCH}};
static NEXT:AtomicU64=AtomicU64::new(0);
fn check(files:&[(&str,&str)],reject:bool,version:u32){
 let root=std::env::temp_dir().join(format!("rusty-javac-package-overloads-{}-{}-{}",std::process::id(),SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos(),NEXT.fetch_add(1,Ordering::Relaxed)));fs::create_dir_all(&root).unwrap();
 let mut sources=Vec::new();for(name,source)in files{let file=root.join(name);fs::create_dir_all(file.parent().unwrap()).unwrap();fs::write(&file,source).unwrap();sources.push(file);}
 let home=PathBuf::from(std::env::var_os("JAVA_HOME").expect("JAVA_HOME required"));let native=Command::new(home.join("bin/javac.exe")).args(["-encoding","UTF-8","-proc:none","--release",&version.to_string(),"-d"]).arg(root.join("native")).args(&sources).output().unwrap();assert_eq!(!native.status.success(),reject,"javac: {}",String::from_utf8_lossy(&native.stderr));
 let mut config=CompilerConfig::new();config.java_version=version;config.source_files=sources.iter().map(|p|p.to_string_lossy().into_owned()).collect();config.output_dir=root.join("rust").to_string_lossy().into_owned();let rust=compile(config);
 if reject{assert!(rust.is_err(),"invalid Java accepted");}else{rust.unwrap_or_else(|e|panic!("{}",e.join("\n")));let runtime=if version==8{PathBuf::from(std::env::var_os("JAVA8_HOME").expect("JAVA8_HOME required"))}else{home};let run=|dir:&str|{let out=Command::new(runtime.join("bin/java.exe")).args(["-Xverify:all","-cp"]).arg(root.join(dir)).arg("q.Main").output().unwrap();assert!(out.status.success(),"{dir} JVM: {}",String::from_utf8_lossy(&out.stderr));out.stdout};assert_eq!(run("native"),run("rust"));}
 fs::remove_dir_all(root).unwrap();
}
#[test]
fn inaccessible_package_overloads_are_removed_before_call_and_reference_selection(){
 for version in [8,21]{check(&[
 ("p/Service.java",r#"package p;public class Service{public Service(){} public String pick(Object x){return "public";} String pick(String x){return "package";} public static String stat(Object x){return "public-static";} static String stat(String x){return "package-static";}}"#),
 ("p/Exposed.java","package p;public class Exposed extends Service{}"),
 ("p/SamePackage.java",r#"package p;import java.util.function.*;public class SamePackage{public static String run(){Service s=new Service();Function<String,String> a=s::pick;BiFunction<Service,String,String>b=Service::pick;Function<String,String>c=Service::stat;return s.pick("x")+":"+a.apply("x")+":"+b.apply(s,"x")+":"+c.apply("x");}}"#),
 ("q/Main.java",r#"package q;import java.util.function.*;public class Main{static void ck(boolean b){if(!b)throw new AssertionError();}public static void main(String[]args){p.Service s=new p.Service();ck(s.pick("x").equals("public"));ck(p.Service.stat("x").equals("public-static"));Function<String,String>a=s::pick;BiFunction<p.Service,String,String>b=p.Service::pick;Function<String,String>c=p.Service::stat;ck(a.apply("x").equals("public")&&b.apply(s,"x").equals("public")&&c.apply("x").equals("public-static"));p.Exposed x=new p.Exposed();Function<String,String>d=x::pick;ck(x.pick("x").equals("public")&&d.apply("x").equals("public"));ck(p.SamePackage.run().equals("package:package:package:package-static"));StringBuilder text=new StringBuilder("a");text.append(new StringBuilder("b"));Function<StringBuilder,StringBuilder> append=text::append;append.apply(new StringBuilder("c"));BiFunction<StringBuilder,StringBuilder,StringBuilder> unbound=StringBuilder::append;unbound.apply(text,new StringBuilder("d"));ck(text.toString().equals("abcd"));System.out.println("package-overloads-ok");}}"#),
 ],false,version);}
}
#[test]
fn package_filter_preserves_private_nests_and_protected_receiver_checks(){
 for version in [8,21]{
  check(&[
   ("p/Base.java",r#"package p;public class Base{public Base(){}protected String call(String s){return "protected";}}"#),
   ("p/Outer.java",r#"package p;import java.util.function.*;public class Outer{private String call(String s){return "nest";}public static class Inner{public String run(){Outer o=new Outer();Function<String,String> f=o::call;return o.call("x")+":"+f.apply("x");}}}"#),
   ("q/Main.java",r#"package q;public class Main extends p.Base{String test(Main other){return this.call("x")+":"+super.call("x")+":"+other.call("x");}public static void main(String[]args){Main m=new Main();if(!m.test(m).equals("protected:protected:protected"))throw new AssertionError();if(!new p.Outer.Inner().run().equals("nest:nest"))throw new AssertionError();System.out.println("protected-nests-ok");}}"#),
  ],false,version);
  for main in [
   "package q;public class Main extends p.Base{String test(p.Base other){return other.call(\"x\");}}",
   "package q;public class Main{String test(p.Base other){return other.call(\"x\");}}",
  ]{check(&[("p/Base.java","package p;public class Base{protected String call(String x){return x;}}"),("q/Main.java",main)],true,version);}
  check(&[("p/Service.java","package p;public class Service{String hidden(String x){return x;}}"),("q/Main.java","package q;public class Main{String test(p.Service service){return service.hidden(\"x\");}}")],true,version);
  check(&[("p/Service.java","package p;public class Service{private String hidden(String x){return x;}}"),("q/Main.java","package q;public class Main{String test(p.Service service){return service.hidden(\"x\");}}")],true,version);
 }
}
