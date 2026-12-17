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
        "rusty-javac-joint-factory-targets-{}-{stamp}-{}",
        std::process::id(),
        NEXT_TEMP_DIR.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&root).unwrap();
    let source_file = root.join("JointFactoryTargets.java");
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
                .arg("JointFactoryTargets")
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
fn nested_zero_input_factories_link_result_variables_to_rigid_caller_inputs() {
    for version in [8, 21] {
        check(
            r#"
import java.util.function.*;
public class JointFactoryTargets {
 static String selected="";
 static class Member<V>{V value;Member(V value){this.value=value;}}
 static<Q>Function<Q,Q> customIdentity(){return Function.identity();}
 static class Members<Z>{Z sample;Members(Z sample){this.sample=sample;}
  Member<Z> add(){return from(Function.identity());}Member<Z> custom(){return from(customIdentity());}
  Member<Z> supplied(){return from(()->sample);}Member<Z> value(){return from(sample);}
  <V>Member<V>from(V value){selected+="V";return new Member<V>(value);}
  <V>Member<V>from(Supplier<V>supplier){selected+="S";return new Member<V>(supplier.get());}
  <V>Member<V>from(Function<Z,V>extractor){selected+="F";return new Member<V>(extractor.apply(sample));}
 }
 public static void main(String[]args){Members<String>m=new Members<String>("caller");if(!m.add().value.equals("caller")||!m.custom().value.equals("caller")||!m.supplied().value.equals("caller")||!m.value().value.equals("caller"))throw new AssertionError();Members<Integer>n=new Members<Integer>(42);if(n.add().value!=42||!selected.equals("FFSVF"))throw new AssertionError(selected);System.out.println(selected);}
}
"#,
            false,
            version,
        );
    }
}
#[test]
fn wildcard_target_bounds_reach_nested_invariant_factory_results() {
    for version in [8, 21] {
        check(
            r#"
import java.util.*;import java.util.function.*;
public class JointFactoryTargets<E> {
 static String events="";static class Members<T>{}
 static<E>Consumer<Members<E>> other(){return m->events+="B";}
 static<E>Consumer<Members<E>>customized(Consumer<Members<E>>members,boolean enabled){return enabled?members.andThen(other()):members;}
 static<T>Supplier<List<T>>lists(){return ()->new ArrayList<T>();}
 static<X>Supplier<? extends List<X>>upper(){return lists();}static<X>Supplier<? super List<X>>lower(){return lists();}
 public static void main(String[]args){Consumer<Members<String>>first=m->events+="A";JointFactoryTargets.<String>customized(first,true).accept(new Members<String>());JointFactoryTargets.<String>customized(first,false).accept(new Members<String>());if(!events.equals("ABA")||!JointFactoryTargets.<String>upper().get().isEmpty()||!((List<?>)JointFactoryTargets.<Integer>lower().get()).isEmpty())throw new AssertionError(events);System.out.println(events);}
}
"#,
            false,
            version,
        );
    }
}
#[test]
fn linked_factory_targets_preserve_caller_identity_bounds_and_nested_invariance() {
    for version in [8, 21] {
        for source in [
            r#"import java.util.function.*;public class JointFactoryTargets{<X>Function<X,String>bad(){return Function.identity();}}"#,
            r#"import java.util.function.*;public class JointFactoryTargets{<X>Function<X,X>bad(){return Function.<String>identity();}}"#,
            r#"import java.util.function.*;public class JointFactoryTargets{static<T extends Number>Function<T,T>number(){return Function.identity();}<X>Function<X,X>bad(){return number();}}"#,
            r#"import java.util.*;import java.util.function.*;public class JointFactoryTargets{static<T>Supplier<List<T>>lists(){return null;}<X>Supplier<List<? super X>>bad(){return lists();}}"#,
            r#"import java.util.*;import java.util.function.*;public class JointFactoryTargets{static<T>Supplier<List<T>>lists(){return null;}<X>Supplier<List<? extends X>>bad(){return lists();}}"#,
            r#"import java.util.*;import java.util.function.*;public class JointFactoryTargets{static Supplier<List<String>>fixed(){return null;}<X>Supplier<? extends List<X>>bad(){return fixed();}}"#,
            r#"import java.util.function.*;public class JointFactoryTargets{static class Members<T>{}static<T extends Number>Consumer<Members<T>>other(){return null;}<X>Consumer<Members<X>>bad(Consumer<Members<X>>c){return c.andThen(other());}}"#,
            r#"import java.util.*;import java.util.function.*;public class JointFactoryTargets{static<X>Collection<X>bad(Supplier<ArrayList<String>>s){return make(s);}static<T,C extends Collection<T>>C make(Supplier<C>s){return s.get();}}"#,
        ] {
            check(source, true, version);
        }
    }
}
