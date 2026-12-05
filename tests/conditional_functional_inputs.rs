use rusty_javac::{CompilerConfig, compile};
use std::{
    fs,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

static NEXT: AtomicU64 = AtomicU64::new(0);

fn check(source: &str, reject: bool, version: u32) {
    check_runtime(source, reject, version, None);
}

fn check_runtime(source: &str, reject: bool, version: u32, failure: Option<&str>) {
    let home = std::env::var_os(if version == 8 {
        "JAVA8_HOME"
    } else {
        "JAVA_HOME"
    })
    .unwrap();
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "rusty-conditional-inputs-{}-{stamp}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(root.join("javac")).unwrap();
    let file = root.join("ConditionalInputs.java");
    fs::write(&file, source).unwrap();
    let bin = PathBuf::from(home).join("bin");
    let mut command = Command::new(bin.join("javac.exe"));
    command.args(["-encoding", "UTF-8", "-proc:none"]);
    if version == 8 {
        command.args(["-source", "8", "-target", "8"]);
    } else {
        command.args(["--release", &version.to_string()]);
    }
    let reference = command
        .arg("-d")
        .arg(root.join("javac"))
        .arg(&file)
        .output()
        .unwrap();
    assert_eq!(
        !reference.status.success(),
        reject,
        "source: {source}\njavac: {}",
        String::from_utf8_lossy(&reference.stderr)
    );
    let mut config = CompilerConfig::new();
    config.java_version = version;
    config.source_files = vec![file.to_string_lossy().into_owned()];
    config.output_dir = root.join("rust").to_string_lossy().into_owned();
    let result = compile(config);
    if reject {
        assert!(result.is_err(), "invalid Java accepted: {source}");
    } else {
        result.unwrap_or_else(|errors| panic!("source: {source}\n{}", errors.join("\n")));
        let run = |directory: &str| {
            let output = Command::new(bin.join("java.exe"))
                .args(["-Xverify:all", "-cp"])
                .arg(root.join(directory))
                .arg("ConditionalInputs")
                .output()
                .unwrap();
            if let Some(failure) = failure {
                assert!(!output.status.success() && String::from_utf8_lossy(&output.stderr).contains(failure), "{directory} JVM: {}", String::from_utf8_lossy(&output.stderr));
            } else {
                assert!(output.status.success(), "{directory} JVM: {}", String::from_utf8_lossy(&output.stderr));
            }
            output.stdout
        };
        assert_eq!(run("rust"), run("javac"), "source: {source}");
    }
    fs::remove_dir_all(root).unwrap();
}


#[test]
fn conditional_lambdas_methods_and_constructors_contribute_proper_result_types() {
    let source=r#"public class ConditionalInputs {
        interface A<X>{X get();}interface B<X>extends A<X>{}
        interface Factory<X>{X make(String value);}interface Other<X>extends Factory<X>{}
        static class Generic<X>{final X value;Generic(X value){this.value=value;}}
        static void choose(A<Integer> value){System.out.println(value.get());}
        static void choose(B<String> value){throw new AssertionError();}
        static<Z extends Integer>void bounded(A<Z> value){System.out.println(value.get());}
        static<Z extends String>void bounded(B<Z> value){throw new AssertionError();}
        static void ctor(A<ConditionalInputs> value){System.out.println(value.get()!=null);}
        static void ctor(B<String> value){throw new AssertionError();}
        static<Z>void inferred(A<Z> value){System.out.println(value.get()!=null);}
        static<Z extends String>void inferred(B<Z> value){throw new AssertionError();}
        static void genericCtor(Factory<Generic<String>> value){System.out.println(value.make("generic").value);}
        static void genericCtor(Other<String> value){throw new AssertionError();}
        int number(){return 42;}
        void test(boolean flag){
            choose(flag?()->23:()->42);choose(flag?this::number:this::number);choose(flag?(flag?this::number:this::number):()->42);
            bounded(flag?()->23:this::number);bounded(flag?this::number:this::number);
            ctor(flag?ConditionalInputs::new:ConditionalInputs::new);
            inferred(flag?ConditionalInputs::new:ConditionalInputs::new);
            genericCtor(flag?Generic<String>::new:Generic<String>::new);
        }
        public static void main(String[]args){new ConditionalInputs().test(true);new ConditionalInputs().test(false);}
    }"#;
    for version in [8,21] {check(source,false,version);}
}

#[test]
fn conditional_getclass_array_clone_array_constructor_and_void_references_keep_special_types() {
    let source=r#"public class ConditionalInputs {
        interface A<X>{X get();}interface B<X>extends A<X>{}
        interface F<X>{X get(int[] value);}interface G<X>extends F<X>{}
        interface V{void run();}interface N{Integer get();}
        interface Array<X>{X make(int size);}interface OtherArray<X>extends Array<X>{}
        static void classes(A<Class<? extends String>> value){System.out.println(value.get().getSimpleName());}
        static void classes(B<Class<? extends Integer>> value){throw new AssertionError();}
        static void arrays(A<int[]> value){System.out.println(value.get().length);}
        static void arrays(B<String[]> value){throw new AssertionError();}
        static void clones(F<int[]> value){System.out.println(value.get(new int[3]).length);}
        static void clones(G<String[]> value){throw new AssertionError();}
        static void construct(Array<int[]> value){System.out.println(value.make(4).length);}
        static void construct(OtherArray<String[]> value){throw new AssertionError();}
        static void effect(V value){value.run();}static void effect(N value){throw new AssertionError();}
        void run(){System.out.println("void");}
        void test(boolean flag){int[] values=new int[2];
            classes(flag?"first"::getClass:"second"::getClass);
            arrays(flag?values::clone:values::clone);
            clones(flag?int[]::clone:int[]::clone);
            construct(flag?int[]::new:int[]::new);
            effect(flag?this::run:this::run);
        }
        public static void main(String[]args){new ConditionalInputs().test(true);new ConditionalInputs().test(false);}
    }"#;
    for version in [8,21] {check(source,false,version);}
}

#[test]
fn conditional_inexact_references_do_not_supply_declaration_results_as_applicability_hints() {
    for version in [8,21] {
        for (factory,reference) in [
            ("static<T>String factory(String value){return value;}","ConditionalInputs::factory"),
            ("static class C{<T>C(String value){}}","C::new"),
            ("static class C{C(String...values){}}","C::new"),
        ] {
            let first=if reference=="ConditionalInputs::factory" {"String"}else{"C"};
            check(&format!("class ConditionalInputs{{interface F<T>{{T get(String value);}}interface G<T>{{T get(String value);}}{factory}void choose(F<{first}> value){{}}void choose(G<Integer> value){{}}void test(boolean flag){{choose(flag?{reference}:{reference});}}}}"),true,version);
        }
        check("class ConditionalInputs{interface F<T>{T get(String value);}interface G<T>{T get(Integer value);}static String factory(String value){return value;}static Integer factory(Integer value){return value;}void choose(F<String> value){}void choose(G<Integer> value){}void test(boolean flag){choose(flag?ConditionalInputs::factory:ConditionalInputs::factory);}}",true,version);
    }
}

#[test]
fn conditional_unbound_getclass_and_named_receiver_results_keep_their_contexts() {
    let source=r#"public class ConditionalInputs {
        interface F<X>{X get(String value);}interface G<X>extends F<X>{}
        interface R<X>{X get(Generic<String> value);}interface S<X>extends R<X>{}
        static class Generic<T>{final T value;Generic(T value){this.value=value;}T get(){return value;}}
        static void classes(F<Class<? extends String>> value){System.out.println(value.get("text").getSimpleName());}
        static void classes(G<Class<? extends Integer>> value){throw new AssertionError();}
        static void raw(R<Class<? extends Generic>> value){System.out.println(value.get(new Generic<String>("text")).getSimpleName());}
        static void raw(S<Class<? extends String>> value){throw new AssertionError();}
        static void rawUnique(R<Class<? extends Generic>> value){raw(value);}
        static void context(java.util.function.Supplier<CharSequence> value){System.out.println(value.get());}
        <T extends CharSequence>void named(Generic<T> box,boolean flag){context(flag?box::get:box::get);}
        void test(boolean flag){classes(flag?String::getClass:String::getClass);raw(flag?Generic<String>::getClass:Generic<String>::getClass);rawUnique(flag?Generic::getClass:Generic::getClass);named(new Generic<String>("named"),flag);}
        public static void main(String[]args){new ConditionalInputs().test(true);new ConditionalInputs().test(false);}
    }"#;
    for version in [8,21] {check(source,false,version);}
}

#[test]
fn conditional_special_reference_results_do_not_erase_wildcards_or_array_components() {
    for version in [8,21] {
        check(r#"class ConditionalInputs{void test(boolean flag){java.util.function.Supplier<Class<String>> value=flag?"x"::getClass:"y"::getClass;}}"#,true,version);
        check("class ConditionalInputs{void test(boolean flag,int[] values){java.util.function.Supplier<String[]> value=flag?values::clone:values::clone;}}",true,version);
        check("class ConditionalInputs{static class Generic<T>{}interface F<T>{T get(Generic<String> value);}interface G<T>extends F<T>{}void use(F<Class<? extends Generic>> value){}void use(G<Class<? extends String>> value){}void test(boolean flag){use(flag?Generic::getClass:Generic::getClass);}}",true,version);
    }
}

#[test]
fn conditional_member_constructor_references_expose_only_source_parameters() {
    let source=r#"public class ConditionalInputs{
        interface F<T>{T make(String value);}interface G<T>extends F<T>{}
        class Inner{final String value;Inner(String value){this.value=value;}}
        void choose(F<Inner> factory){System.out.println(factory.make("member").value);}
        void choose(G<Integer> factory){throw new AssertionError();}
        void test(boolean flag){choose(flag?Inner::new:Inner::new);}
        public static void main(String[]args){new ConditionalInputs().test(true);new ConditionalInputs().test(false);}
    }"#;
    for version in [8,21] {check(source,false,version);}
}
