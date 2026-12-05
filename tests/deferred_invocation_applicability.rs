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
        "rusty-deferred-applicability-{}-{stamp}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(root.join("javac")).unwrap();
    let file = root.join("DeferredInvocationApplicability.java");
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
                .arg("DeferredInvocationApplicability")
                .output()
                .unwrap();
            assert!(output.status.success(), "{directory} JVM: {}", String::from_utf8_lossy(&output.stderr));
            output.stdout
        };
        assert_eq!(run("rust"), run("javac"), "source: {source}");
    }
    fs::remove_dir_all(root).unwrap();
}


#[test]
fn implicit_lambda_bodies_do_not_select_enclosing_overloads_through_generic_calls() {
 for version in [8,21] {
  check("class DeferredInvocationApplicability{interface SAM<T>{T action(T x);}static class B{}static class C{}<T>T m(SAM<T> f){return null;}<R>R identity(R value){return value;}void foo(B value){}void foo(C value){}void test(){foo(m(x->new B()));}}",true,version);
  check("class DeferredInvocationApplicability{interface SAM<T>{T action(T x);}static class B{}static class C{}<T>T m(SAM<T> f){return null;}<R>R identity(R value){return value;}void foo(B value){}void foo(C value){}void test(){foo(identity(identity(m(x->new B()))));}}",true,version);
  check("class DeferredInvocationApplicability{interface SAM<T>{T action(T x);}static class B{}static class C{}static class Box{Box(B value){}Box(C value){}}<T>T m(SAM<T> f){return null;}void test(){new Box(m(x->new B()));}}",true,version);
 }
}

#[test]
fn pertinent_actual_inputs_remain_lower_constraints_on_nested_invocations() {
 let source=r#"public class DeferredInvocationApplicability{
 interface SAM<T>{T action(T x);}static class B{}static class C{}
 <R>R m(R value,SAM<R> f){return f.action(value);}
 void foo(Object value){System.out.println("object");}void foo(B value){System.out.println("B");}void foo(C value){System.out.println("C");}
 <T>void generic(T value){foo(m(value,x->value));}
 <T extends B>void bounded(T value){foo(m(value,x->value));}
 public static void main(String[]args){DeferredInvocationApplicability test=new DeferredInvocationApplicability();test.generic("source");test.bounded(new B());test.foo(test.m(new B(),x->new B()));}
 }"#;
 for version in [8,21] {
  check(source,false,version);
  check(&source.replace("<R>R m(R value,SAM<R> f)", "<T>T m(T value,SAM<T> f)"),false,version);
 }
}

#[test]
fn rigid_caller_inputs_cannot_be_discarded_while_deferring_lambda_bodies() {
 for version in [8,21] {
  check("class DeferredInvocationApplicability{interface SAM<R>{R action(R x);}static class B{}static class C{}<R>R m(R value,SAM<R> f){return null;}void foo(Object value){}void foo(B value){}void foo(C value){}<T>void test(T value){foo(m(value,x->new B()));}}",true,version);
  check("class DeferredInvocationApplicability{interface SAM<T>{T action(T x);}static class B{}static class C{}<T>T m(T value,SAM<T> f){return null;}void foo(Object value){}void foo(B value){}void foo(C value){}<T>void test(T value){foo(m(value,x->new B()));}}",true,version);
  check("class DeferredInvocationApplicability{interface SAM<R>{R action(R x);}static class B{}static class C{}<R>R m(R value,SAM<R> f){return null;}void foo(B value){}void foo(C value){}<T>void test(T value){foo(m(value,x->new B()));}}",true,version);
  check("class DeferredInvocationApplicability{interface SAM<R>{R action(R x);}static class B{}static class C{}<R>R m(R value,SAM<R> f){return null;}void foo(B value){}void foo(C value){}void test(){foo(m(new C(),x->new B()));}}",true,version);
 }
}

#[test]
fn explicit_and_zero_parameter_lambdas_and_type_arguments_keep_their_constraints() {
 let source=r#"import java.util.function.*;public class DeferredInvocationApplicability{
 interface SAM<T>{T action(T x);}static class B{}static class C{}
 <T>T m(SAM<T> f){return f.action(null);} <T>T zero(Supplier<T> f){return f.get();}
 <R>R identity(R value){return value;}
 void foo(Object value){System.out.println("object");}void foo(B value){System.out.println("B");}void foo(C value){System.out.println("C");}
 public static void main(String[]args){DeferredInvocationApplicability test=new DeferredInvocationApplicability();test.foo(test.m((B x)->new B()));test.foo(test.zero(()->new B()));test.foo(test.<B>m(x->new B()));test.foo(test.<Object>identity(test.m(x->new B())));}
 }"#;
 for version in [8,21] {check(source,false,version);}
}

#[test]
fn declared_result_bounds_limit_applicability_before_implicit_body_attribution() {
 let source=r#"public class DeferredInvocationApplicability{
 interface SAM<T>{T action(T x);}static class B{}static class C{}
 <T extends B>T m(SAM<T> f){return f.action(null);}
 void foo(B value){System.out.println("B");}void foo(C value){System.out.println("C");}
 public static void main(String[]args){DeferredInvocationApplicability test=new DeferredInvocationApplicability();test.foo(test.m(x->new B()));}
 }"#;
 for version in [8,21] {check(source,false,version);}
}


#[test]
fn same_arity_generic_overloads_check_nested_invocations_against_their_own_bounds() {
 for version in [8,21] {
  check(r#"public class DeferredInvocationApplicability{interface SAM<T>{T action(T x);}<T>T m(SAM<T> f){return f.action(null);}void foo(Object value){System.out.println("object");}<R extends CharSequence>void foo(R value){System.out.println("sequence");}public static void main(String[]args){DeferredInvocationApplicability test=new DeferredInvocationApplicability();test.foo(test.m(x->"value"));}}"#,false,version);
  check("import java.util.*;class DeferredInvocationApplicability{interface SAM<T>{T action(T x);}static class B{}<T>T m(SAM<T> f){return null;}<R>void foo(R value){}<R>void foo(List<R> value){}void test(){foo(m(x->new B()));}}",true,version);
  check("class DeferredInvocationApplicability{interface SAM<T>{T action(T x);}static class B{}<T>T m(SAM<T> f){return null;}void foo(Object value){}<R extends CharSequence>void foo(R value){}void test(){foo(m(x->new B()));}}",true,version);
 }
}


#[test]
fn deferred_generic_results_keep_primitive_invocation_phases() {
 let source=r#"public class DeferredInvocationApplicability{interface SAM<T>{T action(T x);}<T>T m(SAM<T> action){return action.action(null);}void primitive(int value){System.out.println("int");}void primitive(long value){System.out.println("long");}void phase(int value){System.out.println("primitive");}void phase(Object value){System.out.println("reference");}public static void main(String[]args){DeferredInvocationApplicability test=new DeferredInvocationApplicability();test.primitive(test.m(x->1));test.phase(test.m(x->1));}}"#;
 for version in [8,21] {check(source,false,version);}
}


#[test]
fn deeply_nested_identity_views_reuse_their_applicability_constraints() {
 let mut expression="m(x->new B())".to_owned();
 for _ in 0..16 {expression=format!("identity({expression})");}
 let source=format!("class DeferredInvocationApplicability{{interface SAM<T>{{T action(T x);}}static class B{{}}static class C{{}}<T>T m(SAM<T> f){{return null;}}<R>R identity(R value){{return value;}}void foo(B value){{}}void foo(C value){{}}void test(){{foo({expression});}}}}",);
 for version in [8,21] {check(&source,true,version);}
}


#[test]
fn bounded_generic_results_can_unbox_then_widen_without_widening_their_type_variable() {
 let source=r#"public class DeferredInvocationApplicability{interface SAM<T>{T action(T x);}<T extends Integer>T bounded(SAM<T> action){return action.action(null);}void accept(long value){System.out.println("long:"+value);}void accept(double value){System.out.println("double:"+value);}public static void main(String[]args){DeferredInvocationApplicability test=new DeferredInvocationApplicability();test.accept(test.bounded(x->1));}}"#;
 for version in [8,21] {check(source,false,version);}
}


#[test]
fn ternary_nested_invocations_defer_implicit_bodies_through_identity() {
 for version in [8,21] {
  check("class DeferredInvocationApplicability{interface SAM<T>{T action(T x);}static class B{}static class C{}<T>T m(SAM<T> f){return null;}<R>R identity(R value){return value;}void foo(B value){}void foo(C value){}void test(boolean flag){foo(identity(flag?m(x->new B()):m(x->new B())));}}",true,version);
  check("class DeferredInvocationApplicability{interface SAM<T>{T action(T x);}static class B{}static class C{}<T>T m(SAM<T> f){return null;}<R>R identity(R value){return value;}void foo(B value){}void foo(C value){}void test(boolean flag){foo(flag?identity(m(x->new B())):m(x->new B()));}}",true,version);
 }
}

#[test]
fn ternary_explicit_and_zero_parameter_lambdas_keep_result_specificity() {
 let source=r#"import java.util.function.*;public class DeferredInvocationApplicability{interface SAM<T>{T action(T x);}static class B{}static class C{}<T>T m(SAM<T> action){return action.action(null);}<T>T zero(Supplier<T> action){return action.get();}<R>R identity(R value){return value;}void foo(B value){System.out.println("B");}void foo(C value){System.out.println("C");}void test(boolean flag){foo(identity(flag?m((B x)->new B()):m((B x)->new B())));foo(identity(flag?zero(()->new B()):zero(()->new B())));foo(identity(flag?this.<B>m(x->new B()):this.<B>m(x->new B())));}public static void main(String[]args){DeferredInvocationApplicability test=new DeferredInvocationApplicability();test.test(true);test.test(false);}}"#;
 for version in [8,21] {check(source,false,version);}
}

#[test]
fn ternary_nested_invocations_preserve_rigid_caller_lower_constraints() {
 let source=r#"public class DeferredInvocationApplicability{interface SAM<R>{R action(R x);}static class B{}static class C{}<R>R m(R value,SAM<R> action){return action.action(value);}<R>R identity(R value){return value;}void foo(Object value){System.out.println("object");}void foo(B value){System.out.println("B");}void foo(C value){System.out.println("C");}<T>void test(T value,boolean flag){foo(identity(flag?m(value,x->value):m(value,x->value)));}public static void main(String[]args){DeferredInvocationApplicability test=new DeferredInvocationApplicability();test.test("source",true);test.test("variable",false);}}"#;
 for version in [8,21] {
  check(source,false,version);
  check(&source.replace("x->value", "x->new B()"),true,version);
 }
}

#[test]
fn a_proper_ternary_branch_still_constrains_the_other_deferred_branch() {
 let source=r#"public class DeferredInvocationApplicability{interface SAM<T>{T action(T x);}static class B{}static class C{}<T>T m(SAM<T> action){return action.action(null);}<R>R identity(R value){return value;}void foo(B value){System.out.println("B");}void foo(C value){System.out.println("C");}void test(boolean flag){foo(identity(flag?m(x->new C()):new C()));}public static void main(String[]args){DeferredInvocationApplicability test=new DeferredInvocationApplicability();test.test(true);test.test(false);}}"#;
 for version in [8,21] {
  check(source,false,version);
  check(&source.replace("m(x->new C())", "m(x->new B())"),true,version);
 }
}


#[test]
fn other_pertinent_arguments_fix_results_without_using_a_deferred_body() {
 let source=r#"public class DeferredInvocationApplicability{interface SAM<T>{T action(T x);}static class B{}static class C{}<T>T m(SAM<T> action){return action.action(null);}<R>R pair(R left,R right){return left;}void foo(Object value){System.out.println("object");}void foo(B value){System.out.println("B");}void foo(C value){System.out.println("C");}public static void main(String[]args){DeferredInvocationApplicability test=new DeferredInvocationApplicability();test.foo(test.pair(test.m(x->new C()),new C()));}}"#;
 for version in [8,21] {
  check(source,false,version);
  check(&source.replace("m(x->new C())", "m(x->new B())"),true,version);
 }
}
