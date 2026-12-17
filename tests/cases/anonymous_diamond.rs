use rusty_javac::{CompilerConfig, compile};
use std::sync::atomic::{AtomicU64, Ordering};
static NEXT_TEMP_DIR: AtomicU64 = AtomicU64::new(0);
use std::{fs, path::PathBuf, process::Command, time::{SystemTime, UNIX_EPOCH}};

fn check(source: &str, reject: bool, version: u32) {
    let home = std::env::var_os(if version == 8 { "JAVA8_HOME" } else { "JAVA_HOME" })
        .expect("JAVA_HOME and JAVA8_HOME are required for javac comparison");
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let root = std::env::temp_dir().join(format!("rusty-javac-anonymous-diamond-{}-{stamp}-{}", std::process::id(), NEXT_TEMP_DIR.fetch_add(1, Ordering::Relaxed)));
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(root.join("javac")).unwrap();
    let source_file = root.join("AnonymousDiamond.java");
    fs::write(&source_file, source).unwrap();
    let java = PathBuf::from(home).join("bin");
    let mut command = Command::new(java.join("javac.exe"));
    command.args(["-encoding", "UTF-8", "-proc:none"]);
    if version == 8 { command.args(["-source", "8", "-target", "8"]); }
    else { command.args(["--release", &version.to_string()]); }
    let javac = command.arg("-d").arg(root.join("javac")).arg(&source_file).output().unwrap();
    assert_eq!(!javac.status.success(), reject, "source: {source}\njavac: {}", String::from_utf8_lossy(&javac.stderr));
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
                .arg(root.join(directory)).arg("AnonymousDiamond").output().unwrap();
            assert!(out.status.success(), "JVM: {}", String::from_utf8_lossy(&out.stderr));
            out.stdout
        };
        assert_eq!(run("rust"), run("javac"));
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn anonymous_diamond_inferred_arguments_must_be_denotable_and_accessible() {
    let prefix = r#"public class AnonymousDiamond {
        static class Box<T> { Box(){} Box(T value){} }
        static class Pair<T,U> { Pair(T t,U u){} }
        interface Bound<T> {}
        static class Recursive<E extends Bound<E>> { Recursive(){} Recursive(E e){} }
        static class Multiple<E extends A & B> {}
        static class Named implements Bound<Named>, A, B {}
        interface A {} interface B {}
        static class Holder<T> {
            private class Hidden {}
            void accept(Holder<Hidden> value) {}
        }
        static <T> T identity(T value) { return value; }
        static <E extends Bound<E>> void consume(Recursive<E> value) {}
    "#;
    let negatives = [
        "void test(Box<? extends Integer> value) { Box<?> x=new Box<>(value){}; }",
        "void test(Box<?> value) { Object x=new Box<>(value){}; }",
        "void test(Box<?> first, Box<? extends Number> second) { Pair<?,?> x=new Pair<>(first,second){}; }",
        "void test() { Recursive<?> x=new Recursive<>(){}; }",
        "void test() { Object x=new Recursive<>(){}; }",
        "void test() { Multiple<?> x=new Multiple<>(){}; }",
        "void test() { consume(new Recursive<>(){}); }",
    ];
    for version in [9, 21] {
        for member in negatives { check(&format!("{prefix}{member}}}"), true, version); }
        check("class AnonymousDiamond { void test(){new Foreign<String>().accept(new Foreign<>(){});} } class Foreign<T>{private class Hidden{} void accept(Foreign<Hidden> value){} }", true, version);
        check("class AnonymousDiamond { void test(){new Foreign<String>().accept(new Foreign<>(){});} } class Foreign<T>{private class Hidden{} void accept(Foreign<java.util.List<Hidden>> value){} }", true, version);
        check("class AnonymousDiamond { void test(){new Foreign<String>().accept(new Foreign<>(){});} } class Foreign<T>{private class Hidden{} void accept(Foreign<Hidden[]> value){} }", true, version);
        let positives = [
            "static void test(Box<?> value) { Box<?> x=new Box<>(value); }",
            "static void test(Box<?> value) { Box<Box<?>> x=new Box<>(value){}; }",
            "static void test(Box<? super Object> value) { Box<?> x=new Box<>(value){}; }",
            "static void test() { new Holder<String>().accept(new Holder<>()); }",
            "static void test() { new Holder<String>().accept(new Holder<>(){}); }",
            "static void test() { Box<?> x=new Box<>(){}; }",
            "static void test() { Recursive x=new Recursive(){}; }",
            "static <E extends Bound<E>> void test(E value) { Recursive<E> x=new Recursive<>(value){}; }",
            "static <E extends Bound<E>> void test() { Recursive<E> x=new Recursive<>(){}; }",
            "static <E extends Bound<E>> void test() { Recursive<E> x=identity(new Recursive<>(){}); }",
            "static <E extends Bound<E>> Recursive<E> test() { return new Recursive<>(){}; }",
            "static <E extends Bound<E>> void test() { java.util.function.Supplier<Recursive<E>> supplier=()->new Recursive<>(){}; supplier.get(); }",
            "static <Z extends A & B> void test(Z value) { Box<Z> x=new Box<>(value){}; }",
            "static <Z extends A & B> void test() { Box<Z> x=new Box<>(){}; }",
            "static <Z extends A & B> void test() { Multiple<Z> x=new Multiple<>(){}; }",
            "static void test() { Box<java.util.List<?>> x=new Box<>(){}; }",
            "static void test() { Recursive<Named> x=new Recursive<>(){}; }",
        ];
        for member in positives {
            let argument = if member.contains("test(Box<?> value)") || member.contains("test(Box<? super Object> value)") { "new Box<Object>()" }
                else if member.contains("test(E value)") || member.contains("test(Z value)") { "new Named()" }
                else { "" };
            check(&format!("{prefix}{member} public static void main(String[] args){{test({argument});System.out.println(7);}}}}"), false, version);
        }
    }
    // Explicit anonymous instantiations remain available at the Java 8 boundary.
    check(&format!("{prefix} static <E extends Bound<E>> void test() {{ Recursive<E> x=new Recursive<E>(){{}}; }} public static void main(String[] args){{test();System.out.println(8);}}}}"), false, 8);
}

#[test]
fn diamond_target_constraints_must_satisfy_declared_bounds_through_supertypes() {
    let prefix = r#"public class AnonymousDiamond {
        interface Super<T> {}
        interface Child<T extends Number> extends Super<T> {}
        static class Parent<T> {}
        static class Middle<T> extends Parent<T> {}
        static class Bounded<T extends Number> extends Middle<T> {}
        static class Overlap<T extends Number & Runnable> extends Parent<T> {}
        interface Bound<T> {}
        static class Recursive<E extends Bound<E>> {}
    "#;
    for version in [8, 9, 21] {
        for rhs in if version == 8 { vec!["new Bounded<>()"] }
            else { vec!["new Bounded<>()", "new Bounded<>(){}"] } {
            for target in ["Parent<String>", "Parent<? extends String>", "Parent<? super String>"] {
                check(&format!("{prefix} void test(){{{target} value={rhs};}}}}"), true, version);
            }
            check(&format!("{prefix} static <X> void test(){{Parent<X> value={rhs};}}}}"), true, version);
            for target in ["Parent<Integer>", "Parent<Number>", "Parent<?>", "Parent<? super Integer>", "Parent<? extends Object>"] {
                check(&format!("{prefix} static void test(){{{target} value={rhs};}} public static void main(String[] args){{test();System.out.println(9);}}}}"), false, version);
            }
            check(&format!("{prefix} static <X extends Number> void test(){{Parent<X> value={rhs};}} public static void main(String[] args){{test();System.out.println(9);}}}}"), false, version);
        }
        if version >= 9 {
            check(&format!("{prefix} void test(){{Super<String> value=new Child<>(){{}};}}}}"), true, version);
            check(&format!("{prefix} static void test(){{Super<Number> value=new Child<>(){{}};}} public static void main(String[] args){{test();System.out.println(9);}}}}"), false, version);
            check(&format!("{prefix} void test(){{Parent<? extends Number> value=new Overlap<>(){{}};}}}}"), true, version);
        }
        check(&format!("{prefix} static void test(){{Parent<? extends Number> value=new Overlap<>();}} public static void main(String[] args){{test();System.out.println(9);}}}}"), false, version);
        check(&format!("{prefix} static void test(){{Parent<String> raw=new Bounded(); Recursive<?> recursive=new Recursive<>();}} public static void main(String[] args){{test();System.out.println(9);}}}}"), false, version);
    }
}

#[test]
fn anonymous_diamond_targets_reach_generic_lambda_results_and_override_bridges() {
    let source = r#"
import java.util.*;
import java.util.function.*;
public class AnonymousDiamond {
    static abstract class Base<T> { final T stored; Base(T value){stored=value;} public abstract T apply(T value); }
    static <Argument,Result> List<Result> transform(List<Argument> input,
            Function<? super Argument,? extends Result> function) {
        List<Result> result=new ArrayList<>();result.add(function.apply(null));return result;
    }
    static <T> Function<T,T> named() { return new Function<>() { public T apply(T value) { return value; } }; }
    public static void main(String[] args) {
        Function<String,Double> direct=new Function<>() { public Double apply(String value) { return Double.valueOf(value); } };
        List<Function<String,Double>> list=transform(null,builder->new Function<>() { public Double apply(String value) { return Double.valueOf(value); } });
        List<Function<String,Double>> block=transform(null,builder->{return new Function<>() { public Double apply(String value) { return Double.valueOf(value); } };});
        System.out.println(direct.apply("1.5"));System.out.println(list.get(0).apply("2.5"));System.out.println(block.get(0).apply("3.5"));
        System.out.println(AnonymousDiamond.<String>named().apply("named"));
        System.out.println(list.get(0).getClass().getGenericInterfaces()[0].getTypeName());
        Base<String> base=new Base<>("base:"){public String apply(String value){return stored+value;}};
        Supplier<Base<String>> factory=()->new Base<>("lambda:"){public String apply(String value){return stored+value;}};
        System.out.println(base.apply("value"));System.out.println(factory.get().apply("value"));
        System.out.println(base.getClass().getGenericSuperclass().getTypeName());
    }
}
"#;
    for version in [9, 21] {
        check(source, false, version);
        for target in ["Object", "Function", "Function<Object,Object>"] {
            check(&format!("import java.util.function.Function;class AnonymousDiamond{{{target} value=new Function<>(){{public Double apply(String value){{return null;}}}};}}"), true, version);
        }
        check("import java.util.function.Function;class AnonymousDiamond{Function<String,Double> value=new Function<>(){public Double apply(Integer value){return null;}};}", true, version);
    }
    check(&source.replace("new Function<>()", "new Function<String,Double>()").replace("new Base<>", "new Base<String>")
        .replace("return new Function<String,Double>() { public T apply(T value)", "return new Function<T,T>() { public T apply(T value)"), false, 8);
}

#[test]
fn anonymous_diamond_methods_must_override_unless_private() {
    for version in [9, 21] {
        for access in ["public", "protected", ""] {
            let source=format!("class AnonymousDiamond{{interface Box<T>{{default Object value(){{return null;}}}}Object field=new Box<>(){{{access}void extra(){{}}}};}}");
            check(&source,true,version);
        }
        check(r#"
class AnonymousDiamond {
    static class Outer{class Inner<T>{}}
    Object value=new Outer().new Inner<>(){public void extra(){}};
}
"#,true,version);
        check(r#"
public class AnonymousDiamond {
    interface Box<T>{default Object value(){return null;}}
    public static void main(String[] args){
        Box<?> value=new Box<>(){public String value(){return helper();}private String helper(){return "diamond";}};
        System.out.println(value.value());
        System.out.println(new Box<String>(){public String value(){return "explicit";}int extra(){return 7;}}.extra());
    }
}
"#,false,version);
    }
}

#[test]
fn diamond_expressions_hide_anonymous_only_members() {
    for version in [9, 21] {
        check(r#"
import java.util.*;
class AnonymousDiamond {
    static class Box<T>{void value(){}}
    void test(){Collections.singletonList(new Box<>(){private void helper(){}}).get(0).helper();}
}
"#,true,version);
        check(r#"
import java.util.*;
public class AnonymousDiamond {
    static class Box<T>{public Object value(){return "base";}}
    public static void main(String[] args){
        System.out.println(Collections.singletonList(new Box<>(){public String value(){return "diamond";}}).get(0).value());
        System.out.println(new Box<String>(){private int helper(){return 11;}}.helper());
    }
}
"#,false,version);
    }
}

#[test]
fn var_initializers_keep_the_anonymous_type_and_private_members() {
    for version in [11, 21] {
        check(r#"
import java.util.*;
public class AnonymousDiamond {
    static class Box<T>{}
    public static void main(String[] args){
        var list=new ArrayList<>(){private int helper(){return 7;}};
        System.out.println(list.helper());
        var fields=(new Box<>(){int field=11;private int helper(){return field+2;}});
        System.out.println(fields.field);System.out.println(fields.helper());
        var copied=fields;System.out.println(copied.helper());
    }
}
"#,false,version);
    }
}
