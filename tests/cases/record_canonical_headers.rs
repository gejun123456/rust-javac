use rusty_javac::{CompilerConfig, compile};
use std::{fs, path::PathBuf, process::Command, sync::atomic::{AtomicU64, Ordering}, time::{SystemTime, UNIX_EPOCH}};
static NEXT: AtomicU64 = AtomicU64::new(0);
fn check(source: &str, reject: bool, version: u32) {
    let root=std::env::temp_dir().join(format!("rusty-javac-record-header-{}-{}-{}",std::process::id(),SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos(),NEXT.fetch_add(1,Ordering::Relaxed)));
    fs::create_dir_all(&root).unwrap();
    let source_file=root.join("RecordHeaderProbe.java");fs::write(&source_file,source).unwrap();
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
            let out=Command::new(runtime.join("bin/java.exe")).args(["-Xverify:all","-cp"]).arg(root.join(directory)).arg("RecordHeaderProbe").output().unwrap();
            assert!(out.status.success(),"{directory} JVM: {}",String::from_utf8_lossy(&out.stderr));out.stdout
        };
        assert_eq!(run("native"),run("rust"));
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn implicit_and_compact_record_constructors_target_factories_and_delegating_calls(){
 for version in [17,21]{
  check(r#"import java.util.function.*;public class RecordHeaderProbe{
   private record Coercer(Function<String,Long> action,Predicate<RuntimeException> ignored){
    static Coercer make(){return new Coercer(value->Long.parseLong(value)*1000,NumberFormatException.class::isInstance);}}
   private record Compact(Function<String,String> action){Compact{if(action==null)throw new NullPointerException();}static Compact make(){return new Compact(value->value+\"!\");}}
   private record Delegating(Function<String,String> action){Delegating(){this(value->value+\"?\");}}
   public record Visible(Function<String,String> action){public Visible{}static Visible make(){return new Visible(value->value+\".\");}}
   public static void main(String[]args)throws Exception{
    System.out.println(Coercer.make().action().apply(\"2\"));System.out.println(Coercer.make().ignored().test(new NumberFormatException()));
    System.out.println(Compact.make().action().apply(\"compact\"));System.out.println(new Delegating().action().apply(\"delegate\"));
    System.out.println(Visible.make().action().apply(\"visible\"));
    System.out.println(java.lang.reflect.Modifier.isPrivate(Coercer.class.getDeclaredConstructors()[0].getModifiers()));
    System.out.println(java.lang.reflect.Modifier.isPublic(Visible.class.getDeclaredConstructors()[0].getModifiers()));
   }
  }"#.replace("\\\"","\"").as_str(),false,version);
 }
}
#[test]
fn variable_arity_and_generic_canonical_headers_keep_source_input_types(){
 for version in [17,21]{
  check(r#"import java.util.function.*;public class RecordHeaderProbe{
   record Many(Function<String,Long>... actions){static Many make(){return new Many(value->Long.parseLong(value),value->9L);}}
   record Box<T>(Function<T,String> action){static<U>Box<U> create(Function<U,String> action){return new Box<U>(action);}}
   public static void main(String[]args)throws Exception{
    Many many=Many.make();System.out.println(many.actions()[0].apply(\"3\"));System.out.println(many.actions()[1].apply(\"4\"));
    Box<String> box=Box.create(value->value+\"box\");System.out.println(box.action().apply(\"generic\"));
    System.out.println(Many.class.getDeclaredConstructor(Function[].class).isVarArgs());
   }
  }"#.replace("\\\"","\"").as_str(),false,version);
 }
}
#[test]
fn canonical_header_targeting_does_not_accept_invalid_lambda_or_visibility(){
 for version in [17,21]{for source in [
  "import java.util.function.*;class RecordHeaderProbe{record R(Function<String,Long> action){static R bad(){return new R(value->value);}}}",
  "import java.util.function.*;class RecordHeaderProbe{record R(Function<String,Long> action){static R bad(){return new R((Integer value)->7L);}}}",
  "import java.util.function.*;class RecordHeaderProbe{record R(Function<String,Long>... actions){static R bad(){return new R((a,b)->7L);}}}",
  "import java.util.function.*;class RecordHeaderProbe{public record R(Function<String,Long> action){private R(Function<String,Long> action){this.action=action;}static R bad(){return new R(value->7L);}}}",
  "import java.util.function.*;class RecordHeaderProbe{record R(Function<String,Long> action){static R bad(){return new R(value->value.length());}}}",
 ]{check(source,true,version);}}
}
