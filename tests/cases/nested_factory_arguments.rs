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
        "rusty-javac-nested-factory-arguments-{}-{stamp}-{}",
        std::process::id(),
        NEXT_TEMP_DIR.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&root).unwrap();
    let source_file = root.join("NestedFactoryArguments.java");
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
        assert!(result.is_err(), "invalid Java was accepted: {source}");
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
                .arg("NestedFactoryArguments")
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
fn assignment_targets_reach_nested_factories_after_non_generic_inputs() {
 for version in [8,21] { check(r#"
public class NestedFactoryArguments {
 static String events="";
 static class Box<T> {
  static<T>Box<T>of(Object hint){events+="F";return new Box<T>();}
  static<T>Box<T>of(Class<T>hint){events+="A";return new Box<T>();}
  static<T>Box<T>empty(){events+="E";return new Box<T>();}
  static<T>Box<T>choose(Object hint){events+="O";return new Box<T>();}
  static<T>Box<T>choose(CharSequence hint){events+="S";return new Box<T>();}
 }
 @SuppressWarnings("unchecked") static<T>T create(Box<T>b,Object context){events+="C";return (T)context;}
 static<X>X identity(X value){events+="I";return value;}
 static<T>T local(Object hint,Object context){T instance=create(Box.of(hint),context);return instance;}
 static<Q>Q renamed(Object hint,Object context){return create(Box.of(hint),context);}
 static<T>T nested(Object hint,Object context){return create(identity(Box.of(hint)),context);}
 static<T>T empty(Object context){return create(Box.empty(),context);}
 static<T>T overloaded(Object hint,Object context){return create(Box.choose(hint),context);}
 static<T>T specific(Object context){return create(Box.choose("narrow"),context);}
 static<T>T explicit(Object context){return create(Box.<T>of("explicit"),context);}
 static<T>T anchored(Class<T>type,Object context){return create(Box.of(type),context);}
 static<T extends Number>T bounded(Object context){return create(Box.of("number"),context);}
 public static void main(String[]args){
  String a=local("hint","local"),b=renamed("hint","renamed"),c=nested("hint","nested"),d=empty("empty"),e=explicit("explicit"),f=anchored(String.class,"anchored");Integer n=bounded(42);String o=overloaded("hint","object"),z=specific("specific");
  if(!a.equals("local")||!b.equals("renamed")||!c.equals("nested")||!d.equals("empty")||!e.equals("explicit")||!f.equals("anchored")||n!=42||!o.equals("object")||!z.equals("specific")||!events.equals("FCFCFICECFCACFCOCSC"))throw new AssertionError(events);
  System.out.println(a+":"+b+":"+c+":"+d+":"+e+":"+f+":"+n+":"+events);
 }
}
"#,false,version); }
}

#[test]
fn fixed_inputs_explicit_arguments_bounds_and_receivers_remain_rigid() {
 let cases=[
 r#"public class NestedFactoryArguments{static class B<T>{static<T>B<T>of(Object c){return null;}static B<String>of(CharSequence c){return null;}}static<T>T create(B<T>b,Object c){return null;}static<T>T bad(Object c){return create(B.of("narrow"),c);}}"#,
 r#"public class NestedFactoryArguments{static class B<T>{static<T>B<T>of(Class<T>c){return null;}}static<T>T create(B<T>b,Object c){return null;}static<T>T bad(Object c){return create(B.of(String.class),c);}}"#,
 r#"public class NestedFactoryArguments{static class B<T>{static<T>B<T>of(Object c){return null;}}static<T>T create(B<T>b,Object c){return null;}static<T>T bad(Object c){return create(B.<String>of(c),c);}}"#,
 r#"public class NestedFactoryArguments{static class B<T>{}static B<String>fixed(Object c){return null;}static<T>T create(B<T>b,Object c){return null;}static<T>T bad(Object c){return create(fixed(c),c);}}"#,
 r#"public class NestedFactoryArguments<T>{static class B<T>{}static<T>T create(B<T>b,Object c){return null;}<Q>Q bad(B<T>b,Object c){return create(b,c);}}"#,
 r#"import java.util.function.*;public class NestedFactoryArguments{static class B<T>{static<T>B<T>of(Object c){return null;}T get(Supplier<T>s){return null;}}static<T>T bad(Supplier<T>s){return B.of("hint").get(s);}}"#,
 r#"public class NestedFactoryArguments{static class B<T>{static<T extends Number>B<T>of(Object c){return null;}}static<T>T create(B<T>b,Object c){return null;}static String bad(Object c){return create(B.of(c),c);}}"#,
 r#"public class NestedFactoryArguments{static class B<T>{static<T>B<T>of(Object c){return null;}}static<T>T create(B<T>b,Object c){return null;}static<T>T bad(Object c){return NestedFactoryArguments.<String>create(B.of(c),c);}}"#,
 r#"public class NestedFactoryArguments{static class B<T>{}static<T>T create(B<T>b,Object c){return null;}static<T>T bad(B<? extends Number>b,Object c){return create(b,c);}}"#,
 r#"import java.util.*;import java.util.function.*;public class NestedFactoryArguments{static<X>Collection<X>bad(Supplier<ArrayList<String>>s){return make(s);}static<T,C extends Collection<T>>C make(Supplier<C>s){return s.get();}}"#,
 ];
 for version in [8,21] { for source in cases { check(source,true,version); } }
}

#[test]
fn captured_wildcard_and_raw_arguments_keep_their_original_constraints() {
 for version in [8,21] { check(r#"
public class NestedFactoryArguments {
 static class Box<T>{final T value;Box(T value){this.value=value;}}
 static<X>X identity(X value){return value;}
 static<T>T first(Box<? extends T>box){return box.value;}
 static<T>T captured(Box<? extends T>box){return first(identity(box));}
 @SuppressWarnings("unchecked") static<T>T create(Box<T>box,Object context){return (T)context;}
 @SuppressWarnings({"rawtypes","unchecked"})static Object raw(Box box,Object context){return create(box,context);}
 public static void main(String[]args){Box<Integer>box=new Box<Integer>(17);Number value=captured(box);String text=(String)raw(new Box<String>("ignored"),"raw");if(value.intValue()!=17||!text.equals("raw"))throw new AssertionError();System.out.println(value+":"+text);}
}
"#,false,version); }
}
