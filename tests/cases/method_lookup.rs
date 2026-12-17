use rusty_javac::{CompilerConfig, compile};
use std::{fs, path::PathBuf, process::Command, sync::atomic::{AtomicU64, Ordering}};

static NEXT: AtomicU64 = AtomicU64::new(0);

fn check(source: &str, version: u32, valid: bool) {
    let root = std::env::temp_dir().join(format!("javac-method-lookup-{}-{}-{}",
        std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos(),
        NEXT.fetch_add(1, Ordering::Relaxed)));
    fs::create_dir_all(&root).unwrap();
    let source_file = root.join("MethodLookup.java");
    fs::write(&source_file, source).unwrap();
    let java = PathBuf::from(std::env::var_os("JAVA_HOME").expect("JAVA_HOME required")).join("bin");
    let javac = Command::new(java.join("javac.exe")).args(["--release", &version.to_string(), "-proc:none", "-d"])
        .arg(root.join("javac")).arg(&source_file).output().unwrap();
    assert_eq!(javac.status.success(), valid, "oracle: {}\n{source}", String::from_utf8_lossy(&javac.stderr));
    let mut config = CompilerConfig::new();
    config.java_version = version;
    config.source_files = vec![source_file.to_string_lossy().into_owned()];
    config.output_dir = root.join("rust").to_string_lossy().into_owned();
    let result = compile(config);
    assert_eq!(result.is_ok(), valid, "Rust result: {result:?}\n{source}");
    if valid {
        for compiler in ["javac", "rust"] {
            let run = Command::new(java.join("java.exe")).args(["-Xverify:all", "-cp"])
                .arg(root.join(compiler)).arg("MethodLookup").output().unwrap();
            assert!(run.status.success(), "{compiler}: {}", String::from_utf8_lossy(&run.stderr));
        }
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn lexical_lookup_stops_at_a_member_name_and_private_methods_are_not_inherited() {
    for version in [8,21] {
        check("class MethodLookup {void f(String x){} class Inner {void f(Integer x){} void g(){f(\"bad\");}}}", version, false);
        check("class MethodLookup {void f(int x,int y){} class Inner {void f(Object x,int y){} void f(int x,Object y){} void g(){f(1,1);}}}", version, false);
        check(r#"public class MethodLookup {
            String f(String s){return s;}
            class Parent {private Integer f(Integer i){return i;}}
            class Child extends Parent {String g(){return f("outer");}}
            class Own {String f(String s){return "inner";}String g(){return f("unused");}}
            public static void main(String[]args){MethodLookup o=new MethodLookup();
                if(!o.new Child().g().equals("outer")||!o.new Own().g().equals("inner"))throw new AssertionError();}
        }"#, version, true);
    }
}

#[test]
fn overridden_arrays_do_not_retain_varargs_from_hidden_declarations() {
    for version in [8,21] {
        check("class P{void f(int...x){}}class C extends P{void f(int[]x){}}class MethodLookup{void g(){new C().f(1);}}", version, false);
        // javac retains the superclass static candidate for varargs invocation.
        check(r#"class P{static int f(int...x){return x.length;}}class C extends P{static int f(int[]x){return x[0];}}
            public class MethodLookup{public static void main(String[]args){
                if(C.f(1,2)!=1||C.f(new int[]{7})!=7)throw new AssertionError();}}"#, version, true);
        check(r#"class P{int f(int...x){return x.length;}}class C extends P{int f(int[]x){return x[0];}}
            public class MethodLookup{public static void main(String[]args){
                if(new C().f(new int[]{7})!=7||new P().f(1,2)!=2)throw new AssertionError();}}"#, version, true);
    }
}

#[test]
fn private_interface_references_require_the_declaring_interface_type() {
    check("class MethodLookup {interface I{private void f(){}}Runnable g(){return (new I(){})::f;}}", 21, false);
    check(r#"public class MethodLookup {
        static int calls;interface I{private void f(){calls++;}}
        public static void main(String[]args){Runnable r=((I)new I(){})::f;r.run();if(calls!=1)throw new AssertionError();}
    }"#, 21, true);
}

#[test]
fn generic_declarations_compare_all_bounds_after_renaming_type_parameters() {
    for version in [8,21] {
        check("interface A{}interface B{}class MethodLookup{<T extends A&B>void f(T x){}<U extends B&A>void f(U x){}}",version,false);
        check("interface A{}interface B{}class MethodLookup{<T extends A&B>void f(T[] x){}<U extends B&A>void f(U[] x){}}",version,false);
        check("interface A{}interface B{}class MethodLookup{<T extends A&B,U extends T>void f(U x){}<V extends B&A,W extends V>void f(W x){}}",version,false);
        check(r#"interface A{}interface B{}public class MethodLookup {
            <T extends A>void f(T x){}<U extends B>void f(U x){}
            <T extends A&B>void g(T x){}<U extends B&A>void g(U x,int y){}
            public static void main(String[]args){}
        }"#,version,true);
    }
}

#[test]
fn wildcard_bounds_do_not_use_unchecked_raw_conversions_as_subtyping() {
    for version in [8,21] {
        for (expected,actual,valid) in [
            ("Class<?>","Class",true),
            ("Class<? extends Object>","Class",true),
            ("Class<? extends Number>","Class",true),
            ("Class<String>","Class",true),
            ("Class<? extends Class<?>>","Class<? extends Class>",false),
            ("Class<? extends Class<String>>","Class<? extends Class>",false),
            ("Class<? super Class<?>>","Class<? super Class>",true),
            ("Class<? super Class>","Class<? super Class<?>>",false),
            ("Class<? extends Class<?>>","Class<Class<String>>",true),
            ("Class<? extends Class<String>[]>","Class<? extends Class[]>",false),
        ] {
            check(&format!("public class MethodLookup{{void f({actual} a){{{expected} b=a;}}public static void main(String[]args){{}}}}"),version,valid);
        }
        check("class MethodLookup{void f(){Class<? extends Class<MethodLookup>> x=MethodLookup.class.getClass();}}",version,false);
        check("public class MethodLookup{void f(){Class<? extends Class> x=MethodLookup.class.getClass();}public static void main(String[]args){}}",version,true);
    }
}

#[test]
fn overload_resolution_uses_invocation_phases_before_parameter_specificity() {
    for version in [8,21] {
        check("class MethodLookup{static void f(int a,Integer b){}static void f(Integer a,double b){}void g(){f(5,5);}}",version,false);
        check("class MethodLookup{void f(int a,Object b){}void f(long a,Integer b){}void g(){f(5,5);}}",version,false);
        check(r#"public class MethodLookup {
            static int a(Object x){return 1;}static int a(long x){return 2;}
            static int b(Object x){return 3;}static int b(int x){return 4;}
            static int c(int x){return 5;}static int c(long x){return 6;}
            static int d(Integer x){return 7;}static int d(Number x){return 8;}
            static int e(Object x){return 9;}static int e(int...x){return 10;}
            static int h(Integer x,String y){return 11;}static int h(Object x,int y){return 12;}
            public static void main(String[]args){Integer value=5;
                if(a(5)!=2||b(value)!=3||c(value)!=5||d(5)!=7||e(5)!=9||h(1,2)!=12)throw new AssertionError();}
        }"#,version,true);
    }
}

#[test]
fn conditional_common_bounds_keep_the_named_type_variable() {
    for version in [8,21] {
        check(r#"public class MethodLookup<T> {
            <U extends T,V extends T>T f(boolean flag,U a,V b){T value=flag?a:b;return flag?a:b;}
            static <T,U extends T,V extends T>T g(boolean flag,U a,V b){T value=flag?a:b;return value;}
            interface Box<X>{}
            static <T,U extends T,V extends T>Box<? extends T> h(boolean flag,Box<U>a,Box<V>b){return flag?a:b;}
            public static void main(String[]args){if(!MethodLookup.<String,String,String>g(true,"left","right").equals("left"))throw new AssertionError();}
        }"#,version,true);
        check("class MethodLookup{<T,U,V>T f(boolean flag,U a,V b){T value=flag?a:b;return value;}}",version,false);
    }
}

#[test]
fn varargs_specificity_compares_expanded_components_including_the_empty_tail() {
    for version in [8,21] {
        check(r#"public class MethodLookup {
            static int value(int...x){return 1;}static int value(double...x){return 2;}
            static class C{int chosen;C(int...x){chosen=1;}C(double...x){chosen=2;}}
            public static void main(String[]args){java.util.function.IntBinaryOperator f=MethodLookup::value;
                if(value()!=1||value(1,2)!=1||value(1.5)!=2||f.applyAsInt(1,2)!=1
                    ||new C().chosen!=1||new C(1,2).chosen!=1)throw new AssertionError();}
        }"#,version,true);
        check("class MethodLookup{static void f(String x,Object...rest){}static void f(Object x,String...rest){}void g(){f(\"x\");}}",version,false);
        check("class MethodLookup{static void f(int...x){}static void f(Object...x){}void g(){f(1);}}",version,false);
    }
}
