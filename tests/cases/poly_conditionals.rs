use rusty_javac::{CompilerConfig, compile};
use std::{fs, path::PathBuf, process::Command, sync::atomic::{AtomicU64,Ordering}};
static NEXT:AtomicU64=AtomicU64::new(0);

fn check(source:&str,valid:bool,version:u32) {
    let dir=std::env::temp_dir().join(format!("javac-poly-conditional-{}-{}",std::process::id(),NEXT.fetch_add(1,Ordering::Relaxed)));
    fs::create_dir_all(&dir).unwrap();let file=dir.join("PolyConditionals.java");fs::write(&file,source).unwrap();
    let jdk=PathBuf::from(std::env::var_os("JAVA_HOME").expect("JAVA_HOME required"));
    let out=dir.join("javac");fs::create_dir_all(&out).unwrap();
    let oracle=Command::new(jdk.join("bin/javac.exe")).args(["-proc:none","--release",&version.to_string(),"-d"])
        .arg(&out).arg(&file).output().unwrap();
    assert_eq!(oracle.status.success(),valid,"oracle: {}\n{source}",String::from_utf8_lossy(&oracle.stderr));
    let mut config=CompilerConfig::new();config.java_version=version;config.source_files=vec![file.to_string_lossy().into_owned()];
    config.output_dir=dir.join("rust").to_string_lossy().into_owned();let result=compile(config);
    assert_eq!(result.is_ok(),valid,"Rust: {result:?}\n{source}");
    if valid {
        let mut logs=Vec::new();
        for compiler in ["javac","rust"] {
            let run=Command::new(jdk.join("bin/java.exe")).args(["-Xverify:all","-cp"]).arg(dir.join(compiler)).arg("PolyConditionals").output().unwrap();
            assert!(run.status.success(),"{compiler}: {}",String::from_utf8_lossy(&run.stderr));logs.push(run.stdout);
        }
        assert_eq!(logs[0],logs[1]);
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn reference_conditionals_use_declared_result_types_before_method_inference() {
    for version in [8,21] {
        for (declaration,operand,valid) in [
            ("Integer id(){return 1;}","id()",true),
            ("<X extends Integer>X id(){return null;}","id()",false),
            ("<X extends Integer>X id(){return null;}","this.<Integer>id()",false),
            ("<X extends Integer>X id(){return null;}","(Integer)id()",true),
            ("<X>Integer id(){return 1;}","id()",true),
            ("<X>X id(X value){return value;}","id(1)",false),
            ("Integer id(){return 1;}","value",false),
        ] {
            check(&format!("public class PolyConditionals{{int f(int x){{return 1;}}Object f(Object x){{return x;}}{declaration}<T extends Integer>void test(boolean flag,T value){{f(flag?{operand}:0);f(flag?0:{operand});}}public static void main(String[]args){{}}}}"),valid,version);
        }
    }
}

#[test]
fn reference_conditional_branches_preserve_null_without_premature_unboxing() {
    for version in [8,21] {
        check(r#"public class PolyConditionals {
            static <X extends Integer>X id(){return null;}
            static Object f(Object value){return value;}
            static Object g(Object value){return value;}static Object g(int value){throw new AssertionError();}
            static void test(boolean flag){Object result=f(flag?id():0);System.out.println(result);}
            public static void main(String[]args){test(true);test(false);System.out.println(g(true?id():Integer.valueOf(0)));}
        }"#,true,version);
    }
}

#[test]
fn constructor_invocations_use_the_same_conditional_applicability_rules() {
    for version in [8,21] {
        check("class DefaultBase{} public class PolyConditionals extends DefaultBase{PolyConditionals(){super();}public static void main(String[]args){new PolyConditionals();}}",true,version);
        check("class DefaultBase{} class Child extends DefaultBase{Child(){super(1);}}public class PolyConditionals{}",false,version);

        check(r#"class C{C(int x){}C(Object x){}}
            public class PolyConditionals{static<X extends Integer>X id(){return null;}
                void test(boolean flag){new C(flag?id():0);}}
        "#,false,version);
        check(r#"class Parent{Parent(int x){}Parent(Object x){}}
            class Child extends Parent{static<X extends Integer>X id(){return null;}Child(boolean flag){super(flag?id():0);}}
            public class PolyConditionals{}
        "#,false,version);
        check(r#"class C{C(int x){}C(Object x){}}
            public class PolyConditionals{static<X extends Integer>X id(){return null;}
                void test(boolean flag){new C(flag?id():0){};}}
        "#,false,version);
        check(r#"class C{final int chosen;C(Object x,Integer y){chosen=1;}C(int x,int y){chosen=2;}}
            public class PolyConditionals{static<X extends Integer>X id(){return null;}
                public static void main(String[]args){if(new C(false?id():0,1).chosen!=2)throw new AssertionError();}}
        "#,false,version);
        check(r#"class C{final int chosen;C(Object x){chosen=1;}C(int x){chosen=2;}}
            public class PolyConditionals{static<X extends Integer>X id(){return null;}
                public static void main(String[]args){if(new C(true?id():Integer.valueOf(0)).chosen!=1)throw new AssertionError();}}
        "#,true,version);
    }
}
