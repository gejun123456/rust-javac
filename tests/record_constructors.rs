use rusty_javac::{CompilerConfig, compile};
use std::{fs, path::PathBuf, process::Command, sync::atomic::{AtomicU64, Ordering}, time::{SystemTime, UNIX_EPOCH}};
static NEXT: AtomicU64 = AtomicU64::new(0);
fn check(source: &str, reject: bool, version: u32) {
    let root=std::env::temp_dir().join(format!("rusty-javac-record-{}-{}-{}",std::process::id(),SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos(),NEXT.fetch_add(1,Ordering::Relaxed)));
    fs::create_dir_all(&root).unwrap();
    let source_file=root.join("RecordProbe.java");fs::write(&source_file,source).unwrap();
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
            let out=Command::new(runtime.join("bin/java.exe")).args(["-Xverify:all","-cp"]).arg(root.join(directory)).arg("RecordProbe").output().unwrap();
            assert!(out.status.success(),"{directory} JVM: {}",String::from_utf8_lossy(&out.stderr));out.stdout
        };
        assert_eq!(run("native"),run("rust"));
    }
    fs::remove_dir_all(root).unwrap();
}
#[test]
fn record_canonical_bodies_delegation_and_variable_arity_match_javac() {
 for version in [17,21] {
 check(r#"
public class RecordProbe {
 record Custom(int x,int y){Custom(int x,int y){this.x=this.y=0;}}
 record Returning(int x){Returning(int x){this.x=x+10;return;}}
 record Delegating(int x,int y){Delegating(int x){this(x,42);}}
 record Compact(int x){Compact{x=Math.max(0,x);}}
 record PublicCompact(int x){public PublicCompact{}}
 record Box<T>(T value){Box(T value){this.value=value;}Box(){this(null);}}
 record Ints(int... xs){}
 record Prefixed(int x,int... xs){}
 record Fixed(int[] xs){}
 record Refs(String... xs){Refs(String... xs){this.xs=xs;}}
 record Matrix(Object[]... xs){}
 record Generic<T>(T... xs){Generic(T... xs){this.xs=xs;}}
 static void ck(boolean yes){if(!yes)throw new AssertionError();}
 public static void main(String[]args)throws Exception{
  ck(new Custom(1,2).x()==0&&new Custom(1,2).y()==0);ck(new Returning(2).x()==12);
  ck(new Delegating(7).x()==7&&new Delegating(7).y()==42);ck(new Compact(-3).x()==0);
  ck(new Box<String>("ok").value().equals("ok"));ck(new Box<String>().value()==null);
  ck(new Ints().xs().length==0&&new Ints(1,2).xs().length==2);ck(new Prefixed(5,6,7).xs()[1]==7);
  ck(new Fixed(new int[]{8}).xs()[0]==8);ck(new Refs("a","b").xs()[1].equals("b"));
  ck(new Matrix(new Object[]{1},new Object[]{2}).xs()[1][0].equals(2));ck(new Generic<String>("x","y").xs()[1].equals("y"));
  ck(Ints.class.getDeclaredConstructor(int[].class).isVarArgs());ck(Refs.class.getDeclaredConstructor(String[].class).isVarArgs());
  ck(java.lang.reflect.Modifier.isPublic(PublicCompact.class.getDeclaredConstructor(int.class).getModifiers()));
  ck(!Fixed.class.getDeclaredConstructor(int[].class).isVarArgs());ck(Generic.class.getDeclaredConstructor(Object[].class).isVarArgs());
  System.out.println("records-ok");
 }
}
"#,false,version);
 }
}
#[test]
fn invalid_record_constructor_shapes_are_rejected() {
 for version in [17,21] {
  for source in [
   "public class RecordProbe{record R(int...xs){R(int[]xs){this.xs=xs;}}}",
   "public class RecordProbe{record R(int[]xs){R(int...xs){this.xs=xs;}}}",
   "public class RecordProbe{record R(int x){R(int other){this.x=other;}}}",
   "public class RecordProbe{record R(int x){R(int x)throws Exception{this.x=x;}}}",
   "public class RecordProbe{record R(int x){<T>R(int x){this.x=x;}}}",
   "public class RecordProbe{record R(int x){R(int x){super();this.x=x;}}}",
   "public class RecordProbe{record R(int x){R(){}}}",
   "public class RecordProbe{public record R(int x){private R(int x){this.x=x;}}}",
   "public class RecordProbe{record R(int x){R{} R(int x){this.x=x;}}}",
   "public class RecordProbe{record R(int...xs,int after){}}",
   "public class RecordProbe{public record R(int x){R{}}}",
  ]{check(source,true,version);}
 }
}
#[test]
fn record_component_fields_type_before_later_methods() {
 for version in [17,21] {
  check(r#"
public class RecordProbe {
 record Path(Path parent,String name,int index){
  private static final String[] ESCAPED={"\\","."};
  private String render(boolean escape){
   StringBuilder sb=new StringBuilder(parent!=null?parent.render(escape):"");
   sb.append(!escape?this.name:escape(this.name));
   return sb.toString();
  }
  private String escape(String name){
   for(String token:ESCAPED){name=name.replace(token,"\\"+token);}
   return name;
  }
 }
 public static void main(String[]args){
  Path p=new Path(new Path(null,"a.b",-1),"c\\d",-1);
  System.out.println(p.render(true)+":"+p.render(false));
 }
}
"#,false,version);
 }
}
#[test]
fn generic_record_components_emit_component_field_accessor_and_constructor_signatures() {
 for version in [17,21] {
  check(r#"
import java.util.*;
public class RecordProbe {
 record Box<T>(T value,Set<String> tags,Set<Class<? extends CharSequence>> kinds){
  Box{tags=tags!=null?tags:Collections.emptySet();}
 }
 public static void main(String[]args)throws Exception{
  var rcs=Box.class.getRecordComponents();
  for(var rc:rcs){System.out.println(rc.getName()+":"+rc.getGenericType().getTypeName());}
  for(var f:Box.class.getDeclaredFields()){System.out.println("field:"+f.getName()+":"+f.getGenericType().getTypeName());}
  for(var rc:rcs){System.out.println("acc:"+rc.getAccessor().getGenericReturnType().getTypeName());}
  for(var t:Box.class.getDeclaredConstructors()[0].getGenericParameterTypes()){System.out.println("ctor:"+t.getTypeName());}
 }
}
"#,false,version);
 }
}
