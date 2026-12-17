use rusty_javac::{CompilerConfig, compile};
use std::sync::atomic::{AtomicU64, Ordering};
static NEXT_TEMP_DIR: AtomicU64 = AtomicU64::new(0);
use std::{fs, path::PathBuf, process::Command, time::{SystemTime, UNIX_EPOCH}};

fn check(source: &str, reject: bool, version: u32) {
    let home = std::env::var_os("JAVA_HOME").expect("JAVA_HOME is required for javac comparison");
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let root = std::env::temp_dir().join(format!("rusty-javac-functional-specificity-{}-{stamp}-{}", std::process::id(), NEXT_TEMP_DIR.fetch_add(1, Ordering::Relaxed)));
    fs::create_dir_all(&root).unwrap();
    let source_file = root.join("FunctionalSpecificity.java");
    fs::write(&source_file, source).unwrap();
    let java = PathBuf::from(home).join("bin");
    let javac = Command::new(java.join("javac.exe")).args(["-encoding", "UTF-8", "-proc:none", "--release", &version.to_string(), "-d"])
        .arg(root.join("javac")).arg(&source_file).output().unwrap();
    assert_eq!(!javac.status.success(), reject, "javac: {}", String::from_utf8_lossy(&javac.stderr));
    let mut config = CompilerConfig::new();
    config.java_version = version;
    config.source_files = vec![source_file.to_string_lossy().into_owned()];
    config.output_dir = root.join("rust").to_string_lossy().into_owned();
    let result = compile(config);
    if reject { assert!(result.is_err(), "invalid Java was accepted"); }
    else {
        result.unwrap_or_else(|errors| panic!("{}", errors.join("\n")));
        let run = |directory: &str| {
            let out = Command::new(java.join("java.exe")).args(["-Xverify:all", "-cp"])
                .arg(root.join(directory)).arg("FunctionalSpecificity").output().unwrap();
            assert!(out.status.success(), "JVM: {}", String::from_utf8_lossy(&out.stderr));
            out.stdout
        };
        assert_eq!(run("rust"), run("javac"));
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn primitive_and_reference_results_select_matching_functional_returns() {
    for version in [8, 21] {
        check(r#"
public class FunctionalSpecificity {
    interface IntValue{int get();}interface BoxValue{Integer get();}
    static String select(IntValue value){return "primitive:"+value.get();}
    static String select(BoxValue value){return "boxed:"+value.get();}
    static Integer boxed(){return 11;}
    public static void main(String[] args){
        System.out.println(select(()->23));System.out.println(select(()->Integer.valueOf(17)));
        System.out.println(select(()->{return 13;}));System.out.println(select(()->{return Integer.valueOf(29);}));
        System.out.println(select("abc"::length));System.out.println(select(FunctionalSpecificity::boxed));
        System.out.println(select((()->23)));System.out.println(select(true?()->23:"abc"::length));
        System.out.println(select(false?FunctionalSpecificity::boxed:()->Integer.valueOf(19)));
    }
}
"#,false,version);
    }
}

#[test]
fn explicit_parameters_allow_wildcard_ground_function_comparisons() {
    for version in [8, 21] {
        check(r#"
public class FunctionalSpecificity {
    interface Pred<T>{boolean test(T value);}interface Fun<T,R>{R apply(T value);}
    static String select(Pred<? super Integer> value){return "primitive";}
    static String select(Fun<Integer,Boolean> value){return "boxed";}
    public static void main(String[] args){
        System.out.println(select((Integer value)->true));System.out.println(select((Integer value)->Boolean.TRUE));
    }
}
"#,false,version);
    }
}

#[test]
fn wildcard_captures_in_function_returns_remain_invariant() {
    for version in [8, 21] {
        check(r#"
class FunctionalSpecificity {
    interface A<T>{}interface B<T>extends A<T>{}
    interface F1<S>{A<S> apply();}interface F2<S>{B<S> apply();}
    static void select(F1<? extends Number> value){}static void select(F2<? extends Number> value){}
    void test(){select(()->null);}
}
"#,true,version);
        check(r#"
class FunctionalSpecificity {
    interface Pred<T>{boolean test(T value);}interface Fun<T,R>{R apply(T value);}
    static void select(Pred<? super Integer> value){}static void select(Fun<Integer,Boolean> value){}
    void test(){select(value->true);}
}
"#,true,version);
        check(r#"
class FunctionalSpecificity {
    interface Pred<T>{boolean test(T value);}interface Fun<T,R>{R apply(T value);}
    static void select(Pred<? extends Integer> value){}static void select(Fun<Integer,Boolean> value){}
    void test(){select((Integer value)->true);}
}
"#,true,version);
        check(r#"
class FunctionalSpecificity {
    interface IntValue{int get();}interface BoxValue{Integer get();}
    static void select(IntValue value){}static void select(BoxValue value){}
    void test(boolean condition){select(condition?()->23:()->Integer.valueOf(17));}
}
"#,true,version);
    }
}
