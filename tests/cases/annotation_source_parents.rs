use std::{fs,path::PathBuf,process::Command,sync::atomic::{AtomicU64,Ordering}};
static NEXT:AtomicU64=AtomicU64::new(0);
fn check(source:&str,reject:bool,version:u32){
 let home=PathBuf::from(std::env::var_os(if version==8{"JAVA8_HOME"}else{"JAVA_HOME"}).expect("JAVA8_HOME/JAVA_HOME"));
 let root=std::env::temp_dir().join(format!("rusty-javac-annotation-parent-{}-{}",std::process::id(),NEXT.fetch_add(1,Ordering::Relaxed)));fs::create_dir_all(root.join("native")).unwrap();
 let input=root.join("AnnotationParentProbe.java");fs::write(&input,source).unwrap();let manifest=root.join("sources.txt");fs::write(&manifest,format!("{}\n",input.display())).unwrap();
 let reference=Command::new(home.join("bin/javac.exe")).args(["-encoding","UTF-8","-proc:none","-d"]).arg(root.join("native")).arg(&input).output().unwrap();assert_eq!(!reference.status.success(),reject,"javac: {}",String::from_utf8_lossy(&reference.stderr));
 let actual=Command::new(env!("CARGO_BIN_EXE_javac-comparison-driver")).env("JAVA_HOME",&home).arg("--sources").arg(manifest).args(["--release",&version.to_string(),"--output-dir"]).arg(root.join("rust")).output().unwrap();assert_eq!(!actual.status.success(),reject,"Rust: {}",String::from_utf8_lossy(&actual.stderr));
 if !reject{let run=|folder:&str|{let output=Command::new(home.join("bin/java.exe")).args(["-Xverify:all","-cp"]).arg(root.join(folder)).arg("AnnotationParentProbe").output().unwrap();assert!(output.status.success(),"{folder} JVM: {}",String::from_utf8_lossy(&output.stderr));output.stdout};assert_eq!(run("rust"),run("native"));}fs::remove_dir_all(root).unwrap();
}

#[test]
fn source_annotation_class_literals_satisfy_bounded_overloads_before_body_lowering() {
 for version in [8,21] {check(r#"import java.lang.annotation.*;import java.util.*;import java.util.stream.*;
 public class AnnotationParentProbe{
  static<A extends Annotation>String get(Class<A>type){return type.getSimpleName();}static String get(String name){return name;}
  static<A extends Annotation>Stream<A>stream(Class<A>type){return Stream.empty();}static Stream<Annotation>stream(String name){return Stream.empty();}
  @Retention(RetentionPolicy.RUNTIME)@interface Marker{}
  @Marker static class Tagged{}
  public static void main(String[]args){System.out.println(get(Marker.class));System.out.println(get(Deprecated.class));
   System.out.println(stream(Marker.class).filter(a->a.annotationType()==Marker.class).count());
   System.out.println(Tagged.class.getAnnotation(Marker.class).annotationType()==Marker.class);}
 }"#,false,version);}
}

#[test]
fn annotation_bounds_preserve_generic_member_results_and_interface_methods() {
 for version in [8,21] {check(r#"import java.lang.annotation.*;import java.util.*;import java.util.function.*;
 public class AnnotationParentProbe{
  static<A extends Annotation>View<A>from(Class<A>type){return new View<A>();}
  static class View<A extends Annotation>{<T>Optional<T>value(Class<T>type){return Optional.empty();}}
  @interface Name{String value();}
  static String fallback(){return "fallback";}
  public static void main(String[]args){System.out.println(from(Name.class).value(String.class).orElseGet(AnnotationParentProbe::fallback));
   Class<? extends Annotation> type=Name.class;System.out.println(type.isAnnotation());}
 }"#,false,version);}
}

#[test]
fn annotation_parent_completion_does_not_erase_distinct_annotation_bounds() {
 for version in [8,21] {for source in [
  "import java.lang.annotation.*;class AnnotationParentProbe{static<A extends Annotation>void get(Class<A>type){}static void get(String name){}void bad(){get(String.class);}}",
  "class AnnotationParentProbe{@interface A{}@interface B{}static void get(Class<? extends A>type){}void bad(){get(B.class);}}",
  "import java.lang.annotation.*;class AnnotationParentProbe{interface Other{}static<A extends Annotation>void get(Class<A>type){}static void get(String name){}void bad(){get(Other.class);}}",
 ]{check(source,true,version);}}
}
