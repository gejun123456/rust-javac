use rusty_javac::{CompilerConfig, compile};
use std::{fs,path::PathBuf,process::Command,sync::atomic::{AtomicU64,Ordering}};
static NEXT: AtomicU64=AtomicU64::new(0);
fn check(source:&str,accept:bool,run:bool){
for(version,var)in[(8,"JAVA8_HOME"),(21,"JAVA_HOME")]{
let dir=std::env::temp_dir().join(format!("rust-raw-ctor-{}-{}",std::process::id(),NEXT.fetch_add(1,Ordering::Relaxed)));
fs::create_dir_all(dir.join("javac")).unwrap();let file=dir.join("Probe.java");fs::write(&file,source).unwrap();
let home=PathBuf::from(std::env::var_os(var).unwrap());
let native=Command::new(home.join("bin/javac.exe")).args(["-encoding","UTF-8","-proc:none","-d"]).arg(dir.join("javac")).arg(&file).output().unwrap();
assert_eq!(native.status.success(),accept,"native{version}: {}",String::from_utf8_lossy(&native.stderr));
let mut config=CompilerConfig::new();config.java_version=version;config.source_files=vec![file.to_string_lossy().into_owned()];config.output_dir=dir.join("rust").to_string_lossy().into_owned();
let result=compile(config);assert_eq!(result.is_ok(),accept,"Rust{version}: {result:?}\n{source}");
if run{let mut outputs=Vec::new();for compiler in["javac","rust"]{let result=Command::new(home.join("bin/java.exe")).args(["-Xverify:all","-cp"]).arg(dir.join(compiler)).arg("Probe").output().unwrap();assert!(result.status.success(),"{compiler}{version}: {}",String::from_utf8_lossy(&result.stderr));outputs.push(result.stdout);}assert_eq!(outputs[0],outputs[1]);}
fs::remove_dir_all(dir).unwrap();}}
#[test]fn raw_constructors_erase_independent_captures_and_recursive_bounds(){check(r#"
class Probe {
 static class Pair<T> { Pair(Class<T> a,Class<T> b){System.out.println(a.getName()+":"+b.getName());} }
 static class Bounded<E extends Enum<E>> { Bounded(Class<E> a){System.out.println(a.getName());} }
 static class Generic<T> { <U> Generic(java.util.List<U>a,java.util.List<U>b){System.out.println(a.get(0)+":"+b.get(0));} }
 static void make(Class<?> a,Class<?> b){new Pair(a,b);new Bounded(a);}
 public static void main(String[] args){make(String.class,Integer.class);new Generic(java.util.Arrays.asList("x"),java.util.Arrays.asList(3));}
}
"#,true,true);}
#[test]fn applied_and_diamond_constructors_preserve_type_arguments(){for expr in["new Pair<String>(String.class,Integer.class)","new Pair<>(String.class,Integer.class)"]{check(&format!("class Probe{{static class Pair<T>{{Pair(Class<T>a,Class<T>b){{}}}}void f(){{{expr};}}}}"),false,false);}}
#[test]fn erased_constructor_parameter_bounds_still_reject_invalid_arguments(){for declaration in["static class B<T>{<U extends Number>B(U a){}}","static class B{<U extends Number>B(U a){}}"]{check(&format!("class Probe{{{declaration}void f(){{new B(\"bad\");}}}}"),false,false);}}
#[test]fn diamond_constructor_variables_infer_against_open_class_bounds(){
check("class Probe{static class B<S extends Number>{<U extends S>B(U value){System.out.println(value);}} public static void main(String[]a){new B<>(7);B<Number>b=new B<>(8);}}",true,true);
check("class Probe{static class B<S extends Number>{<U extends S>B(U value){}}void f(){new B<>(\"bad\");}}",false,false);
check("class Probe{static class B<S extends Number>{<U extends S>B(java.util.List<U>a,java.util.List<U>b){}}void f(java.util.List<Integer>a,java.util.List<Double>b){new B<>(a,b);}}",false,false);
}

