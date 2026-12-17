use rusty_javac::{compile, CompilerConfig};
use std::{fs, path::{Path, PathBuf}, process::Command, time::{SystemTime, UNIX_EPOCH}};

include!("type_variable_identity_cases.inc");

#[test]
fn constructor_site_projection_preserves_erased_descriptors_and_overload_choices() {
    let source=r#"public class VariableIdentity{
        static class Box<T>{
            final String label;
            Box(T value){label="generic:"+value;}
            Box(Integer value){label="integer:"+value;}
        }
        public static void main(String[]args){
            Box<String> first=new Box<String>("text");
            Box<String> second=new Box<String>(1);
            System.out.println(first.label);System.out.println(second.label);
        }
    }"#;
    for version in [8,21] {
        let root=temporary("constructor-site",version);let input=root.join("VariableIdentity.java");
        fs::write(&input,source).unwrap();let reference=javac(&input,&root.join("javac"),None,version);
        assert!(reference.status.success(),"{}",String::from_utf8_lossy(&reference.stderr));
        rust(&input,&root.join("rust"),None,version).unwrap_or_else(|errors|panic!("{}",errors.join("\n")));
        let run=|folder:&str|{let result=Command::new(home(version).join("bin/java.exe"))
            .args(["-Xverify:all","-cp"]).arg(root.join(folder)).arg("VariableIdentity").output().unwrap();
            assert!(result.status.success(),"{}",String::from_utf8_lossy(&result.stderr));result.stdout};
        assert_eq!(run("rust"),run("javac"));
        let invalid=source.replace("Box<String> second=", "Box<Integer> second=");
        fs::write(&input,&invalid).unwrap();
        assert!(!javac(&input,&root.join("javacbad"),None,version).status.success());
        assert!(rust(&input,&root.join("rustbad"),None,version).is_err());
    }
}

#[test]
fn invocation_targets_distinguish_outer_candidates_from_fixed_caller_variables() {
    let source=r#"public class VariableIdentity{
        interface SAM<U>{U action(U value);}
        <U>U m(SAM<U> action){return action.action(null);}
        <U extends Integer>U bounded(SAM<U> action){return action.action(null);}
        <R extends Number>void foo(R value){System.out.println("number:"+value);}
        void foo(Object value){System.out.println("object");}
        <X>X legal(X value){return m(ignored->value);}
        public static void main(String[]args){
            VariableIdentity test=new VariableIdentity();
            System.out.println(test.legal("caller"));
            test.foo(test.bounded(ignored->1));
        }
    }"#;
    for version in [8,21] {
        let root=temporary("outer-candidate",version);let input=root.join("VariableIdentity.java");
        fs::write(&input,source).unwrap();let reference=javac(&input,&root.join("javac"),None,version);
        assert!(reference.status.success(),"{}",String::from_utf8_lossy(&reference.stderr));
        rust(&input,&root.join("rust"),None,version).unwrap_or_else(|errors|panic!("{}",errors.join("\n")));
        let run=|folder:&str|{let result=Command::new(home(version).join("bin/java.exe"))
            .args(["-Xverify:all","-cp"]).arg(root.join(folder)).arg("VariableIdentity").output().unwrap();
            assert!(result.status.success(),"{}",String::from_utf8_lossy(&result.stderr));result.stdout};
        assert_eq!(run("rust"),run("javac"));
        let invalid=source.replace("m(ignored->value)","m(ignored->\"bad\")");
        fs::write(&input,&invalid).unwrap();
        assert!(!javac(&input,&root.join("javacbad"),None,version).status.success());
        assert!(rust(&input,&root.join("rustbad"),None,version).is_err());
    }
}

#[test]
fn array_stream_comparators_keep_their_targets_when_caller_variables_share_library_names() {
    for version in [8, 21] {
        for (name, source) in STREAM_CASES {
            let root=temporary(name,version);let input=root.join("Probe.java");fs::write(&input,source).unwrap();
            let reference=javac(&input,&root.join("javac"),None,version);
            assert!(reference.status.success(),"javac {version}/{name}: {}",String::from_utf8_lossy(&reference.stderr));
            rust(&input,&root.join("rust"),None,version).unwrap_or_else(|errors|panic!("{version}/{name}: {}",errors.join("\n")));
            let run=|folder:&str|{let result=Command::new(home(version).join("bin/java.exe"))
                .args(["-Xverify:all","-cp"]).arg(root.join(folder)).arg("Probe").output().unwrap();
                assert!(result.status.success(),"{version}/{name}: {}",String::from_utf8_lossy(&result.stderr));result.stdout};
            assert_eq!(run("rust"),run("javac"),"{version}/{name}");
        }
    }
}

fn home(version: u32) -> PathBuf {
    PathBuf::from(std::env::var_os(if version == 8 { "JAVA8_HOME" } else { "JAVA_HOME" }).unwrap())
}
fn temporary(name: &str, version: u32) -> PathBuf {
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let path = std::env::temp_dir().join(format!("rust-variable-id-{name}-{}-{version}-{stamp}", std::process::id()));
    fs::create_dir_all(&path).unwrap(); path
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

#[test]
fn source_declaration_variables_remain_distinct_through_shadowing_inference_and_alpha_comparison() {
    for version in [8, 21] {
        let root = temporary("source", version); let input = root.join("VariableIdentity.java");
        for (name, source, accepted) in SOURCE_CASES {
            fs::write(&input, source).unwrap();
            let reference = javac(&input, &root.join("javac"), None, version);
            assert_eq!(reference.status.success(), *accepted, "javac {version}/{name}: {}", String::from_utf8_lossy(&reference.stderr));
            let actual = rust(&input, &root.join("rust"), None, version);
            assert_eq!(actual.is_ok(), *accepted, "Rust {version}/{name}: {actual:?}");
        }
    }
}

#[test]
fn binary_declarations_reconstruct_the_same_owner_and_parameter_scopes() {
    const LIBRARY: &str = r#"package ids;public class Library<S>{
        public S field;public Library(){}public<U extends Number>Library(U x){}
        public<Z extends S>void take(Z x){}public<S>S id(S x){return x;}
        public static<A,B extends A>A choose(A a,B b){return b;}
        public class Inner{public<Z extends S>void take(Z x){}}
        public static class Base{public<X extends Number>X id(X x){return x;}}
        public static class Dependent<S,E extends S>{public E value;public<S extends Number>E id(){return value;}}
    }"#;
    for version in [8, 21] {
        let root = temporary("binary", version); let library = root.join("Library.java");
        fs::write(&library, LIBRARY).unwrap();let reflib = root.join("reflib");let rustlib = root.join("rustlib");
        let reference = javac(&library, &reflib, None, version);
        assert!(reference.status.success(), "{}", String::from_utf8_lossy(&reference.stderr));
        rust(&library, &rustlib, None, version).unwrap();
        let input = root.join("VariableIdentity.java");
        for (name, source, accepted) in BINARY_CASES {
            fs::write(&input, source).unwrap();
            let reference = javac(&input, &root.join("javac"), Some(&reflib), version);
            assert_eq!(reference.status.success(), *accepted, "javac {version}/{name}: {}", String::from_utf8_lossy(&reference.stderr));
            // Both native and Rust-produced Signature attributes must resolve
            // the enclosing declaration without borrowing names from Client.
            for classpath in [&reflib, &rustlib] {
                let actual = rust(&input, &root.join("rust"), Some(classpath), version);
                assert_eq!(actual.is_ok(), *accepted, "Rust {version}/{name}, library={classpath:?}: {actual:?}");
            }
        }
    }
}

#[test]
fn canonical_declaration_ids_keep_source_names_in_jvm_signatures() {
    const SOURCE: &str = r#"public class VariableIdentity<S>{
        S field;<T>T id(T value){return value;}
        static<T>T helper(T value){return value;}
        public static void main(String[]args)throws Exception{
            VariableIdentity<String> object=new VariableIdentity<String>();
            String first=object.id("first");Integer second=object.id(2);
            System.out.println(first);System.out.println(second);
            System.out.println(helper(helper("nested")));
            System.out.println(VariableIdentity.class.getTypeParameters()[0].getName());
            System.out.println(VariableIdentity.class.getDeclaredMethod("id",Object.class).getTypeParameters()[0].getName());
            System.out.println(VariableIdentity.class.getDeclaredField("field").getGenericType().getTypeName());
        }
    }"#;
    for version in [8, 21] {
        let root=temporary("runtime",version);let input=root.join("VariableIdentity.java");fs::write(&input,SOURCE).unwrap();
        let reference=javac(&input,&root.join("javac"),None,version);
        assert!(reference.status.success(),"{}",String::from_utf8_lossy(&reference.stderr));
        rust(&input,&root.join("rust"),None,version).unwrap_or_else(|errors|panic!("{}",errors.join("\n")));
        let run=|folder:&str|{let result=Command::new(home(version).join("bin/java.exe"))
            .args(["-Xverify:all","-cp"]).arg(root.join(folder)).arg("VariableIdentity").output().unwrap();
            assert!(result.status.success(),"{}",String::from_utf8_lossy(&result.stderr));result.stdout};
        assert_eq!(run("rust"),run("javac"));
    }
}


#[test]
fn raw_inherited_declarations_are_compared_after_erasure() {
    let positives=[
        r#"public class VariableIdentity {
            static class Raw extends java.util.ArrayList {}
            public static void main(String[]args){Raw value=new Raw();value.add("raw");System.out.println(value.get(0));}
        }"#,
        r#"public class VariableIdentity {
            interface Contract<X extends Number>{void accept(X value);<U extends X>U identity(U value);<U extends X>void unused();}
            static class Base<S extends Number> implements Contract<S>{
                public void accept(S value){System.out.println(value);}
                public<U extends S>U identity(U value){return value;}
                public<U extends S>void unused(){}
            }
            static class Raw extends Base {}
            public static void main(String[]args){Raw value=new Raw();value.accept(1);System.out.println(value.identity(2));}
        }"#,
        r#"interface RecursiveComparable<T extends RecursiveComparable<T>>{int compareTo(T value);}
        abstract class RecursiveBase<E extends RecursiveBase<E>>implements RecursiveComparable<E>{public int compareTo(E value){return 17;}}
        class RawConcrete extends RecursiveBase{}
        public class VariableIdentity{public static void main(String[]args){RecursiveComparable value=new RawConcrete();System.out.println(value.compareTo(new RawConcrete()));}}"#,
    ];
    let negatives=[
        "interface Contract<T>{void accept(T value);}class Parent{public void accept(String value){}}class VariableIdentity extends Parent implements Contract{}",
        "interface Contract<T>{void accept(T value);}class Parent<S>{public void accept(S value){}}class VariableIdentity extends Parent<String> implements Contract{}",
        "class Parent<S>{public<U extends S>void unused(){}}class VariableIdentity extends Parent<Number>{@Override public<U extends Integer>void unused(){}}",
    ];
    for version in [8,21] {
        for (index,source)in positives.iter().enumerate(){
            let root=temporary(&format!("raw-inherited-{index}"),version);let input=root.join("VariableIdentity.java");
            fs::write(&input,source).unwrap();let reference=javac(&input,&root.join("javac"),None,version);
            assert!(reference.status.success(),"{}",String::from_utf8_lossy(&reference.stderr));
            rust(&input,&root.join("rust"),None,version).unwrap_or_else(|errors|panic!("{source}\n{}",errors.join("\n")));
            let run=|folder:&str|{let result=Command::new(home(version).join("bin/java.exe"))
                .args(["-Xverify:all","-cp"]).arg(root.join(folder)).arg("VariableIdentity").output().unwrap();
                assert!(result.status.success(),"{}",String::from_utf8_lossy(&result.stderr));result.stdout};
            assert_eq!(run("rust"),run("javac"));
        }
        for (index,source)in negatives.iter().enumerate(){
            let root=temporary(&format!("raw-inherited-bad-{index}"),version);let input=root.join("VariableIdentity.java");
            fs::write(&input,source).unwrap();assert!(!javac(&input,&root.join("javac"),None,version).status.success());
            assert!(rust(&input,&root.join("rust"),None,version).is_err(),"{source}");
        }
    }
}
