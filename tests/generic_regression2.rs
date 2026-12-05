use rusty_javac::{CompilerConfig, compile};
use std::sync::atomic::{AtomicU64, Ordering};
static NEXT_TEMP_DIR: AtomicU64 = AtomicU64::new(0);
use std::{fs, path::PathBuf, process::Command, time::{SystemTime, UNIX_EPOCH}};

fn check(source: &str, reject: bool) {
    let home = std::env::var_os("JAVA_HOME").expect("JAVA_HOME is required for javac comparison");
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let root = std::env::temp_dir().join(format!("rusty-javac-generic-regression2-{}-{stamp}-{}", std::process::id(), NEXT_TEMP_DIR.fetch_add(1, Ordering::Relaxed)));
    fs::create_dir_all(&root).unwrap();
    let source_file = root.join("GenericRegression2.java");
    fs::write(&source_file, source).unwrap();
    let java = PathBuf::from(home).join("bin");
    let javac = Command::new(java.join("javac.exe")).args(["-encoding", "UTF-8", "-proc:none", "--release", "21", "-d"])
        .arg(root.join("javac")).arg(&source_file).output().unwrap();
    assert_eq!(!javac.status.success(), reject, "javac: {}", String::from_utf8_lossy(&javac.stderr));
    let mut config = CompilerConfig::new();
    config.source_files = vec![source_file.to_string_lossy().into_owned()];
    config.output_dir = root.join("rust").to_string_lossy().into_owned();
    let result = compile(config);
    if reject { assert!(result.is_err(), "invalid Java was accepted"); }
    else {
        result.unwrap_or_else(|errors| panic!("{}", errors.join("\n")));
        let run = |directory: &str| {
            let out = Command::new(java.join("java.exe")).args(["-Xverify:all", "-cp"])
                .arg(root.join(directory)).arg("GenericRegression2").output().unwrap();
            assert!(out.status.success(), "JVM: {}", String::from_utf8_lossy(&out.stderr));
            out.stdout
        };
        assert_eq!(run("rust"), run("javac"));
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn symbolic_this_keeps_declared_arguments_through_anonymous_and_interface_types() {
    check(r#"
public class GenericRegression2<T> {
    int accept(GenericRegression2<T> argument){return 7;}
    int anonymous(){return accept(new GenericRegression2<T>(){});}
    interface Iterator<E>{}
    static class Set<E>{Iterator<E> iterator(){return null;}}
    interface Map<K,V>{interface Entry<K,V>{} Set<Entry<K,V>> entrySet();}
    static class Table<K,V> implements Map<K,V>{
        public Set<Entry<K,V>> entrySet(){return null;}
        void check(){Iterator<Map.Entry<K,V>> it=entrySet().iterator();}
    }
    public static void main(String[] args){System.out.println(new GenericRegression2<String>().anonymous());}
}
"#, false);
}

#[test]
fn parameterized_super_and_class_implementations_preserve_generic_bridges() {
    check(r#"
public class GenericRegression2 {
    static class Expression{}
    static class Visitor<R,D>{R visit(Expression e,D d){return null;}}
    static class Mid<D> extends Visitor<Expression,D>{}
    static class Tail extends Mid<Expression>{Expression visit(Expression e,Expression d){return super.visit(e,d);}}
    static class Generic<T>{public void foo(T t){System.out.println(t);}}
    interface Text{void foo(String s);}
    static class TextImpl extends Generic<String> implements Text{}
    abstract static class CollectionImpl extends java.util.AbstractCollection {
        boolean same(Object argument){return super.equals(argument);}
    }
    public static void main(String[] args){
        if(new Tail().visit(new Expression(),new Expression())!=null)throw new AssertionError();
        TextImpl implementation=new TextImpl();implementation.foo("class");
        Text asInterface=implementation;asInterface.foo("interface");
    }
}
"#, false);
}

