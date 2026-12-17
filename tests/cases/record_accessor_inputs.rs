use rusty_javac::{compile,CompilerConfig};
use std::{fs,path::{Path,PathBuf},process::Command,sync::atomic::{AtomicU64,Ordering}};
static NEXT:AtomicU64=AtomicU64::new(0);
const RECORDS:&str=r#"record Settings(String text,int number){}
record GenericSettings<T extends CharSequence>(T value){}
record VarargSettings(String... names){}
record ExplicitSettings(String text){public String text(){return text+\"!\";}}
record OverloadedSettings(String text){public String text(int unused){return \"overload\";}}
"#;
const MAPPER:&str=r#"import java.util.function.*;
class Mapper{
 static class Source<T>{final Supplier<T> supplier;Source(Supplier<T> supplier){this.supplier=supplier;}
  <R>Source<R> as(Function<T,R> adapter){return new Source<R>(() -> adapter.apply(supplier.get()));}
  void to(Consumer<T> destination){destination.accept(supplier.get());}}
 <T>Source<T> from(Supplier<T> supplier){return new Source<T>(supplier);}
 <T>Source<T> from(T value){return new Source<T>(() -> value);}
}
"#;
fn native(inputs:&[PathBuf],classes:&Path,classpath:Option<&Path>,version:u32)->std::process::Output{
 let home=PathBuf::from(std::env::var_os("JAVA_HOME").expect("JAVA_HOME"));
 let mut command=Command::new(home.join("bin/javac.exe"));command.args(["-encoding","UTF-8","-proc:none","--release",&version.to_string(),"-d"]).arg(classes);
 if let Some(cp)=classpath{command.arg("-cp").arg(cp);}command.args(inputs).output().unwrap()
}
fn check(usage:&str,reject:bool,version:u32,reverse:bool,binary:bool){
 let root=std::env::temp_dir().join(format!("rusty-javac-record-accessor-{}-{}",std::process::id(),NEXT.fetch_add(1,Ordering::Relaxed)));fs::create_dir_all(&root).unwrap();
 let records=root.join("Settings.java");let mapper=root.join("Mapper.java");let input=root.join("RecordAccessorInputs.java");
 fs::write(&records,RECORDS.replace("\\\"","\"")).unwrap();fs::write(&mapper,MAPPER).unwrap();fs::write(&input,usage).unwrap();
 let dependency=if binary{let dep=root.join("dependency");let result=native(&[records.clone()],&dep,None,version);assert!(result.status.success(),"dependency javac: {}",String::from_utf8_lossy(&result.stderr));Some(dep)}else{None};
 let mut inputs=vec![input,mapper];if !binary{inputs.push(records);}if reverse{inputs.reverse();}
 let reference=native(&inputs,&root.join("native"),dependency.as_deref(),version);assert_eq!(!reference.status.success(),reject,"javac: {}",String::from_utf8_lossy(&reference.stderr));
 let mut config=CompilerConfig::new();config.java_version=version;config.source_files=inputs.iter().map(|p|p.to_string_lossy().into_owned()).collect();config.output_dir=root.join("rust").to_string_lossy().into_owned();config.classpath=dependency.iter().map(|p|p.to_string_lossy().into_owned()).collect();
 let result=compile(config);if reject{assert!(result.is_err(),"invalid Java accepted: {usage}");}else{
  result.unwrap_or_else(|errors|panic!("{}",errors.join("\n")));
  let runtime=PathBuf::from(if version==17{std::env::var_os("JAVA17_HOME").or_else(||std::env::var_os("JAVA_HOME"))}else{std::env::var_os("JAVA_HOME")}.unwrap());
  let run=|folder:&str|{let mut entries=vec![root.join(folder)];entries.extend(dependency.clone());let output=Command::new(runtime.join("bin/java.exe")).args(["-Xverify:all","-cp"]).arg(std::env::join_paths(entries).unwrap()).arg("RecordAccessorInputs").output().unwrap();assert!(output.status.success(),"{folder} JVM: {}",String::from_utf8_lossy(&output.stderr));output.stdout};assert_eq!(run("rust"),run("native"));
 }
 fs::remove_dir_all(root).unwrap();
}
#[test]
fn source_record_accessors_constrain_chained_method_references_before_bodies_are_lowered(){
 let usage=r#"public class RecordAccessorInputs{
  public static void main(String[]args){Mapper map=new Mapper();Settings settings=new Settings(\"abc\",7);
   map.from(settings::text).as(String::length).to(System.out::println);
   map.from(settings::number).to(System.out::println);
   java.util.List<Settings> list=java.util.Arrays.asList(settings);
   java.util.Map<String,Integer> collected=list.stream().collect(java.util.stream.Collectors.toMap(Settings::text,item -> item.number()));
   System.out.println(collected.get(\"abc\"));
   GenericSettings<String> generic=new GenericSettings<String>(\"hello\");map.from(generic::value).as(String::length).to(System.out::println);
   VarargSettings varargs=new VarargSettings(\"a\",\"b\");map.from(varargs::names).to(names -> System.out.println(names.length));
   ExplicitSettings explicit=new ExplicitSettings(\"explicit\");map.from(explicit::text).to(System.out::println);
   OverloadedSettings overloaded=new OverloadedSettings(\"implicit\");map.from(overloaded::text).to(System.out::println);
  }
 }"#.replace("\\\"","\"");
 for version in [17,21]{for reverse in [false,true]{check(&usage,false,version,reverse,false);}}
}
#[test]
fn binary_and_source_records_keep_identical_accessor_results(){
 let usage="public class RecordAccessorInputs{public static void main(String[]args){Mapper map=new Mapper();Settings settings=new Settings(\"text\",9);map.from(settings::text).as(String::length).to(System.out::println);GenericSettings<String> generic=new GenericSettings<String>(\"box\");map.from(generic::value).as(String::length).to(System.out::println);VarargSettings array=new VarargSettings(\"a\");map.from(array::names).to(names->System.out.println(names.length));}}";
 for version in [17,21]{check(usage,false,version,false,true);}
}
#[test]
fn record_accessor_types_do_not_adapt_to_incompatible_function_inputs(){
 for version in [17,21]{for usage in [
  "import java.util.function.*;class RecordAccessorInputs{void bad(Settings value,Function<Integer,String> adapter){new Mapper().from(value::text).as(adapter);}}",
  "import java.util.function.*;class RecordAccessorInputs{void bad(Settings value,Consumer<Integer> consumer){new Mapper().from(value::text).to(consumer);}}",
  "import java.util.function.*;class RecordAccessorInputs{void bad(GenericSettings<String> value,Function<Integer,String> adapter){new Mapper().from(value::value).as(adapter);}}",
 ]{check(usage,true,version,false,false);}}
}
