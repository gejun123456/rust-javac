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
        "rusty-javac-generic-lub-interfaces-{}-{stamp}-{}",
        std::process::id(),
        NEXT_TEMP_DIR.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&root).unwrap();
    let source_file = root.join("GenericLubInterfaces.java");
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
                std::env::var_os("JAVA8_HOME").map(PathBuf::from)
                    .map(|home| home.join("bin/java.exe")).unwrap_or_else(|| java.join("java.exe"))
            } else { java.join("java.exe") };
            let out = Command::new(runtime)
                .args(["-Xverify:all", "-cp"])
                .arg(root.join(directory))
                .arg("GenericLubInterfaces")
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
fn class_equalities_keep_the_minimal_common_interface() {
    for version in [8,21] {
        check(r#"import java.util.*;import java.util.function.*;
public class GenericLubInterfaces {
 interface I { int value(); } interface J extends I {} static class V implements J { public int value(){return 7;} }
 interface R { default<T> R and(Class<T> type,T value){System.out.println(type.getSimpleName());return this;} }
 static class Callbacks<C,A> { Collection<? extends C> fs; Callbacks(Collection<? extends C> fs){this.fs=fs;} void invoke(Consumer<C> f){for(C c:fs)f.accept(c);} }
 static<C,A> Callbacks<C,A> callbacks(Class<C> type,Collection<? extends C> fs,A arg,Object...more){return new Callbacks<C,A>(fs);}
 static<F> void invokeAll(List<Consumer<F>> fs,F factory){callbacks(Consumer.class,fs,factory).invoke(c->c.accept(factory));}
 public static void main(String[]args){R r=new R(){};J value=new V();r=r.and(J.class,value);r=r.and(I.class,value);List<Consumer<String>> list=new ArrayList<Consumer<String>>();list.add(s->System.out.println(s));invokeAll(list,"called");}
}"#,false,version);
    }
}

#[test]
fn interface_lub_keeps_other_interfaces_and_real_class_bounds() {
    for version in [8,21] {
        check(r#"public class GenericLubInterfaces {
 interface I {int value();} interface K {int other();}
 static class Base {int base(){return 5;}}
 static class A extends Base implements I,K {public int value(){return 2;} public int other(){return 3;}}
 static class B extends Base implements I,K {public int value(){return 7;} public int other(){return 11;}}
 static<T>T pick(T a,T b){return a;}
 public static void main(String[]args){System.out.println(pick(new A(),new B()).value());System.out.println(pick(new A(),new B()).other());System.out.println(pick(new A(),new B()).base());}
}"#,false,version);
    }
}

#[test]
fn interface_lub_does_not_weaken_invariant_or_caller_constraints() {
    for version in [8,21] {
        for source in [
            "class GenericLubInterfaces{interface I{}interface J extends I{} static<T>void take(Class<T> c,T value){}void bad(I value){take(J.class,value);}}",
            "class GenericLubInterfaces{interface I{}interface J extends I{} static<T>void take(Class<T> a,Class<T> b){}void bad(){take(I.class,J.class);}}",
            "class GenericLubInterfaces{static<A,B extends A>A choose(A a,B b){return b;}static<X>X bad(X x){return choose(x,1);}}",
            "class GenericLubInterfaces{static<A,B extends A>A choose(A a,B b){return b;}static<A>A bad(A x){return choose(x,1);}}",
        ] {check(source,true,version);}
    }
}

#[test]
fn array_common_interfaces_keep_valid_descriptors_and_stack_maps() {
    for version in [8,21] {
        check(r#"import java.io.Serializable;public class GenericLubInterfaces {
 static<T>T pick(T a,T b){return a;}
 static<T>void accept(Class<T> c,T a,T b){System.out.println(c.getSimpleName());}
 public static void main(String[]args){
  Cloneable c=pick(new int[]{1},new long[]{2});Serializable s=pick(new int[]{3},new long[]{4});
  Object[] r=pick(new String[]{"s"},new Integer[]{5});
  accept(Cloneable.class,new int[1],new long[2]);accept(Serializable.class,new int[1],new long[2]);
  Object branch=args.length==0?pick(new int[1],new long[2]):new String[3];
  System.out.println(c.getClass().isArray());System.out.println(s.getClass().isArray());System.out.println(r.length);System.out.println(branch.getClass().isArray());
 }
}"#,false,version);
    }
}
