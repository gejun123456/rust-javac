use rusty_javac::{CompilerConfig, compile};
use std::{
    fs,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
};
static NEXT: AtomicU64 = AtomicU64::new(0);
fn check(source: &str, accepted: bool, run: bool) {
    check_versions(source, accepted, run, &[8, 21]);
}
fn check_versions(source: &str, accepted: bool, run: bool, versions: &[u32]) {
    for &version in versions {
        let variable = if version == 8 {
            "JAVA8_HOME"
        } else {
            "JAVA_HOME"
        };
        let root = std::env::temp_dir().join(format!(
            "rust-diamond-constructor-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(root.join("native")).unwrap();
        let file = root.join("Probe.java");
        fs::write(&file, source).unwrap();
        let home = PathBuf::from(std::env::var_os(variable).unwrap());
        let native = Command::new(home.join("bin/javac.exe"))
            .args(["-proc:none", "-encoding", "UTF-8", "-d"])
            .arg(root.join("native"))
            .arg(&file)
            .output()
            .unwrap();
        assert_eq!(
            native.status.success(),
            accepted,
            "native{version}: {}\n{source}",
            String::from_utf8_lossy(&native.stderr)
        );
        let mut config = CompilerConfig::new();
        config.java_version = version;
        config.source_files = vec![file.to_string_lossy().into_owned()];
        config.output_dir = root.join("rust").to_string_lossy().into_owned();
        let result = compile(config);
        assert_eq!(
            result.is_ok(),
            accepted,
            "Rust{version}: {result:?}\n{source}"
        );
        if run {
            let mut outputs = Vec::new();
            for compiler in ["native", "rust"] {
                let result = Command::new(home.join("bin/java.exe"))
                    .args(["-Xverify:all", "-cp"])
                    .arg(root.join(compiler))
                    .arg("Probe")
                    .output()
                    .unwrap();
                assert!(
                    result.status.success(),
                    "{compiler}{version}: {}",
                    String::from_utf8_lossy(&result.stderr)
                );
                outputs.push(result.stdout);
            }
            assert_eq!(outputs[0], outputs[1]);
        }
        fs::remove_dir_all(root).unwrap();
    }
}

const LIST: &str = "@SafeVarargs static<X>java.util.List<X> list(X...values){System.out.println(values.getClass().getComponentType().getName());return java.util.Arrays.asList(values);}";
const NUMBER: &str = "static class B<S extends Number>{<U extends S>B(java.util.List<U>a,java.util.List<U>b){System.out.println(\"generic\");}}";
const COLLECTION: &str = "static class B<S>{<F extends java.util.Collection<S>>B(F values){System.out.println(\"generic\");}B(Object value){System.out.println(\"object\");}}";
#[test]
fn class_and_constructor_variables_share_the_inputs_of_poly_arguments() {
    check(
        &format!(
            "class Probe{{{NUMBER}{LIST}public static void main(String[]x){{new B<>(list(1),list(2.0));new B<>(java.util.Arrays.asList(1),java.util.Arrays.asList(2.0));new B<>(list(1),list(2));B<Number>n=new B<>(list(1),list(2.0));new B<>(list(),list());new B<>(list(new Integer[]{{1}}),list(new Double[]{{2.0}}));}}}}"
        ),
        true,
        true,
    );
}
#[test]
fn generic_collection_bounds_preserve_the_original_constructor_descriptor() {
    check(
        &format!(
            "class Probe{{{COLLECTION}{LIST}public static void main(String[]x){{new B<>(list(\"x\"));new B<>(java.util.Arrays.asList(\"x\"));new B<>(new Object());java.util.List<String>fixed=java.util.Arrays.asList(\"x\");new B<>(fixed);B<Object>o=new B<>(list(\"x\"));B<String>s=new B<>(list(\"x\"));}}}}"
        ),
        true,
        true,
    );
}
#[test]
fn failed_target_inference_cannot_choose_a_less_specific_constructor() {
    check(
        &format!(
            "class Probe{{{COLLECTION}void f(java.util.List<String>fixed){{B<Object>b=new B<>(fixed);}}}}"
        ),
        false,
        false,
    );
    check(
        &format!(
            "class Probe{{{COLLECTION}B<Object>f(java.util.List<String>fixed){{return new B<>(fixed);}}}}"
        ),
        false,
        false,
    );
    check(
        &format!(
            "class Probe{{{COLLECTION}public static void main(String[]x){{B<Object>b=new B<>(new Object());}}}}"
        ),
        true,
        true,
    );
}
#[test]
fn targets_reach_fields_returns_and_inherited_generic_sections() {
    check(
        &format!(
            "class Probe{{{COLLECTION}{LIST}static B<Object>field=new B<>(list(\"field\"));static B<Object>make(){{return new B<>(list(\"return\"));}}interface I<T>{{}}static class D<S>implements I<S>{{<F extends java.util.Collection<S>>D(F values){{}}}}public static void main(String[]x){{I<Object>i=new D<>(list(\"inherited\"));System.out.println(field!=null&&make()!=null&&i!=null);B<?>wild=new B<>(list(\"wildcard\"));}}}}"
        ),
        true,
        true,
    );
}
#[test]
fn caller_variables_are_rigid_in_joint_constructor_inference() {
    for body in [
        "static class B<S>{<U extends S>B(U x){}}<T>B<T>f(){return new B<>(\"x\");}",
        "static class B<S>{<U extends S>B(U x){}}<T extends Number>B<T>f(){return new B<>(1);}",
        "interface I<T>{}static class B<S>implements I<S>{<U extends S>B(U x){}}<T>I<T>f(){return new B<>(\"x\");}",
    ] {
        check(&format!("class Probe{{{body}}}"), false, false);
    }
    check(
        &format!(
            "class Probe<T>{{{COLLECTION}{LIST}<T>B<T>build(T value){{return new B<>(list(value));}}static class C<T>{{<U extends T>C(U x){{}}C<T>copy(T value){{return new C<>(value);}}}}public static void main(String[]x){{new Probe<Integer>().build(\"caller\");new C<>(\"first\").copy(\"second\");}}}}"
        ),
        true,
        true,
    );
}
#[test]
fn fixed_parameterizations_and_explicit_poly_arguments_remain_invariant() {
    for body in [
        "void f(java.util.List<Integer>a,java.util.List<Double>b){new B<>(a,b);}",
        "void f(){new B<>(java.util.Arrays.<Integer>asList(1),java.util.Arrays.<Double>asList(2.0));}",
        "void f(){B<Integer>b=new B<>(java.util.Arrays.asList(1),java.util.Arrays.asList(2.0));}",
        "void f(){new B<>(java.util.Arrays.asList(1),java.util.Arrays.asList(\"x\"));}",
    ] {
        check(&format!("class Probe{{{NUMBER}{body}}}"), false, false);
    }
    check(
        "class Probe{static class B<T>{<U extends java.util.Collection<T>>B(U x){}<V extends java.util.Map<T,T>>B(V x){}}void f(){new B<>(null);}}",
        false,
        false,
    );
}
#[test]
fn boxing_phases_and_recursive_constructor_bounds_keep_their_meaning() {
    check(
        "class Probe{static class B<S>{<U extends Number>B(U x){System.out.println(\"generic\");}B(int x){System.out.println(\"int\");}}static class C<S>{<U extends Comparable<U>>C(U x){System.out.println(x);}}static class D<S>{<U extends Comparable<U>>D(){System.out.println(\"cyclic\");}}public static void main(String[]x){new B<>(1);new B<>(2.0);new C<>(\"x\");new C<>(1);new D<>();}}",
        true,
        true,
    );
    check(
        "class Probe{static class B<S>{<U extends Comparable<U>>B(U x){}}void f(){new B<>(new Object());}}",
        false,
        false,
    );
}
#[test]
fn recursive_poly_invocations_keep_independent_variables_on_the_default_stack() {
    check(
        &format!(
            "class Probe{{{NUMBER}{LIST}static<T>T repeat(T value,int count){{return count==0?value:repeat(value,count-1);}}public static void main(String[]x){{new B<>(list(repeat(1,2)),list(repeat(2.0,1)));}}}}"
        ),
        true,
        true,
    );
}

#[test]
fn concrete_class_bounds_exclude_inapplicable_generic_constructors() {
    check(
        &format!(
            "class Probe{{static class B<S extends Number>{{<F extends java.util.Collection<S>>B(F x){{System.out.println(\"generic\");}}B(Object x){{System.out.println(\"object\");}}}}{LIST}public static void main(String[]x){{new B<>(list(\"outsideNumber\"));new B<>(list(1));}}}}"
        ),
        true,
        true,
    );
    check(
        &format!(
            "class Probe{{{COLLECTION}{LIST}static<T extends Number>B<T>make(T value){{return new B<>(list(value));}}public static void main(String[]x){{make(1);}}}}"
        ),
        true,
        true,
    );
    check(
        "class Probe{static class B<S>{<U extends S>B(java.util.List<U>a,java.util.List<U>b){}}void f(java.util.List<?>x){new B<>(x,x);}}",
        false,
        false,
    );
    check(
        "class Probe{static class B<S>{<U extends S>B(java.util.List<U>a,java.util.List<U>b){}}void f(java.util.List<?>x,java.util.List<?>y){new B<>(x,y);}}",
        false,
        false,
    );
}
