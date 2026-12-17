use std::{fs,path::PathBuf,process::Command,sync::atomic::{AtomicU64,Ordering}};
static NEXT:AtomicU64=AtomicU64::new(0);
fn check(source:&str,reject:bool,version:u32){
 let home=PathBuf::from(std::env::var_os(if version==8{"JAVA8_HOME"}else{"JAVA_HOME"}).expect("JAVA8_HOME/JAVA_HOME"));
 let root=std::env::temp_dir().join(format!("rusty-javac-enum-callback-{}-{}",std::process::id(),NEXT.fetch_add(1,Ordering::Relaxed)));fs::create_dir_all(root.join("native")).unwrap();
 let input=root.join("EnumCallbackProbe.java");fs::write(&input,source).unwrap();let manifest=root.join("sources.txt");fs::write(&manifest,format!("{}\n",input.display())).unwrap();
 let reference=Command::new(home.join("bin/javac.exe")).args(["-encoding","UTF-8","-proc:none","-d"]).arg(root.join("native")).arg(&input).output().unwrap();assert_eq!(!reference.status.success(),reject,"javac: {}",String::from_utf8_lossy(&reference.stderr));
 let actual=Command::new(env!("CARGO_BIN_EXE_javac-comparison-driver")).env("JAVA_HOME",&home).arg("--sources").arg(manifest).args(["--release",&version.to_string(),"--output-dir"]).arg(root.join("rust")).output().unwrap();assert_eq!(!actual.status.success(),reject,"Rust: {}",String::from_utf8_lossy(&actual.stderr));
 if !reject{let run=|folder:&str|{let output=Command::new(home.join("bin/java.exe")).args(["-Xverify:all","-cp"]).arg(root.join(folder)).arg("EnumCallbackProbe").output().unwrap();assert!(output.status.success(),"{folder} JVM: {}",String::from_utf8_lossy(&output.stderr));output.stdout};assert_eq!(run("rust"),run("native"));}fs::remove_dir_all(root).unwrap();
}

#[test]
fn enum_constant_functions_receive_constructor_context_before_codegen(){
 for version in [8,21]{check(r#"import java.util.function.*;import java.time.*;public class EnumCallbackProbe{
  interface Environment{String[] profiles();}static class Env implements Environment{public String[] profiles(){return new String[]{\"active\"};}}
  enum Profile{ACTIVE(Environment::profiles);final Function<Environment,String[]> get;Profile(Function<Environment,String[]> get){this.get=get;}}
  interface Log{void trace(Object value);}static class Logger implements Log{public void trace(Object value){System.out.println(value);}}
  enum Level{TRACE(Log::trace);final BiConsumer<Log,Object> emit;Level(BiConsumer<Log,Object> emit){this.emit=emit;}}
  enum Unit{NANOS(Duration::ofNanos,Duration::toNanos),MILLIS(value->Duration.ofMillis(value),duration->duration.toMillis());final Function<Long,Duration> from;final ToLongFunction<Duration> to;Unit(Function<Long,Duration> from,ToLongFunction<Duration> to){this.from=from;this.to=to;}}
  enum Size{METHOD(String::length),LAMBDA(value->value.length()),BODY(value->value.length()){int tag(){return 9;}};final ToIntFunction<String> value;Size(ToIntFunction<String> value){this.value=value;}int tag(){return 0;}}
  enum Constructor{BUILDER(StringBuilder::new);final Supplier<StringBuilder> create;Constructor(Supplier<StringBuilder> create){this.create=create;}}
  enum ArrayConstructor{TEXT(String[]::new);final IntFunction<String[]> create;ArrayConstructor(IntFunction<String[]> create){this.create=create;}}
  public static void main(String[]args){System.out.println(Profile.ACTIVE.get.apply(new Env())[0]);Level.TRACE.emit.accept(new Logger(),\"trace\");
   System.out.println(Unit.NANOS.to.applyAsLong(Unit.NANOS.from.apply(5L)));System.out.println(Unit.MILLIS.to.applyAsLong(Unit.MILLIS.from.apply(7L)));
   System.out.println(Size.METHOD.value.applyAsInt(\"abc\"));System.out.println(Size.LAMBDA.value.applyAsInt(\"abcd\"));System.out.println(Size.BODY.tag());System.out.println(Size.BODY.value.applyAsInt(\"body\"));
   System.out.println(Constructor.BUILDER.create.get().length());System.out.println(ArrayConstructor.TEXT.create.apply(3).length);}
 }"#.replace("\\\"","\"").as_str(),false,version);}
}
#[test]
fn enum_callback_contexts_keep_varargs_generic_witnesses_and_hidden_prefixes_distinct(){
 for version in [8,21]{check(r#"import java.util.function.*;public class EnumCallbackProbe{
  enum Variadic{A(value->value.length(),String::length);final ToIntFunction<String>[] functions;@SafeVarargs Variadic(ToIntFunction<String>...functions){this.functions=functions;}}
  enum Generic{A(7,value->value.intValue());final int value;<T extends Number>Generic(T witness,ToIntFunction<T> function){value=function.applyAsInt(witness);}}
  enum Collision{SHORT(value->value.length()),LONG(\"source\",7,value->value.length());final String label;Collision(ToIntFunction<String> function){label=\"short\"+function.applyAsInt(\"ab\");}Collision(String source,int number,ToIntFunction<String> function){label=source+number+function.applyAsInt(\"abc\");}}
  public static void main(String[]args){System.out.println(Variadic.A.functions[0].applyAsInt(\"ab\"));System.out.println(Variadic.A.functions[1].applyAsInt(\"abc\"));System.out.println(Generic.A.value);System.out.println(Collision.SHORT.label);System.out.println(Collision.LONG.label);System.out.println(Collision.SHORT.name());System.out.println(Collision.LONG.ordinal());}
 }"#.replace("\\\"","\"").as_str(),false,version);}
}
#[test]
fn enum_callback_targeting_still_rejects_incompatible_returns_inputs_and_ambiguity(){
 for version in [8,21]{for source in [
  "import java.util.function.*;class EnumCallbackProbe{enum E{A(value->\"bad\");E(ToIntFunction<String> f){}}}",
  "import java.util.function.*;class EnumCallbackProbe{enum E{A((Integer value)->value);E(ToIntFunction<String> f){}}}",
  "import java.util.function.*;class EnumCallbackProbe{enum E{A(Integer::intValue);E(ToIntFunction<String> f){}}}",
  "import java.util.function.*;import java.util.concurrent.*;class EnumCallbackProbe{enum E{A(()->null);E(Supplier<String> f){}E(Callable<Integer> f){}}}",
  "import java.util.function.*;class EnumCallbackProbe{enum E{A(1,(String value)->value.length());<T extends Number>E(T witness,ToIntFunction<T> f){}}}",
  "import java.util.function.*;class EnumCallbackProbe{enum E{A(String.class,1,value->value.length());<T,U extends T>E(Class<T> type,U value,ToIntFunction<T> f){}}}",
 ]{check(source,true,version);}}
}
