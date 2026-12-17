use rusty_javac::{compile, CompilerConfig};
use std::{fs,path::{Path,PathBuf},process::Command,sync::atomic::{AtomicU64,Ordering}};
static NEXT:AtomicU64=AtomicU64::new(0);
const INSPECTOR:&str=r#"import java.lang.reflect.*;import java.util.*;
public class ParameterInspector {
 public static void main(String[]names)throws Exception{
  List<String> rows=new ArrayList<String>();
  for(String name:names){Class<?> c=Class.forName(name);List<Executable> methods=new ArrayList<Executable>();
   methods.addAll(Arrays.asList(c.getDeclaredConstructors()));methods.addAll(Arrays.asList(c.getDeclaredMethods()));
   for(Executable e:methods){if(e.getParameterCount()==0)continue;StringBuilder b=new StringBuilder(c.getName()+\".\"+(e instanceof Constructor?\"<init>\":e.getName())+Arrays.toString(e.getParameterTypes())+\":\");
    for(Parameter p:e.getParameters())b.append(p.getName()).append(\"/\").append(Integer.toHexString(p.getModifiers())).append(\"/\").append(p.isNamePresent()).append(\";\");rows.add(b.toString());}}
  Collections.sort(rows);for(String row:rows)System.out.println(row);
 }
}"#;
fn home(version:u32)->PathBuf {PathBuf::from(std::env::var_os(if version==8{"JAVA8_HOME"}else{"JAVA_HOME"}).expect("JAVA8_HOME/JAVA_HOME"))}
fn native(home:&Path,version:u32,input:&Path,classes:&Path,classpath:Option<&Path>,named:bool){
 fs::create_dir_all(classes).unwrap();
 // javac 8 ignores MethodParameters in binary dependencies. Named output
 // follows javac 21 --release 8, then runs on the actual Java 8 VM. For
 // unnamed output use javac 8: javac 21's name_index=0 triggers JDK-8's
 // MalformedParametersException even for javac's own --release 8 classes.
 let modern=version==8 && named;
 let compiler=if modern{self::home(21)}else{home.to_path_buf()};
 let mut cmd=Command::new(compiler.join("bin/javac.exe"));if modern{cmd.args(["--release","8"]);}cmd.args(["-encoding","UTF-8","-proc:none","-g:none","-d"]).arg(classes);
 if named{cmd.arg("-parameters");}if let Some(cp)=classpath{cmd.arg("-cp").arg(cp);}
 let out=cmd.arg(input).output().unwrap();assert!(out.status.success(),"javac: {}",String::from_utf8_lossy(&out.stderr));
}
fn check(source:&str,version:u32,named:bool,dependency:Option<(&str,bool)>,names:&[&str]){
 let root=std::env::temp_dir().join(format!("rusty-javac-parameters-{}-{}",std::process::id(),NEXT.fetch_add(1,Ordering::Relaxed)));fs::create_dir_all(&root).unwrap();
 let java=home(version);let input=root.join("ParameterNames.java");fs::write(&input,source).unwrap();
 let cp=dependency.map(|(source,dependency_named)|{let input=root.join("ParameterParent.java");fs::write(&input,source).unwrap();let classes=root.join("dependency");native(&java,version,&input,&classes,None,dependency_named);classes});
 native(&java,version,&input,&root.join("javac"),cp.as_deref(),named);
 let mut config=CompilerConfig::new();config.java_version=version;config.source_files=vec![input.to_string_lossy().into_owned()];config.output_dir=root.join("rust").to_string_lossy().into_owned();config.emit_parameter_names=named;config.classpath=cp.iter().map(|p|p.to_string_lossy().into_owned()).collect();
 compile(config).unwrap_or_else(|errors|panic!("{}",errors.join("\n")));
 let host_input=root.join("ParameterInspector.java");fs::write(&host_input,INSPECTOR.replace("\\\"","\"")).unwrap();let host=root.join("host");native(&java,version,&host_input,&host,None,false);
 let inspect=|folder:&str|{let mut entries=vec![host.clone(),root.join(folder)];entries.extend(cp.clone());let out=Command::new(java.join("bin/java.exe")).args(["-Xverify:all","-cp"]).arg(std::env::join_paths(entries).unwrap()).arg("ParameterInspector").args(names).output().unwrap();assert!(out.status.success(),"reflection: {}",String::from_utf8_lossy(&out.stderr));String::from_utf8(out.stdout).unwrap().replace('\r',"")};
 assert_eq!(inspect("rust"),inspect("javac"),"release={version},parameters={named},files={}",root.display());
 fs::remove_dir_all(root).unwrap();
}
#[test]
fn parameter_names_flags_and_hidden_constructor_parameters_match_native_reflection(){
 let source=r#"public class ParameterNames {
  ParameterNames(final String named,int plain){}
  void wide(final long count,double ratio,String... args){}
  class Member{Member(final int visible){}class Deep{}}
  private class PrivateMember{PrivateMember(int visible){}}
  enum Choice{ONE(1);Choice(final int code){}static Choice valueOf(int code){return ONE;}}
  static class Base{Base(final String named,int plain){}}
  Object anonymous(){return new Base(\"a\",1){};}
  class QualifiedBase{QualifiedBase(final String named,int plain){}}
  static Object qualified(ParameterNames owner){return owner.new QualifiedBase(\"q\",2){};}
  interface Generic<T>{T identity(T value);}static class Impl implements Generic<String>{public String identity(final String chosen){return chosen;}}
  Class<?> local(final int captured){class Local{Local(final String text){}int value(){return captured;}}return Local.class;}
 }"#;
 for version in [8,21]{for named in [false,true]{check(&source.replace("\\\"","\""),version,named,None,&["ParameterNames","ParameterNames$Member","ParameterNames$Member$Deep","ParameterNames$PrivateMember","ParameterNames$Choice","ParameterNames$Base","ParameterNames$1","ParameterNames$2","ParameterNames$Impl","ParameterNames$1Local"]);}}
}
#[test]
fn binary_super_constructor_and_inherited_bridge_metadata_use_the_selected_declaration(){
 let dependency="public class ParameterParent{public ParameterParent(final String named,int plain){}public String echo(final String inherited){return inherited;}}";
 let source=r#"public class ParameterNames {
  interface Generic<T>{T echo(T value);}static class Bridge extends ParameterParent implements Generic<String>{Bridge(){super(\"x\",1);}}
  Object anonymous(){return new ParameterParent(\"a\",2){};}
 }"#;
 for version in [8,21]{for named in [false,true]{for dependency_named in [false,true]{check(&source.replace("\\\"","\""),version,named,Some((dependency,dependency_named)),&["ParameterNames$1","ParameterNames$Bridge"]);}}}
}
#[test]
fn record_canonical_parameters_keep_names_without_the_optional_flag(){
 let source="public class ParameterNames{record Plain(String first,int second){}record Compact(int value){Compact{if(value<0)throw new IllegalArgumentException();}}}";
 for named in [false,true]{check(source,21,named,None,&["ParameterNames$Plain","ParameterNames$Compact"]);}
}

#[test]
fn incremental_compilation_honors_parameter_option_changes(){
 let root=std::env::temp_dir().join(format!("rusty-javac-parameter-options-{}-{}",std::process::id(),NEXT.fetch_add(1,Ordering::Relaxed)));fs::create_dir_all(&root).unwrap();
 let input=root.join("ParameterNames.java");fs::write(&input,"public class ParameterNames{void ordinary(String meaningful){}}").unwrap();
 let compile_mode=|named|{let mut config=CompilerConfig::new();config.source_files=vec![input.to_string_lossy().into_owned()];config.output_dir=root.join("classes").to_string_lossy().into_owned();config.incremental=true;config.emit_parameter_names=named;compile(config).unwrap_or_else(|errors|panic!("{}",errors.join("\n")));fs::read(root.join("classes/ParameterNames.class")).unwrap()};
 let unnamed=compile_mode(false);let named=compile_mode(true);assert_ne!(named,unnamed);assert_eq!(compile_mode(false),unnamed);
 fs::remove_dir_all(root).unwrap();
}
