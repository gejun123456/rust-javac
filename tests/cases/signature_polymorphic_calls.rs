use rusty_javac::{CompilerConfig, compile};
use std::{fs, path::PathBuf, process::Command, sync::atomic::{AtomicU64, Ordering}};

static NEXT: AtomicU64 = AtomicU64::new(0);

fn check(source: &str, accepted: bool, version: u32) {
    check_with_compiler(source, accepted, version, false);
}

fn check_with_compiler(source: &str, accepted: bool, version: u32, legacy_javac: bool) {
    let root = std::env::temp_dir().join(format!("rust-signature-polymorphic-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    fs::create_dir_all(root.join("javac")).unwrap();
    let file = root.join("SigPolyCalls.java");
    fs::write(&file, source).unwrap();
    let home = PathBuf::from(std::env::var_os(if version == 8 { "JAVA8_HOME" } else { "JAVA_HOME" }).unwrap());
    // Modern javac's MRT specialization is also used with --release 8.
    // Corretto 8 has older result/throws behavior, recorded separately below.
    let compiler = if legacy_javac { home.clone() } else { PathBuf::from(std::env::var_os("JAVA_HOME").unwrap()) };
    let mut javac = Command::new(compiler.join("bin/javac.exe"));
    javac.args(["-encoding", "UTF-8", "-proc:none"]);
    if legacy_javac { javac.args(["-source", "8", "-target", "8"]); }
    else { javac.args(["--release", &version.to_string()]); }
    let native = javac.arg("-d").arg(root.join("javac")).arg(&file).output().unwrap();
    assert_eq!(native.status.success(), accepted, "javac {version}: {source}\n{}", String::from_utf8_lossy(&native.stderr));
    let mut config = CompilerConfig::new();
    config.java_version = version;
    config.source_files = vec![file.to_string_lossy().into_owned()];
    config.output_dir = root.join("rust").to_string_lossy().into_owned();
    let result = compile(config);
    assert_eq!(result.is_ok(), accepted, "Rust {version}: {source}\n{result:?}");
    if accepted {
        let run = |directory: &str| {
            let output = Command::new(home.join("bin/java.exe")).args(["-Xverify:all", "-cp"])
                .arg(root.join(directory)).arg("SigPolyCalls").output().unwrap();
            assert!(output.status.success(), "{directory} JVM: {}", String::from_utf8_lossy(&output.stderr));
            output.stdout
        };
        assert_eq!(run("rust"), run("javac"), "{version}: {source}");
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn method_handles_use_actual_arguments_and_cast_statement_or_reference_return_contexts() {
    let source = r#"import java.lang.invoke.*;import java.util.*;
public class SigPolyCalls {
 static int twice(int value){return value*2;}
 static void put(List<String> values,int index,String value){values.add(index,value);}
 interface IntCall {int apply(int value)throws Throwable;}
 interface BoxedCall {Integer apply(Integer value)throws Throwable;}
 interface Discard {void apply(int value)throws Throwable;}
 public static void main(String[]args)throws Throwable {
  MethodHandles.Lookup lookup=MethodHandles.lookup();
  MethodHandle h=lookup.findStatic(SigPolyCalls.class,"twice",MethodType.methodType(int.class,int.class));
  System.out.println((int)h.invokeExact(3));
  Integer box=Integer.valueOf(4);System.out.println((Integer)h.invoke(box));
  IntCall exact=h::invokeExact;BoxedCall adapted=h::invoke;
  System.out.println(exact.apply(5));System.out.println(adapted.apply(box));
  IntCall lambda=x->(int)h.invokeExact(x);System.out.println(lambda.apply(7));
  Discard discard=h::invoke;discard.apply(8);
  MethodHandle array=MethodHandles.identity(int[].class);System.out.println(((int[])array.invokeExact(new int[]{9}))[0]);
  MethodHandle object=MethodHandles.identity(Object.class);System.out.println(object.invoke((Object)null)==null);
  MethodHandle nothing=MethodHandles.identity(Void.class);System.out.println((Void)nothing.invokeExact(null)==null);
  MethodHandle setter=lookup.findStatic(SigPolyCalls.class,"put",MethodType.methodType(void.class,List.class,int.class,String.class));
  List<String> values=new ArrayList<String>();setter.invokeExact(values,0,"done");System.out.println(values.get(0));
 }
}"#;
    for version in [8,21] { check(source, true, version); }
}

#[test]
fn exact_signature_mismatches_remain_runtime_errors_and_user_varargs_remain_ordinary() {
    let source = r#"import java.lang.invoke.*;
public class SigPolyCalls {
 static int twice(int value){return value*2;}
 interface BoxedCall {Integer apply(Integer value)throws Throwable;}
 interface Discard {void apply(int value)throws Throwable;}
 static class Ordinary {Object invokeExact(Object...values){return Integer.valueOf(values==null?-1:values.length);}}
 public static void main(String[]args)throws Throwable {
  MethodHandle h=MethodHandles.lookup().findStatic(SigPolyCalls.class,"twice",MethodType.methodType(int.class,int.class));
  int errors=0;
  try{int value=(int)h.invokeExact(Integer.valueOf(1));}catch(WrongMethodTypeException expected){errors++;}
  try{Object value=h.invokeExact(1);}catch(WrongMethodTypeException expected){errors++;}
  try{h.invokeExact(1);}catch(WrongMethodTypeException expected){errors++;}
  try{BoxedCall f=h::invokeExact;f.apply(Integer.valueOf(1));}catch(WrongMethodTypeException expected){errors++;}
  try{Discard f=h::invokeExact;f.apply(1);}catch(WrongMethodTypeException expected){errors++;}
  MethodHandle nothing=MethodHandles.identity(Void.class);
  try{Void value=(Void)nothing.invokeExact((Object)null);}catch(WrongMethodTypeException expected){errors++;}
  System.out.println(errors);Ordinary ordinary=new Ordinary();System.out.println(ordinary.invokeExact(1,"two"));System.out.println(ordinary.invokeExact((Object[])null));
 }
}"#;
    for version in [8,21] { check(source, true, version); }
}

#[test]
fn method_handle_checked_exceptions_and_ordinary_lambda_return_types_remain_checked() {
    for version in [8,21] {
        for body in [
            "void bad(MethodHandle h){h.invokeExact();}",
            "Runnable bad(MethodHandle h){return ()->h.invokeExact();}",
            "static MethodHandle factory()throws Exception{return null;}Runnable bad(){return factory()::invokeExact;}",
            "interface F{int apply(int value)throws Throwable;}F bad(MethodHandle h){return value->h.invokeExact(value);}",
            "void bad(MethodHandle h)throws Throwable{int value=h.invokeExact(1);}",
            "void bad(MethodHandle h)throws Throwable{h.invokeExact(()->{});}",
            "interface F{int apply(MethodHandle h,int value)throws Throwable;}F bad(){return MethodHandle::invokeExact;}",
            "interface F{Object apply(MethodHandle h,int value)throws Throwable;}F bad(){return MethodHandle::invokeExact;}",
        ] { check(&format!("import java.lang.invoke.*;class SigPolyCalls{{{body}}}"), false, version); }
    }
}

#[test]
fn signature_polymorphic_reference_throws_follow_the_modern_descriptor_without_hiding_receiver_throws() {
    let source = r#"import java.lang.invoke.*;public class SigPolyCalls {
 static int calls;static void action(){calls++;}
 static Runnable reference(MethodHandle h){return h::invokeExact;}
 static java.util.function.IntUnaryOperator integers(MethodHandle h){return h::invokeExact;}
 static int twice(int value){return value*2;}
 public static void main(String[]args)throws Throwable {
  MethodHandle h=MethodHandles.lookup().findStatic(SigPolyCalls.class,"action",MethodType.methodType(void.class));
  reference(h).run();System.out.println(calls);
  MethodHandle f=MethodHandles.lookup().findStatic(SigPolyCalls.class,"twice",MethodType.methodType(int.class,int.class));
  System.out.println(integers(f).applyAsInt(3));
 }
}"#;
    for version in [8,21] { check(source, true, version); }
}

#[test]
fn actual_java8_object_descriptors_and_primitive_casts_still_verify() {
    check_with_compiler(r#"import java.lang.invoke.*;public class SigPolyCalls {
 static Object boxed(int value){return Integer.valueOf(value*2);}static int twice(int value){return value*2;}
 interface F{Object apply(int value)throws Throwable;}
 public static void main(String[]args)throws Throwable {
  MethodHandles.Lookup l=MethodHandles.lookup();MethodHandle h=l.findStatic(SigPolyCalls.class,"boxed",MethodType.methodType(Object.class,int.class));
  F f=h::invokeExact;System.out.println(f.apply(3));
  MethodHandle p=l.findStatic(SigPolyCalls.class,"twice",MethodType.methodType(int.class,int.class));System.out.println((int)p.invokeExact(4));
 }
}"#, true, 8, true);
}

#[test]
fn var_handles_specialize_get_results_but_keep_declared_void_and_boolean_returns() {
    let source = r#"import java.lang.invoke.*;
public class SigPolyCalls {
 interface Get {int apply(int[] values,int index);}
 interface Set {void apply(int[] values,int index,int value);}
 interface Cas {boolean apply(int[] values,int index,int oldValue,int newValue);}
 interface BoxedCas {Boolean apply(int[] values,int index,int oldValue,int newValue);}
 public static void main(String[]args)throws Throwable {
  VarHandle h=MethodHandles.arrayElementVarHandle(int[].class);int[] values={1};
  Get get=h::get;Set set=h::set;Cas cas=h::compareAndSet;BoxedCas boxed=h::compareAndSet;
  set.apply(values,0,2);System.out.println(get.apply(values,0));System.out.println(cas.apply(values,0,2,3));
  System.out.println(boxed.apply(values,0,3,4));System.out.println((int)h.get(values,0));
  h.set(values,0,5);h.compareAndSet(values,0,5,6);h.get(values,0);System.out.println(values[0]);
 }
}"#;
    check(source, true, 21);
    for declaration in [
        "interface F{int apply(int[] a,int b,int c);}F bad(VarHandle h){return h::set;}",
        "interface F{String apply(int[]a,int b,int c,int d);}F bad(VarHandle h){return h::compareAndSet;}",
        "void bad(VarHandle h,int[]a){int value=(int)h.set(a,0,1);}",
    ] { check(&format!("import java.lang.invoke.*;class SigPolyCalls{{{declaration}}}"), false, 21); }
}

#[test]
fn every_jdk21_var_handle_access_mode_has_a_working_signature_polymorphic_reference() {
    let groups: &[(&str, &[&str])] = &[
        ("Get", &["get", "getVolatile", "getOpaque", "getAcquire"]),
        ("Set", &["set", "setVolatile", "setOpaque", "setRelease"]),
        ("Cas", &["compareAndSet", "weakCompareAndSetPlain", "weakCompareAndSet", "weakCompareAndSetAcquire", "weakCompareAndSetRelease"]),
        ("Exchange", &["compareAndExchange", "compareAndExchangeAcquire", "compareAndExchangeRelease"]),
        ("Update", &["getAndSet", "getAndSetAcquire", "getAndSetRelease", "getAndAdd", "getAndAddAcquire", "getAndAddRelease",
            "getAndBitwiseOr", "getAndBitwiseOrAcquire", "getAndBitwiseOrRelease", "getAndBitwiseAnd", "getAndBitwiseAndAcquire",
            "getAndBitwiseAndRelease", "getAndBitwiseXor", "getAndBitwiseXorAcquire", "getAndBitwiseXorRelease"]),
    ];
    let mut source = String::from(r#"import java.lang.invoke.*;public class SigPolyCalls {
 interface Get{int apply(int[] values,int index);}interface Set{void apply(int[]values,int index,int value);}
 interface Cas{boolean apply(int[]values,int index,int oldValue,int newValue);}
 interface Exchange{int apply(int[]values,int index,int oldValue,int newValue);}
 interface Update{int apply(int[]values,int index,int value);}
 public static void main(String[]args)throws Throwable {
  VarHandle h=MethodHandles.arrayElementVarHandle(int[].class);int[] values={1};
"#);
    let names = groups.iter().flat_map(|(_, names)| names.iter().copied()).collect::<Vec<_>>();
    source.push_str("String[] tested={");
    source.push_str(&names.iter().map(|name|format!("\"{name}\"")).collect::<Vec<_>>().join(","));
    source.push_str("};int count=0;for(VarHandle.AccessMode mode:VarHandle.AccessMode.values()){boolean found=false;for(String name:tested){if(mode.methodName().equals(name))found=true;}if(!found)throw new AssertionError(mode);count++;}if(count!=tested.length)throw new AssertionError(count);System.out.println(count);\n");
    let mut index = 0;
    for (group, methods) in groups {
        for method in *methods {
            source.push_str(&format!("values[0]=1;{group} call{index}=h::{method};"));
            let arguments = match *group {
                "Get" => "values,0",
                "Set" | "Update" => "values,0,2",
                "Cas" if method.starts_with("weak") => "values,0,99,2", // guaranteed mismatch, independent of spurious failure
                "Cas" | "Exchange" => "values,0,1,2",
                _ => unreachable!(),
            };
            if *group == "Set" {
                source.push_str(&format!("call{index}.apply({arguments});System.out.println(\"{method}:\"+values[0]);\n"));
            } else {
                source.push_str(&format!("System.out.println(\"{method}:\"+call{index}.apply({arguments})+\":\"+values[0]);\n"));
            }
            index += 1;
        }
    }
    source.push_str("}}\n");
    check(&source, true, 21);
}
