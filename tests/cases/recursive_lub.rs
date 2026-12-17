use rusty_javac::{CompilerConfig, compile};
use std::{fs, path::PathBuf, process::Command, sync::atomic::{AtomicU64,Ordering}};
static NEXT:AtomicU64=AtomicU64::new(0);

fn check(source:&str, valid:bool) {
    for version in [8,21] {
        let dir=std::env::temp_dir().join(format!("javac-recursive-lub-{}-{}",std::process::id(),NEXT.fetch_add(1,Ordering::Relaxed)));
        fs::create_dir_all(&dir).unwrap();let file=dir.join("RecursiveLub.java");fs::write(&file,source).unwrap();
        let jdk=PathBuf::from(std::env::var_os("JAVA_HOME").expect("JAVA_HOME required"));
        let reference=dir.join("javac");fs::create_dir_all(&reference).unwrap();
        let oracle=Command::new(jdk.join("bin/javac.exe")).args(["-proc:none","--release",&version.to_string(),"-d"])
            .arg(&reference).arg(&file).output().unwrap();
        assert_eq!(oracle.status.success(),valid,"oracle: {}",String::from_utf8_lossy(&oracle.stderr));
        let mut config=CompilerConfig::new();config.java_version=version;config.source_files=vec![file.to_string_lossy().into_owned()];
        config.output_dir=dir.join("rust").to_string_lossy().into_owned();let result=compile(config);
        assert_eq!(result.is_ok(),valid,"{result:?}");
        if valid {
            let mut logs=Vec::new();
            for classes in [&reference,&dir.join("rust")] {
                let run=Command::new(jdk.join("bin/java.exe")).args(["-Xverify:all","-cp"]).arg(classes).arg("RecursiveLub").output().unwrap();
                assert!(run.status.success(),"{}",String::from_utf8_lossy(&run.stderr));logs.push(run.stdout);
            }
            assert_eq!(logs[0],logs[1]);
        }
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn recursive_formal_bounds_support_deep_wildcard_targets() {
    check(r#"interface R<T extends R<T>>{}class A implements R<A>{}class B<T>implements R<B<T>>{}class C implements R<C>{}
        public class RecursiveLub {
            static<T>T choose(T a,T b){return a;}
            static void test(boolean flag,A a,B<String>b,C c){
                R<? extends R<? extends R<? extends R<? extends R<?>>>>> r=flag?a:b;
                r=choose(a,c);r=choose(choose(a,b),choose(b,c));System.out.println(r!=null);
            }
            public static void main(String[]args){test(true,new A(),new B<String>(),new C());}
        }"#,true);
    check("interface R<T extends R<T>>{}public class RecursiveLub{<Y extends R<Y>>void f(R<?> a){R<? extends Y>b=a;}}",false);
}

#[test]
fn recursive_numeric_common_types_retain_number_and_comparable() {
    check(r#"public class RecursiveLub {
            static class Box<T>{}static<S>S choose(S a,S b){return a;}
            static<S extends Number&Comparable<? extends Number>>void take(Box<S> value){}
            static void test(Box<Long>a,Box<Integer>b){take(choose(a,b));}
            static<T extends Number&Comparable<?>,S extends Number&Comparable<? extends T>>void dependent(Box<S> value){}
            static void second(Box<Long>a,Box<Integer>b){dependent(choose(a,b));}
            public static void main(String[]args){test(new Box<Long>(),new Box<Integer>());}
        }"#,true);
}

#[test]
fn expanding_recursive_parents_terminate_without_truncating_structural_descent() {
    check(r#"import java.util.*;public class RecursiveLub<T extends Comparable<? super T>> {
            abstract class Group<E extends Comparable<? super E>>extends ArrayList<E>implements Comparable<Group<? extends E>>{}
            abstract class Sequence<E extends Comparable<? super E>>extends TreeSet<E>implements Comparable<Sequence<? extends E>>{}
            void test(SortedSet<Group<T>>a,SortedSet<Sequence<T>>b){take(a,b);}
            <C extends Collection<T>>void take(SortedSet<? extends C>a,SortedSet<? extends C>b){}
            void nested(boolean flag,List<List<Integer>>a,List<List<Long>>b){List<? extends List<? extends Number>> value=flag?a:b;}
            public static void main(String[]args){}
        }"#,true);
}

#[test]
fn dependent_variables_use_self_bound_super_projections_and_generic_sams_compare_reflexively() {
    check(r#"public class RecursiveLub {
        interface A<T extends A<T>>{}interface B extends A<B>{}interface C extends B{}interface D<T>{}
        static<T extends A<T>,S extends T>D<T> choose(S s){return null;}
        static void test(C c){D<B> d=choose(c);choose(c);d=RecursiveLub.<B,C>choose(c);}
        interface Request<R extends Request<R,V>,V>{}interface Delta extends Request<Delta,RecursiveLub>{}
        interface Map<V>{<R extends Request<R,W>,W extends V>R take(java.util.Collection<R> values);}
        static void second(Map<Object> map,java.util.Collection<Delta> values){Delta d=map.<Delta,RecursiveLub>take(values);}
        public static void main(String[]args){}
    }"#,true);
}
