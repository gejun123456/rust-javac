use rusty_javac::{CompilerConfig, compile};
use std::{fs, path::PathBuf, process::Command, sync::atomic::{AtomicU64, Ordering}, time::{SystemTime, UNIX_EPOCH}};
static NEXT: AtomicU64 = AtomicU64::new(0);
fn check(source: &str, reject: bool, version: u32) {
    let root=std::env::temp_dir().join(format!("rusty-javac-var-foreach-{}-{}-{}",std::process::id(),SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos(),NEXT.fetch_add(1,Ordering::Relaxed)));
    fs::create_dir_all(&root).unwrap();
    let source_file=root.join("VarForeachProbe.java");fs::write(&source_file,source).unwrap();
    let home=PathBuf::from(std::env::var_os("JAVA_HOME").expect("JAVA_HOME required"));
    let native=Command::new(home.join("bin/javac.exe")).args(["-encoding","UTF-8","-proc:none","--release",&version.to_string(),"-d"]).arg(root.join("native")).arg(&source_file).output().unwrap();
    assert_eq!(!native.status.success(),reject,"javac: {}",String::from_utf8_lossy(&native.stderr));
    let mut config=CompilerConfig::new();config.java_version=version;config.source_files=vec![source_file.to_string_lossy().into_owned()];config.output_dir=root.join("rust").to_string_lossy().into_owned();
    let rust=compile(config);
    if reject { assert!(rust.is_err(),"invalid Java accepted: {source}"); }
    else {
        rust.unwrap_or_else(|errors|panic!("{}",errors.join("\n")));
        let runtime=if version==17 {std::env::var_os("JAVA17_HOME").map(PathBuf::from).unwrap_or(home)}else{home};
        let run=|directory:&str|{
            let out=Command::new(runtime.join("bin/java.exe")).args(["-Xverify:all","-cp"]).arg(root.join(directory)).arg("VarForeachProbe").output().unwrap();
            assert!(out.status.success(),"{directory} JVM: {}",String::from_utf8_lossy(&out.stderr));out.stdout
        };
        assert_eq!(run("native"),run("rust"));
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn inferred_enhanced_for_arrays_keep_element_width_and_evaluate_the_source_once() {
 for version in [10,17,21] {check(r#"public class VarForeachProbe{
  static int calls;static String[][]values(){calls++;return new String[][]{{"one"},{"two","three"}};}
  public static void main(String[]args){int size=0;for(var row:values())size+=row.length;
   long total=0;for(var value:new long[]{1L,2147483648L})total+=value;
   double sum=0;for(var value:new double[]{1.25,2.5})sum+=value;
   System.out.println(size+":"+calls+":"+total+":"+sum);}
 }"#,false,version);}
}

#[test]
fn inferred_enhanced_for_projects_iterable_captures_and_preserves_declared_variables() {
 for version in [10,17,21] {check(r#"import java.util.*;public class VarForeachProbe{
  static class Names extends ArrayList<String>{}
  static<T extends Number>double total(Iterable<?extends T>values){double total=0;for(var value:values)total+=value.doubleValue();return total;}
  static<X extends Iterable<String>>int length(X values){int total=0;for(var value:values)total+=value.length();return total;}
  public static void main(String[]args){Names names=new Names();names.add("one");names.add("four");
   System.out.println(length(names));System.out.println(total(Arrays.asList(2,3)));
   Iterable raw=Arrays.asList("raw");for(var value:raw)System.out.println(value.getClass().getSimpleName());
   Iterable<?super String>lower=Arrays.<Object>asList("lower");for(var value:lower)System.out.println(value.toString());}
 }"#,false,version);}
}

#[test]
fn inferred_enhanced_for_rejects_invalid_sources_types_and_earlier_language_levels() {
 check("class VarForeachProbe{void test(String[]a){for(var x:a){}}}",true,8);
 for version in [10,17,21] {for source in [
  "class VarForeachProbe{void test(){for(var x:1){}}}",
  "class VarForeachProbe{void test(){for(var x:null){}}}",
  "class VarForeachProbe{void test(String[][]a){for(var[] x:a){}}}",
  "class VarForeachProbe{void test(java.util.List<String>a){for(var x:a){x.intValue();}}}",
  "class VarForeachProbe{void test(java.util.List<?super String>a){for(var x:a){x.length();}}}",
 ]{check(source,true,version);}}
}

