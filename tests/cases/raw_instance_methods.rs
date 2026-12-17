use rusty_javac::{compile, CompilerConfig};
use std::{fs, path::{Path, PathBuf}, process::Command, time::{SystemTime, UNIX_EPOCH}};

fn home(version: u32) -> PathBuf {
    PathBuf::from(std::env::var_os(if version == 8 { "JAVA8_HOME" } else { "JAVA_HOME" }).unwrap())
}
fn javac(source: &Path, classes: &Path, classpath: Option<&Path>, version: u32) -> std::process::Output {
    fs::create_dir_all(classes).unwrap();
    let mut command = Command::new(home(version).join("bin/javac.exe"));
    command.args(["-encoding", "UTF-8", "-proc:none", "-XDrawDiagnostics"]);
    if version == 8 { command.args(["-source", "8", "-target", "8"]); }
    else { command.args(["--release", "21"]); }
    if let Some(path) = classpath { command.arg("-classpath").arg(path); }
    command.arg("-d").arg(classes).arg(source).output().unwrap()
}
fn rust(source: &Path, classes: &Path, classpath: Option<&Path>, version: u32) -> Result<(), Vec<String>> {
    let mut config = CompilerConfig::new(); config.java_version = version;
    config.source_files = vec![source.to_string_lossy().into_owned()];
    config.output_dir = classes.to_string_lossy().into_owned();
    if let Some(path) = classpath { config.classpath = vec![path.to_string_lossy().into_owned()]; }
    compile(config)
}
const LIBRARY: &str = r#"public class RawMember<E> {
    public <U> U id(U x) { return x; }
    public <U extends Number> U n(U x) { return x; }
    public <U extends Exception> void boom() throws U {}
    public <U extends Exception> void raise(U x) throws U {}
    public static <U> U sid(U x) { return x; }
    public java.util.List<String> list() { return null; }
    public void consume(java.util.List<String> values) {}
}"#;
const CASES: &[(&str, bool)] = &[
    ("void test(RawMember c){Integer bad=c.id(1);}", false),
    ("void test(RawMember c){Integer bad=c.n(1);}", false),
    ("void test(RawMember c){Number ok=c.n(1);}", true),
    ("void test(RawMember c){java.util.List<Integer> ok=c.list();}", true),
    ("void test(RawMember c,java.util.List<Integer> values){c.consume(values);}", true),
    ("void test(RawMember<String> c){java.util.List<Integer> bad=c.list();}", false),
    ("void test(RawMember c){Object ok=c.<String>n(null);}", true),
    ("void test(RawMember c){Object ok=c.<String,Integer>n(null);}", true),
    ("void test(RawMember c){c.boom();}", false),
    ("void test(RawMember c){c.<RuntimeException>boom();}", false),
    ("void test(RawMember<String> c){c.boom();}", true),
    ("void test(RawMember c)throws java.io.IOException{c.raise(new java.io.IOException());}", false),
    ("void test(RawMember<String> c)throws java.io.IOException{c.raise(new java.io.IOException());}", true),
    ("void test(RawMember c){Integer ok=c.sid(1);}", true),
    ("void test(RawMember c){java.util.function.Function<String,String> f=c::id;}", false),
    ("void test(RawMember<String> c){java.util.function.Function<String,String> f=c::id;}", true),
    ("static<X>X test(RawMember c,X x){return c.id(x);}", false),
];

#[test]
fn raw_instance_methods_erase_fresh_variables_and_checked_throws_in_source_and_binary() {
    for version in [8, 21] {
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let root = std::env::temp_dir().join(format!("rust-raw-methods-{}-{version}-{stamp}", std::process::id()));
        fs::create_dir_all(&root).unwrap(); let library = root.join("RawMember.java");
        fs::write(&library, LIBRARY).unwrap();
        let reflib = root.join("reflib"); let rustlib = root.join("rustlib");
        assert!(javac(&library, &reflib, None, version).status.success());
        rust(&library, &rustlib, None, version).unwrap();
        for binary in [false, true] {
            let input = root.join(if binary { "Client.java" } else { "RawMember.java" });
            for (body, accepted) in CASES {
                let source = if binary { format!("class Client{{{body}}}") }
                    else { format!("{}{body}}}", LIBRARY.trim_end().trim_end_matches('}')) };
                fs::write(&input, &source).unwrap();
                let reference = javac(&input, &root.join("refcase"), binary.then_some(reflib.as_path()), version);
                assert_eq!(reference.status.success(), *accepted, "javac {version}: {source}\n{}", String::from_utf8_lossy(&reference.stderr));
                let actual = rust(&input, &root.join("rustcase"), binary.then_some(rustlib.as_path()), version);
                assert_eq!(actual.is_ok(), *accepted, "Rust {version}, binary={binary}: {source}\n{actual:?}");
            }
        }
    }
}

#[test]
fn proper_implicit_receivers_preserve_throws_inference_and_raw_results_verify() {
    let source = r#"public class RawMember<E> {
        public <U>U id(U x){return x;}
        public <U extends Number>U n(U x){return x;}
        public <U extends Exception>void boom()throws U{}
        void implicit(){boom();this.boom();}
        class Inner{void implicitOuter(){boom();}}
        public static void main(String[]args)throws Exception{
            RawMember<String> proper=new RawMember<String>();proper.implicit();
            proper.new Inner().implicitOuter();
            RawMember raw=proper;Object a=raw.id(1);Number b=raw.n(2);
            Object c=raw.<String>n(null);Object d=raw.<String,Integer>n(null);
            raw.<RuntimeException>boom();
            System.out.println(a);System.out.println(b);System.out.println(c);System.out.println(d);
            java.util.function.Function<String,String> f=proper::id;System.out.println(f.apply("proper"));
        }
    }"#;
    for version in [8, 21] {
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let root = std::env::temp_dir().join(format!("rust-raw-method-runtime-{}-{version}-{stamp}", std::process::id()));
        fs::create_dir_all(&root).unwrap();let input=root.join("RawMember.java");fs::write(&input,source).unwrap();
        let reference=javac(&input,&root.join("javac"),None,version);
        assert!(reference.status.success(),"{}",String::from_utf8_lossy(&reference.stderr));
        rust(&input,&root.join("rust"),None,version).unwrap_or_else(|e|panic!("{}",e.join("\n")));
        let run=|classes:&str|{let result=Command::new(home(version).join("bin/java.exe"))
            .args(["-Xverify:all","-cp"]).arg(root.join(classes)).arg("RawMember").output().unwrap();
            assert!(result.status.success(),"{}",String::from_utf8_lossy(&result.stderr));result.stdout};
        assert_eq!(run("rust"),run("javac"));
    }
}
