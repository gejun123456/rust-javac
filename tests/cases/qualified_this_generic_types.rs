use rusty_javac::{CompilerConfig, compile};
use std::{fs,path::PathBuf,process::Command,sync::atomic::{AtomicU64,Ordering}};
static NEXT: AtomicU64=AtomicU64::new(0);
fn check(source:&str,accept:bool,run:bool){
for(version,var)in[(8,"JAVA8_HOME"),(21,"JAVA_HOME")]{
let dir=std::env::temp_dir().join(format!("rust-qualified-this-generic-{}-{}",std::process::id(),NEXT.fetch_add(1,Ordering::Relaxed)));
fs::create_dir_all(dir.join("javac")).unwrap();let file=dir.join("Probe.java");fs::write(&file,source).unwrap();
let home=PathBuf::from(std::env::var_os(var).unwrap());
let native=Command::new(home.join("bin/javac.exe")).args(["-encoding","UTF-8","-proc:none","-d"]).arg(dir.join("javac")).arg(&file).output().unwrap();
assert_eq!(native.status.success(),accept,"native{version}: {}",String::from_utf8_lossy(&native.stderr));
let mut config=CompilerConfig::new();config.java_version=version;config.source_files=vec![file.to_string_lossy().into_owned()];config.output_dir=dir.join("rust").to_string_lossy().into_owned();
let result=compile(config);assert_eq!(result.is_ok(),accept,"Rust{version}: {result:?}\n{source}");
if run{let mut outputs=Vec::new();for compiler in["javac","rust"]{let result=Command::new(home.join("bin/java.exe")).args(["-Xverify:all","-cp"]).arg(dir.join(compiler)).arg("Probe").output().unwrap();assert!(result.status.success(),"{compiler}{version}: {}",String::from_utf8_lossy(&result.stderr));outputs.push(result.stdout);}assert_eq!(outputs[0],outputs[1]);}
fs::remove_dir_all(dir).unwrap();}}
#[test]fn qualified_outer_this_keeps_lexical_type_variables(){check(r#"
class Probe<T>{final T value;Probe(T value){this.value=value;} T read(){return value;}
 class Inner { T get(){return Probe.this.read();} <T>T shadow(T value){Object outer=Probe.this.read();return value;}
 class Deep{T get(){return Probe.this.read();}} }
 public static void main(String[]args){Probe<String> p=new Probe<>("outer");Probe<String>.Inner i=p.new Inner();System.out.println(i.get());System.out.println(i.shadow(7));System.out.println(i.new Deep().get());}}
"#,true,true);}
#[test]fn qualified_outer_this_does_not_accept_incompatible_results(){check("class Probe<T>{T read(){return null;} class Inner{Integer wrong(){return Probe.this.read();}}}",false,false);check("class Probe<T>{T read(){return null;} static class Inner{Object wrong(){return Probe.this.read();}}}",false,false);}
