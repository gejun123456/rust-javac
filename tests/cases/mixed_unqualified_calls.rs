use rusty_javac::{CompilerConfig, compile};
use std::sync::atomic::{AtomicU64, Ordering};
static NEXT_TEMP_DIR: AtomicU64 = AtomicU64::new(0);
use std::{
    fs,
    path::PathBuf,
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

fn check(source: &str, reject: bool, version: u32) {
    let home = std::env::var_os("JAVA_HOME").expect("JAVA_HOME is required for javac comparison");
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "rusty-javac-mixed-unqualified-calls-{}-{stamp}-{}",
        std::process::id(),
        NEXT_TEMP_DIR.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&root).unwrap();
    let source_file = root.join("MixedUnqualifiedCalls.java");
    fs::write(&source_file, source).unwrap();
    let java = PathBuf::from(home).join("bin");
    let javac = Command::new(java.join("javac.exe"))
        .args([
            "-encoding",
            "UTF-8",
            "-proc:none",
            "--release",
            &version.to_string(),
            "-d",
        ])
        .arg(root.join("javac"))
        .arg(&source_file)
        .output()
        .unwrap();
    assert_eq!(
        !javac.status.success(),
        reject,
        "javac: {}",
        String::from_utf8_lossy(&javac.stderr)
    );
    let mut config = CompilerConfig::new();
    config.java_version = version;
    config.source_files = vec![source_file.to_string_lossy().into_owned()];
    config.output_dir = root.join("rust").to_string_lossy().into_owned();
    let result = compile(config);
    if reject {
        assert!(result.is_err(), "invalid Java was accepted");
    } else {
        result.unwrap_or_else(|errors| panic!("{}", errors.join("\n")));
        let run = |directory: &str| {
            let runtime = if version == 8 {
                std::env::var_os("JAVA8_HOME")
                    .map(PathBuf::from)
                    .map(|home| home.join("bin/java.exe"))
                    .unwrap_or_else(|| java.join("java.exe"))
            } else {
                java.join("java.exe")
            };
            let out = Command::new(runtime)
                .args(["-Xverify:all", "-cp"])
                .arg(root.join(directory))
                .arg("MixedUnqualifiedCalls")
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "JVM: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            out.stdout
        };
        assert_eq!(run("rust"), run("javac"));
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn mixed_generic_overloads_keep_constructor_and_assignment_declarations_aligned(){for version in [8,21]{check(r#"
import java.util.*;
public class MixedUnqualifiedCalls{
 interface R{}static class Item implements R{}
 static String events="";final Set<R>values;MixedUnqualifiedCalls(Set<R>values){this.values=values;}
 private<T>Set<T>append(Set<T>base,T value){events+="single;";Set<T>result=new LinkedHashSet<T>(base);result.add(value);return result;}
 private static<T>Set<T>append(Set<T>base,Collection<? extends T>values){events+="collection;";Set<T>result=new LinkedHashSet<T>(base);result.addAll(values);return result;}
 MixedUnqualifiedCalls make(Collection<? extends R>values){return new MixedUnqualifiedCalls(append(Collections.<R>emptySet(),values));}
 MixedUnqualifiedCalls anchored(Set<R>base,Collection<? extends R>values){return new MixedUnqualifiedCalls(append(base,values));}
 Set<R>assigned(Collection<? extends R>values){Set<R>result=append(Collections.<R>emptySet(),values);return result;}
 <T>Set<T>merged(Set<T>base,Collection<? extends T>values){return append(base,values);}
 static class Reverse{
  private static<T>Set<T>add(Set<T>base,T value){events+="reverse-single;";return base;}
  private<T>Set<T>add(Set<T>base,Collection<? extends T>values){events+="reverse-collection;";Set<T>result=new LinkedHashSet<T>(base);result.addAll(values);return result;}
  Set<R>result(Collection<? extends R>values){return add(Collections.<R>emptySet(),values);}
 }
 public static void main(String[]args){MixedUnqualifiedCalls b=new MixedUnqualifiedCalls(Collections.<R>emptySet());List<R>items=Arrays.<R>asList(new Item());if(b.make(items).values.size()!=1||b.anchored(Collections.<R>emptySet(),items).values.size()!=1||b.assigned(items).size()!=1||b.<String>merged(Collections.<String>emptySet(),Arrays.asList("g")).size()!=1||new Reverse().result(items).size()!=1||!events.equals("collection;collection;collection;collection;reverse-collection;"))throw new AssertionError(events);System.out.println(events);}
}
"#,false,version);}}

#[test]
fn mixed_specificity_invocation_phases_and_lambda_receivers_use_the_same_winner(){for version in [8,21]{check(r#"
import java.util.function.*;
public class MixedUnqualifiedCalls{
 static String events="";
 private String instance(String value){events+="I";return value;}
 private static String instance(Object value){events+="wrong-S";return "wrong";}
 private String statik(Object value){events+="wrong-I";return "wrong";}
 private static String statik(String value){events+="S";return value;}
 private static<T>String generic(T value){events+="wrong-G";return "wrong";}
 private String generic(CharSequence value){events+="G";return value.toString();}
 private String variable(Object value){events+="V";return "fixed";}
 private static String variable(String value,Object...extra){events+="wrong-varargs";return "wrong";}
 private String boxing(long value){events+="B";return "widen";}
 private static String boxing(Integer value){events+="wrong-box";return "wrong";}
 private String arrays(Object value){events+="wrong-array";return "wrong";}
 private static String arrays(String...values){events+="A";return values[0];}
 interface Choice{default String pickChoice(CharSequence value){events+="D";return value.toString();}static String pickChoice(Object value){events+="wrong-default";return "wrong";}default String runChoice(){return pickChoice("iface");}}
 static class DefaultImpl implements Choice{}
 static String staticContext(){return statik("static");}
 void run(){if(!instance("direct").equals("direct")||!statik("direct").equals("direct")||!generic("generic").equals("generic")||!variable("v").equals("fixed")||!boxing(3).equals("widen")||!arrays(new String[]{"array"}).equals("array"))throw new AssertionError(events);Supplier<String>first=()->instance("lambda");Supplier<String>second=()->statik("lambda");if(!first.get().equals("lambda")||!second.get().equals("lambda")||!staticContext().equals("static"))throw new AssertionError(events);}
 public static void main(String[]args){new MixedUnqualifiedCalls().run();if(!new DefaultImpl().runChoice().equals("iface")||!events.equals("ISGVBAISSD"))throw new AssertionError(events);System.out.println(events);}
}
"#,false,version);}}

#[test]
fn ambiguity_bounds_static_context_and_bound_references_cannot_fall_back_to_another_kind(){
let sources=[
r#"public class MixedUnqualifiedCalls{interface SAM<T>{T apply(T x);}static class B{}static class C{}static<T>T m(SAM<T>f){return null;}static void foo(Object x){}void foo(B x){}void foo(C x){}void bad(){foo(m(x->new B()));}}"#,
r#"import java.io.*;public class MixedUnqualifiedCalls{static void pick(CharSequence x){}void pick(Serializable x){}void bad(){pick("x");}}"#,
r#"import java.io.*;public class MixedUnqualifiedCalls{static void pick(Object x){}static class Inner{static void pick(CharSequence x){}void pick(Serializable x){}void bad(){pick("x");}}}"#,
r#"public class MixedUnqualifiedCalls{static void pick(Object x){}void pick(String x){}static void bad(){pick("x");}}"#,
r#"public class MixedUnqualifiedCalls{static<T extends Number>void pick(T x){}void pick(String x){}void bad(){pick(new Object());}}"#,
r#"public class MixedUnqualifiedCalls{static<T extends Number>void pick(T x){}void pick(String x,String y){}void bad(){pick(new Object());}}"#,
r#"public class MixedUnqualifiedCalls{static void pick(Object x){}static class Inner{static<T extends Number>void pick(T x){}void pick(String x){}void bad(){pick(new Object());}}}"#,
r#"import java.util.function.*;public class MixedUnqualifiedCalls{static void only(String x){}void bad(){Consumer<String>f=this::only;}}"#,
];for version in [8,21]{for source in sources{check(source,true,version);}}
}

#[test]
fn static_call_inside_super_lambda_does_not_capture_uninitialized_this(){for version in [8,21]{check(r#"
import java.util.function.*;
public class MixedUnqualifiedCalls {
 static class Holder{String value;void set(String value){this.value=value;}}
 static class Base{final String result;Base(Consumer<Holder>init){Holder h=new Holder();init.accept(h);this.result=h.value;}}
 static class Child extends Base{
  Child(String prefix){super(holder->fill(prefix,holder));}
  private static void fill(String prefix,Holder holder){holder.set(prefix+":ok");}
 }
 public static void main(String[]args){System.out.println(new Child("v").result);}
}
"#,false,version);}}
