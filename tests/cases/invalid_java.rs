use rusty_javac::{CompilerConfig, compile};
use std::sync::atomic::{AtomicU64, Ordering};
use std::{
    fs,
    path::Path,
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};
static NEXT_TEMP_DIR: AtomicU64 = AtomicU64::new(0);

#[test]
fn multicatch_generic_interfaces_keep_bounds_that_exclude_unrelated_casts() {
    rejects("class Invalid {interface Foo<T>{}static class A extends Exception implements Foo<A>{}static class B extends Exception implements Foo<B>{}void m(boolean b){try{if(b)throw new A();else throw new B();}catch(A|B ex){Foo<Integer> value=(Foo<Integer>)ex;}}}", "inconvertible types");
}

#[test]
fn explicit_private_type_qualifiers_cannot_be_bypassed_by_public_member_types() {
    rejects("class Owner {private static class B {static class Inner{}}}class Invalid extends Owner.B.Inner{}", "not accessible");
}

#[test]
fn package_class_names_and_on_demand_imports_respect_namespace_rules() {
    rejects("package java.lang.String; class Invalid {}", "clashes");
    rejects("package java; import java.util.Set; class util {Set value;} class Invalid {}", "import");
    rejects("import java.util.*;import java.sql.*;class Invalid {Date date;}", "ambiguous");
    rejects("import java.util.*;import java.sql.*;class Invalid {Object m(){return Date.valueOf(\"2000-01-01\");}}", "symbol");
}

#[test]
fn class_headers_do_not_see_their_own_or_inherited_member_types() {
    for source in [
        "class P {interface I{}} class Invalid extends P implements I{}",
        "class Invalid implements I {interface I{}}",
        "class Invalid<T extends Nested> {static class Nested{}}",
        "interface P {interface I{}} interface Invalid extends P,I{}",
    ] { rejects(source, "cannot find symbol"); }
}

#[test]
fn method_parameters_are_unique_and_void_has_no_type_annotation_target() {
    for source in [
        "class Invalid {void m(float x,int x){}}",
        "class Invalid {Invalid(int x,String x){}}",
        "class Invalid {void m(int[] x,int... x){}}",
        "interface Invalid {void m(int x,long x);}",
    ] { rejects(source, "already defined"); }
    for source in [
        "import java.lang.annotation.*; @Target(ElementType.TYPE_USE)@interface A{} class Invalid {public @A<T>void m(){}}",
        "import java.lang.annotation.*; @Target(ElementType.TYPE_USE)@interface A{} class Invalid {<T>@A void m(){}}",
    ] { rejects(source, "not applicable"); }
}

#[test]
fn simple_field_reads_obey_declaration_order_in_initializers() {
    for source in [
        "class Invalid {static{System.out.println(x);}static int x=1;}",
        "class Invalid {{System.out.println(x);}int x=1;}",
        "class Invalid {int x=x;}",
        "class Invalid {int first=next++;int next;}",
        "class Invalid {static Runnable task=()->System.out.println(next);static int next;}",
    ] { rejects(source, "illegal forward reference"); }
}

#[test]
fn public_file_names_and_flat_binary_type_names_are_unique() {
    for source in ["public class Other {}", "public enum Other {}", "public interface Other {}"] {
        rejects(source, "compiler.err.class.public.should.be.in.file");
    }
    for source in [
        "class Invalid$Inner {} class Invalid {class Inner{}}",
        "class Invalid {static class A$B {} static class A {static class B{}}}",
        "class Invalid {} class Invalid {}",
    ] { rejects(source, "duplicate class"); }
    for source in [
        "class Outer {static class Inner {}} class Invalid extends Outer$Inner {}",
        "class Outer {static class Inner {static class More{}}} class Invalid {Outer$Inner.More value;}",
    ] { rejects(source, "cannot find symbol"); }
}

#[test]
fn integer_literals_respect_their_width_and_decimal_minus_boundary() {
    for expression in [
        "2147483648", "-2147483649", "100000000000", "9223372036854775808L",
        "-9223372036854775809L", "0x100000000", "040000000000",
        "0x10000000000000000L", "-(2147483648)", "-+2147483648",
    ] { rejects(&format!("class Invalid {{long value={expression};}}"), "compiler.err.int.number.too.large"); }
}

#[test]
fn inheritance_cycles_include_dependencies_on_enclosing_types() {
    for source in [
        "class Invalid extends B {} class B extends Invalid {}",
        "interface Invalid extends Invalid.Nested {interface Nested{}}",
        "class Invalid implements Invalid.Nested {interface Nested{}}",
        "interface Contract extends Outer.Nested {} class Outer implements Contract {interface Nested{}} class Invalid {}",
        "class Invalid extends Outer.Nested {} class Outer extends Invalid {static class Nested{}}",
        "class Invalid {static class A{interface B{}}static class C extends A implements Z.Y{}static class X{interface Y{}}static class Z extends X implements C.B{}}",
    ] { rejects(source, "cyclic inheritance"); }
}

#[test]
fn initializer_blocks_must_have_a_source_path_to_normal_completion() {
    for source in [
        "class Invalid {{throw new RuntimeException();}}",
        "class Invalid {static {throw new RuntimeException();}}",
        "class Invalid {{for(;;){}}}",
        "class Invalid {static {while(true){}}}",
        "class Invalid {{if(System.nanoTime()>0)throw new RuntimeException();else throw new Error();}}",
    ] { rejects(source, "initializer must be able to complete normally"); }
}

#[test]
fn receiver_parameters_match_the_declaring_instance_and_enclosing_constructor() {
    for source in [
        "class Invalid {static void m(Invalid this){}}",
        "class Invalid {void m(Object this){}}",
        "class Invalid<T> {void m(Invalid this){}}",
        "class Invalid<T> {<T>void m(Invalid<T> this){}}",
        "class Invalid {Invalid(Invalid this){}}",
        "class Invalid {static class Nested {Nested(Invalid Invalid.this){}}}",
        "class Invalid {class Inner {Inner(Invalid this){}}}",
        "class Invalid {void m(int i,Invalid this){}}",
        "@interface Invalid {int value(Invalid this);}",
    ] { rejects(source, "receiver"); }
}

#[test]
fn local_assignment_facts_follow_branches_loops_and_abrupt_paths() {
    for source in [
        "class Invalid { int f(){ int x; return x; } }",
        "class Invalid { int f(boolean b){ int x; if(b)x=1; return x; } }",
        "class Invalid { int f(boolean b){ int x; while(b){x=1;break;} return x; } }",
        "class Invalid { int f(){ int x; try{x=1;}finally{System.out.println(x);} return x; } }",
        "class Invalid { int f(boolean b){ int x; try{if(b)x=1;}catch(Exception e){x=2;}return x; } }",
        "class Invalid { void f(){ int x; class Local {int get(){return x;}} x=1; } }",
        "class Invalid { void f(boolean b){ int x; if(b && (x=1)>0){} System.out.println(x); } }",
        "class Invalid {static int x;void f(int n){switch(n){case 0:int x=1;break;case 1:System.out.println(x);}}}",
    ] { rejects(source, "might not have been initialized"); }
    for source in [
        "class Invalid { void f(boolean b){ final int x; if(b)x=1; x=2; } }",
        "class Invalid { void f(boolean b){ final int x; while(b)x=1; } }",
        "class Invalid { void f(boolean b){ final int x; do{x=1;}while(b); } }",
        "class Invalid { void f(){ final int x; out:for(int i=0;i<2;i++){x=i;continue out;} } }",
        "class Invalid { void f(){ final int x; if(false)x=1; x=2; } }",
        "class Invalid { void f(){ final int x; try{x=1;}finally{x=2;} } }",
        "class Invalid {void f(boolean b){final int x;while(true){try{if(b){x=1;for(;;){}}}catch(Throwable e){}}}}",
        "class Invalid {void f(boolean b){final int x;while(b){try{assert false:x=1;}catch(AssertionError e){}}}}",
    ] { rejects(source, "final variable"); }
}

#[test]
fn final_fields_must_be_assigned_once_on_every_constructor_exit() {
    for source in [
        "class Invalid {static final int x;}",
        "class Invalid {final int x;}",
        "class Invalid {final int x;Invalid(boolean b){if(b)return;x=1;}}",
        "class Invalid {final int x;Invalid(){int y=((this)).x;x=1;}}",
        "class Invalid {final int x;Invalid(){if(true)return;x=1;}}",
        "class Invalid {final int x;final Object o=new Object(){int y=x;};{x=12;}}",
    ] { rejects(source, "might not have been initialized"); }
    for source in [
        "class Invalid {final int x;Invalid(){this(0);x=2;}Invalid(int n){x=n;}}",
        "class Invalid {final int x;Invalid(){x=1;this.x=2;}}",
        "class Invalid {static final int x;static{if(true)x=1;x=2;}}",
        "class Invalid {final int x;Invalid(){x=1;this.x++;}}",
        "class Invalid {static final int x;static{Invalid.x=1;}}",
        "class Invalid {final int x;Invalid(Invalid other){other.x=1;x=2;}}",
        "class Invalid {final int x;Invalid(){Invalid.this.x=1;}}",
        "class Invalid {static final int x;Invalid(){x=1;}}",
    ] { rejects(source, "final variable"); }
}

fn rejects(source: &str, message: &str) {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "rusty-javac-invalid-{}-{stamp}-{}",
        std::process::id(),
        NEXT_TEMP_DIR.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&dir).unwrap();
    let src = dir.join("Invalid.java");
    fs::write(&src, source).unwrap();
    let mut config = CompilerConfig::new();
    config.source_files = vec![src.to_string_lossy().into_owned()];
    config.output_dir = dir.join("rust").to_string_lossy().into_owned();
    let errors = compile(config)
        .err()
        .unwrap_or_else(|| panic!("invalid Java source was accepted: {source}"))
        .join("\n");
    assert!(
        errors.contains(message),
        "expected {message:?}, got {errors}"
    );
    if let Ok(home) = std::env::var("JAVA_HOME") {
        let javac =
            Path::new(&home)
                .join("bin")
                .join(if cfg!(windows) { "javac.exe" } else { "javac" });
        let output = Command::new(javac)
            .args(["-encoding", "UTF-8", "-proc:none", "--release", "21", "-d"])
            .arg(dir.join("javac"))
            .arg(src)
            .output()
            .unwrap();
        assert!(
            !output.status.success(),
            "javac accepted the invalid-source fixture"
        );
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn excessive_array_dimensions_are_rejected_before_writing_invalid_bytecode() {
    rejects(
        &format!(
            "class Invalid {{ Object value = new Object{}; }}",
            "[1]".repeat(256)
        ),
        "compiler.err.limit.dimensions",
    );
    rejects(
        &format!("class Invalid {{ Object{} value; }}", "[]".repeat(256)),
        "compiler.err.limit.dimensions",
    );
}

#[test]
fn lambda_scope_initialization_and_reachability_are_checked() {
    rejects(
        "class Invalid { void f() { Runnable r=()->{ java.util.function.IntConsumer p=p->{}; }; } }",
        "already defined",
    );
    rejects(
        "class Invalid { void f() { Runnable r=()->r.run(); } }",
        "might not have been initialized",
    );
    rejects(
        "class Invalid { Runnable r=()->{ while(true); System.out.println(1); }; }",
        "unreachable statement",
    );
    rejects(
        "class Invalid { interface F { default Object clone() {return null;} void f(); } F f=()->{}; }",
        "overrides a member of java.lang.Object",
    );
    rejects(
        "class Invalid { static void m(Object x){} java.util.function.Consumer<Object> c=new Invalid()::m; }",
        "invalid reference to static method",
    );
    rejects(
        "class Invalid<T> { static void m(Object x){} java.util.function.Consumer<Object> c=Invalid<String>::m; }",
        "invalid reference to static method",
    );
    rejects(
        "class Invalid<T> { Invalid(T t){} java.util.function.Function<Integer,Invalid<String>> f=Invalid<String>::new; }",
        "no suitable constructor",
    );
    rejects(
        "class Invalid { class Inner {Inner(String s){}} java.util.function.BiFunction<Invalid,String,Inner> f=Inner::new; }",
        "no suitable constructor",
    );
    rejects(
        "class Invalid { final Runnable r=()->r.run(); }",
        "might not have been initialized",
    );
    rejects(
        "class Invalid { final Runnable r; Runnable s=()->r.run(); Invalid(){r=()->{};} }",
        "might not have been initialized",
    );
    rejects(
        "class Invalid { final Runnable r=()->{Runnable nested=()->r.run();}; }",
        "might not have been initialized",
    );
    rejects(
        "class Invalid { interface I { default String f(){System.out.println(1);} } }",
        "missing return statement",
    );
    rejects(
        "class Invalid { interface A {default void f(){}} interface B extends A {void f();} static class C implements B {} }",
        "does not override abstract method",
    );
}

#[test]
fn invalid_annotation_values_produce_diagnostics_instead_of_panics() {
    for source in [
        "@Inner class Invalid { @interface Inner {} }",
        "class Invalid<@Inner T extends @Inner Object> {@java.lang.annotation.Target(java.lang.annotation.ElementType.TYPE_USE) @interface Inner{}}",
    ] { rejects(source, "cannot find symbol"); }
    for source in [
        "import java.lang.annotation.*; @Target({ElementType.TYPE,ElementType.TYPE}) @interface A {} class Invalid {}",
        "import java.lang.annotation.*; import static java.lang.annotation.ElementType.TYPE; @Target({TYPE,ElementType.TYPE}) @interface A {} class Invalid {}",
    ] { rejects(source, "repeated annotation target"); }
    for source in [
        "interface Invalid { int value() default 1; }",
        "class Invalid { int value() default 1; }",
    ] { rejects(source, "default values are only allowed on annotation elements"); }
    for source in [
        "@A(red) enum E {red} @interface A {E value();} class Invalid {}",
        "enum E {red} @interface A {E value() default red;} class Invalid {}",
        "enum E {red} @interface A {E value();} class Invalid {static final E red=E.red; @A(red) void f(){}}",
    ] { rejects(source, "annotation value must"); }
    rejects(
        "@interface A { String value(); } @A(new Object(){}) class Invalid {}",
        "annotation value must",
    );
    rejects(
        "@interface A { int[] value(); } @A(new int[] {1,2}) class Invalid {}",
        "annotation value must",
    );
    rejects(
        "@interface A { int value(); } @A(2.5) class Invalid {}",
        "annotation value must",
    );
    rejects(
        "@interface A { byte value(); } @A(128) class Invalid {}",
        "annotation value must",
    );
}

#[test]
fn annotation_cycles_and_invalid_element_types_are_rejected() {
    rejects(
        "@interface A { A[] value() default {}; } class Invalid {}",
        "cyclic annotation",
    );
    rejects(
        "@interface A { B value(); } @interface B { A value(); } class Invalid {}",
        "cyclic annotation",
    );
    rejects(
        "@interface A { Object value(); } class Invalid {}",
        "invalid annotation element type",
    );
    rejects(
        "@interface A { int[][] value(); } class Invalid {}",
        "multidimensional array",
    );
}

#[test]
fn lambdas_do_not_inherit_final_field_initialization_privileges() {
    rejects(
        "class Invalid { final int n; Invalid() { Runnable r = () -> { n = 1; }; n = 0; } }",
        "final variable n",
    );
    rejects(
        "class Invalid { final int n; Invalid() { Runnable r = () -> { this.n = 1; }; n = 0; } }",
        "final variable n",
    );
    rejects(
        "class Invalid { static final int n = 0; static { Runnable r = () -> { n++; }; } }",
        "final variable n",
    );
}

#[test]
fn invalid_calls_static_captures_and_ambiguous_overloads_are_rejected() {
    rejects(
        "class Invalid { int value; static void f() { Runnable r = () -> { int n = value; }; } }",
        "non-static variable",
    );
    rejects(
        "class Invalid { static void f() { Runnable r = () -> { Object x = this; }; } }",
        "non-static this",
    );
    rejects(
        "class Invalid { static void f(int n) {} static void test() { f(\"wrong\"); } }",
        "compiler.err.cant.apply.symbol",
    );
    rejects(
        "class Invalid { interface A { int get(); } interface B { long get(); } void m(A a, String s) {} void m(B b, Integer s) {} void test() { m(()->1, null); } }",
        "cannot find symbol",
    );
    rejects(
        "@FunctionalInterface interface Empty { String toString(); } class Invalid {}",
        "functional interface",
    );
    rejects(
        "@FunctionalInterface interface Multiple { void a(); void b(); } class Invalid {}",
        "functional interface",
    );
}

#[test]
fn inherited_incompatible_abstract_returns_are_rejected() {
    rejects(
        "interface A { int get(); } interface B { Integer get(); } interface C extends A,B {} class Invalid {}",
        "incompatible inherited abstract",
    );
}

#[test]
fn local_class_captures_obey_effective_finality_and_parameter_shadowing() {
    rejects(
        "class Invalid { static void test(int n) { n++; class Local { int get() { return n; } } } }",
        "effectively final",
    );
    rejects(
        "class Invalid { static void test(int n) { class Local { static int get() { return n; } } new Local(); } }",
        "static context",
    );
    rejects(
        "class Invalid { static void test(int n) { n++; class Local { int get() { return n; } } new Local().get(); } }",
        "effectively final",
    );
    rejects(
        "class Invalid { static void test(int n) { class Local { Local() { n++; } } new Local(); } }",
        "captured variable n",
    );
    rejects(
        "class Invalid { static void test(int n) { class Local { int get() { return this.n; } } new Local(); } }",
        "field n",
    );
}

#[test]
fn invalid_function_targets_class_literals_and_abstract_super_references_are_rejected() {
    rejects(
        "class Invalid { void foo() {} void test() { Runnable r=()->(foo()); } }",
        "bad return type",
    );
    rejects(
        "class Invalid { interface G { <T> void run(); } G value=()->{}; }",
        "generic function",
    );
    rejects(
        "class Invalid<T> { Object test() { return T.class; } }",
        "type variable",
    );
    rejects(
        "abstract class Base { abstract int value(); } abstract class Invalid extends Base { java.util.function.IntSupplier value=super::value; }",
        "abstract method",
    );
    rejects(
        "class Invalid { interface F { int value(int n); } F value=(F)(true ? n->n : n->n+1); }",
        "target type",
    );
    rejects(
        "class Outer { private interface F {void run();} void use(F f) {} } class Invalid { void test(Outer o) { o.use(()->{}); } }",
        "not accessible",
    );
}

#[test]
fn lambda_jumps_and_generic_function_specificity_obey_java_rules() {
    rejects(
        "class Invalid { interface F {<X>void m(X x);} <Z extends Number>void g(Z z){} void f(){F f=this::g;} }",
        "not within bounds",
    );
    rejects(
        "class Invalid { void test() { Runnable r=()->{break;}; } }",
        "outside its target",
    );
    rejects(
        "class Invalid { void test() { while(true) { Runnable r=()->{continue;}; break; } } }",
        "outside its target",
    );
    rejects(
        r#"class Invalid { interface A { <X> Object apply(Object n); } interface B { String apply(Object n); } static void use(A a){} static void use(B b){} static String f(Object n){return "x";} void test(){use(Invalid::f);} }"#,
        "cannot find symbol",
    );
}

#[test]
fn enum_specific_bodies_obey_concrete_and_initialization_rules() {
    rejects("enum Invalid{A(Invalid.A);Invalid(Invalid value){}}", "illegal reference to static field");
    rejects(
        "class Invalid extends java.lang.Enum { Invalid(){super(\"x\",0);} }",
        "cannot directly extend",
    );
    rejects(
        "enum Invalid { A { abstract void run(); }; }",
        "does not override abstract method",
    );
    rejects(
        "enum Invalid { A { protected void finalize(){} }; }",
        "enums cannot have finalize methods",
    );
    rejects(
        "enum Invalid { A { final Invalid self=A; }; }",
        "illegal reference to static field",
    );
}

#[test]
fn generic_assignments_preserve_invariance_and_wildcard_direction() {
    rejects(
        "class Invalid { java.util.List<Integer> f(java.util.List<String> x){return x;} }",
        "incompatible types",
    );
    rejects(
        "class Invalid { java.util.List<Integer> f(java.util.ArrayList<String> x){return x;} }",
        "incompatible types",
    );
    rejects(
        "class Invalid { java.util.List<String> f(java.util.List<? extends String> x){return x;} }",
        "incompatible types",
    );
    rejects(
        "class Invalid { java.util.List<? extends Number> f(java.util.List<? super Integer> x){return x;} }",
        "incompatible types",
    );
    rejects(
        "class Invalid { java.util.List<? super Number> f(java.util.List<? super Integer> x){return x;} }",
        "incompatible types",
    );
}

#[test]
fn invalid_modifiers_varargs_and_parent_kinds_are_rejected() {
    rejects(
        "class Invalid { void f(Integer... values[]){} }",
        "compiler.err.varargs.and.old.array.syntax",
    );
    rejects(
        "class Invalid { void f(Integer... values,int other){} }",
        "compiler.err.varargs.must.be.last",
    );
    rejects(
        "class Invalid { private private void f(){} }",
        "compiler.err.repeated.modifier",
    );
    rejects(
        "class Invalid { private abstract void f(); }",
        "abstract method",
    );
    rejects(
        "abstract class Invalid { abstract int f(){return 1;} }",
        "cannot have a body",
    );
    rejects("abstract final class Invalid {}", "abstract and final");
    rejects("class Invalid implements String {}", "interface expected");
    rejects("class Invalid extends Runnable {}", "class expected");
    rejects(
        "class Invalid<T> extends Exception {}",
        "generic class may not extend",
    );
    rejects(
        "class Invalid<T extends Runnable & Object> {}",
        "interface expected",
    );
}

#[test]
fn qualified_super_calls_cannot_skip_more_specific_defaults() {
    rejects(
        "class Invalid {interface I {default void f(){}} interface J extends I {default void f(){}} static class C implements I,J {void g(){I.super.f();}}}",
        "illegal default super call",
    );
    rejects(
        "class Invalid {interface I {default void f(){}} interface J extends I {default void f(){}} interface K extends I{} static class C implements J,K {void g(){K.super.f();}}}",
        "illegal default super call",
    );
}

#[test]
fn method_arguments_respect_generic_invariance_and_wildcard_writes() {
    rejects(
        "class Invalid { void f(java.util.List<? extends Number> x){x.add(1);} }",
        "captured",
    );
    rejects(
        "class Invalid { void f(java.util.List<?> x){x.add(\"x\");} }",
        "captured",
    );
    rejects(
        "class Invalid { static void use(java.util.List<String> x){} void f(java.util.List<Integer> x){use(x);} }",
        "incompatible types",
    );
    rejects(
        "class Invalid { static <T> void same(java.util.List<T> x,java.util.List<T> y){} void f(java.util.List<String> x,java.util.List<Integer> y){same(x,y);} }",
        "incompatible types",
    );
}

#[test]
fn static_interface_methods_are_not_inherited_and_varargs_elements_must_be_accessible() {
    rejects(
        "interface Parent { static void f(){} } interface Child extends Parent {} class Invalid {void g(){Child.f();}}",
        "cannot find symbol",
    );
    rejects(
        "interface Parent { static void f(){} } class Invalid implements Parent {void g(){f();}}",
        "cannot find symbol",
    );
    rejects(
        "class Bar {private class Foo {} void m(Foo... x){} Foo get(){return null;}} class Invalid {void g(Bar b){b.m(b.get());}}",
        "inaccessible varargs element type",
    );
}

#[test]
fn repeatable_annotation_container_contracts_are_checked_at_declaration() {
    rejects(
        "import java.lang.annotation.*; @Repeatable(C.class) @interface A {} @interface C {A[] values();} class Invalid {}",
        "container must declare value()",
    );
    rejects(
        "import java.lang.annotation.*; @Repeatable(C.class) @interface A {} @interface C {A[] value(); int other();} class Invalid {}",
        "must have a default",
    );
    rejects(
        "import java.lang.annotation.*; @Documented @Repeatable(C.class) @interface A {} @interface C {A[] value();} class Invalid {}",
        "must also have",
    );
    rejects(
        "import java.lang.annotation.*; @Inherited @Repeatable(C.class) @interface A {} @interface C {A[] value();} class Invalid {}",
        "must also have",
    );
    rejects(
        "import java.lang.annotation.*; @Retention(RetentionPolicy.RUNTIME) @Repeatable(C.class) @interface A {} @interface C {A[] value();} class Invalid {}",
        "retention is shorter",
    );
    rejects(
        "import java.lang.annotation.*; @Repeatable(C.class) @interface A {} @Target(ElementType.TYPE_USE) @interface C {A[] value();} class Invalid {}",
        "targets not covered",
    );
    rejects(
        "import java.lang.annotation.*; @Repeatable(C.class) @interface A {} @interface C {A[] value();} @A @A @C({}) class Invalid {}",
        "cannot both be present",
    );
}

#[test]
fn casts_reject_provably_distinct_generic_arguments_and_supertypes() {
    rejects(
        "class Invalid { Object f(java.util.List<String> x){return (java.util.List<Integer>)x;} }",
        "inconvertible types",
    );
    rejects(
        "class Invalid { Object f(){return (java.util.Map<String,String>)System.getProperties();} }",
        "inconvertible types",
    );
    rejects(
        "class Invalid { static class Box<T>{} <U extends Integer,V extends String> void f(Box<V> x){Object o=(Box<U>)x;} }",
        "inconvertible types",
    );
    rejects(
        "class Invalid { static class A{} static class B extends A{} static class Box<T>{} <U extends B> void f(Box<? super A> x){Object o=(Box<U>)x;} }",
        "inconvertible types",
    );
    rejects(
        "class Invalid {interface I<T>{} static final class S implements I<String>{} <G extends I<G>> void f(S x){G g=(G)x;} }",
        "inconvertible types",
    );
}

#[test]
fn type_applications_check_arity_bounds_and_instantiability() {
    rejects(
        "class Invalid {static class Box<T,U>{} Box<String> value;}",
        "wrong number of type arguments",
    );
    rejects(
        "class Invalid {String value=new String<>(\"x\");}",
        "wrong number of type arguments",
    );
    rejects(
        "class Invalid<T> {T value=new T();}",
        "type variable cannot be instantiated",
    );
    rejects(
        "class Invalid<T> {class X extends Exception{}}",
        "generic class may not extend",
    );
    rejects(
        "class Invalid {static class Box<T extends Number>{} Box<String> value;}",
        "not within bounds",
    );
    rejects(
        "class Invalid {static class Box<T extends Number>{} Box<? super String> value;}",
        "not within bounds",
    );
    rejects(
        "class Invalid {static class Box<T extends Number>{} Box<? extends String> value;}",
        "not within bounds",
    );
    rejects(
        "class Invalid {static class Box<T extends Comparable<T>>{} Box<Object> value;}",
        "not within bounds",
    );
}

#[test]
fn intersection_bounds_reject_conflicting_inherited_methods() {
    rejects(
        "interface A{Number m();} interface B{String m();} class Invalid<T extends A & B>{}",
        "incompatible inherited methods",
    );
    rejects(
        "interface A{<T extends Number>T m();} interface B{<T>T m();} class Invalid<T extends A & B>{}",
        "incompatible inherited methods",
    );
    rejects(
        "interface A{java.util.List<String> m();} interface B{java.util.List<Integer> m();} class Invalid<T extends A & B>{}",
        "incompatible inherited methods",
    );
}

#[test]
fn array_creation_and_class_literals_reject_nonreifiable_types() {
    rejects(
        "class Invalid<T>{Object x=new T[1];}",
        "generic array creation",
    );
    rejects(
        "class Invalid{Object x=new java.util.List<String>[1];}",
        "generic array creation",
    );
    rejects(
        "class Invalid<T>{Class x=T[].class;}",
        "cannot be used in a class literal",
    );
    rejects(
        "class Invalid{Object x=new java.util.ArrayList<?>();}",
        "cannot be instantiated",
    );
}

#[test]
fn static_members_cannot_use_class_type_variables_in_their_signatures() {
    rejects(
        "class Invalid<T>{static T value;}",
        "non-static type variable",
    );
    rejects(
        "interface Invalid<T>{Invalid<T> VALUE=null;}",
        "non-static type variable",
    );
    rejects(
        "class Invalid<T>{static T value(){return null;}}",
        "non-static type variable",
    );
    rejects(
        "class Invalid<T>{static <U extends T> U value(){return null;}}",
        "non-static type variable",
    );
}

#[test]
fn explicit_member_type_arguments_constrain_values_bounds_and_throws() {
    rejects(
        "class Invalid {<T> void use(T value){} void f(){this.<Integer>use(\"x\");}}",
        "incompatible types",
    );
    rejects(
        "class Invalid {<T extends Number> void use(T value){} void f(){this.<String>use(null);}}",
        "not within bounds",
    );
    rejects(
        "class Invalid {<T> void use(T value){} void f(){this.<String,Integer>use(\"x\");}}",
        "wrong number of explicit type arguments",
    );
    rejects(
        "class Invalid {<T> Invalid(T value){} void f(){new <Integer>Invalid(\"x\");}}",
        "incompatible types",
    );
    rejects(
        "class Parent {<T> Parent(T value){}} class Invalid extends Parent {Invalid(){<Integer>super(\"x\");}}",
        "incompatible types",
    );
    rejects(
        "class Invalid {<T> Invalid(T value){} Invalid(){<Integer>this(\"x\");}}",
        "incompatible types",
    );
    rejects(
        "class Invalid {<E extends Exception> void fail() throws E {} void f(){this.<java.io.IOException>fail();}}",
        "unreported exception",
    );
    rejects(
        "class Invalid<X> {<A> Invalid(A value){} class Inner<Y> extends Invalid<X>{<B> Inner(){<Integer>super(\"x\");}}}",
        "incompatible types",
    );
    rejects(
        "class Invalid<X> {class Inner<Y>{<B> Inner(B value){} Inner(){<Integer>this(\"x\");}}}",
        "incompatible types",
    );
    rejects(
        "class Invalid<X> {class Inner<Y>{<B> Inner(B value){}} class Child<Z> extends Inner<Z>{Child(Invalid<X> outer){outer.<Integer>super(\"x\");}}}",
        "incompatible types",
    );
    rejects(
        "class Invalid {void f(){class Local{<B> Local(B value){} Local(){<Integer>this(\"x\");}}}}",
        "incompatible types",
    );
}

#[test]
fn generic_specialization_checks_inherited_signature_conflicts() {
    rejects(
        "class A<T>{void f(String s){}} class B<T> extends A<T>{void f(T t){}} class Invalid extends B<String>{}",
        "name clash after type substitution",
    );
    rejects(
        "abstract class A<T>{abstract void f(T t); public int f(Integer t){return 3;}} abstract class Invalid extends A<Integer>{}",
        "incompatible inherited methods",
    );
    rejects(
        "interface A{<T extends Number>T f();} interface B{<T>T f();} abstract class Invalid implements A,B{}",
        "name clash",
    );
}

#[test]
fn explicit_return_types_are_preserved_after_inference() {
    rejects(
        "class Invalid {<T>T identity(T value){return value;} void f(){Integer i=this.<Number>identity(1);}}",
        "incompatible types",
    );
    rejects(
        "class Invalid {static <T>T empty(){return null;} Integer f(){return Invalid.<String>empty();}}",
        "incompatible types",
    );
}

#[test]
fn multiple_inheritance_paths_cannot_disagree_on_generic_arguments() {
    rejects(
        "interface I<T>{} interface A extends I<String>{} interface B extends I<Integer>{} abstract class Invalid implements A,B{}",
        "different type arguments",
    );
    rejects(
        "interface I<T>{} class A implements I<String>{} class Invalid extends A implements I<Integer>{}",
        "different type arguments",
    );
    rejects(
        "interface I<T>{} interface A extends I{} interface B extends I<String>{} abstract class Invalid implements A,B{}",
        "different type arguments",
    );
}

#[test]
fn assignments_check_generic_arguments_of_type_variable_bounds() {
    rejects(
        "class Invalid{static class F<T>{} static class C<X extends F<F<? super X>>>{void f(X x){F<? super X> wrong=x;}}}",
        "incompatible types",
    );
    rejects(
        "class Invalid{<T extends java.util.List<String>> java.util.List<Integer> f(T value){return value;}}",
        "incompatible types",
    );
    rejects(
        "class Invalid{static class A{} static class B{} A f(boolean c,A a,B b){return c?a:b;}}",
        "incompatible types",
    );
}

#[test]
fn imports_reject_conflicting_types_and_ambiguous_static_fields() {
    rejects("import nonexistent.pack.Type;", "cannot find symbol: import");
    rejects("import java.util.List;class List{}", "already defined");
    rejects("import static java.util.Map.Entry;class Entry{}", "already defined");
    rejects("import static java.lang.Runnable.UNKNOWN;", "cannot find symbol: import");
    rejects("package p;import static p.A.f;class A{private static void f(){}}", "cannot find symbol: import");
    rejects("package p;import static p.A.*;class A{private static int value;}class Invalid{int x=value;}", "cannot find symbol");
    rejects("package p;import static p.A.f;import static p.B.f;class A{static void f(int n){}}class B{static void f(int n){}}class Invalid{void g(){f(1);}}", "cannot find symbol");
    rejects("package p;import static p.A.f;import static p.B.f;class A{static void f(int n){}}interface B{static void f(int n){}}class Invalid{void g(){f(1);}}", "cannot find symbol");
    rejects("package p;import static p.C.x;class A{static int x;}class C extends A{int x;}class Invalid{}", "cannot find symbol: import");
    rejects("import static java.lang.Math.abs;class Invalid{int abs(){return 0;}int f(){return abs(-1);}}", "cannot find symbol");
    rejects("package p;import static p.A.*;import static p.B.f;class A{static void f(){}}class B{static void f(int n){}}class Invalid{void g(){f();}}", "cannot find symbol");
    rejects(
        "import java.util.Date; import java.sql.Date; class Invalid{}",
        "conflicting imports",
    );
    rejects(
        "import static java.util.Map.Entry; import java.security.KeyStore.Entry; class Invalid{}",
        "conflicting imports",
    );
    rejects(
        "import java.security.KeyStore.Entry; import static java.util.Map.Entry; class Invalid{}",
        "conflicting imports",
    );
    rejects(
        "import static java.lang.Integer.MAX_VALUE; import static java.lang.Long.MAX_VALUE; class Invalid{long f(){return MAX_VALUE;}}",
        "ambiguous static field import",
    );
    rejects(
        "import java.util.Collections; class Invalid{Object value=Collections.<String>EMPTY_LIST;}",
        "explicit type arguments require a method invocation",
    );
}

#[test]
fn statement_syntax_and_nested_labels_are_checked() {
    rejects("class Invalid{void f(){label:try{break label;}finally{return;}int value=12;}}", "unreachable statement");
    rejects(
        "class Invalid{void f(){label: int value=1;}}",
        "declaration requires a block",
    );
    rejects(
        "class Invalid{void f(){label:{{label:{}}}}}",
        "already in use",
    );
    rejects("class Invalid{void f(){int i=1;(i=2);}}", "compiler.err.not.stmt");
    rejects(
        "class Invalid{void f(){String s=(Integer).toString(123);}}",
        "type name is not an expression",
    );
    rejects("class Invalid{void f(){1+2;}}", "compiler.err.not.stmt");
}

#[test]
fn final_parameters_cannot_be_assigned_even_in_dead_branches() {
    rejects(
        "class Invalid{void f(final int value){if(false)value=2;}}",
        "cannot assign a value to final variable",
    );
    rejects(
        "class Invalid{Invalid(final int value){value++;}}",
        "cannot assign a value to final variable",
    );
    rejects(
        "class Invalid{void f(){java.util.function.IntUnaryOperator op=(final int value)->++value;}}",
        "cannot assign a value to final variable",
    );
    rejects(
        "class Invalid{void f(){java.util.function.IntConsumer op=(final var value)->{value=2;};}}",
        "cannot assign a value to final variable",
    );
}

#[test]
fn inherited_returns_must_agree_on_generic_arguments() {
    rejects(
        "interface A{java.util.List<String> f();} interface B{java.util.List<Integer> f();} interface Invalid extends A,B{}",
        "incompatible inherited abstract method return types",
    );
    rejects(
        "class Box<T>{} interface A{} interface B{} interface C{} interface I1{Box<? extends A> f();} interface I2{Box<? extends B> f();} interface I3{Box<? extends C> f();} interface Invalid extends I1,I2,I3{}",
        "incompatible inherited abstract method return types",
    );
}

#[test]
fn source_fields_cannot_collide_with_inherited_synthetic_fields() {
    rejects(
        "class Invalid{class Parent{Object outer(){return Invalid.this;}} static class Child extends Parent{Invalid this$0; Child(Invalid outer){outer.super();}}}",
        "synthetic name conflict",
    );
    rejects("class Invalid{int value;String value;}", "already defined");
}

#[test]
fn enum_subclassing_and_oversized_method_code_are_rejected() {
    rejects(
        "enum E{A{void f(){}},B;void f(){}} class Invalid extends E{}",
        "cannot extend an enum type",
    );
    rejects(
        &format!(
            "class Invalid{{void f(){{{}}}}}",
            "{int[] a={1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20};}".repeat(1000)
        ),
        "code too large",
    );
}

#[test]
fn switch_yield_makes_following_statements_unreachable() {
    rejects(
        "class Invalid{int f(int n){return switch(n){case 0->{yield 1;System.out.println(n);} default->2;};}}",
        "unreachable statement",
    );
    rejects(
        "class Invalid{int f(int n){return switch(n){case 0:yield 1;System.out.println(n); default:yield 2;};}}",
        "unreachable statement",
    );
}

#[test]
fn lower_inference_bounds_cannot_require_unrelated_concrete_classes() {
    rejects(
        "class Invalid{static<S>void m(Iterable<? super S>a,Iterable<? super S>b){} void f(Iterable<String>a,Iterable<Integer>b){m(a,b);}}",
        "incompatible inferred intersection type",
    );
}
