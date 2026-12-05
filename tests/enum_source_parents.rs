use std::{fs,path::PathBuf,process::Command,sync::atomic::{AtomicU64,Ordering}};
static NEXT:AtomicU64=AtomicU64::new(0);
fn check(source:&str,reject:bool,version:u32){
 let home=PathBuf::from(std::env::var_os(if version==8{"JAVA8_HOME"}else{"JAVA_HOME"}).expect("JAVA8_HOME/JAVA_HOME"));
 let root=std::env::temp_dir().join(format!("rusty-javac-enum-parent-{}-{}",std::process::id(),NEXT.fetch_add(1,Ordering::Relaxed)));fs::create_dir_all(root.join("native")).unwrap();
 let input=root.join("EnumParentProbe.java");fs::write(&input,source).unwrap();let manifest=root.join("sources.txt");fs::write(&manifest,format!("{}\n",input.display())).unwrap();
 let reference=Command::new(home.join("bin/javac.exe")).args(["-encoding","UTF-8","-proc:none","-d"]).arg(root.join("native")).arg(&input).output().unwrap();assert_eq!(!reference.status.success(),reject,"javac: {}",String::from_utf8_lossy(&reference.stderr));
 let actual=Command::new(env!("CARGO_BIN_EXE_javac-comparison-driver")).env("JAVA_HOME",&home).arg("--sources").arg(manifest).args(["--release",&version.to_string(),"--output-dir"]).arg(root.join("rust")).output().unwrap();assert_eq!(!actual.status.success(),reject,"Rust: {}",String::from_utf8_lossy(&actual.stderr));
 if !reject{let run=|folder:&str|{let output=Command::new(home.join("bin/java.exe")).args(["-Xverify:all","-cp"]).arg(root.join(folder)).arg("EnumParentProbe").output().unwrap();assert!(output.status.success(),"{folder} JVM: {}",String::from_utf8_lossy(&output.stderr));output.stdout};assert_eq!(run("rust"),run("native"));}fs::remove_dir_all(root).unwrap();
}
#[test]
fn source_enum_self_bounds_are_present_before_heterogeneous_stream_inference(){
 for version in [8,21]{check(r#"import java.util.*;import java.util.stream.*;public class EnumParentProbe{
  enum Root{FIRST,LAST}
  static boolean has(Root root,Integer number,Boolean flag){return Stream.of(root,number,flag).anyMatch(Objects::nonNull);}
  public static void main(String[]args){System.out.println(has(Root.FIRST,1,true));System.out.println(has(null,null,null));
   System.out.println(Stream.of(Root.FIRST,1,true).filter(Objects::nonNull).count());
   System.out.println(Stream.of(Root.FIRST,1,true).map(Object::toString).collect(Collectors.joining(\",\")));}
 }"#.replace("\\\"","\"").as_str(),false,version);}
}
#[test]
fn enum_generic_projections_preserve_the_declared_self_type(){
 for version in [8,21]{check(r#"public class EnumParentProbe{
  interface Marker{String mark();}enum Root implements Marker{FIRST,LAST;public String mark(){return name();}}
  static<E extends Enum<E>>int ordinal(E value){return value.ordinal();}
  static<E extends Enum<E>&Marker>String marked(E value){return value.mark();}
  public static void main(String[]args){Comparable<Root> comparison=Root.FIRST;Enum<Root> parent=Root.FIRST;
   System.out.println(comparison.compareTo(Root.LAST));System.out.println(parent.name());System.out.println(ordinal(Root.FIRST));System.out.println(marked(Root.LAST));}
 }"#,false,version);}
}
#[test]
fn enum_self_types_do_not_become_raw_compatible_with_other_enums(){
 for version in [8,21]{for source in [
  "class EnumParentProbe{enum E{A}enum Other{B}void bad(){Comparable<Other> wrong=E.A;}}",
  "class EnumParentProbe{enum E implements Comparable<Other>{A}enum Other{B}}",
  "class EnumParentProbe{enum E{A}enum Other{B}static<T extends Enum<T>>void same(T a,T b){}void bad(){same(E.A,Other.B);}}",
 ]{check(source,true,version);}}
}
