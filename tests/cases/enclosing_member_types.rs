use rusty_javac::{CompilerConfig, compile};
use std::sync::atomic::{AtomicU64, Ordering};
static NEXT_TEMP_DIR: AtomicU64 = AtomicU64::new(0);
use std::{
    fs,
    path::PathBuf,
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

fn check(source: &str, reject: bool, version: u32) {
    let home = std::env::var_os("JAVA_HOME").expect("JAVA_HOME is required for javac comparison");
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "rusty-javac-enclosing-member-types-{}-{stamp}-{}",
        std::process::id(),
        NEXT_TEMP_DIR.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&root).unwrap();
    let source_file = root.join("EnclosingMemberTypes.java");
    fs::write(&source_file, source).unwrap();
    let java = PathBuf::from(home).join("bin");
    let javac = Command::new(java.join("javac.exe"))
        .args([
            "-encoding",
            "UTF-8",
            "-proc:none",
            "--release",
            &version.to_string(),
            "-d",
        ])
        .arg(root.join("javac"))
        .arg(&source_file)
        .output()
        .unwrap();
    assert_eq!(
        !javac.status.success(),
        reject,
        "javac: {}",
        String::from_utf8_lossy(&javac.stderr)
    );
    let mut config = CompilerConfig::new();
    config.java_version = version;
    config.source_files = vec![source_file.to_string_lossy().into_owned()];
    config.output_dir = root.join("rust").to_string_lossy().into_owned();
    let result = compile(config);
    if reject {
        assert!(result.is_err(), "invalid Java was accepted: {source}");
    } else {
        result.unwrap_or_else(|errors| panic!("{}", errors.join("\n")));
        let run = |directory: &str| {
            let runtime = if version == 8 {
                std::env::var_os("JAVA8_HOME").map(PathBuf::from)
                    .map(|home| home.join("bin/java.exe")).unwrap_or_else(|| java.join("java.exe"))
            } else { java.join("java.exe") };
            let out = Command::new(runtime)
                .args(["-Xverify:all", "-cp"])
                .arg(root.join(directory))
                .arg("EnclosingMemberTypes")
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "JVM: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            out.stdout
        };
        assert_eq!(run("rust"), run("javac"));
    }
    fs::remove_dir_all(root).unwrap();
}


#[test]
fn enclosing_wildcard_capture_does_not_become_the_current_outer_variable() {
    for version in [8,21] {
        check("class Outer<E>{void method(Outer<?>.Inner inner){E entry=inner.getE();}class Inner{E getE(){return null;}}}",true,version);
        check("class Outer<E>{class Inner{E getE(){return null;}}static void f(Outer<String>.Inner inner){Integer x=inner.getE();}}",true,version);
        check("class Outer<E>{class Inner{<T extends E>void take(T value){}}static void f(Outer<String>.Inner inner){inner.take(1);}}",true,version);
    }
}

#[test]
fn enclosing_applications_reach_returns_bounds_and_reflection_without_changing_raw_calls() {
    for version in [8,21] {
        check(r#"public class EnclosingMemberTypes {
            static class Outer<E>{
                E value;Outer(E value){this.value=value;}
                class Inner{E getE(){return value;}Inner self(){return this;}<T extends E>void take(T value){System.out.println(value);}}
                E method(Outer<? extends E>.Inner inner){return inner.getE();}
            }
            Outer<String>.Inner reflected;
            @SuppressWarnings("unchecked")public static void main(String[]args)throws Exception{
                Outer<String> outer=new Outer<String>("value");Outer<String>.Inner inner=outer.new Inner();
                System.out.println(inner.getE());System.out.println(outer.method(inner));inner.take("proper");
                Outer.Inner raw=inner;raw.take(1);System.out.println(raw.getE());
                Outer<Integer>.Inner fromRaw=raw;System.out.println(fromRaw==raw);
                System.out.println(EnclosingMemberTypes.class.getDeclaredField("reflected").getGenericType().getTypeName());
                System.out.println(Outer.Inner.class.getDeclaredMethod("self").getGenericReturnType().getTypeName());
            }
        }"#,false,version);
    }
}

#[test]
fn enclosing_applications_are_invariant_through_inference_arrays_bounds_and_method_references() {
    for version in [8,21] {
        let prefix="import java.util.function.*;class EnclosingMemberTypes{static class Outer<E>{class Inner{Inner self(){return this;}}}static<T>T identity(T value){return value;}";
        for member in [
            "void bad(Outer<String>.Inner i){Outer<Integer>.Inner j=i;}",
            "void bad(Outer<String>.Inner i){Outer<Integer>.Inner j=identity(i);}",
            "void bad(Outer<String>.Inner[] i){Outer<Integer>.Inner[] j=i;}",
            "static<T extends Outer<String>.Inner>void constrained(T i){}void bad(Outer<Integer>.Inner i){constrained(i);}",
            "void take(Outer<String>.Inner i){}Consumer<Outer<Integer>.Inner> bad=this::take;",
            "Function<Outer<String>.Inner,Outer<Integer>.Inner> bad=EnclosingMemberTypes::identity;",
            "void bad(Outer<String>.Inner i){Supplier<Outer<Integer>.Inner> s=i::self;}",
        ] {check(&format!("{prefix}{member}}}"),true,version);}
    }
}

#[test]
fn member_capture_preserves_declaration_bounds_but_checks_actual_enclosing_arguments() {
    let prefix="class EnclosingMemberTypes{static class Outer<E>{class Inner<U extends E>{U get(){return null;}}}";
    for version in [8,21] {
        for member in [
            "Outer<String>.Inner<Integer> bad;",
            "Outer<?>.Inner<Integer> bad;",
            "void bad(Outer<String>.Inner<?> i){Number value=i.get();}",
            "void bad(Outer<String>.Inner<?> i){String value=i.get();}",
            "static<T>void bad(Outer<T>.Inner<?> i){T value=i.get();}",
        ] {check(&format!("{prefix}{member}}}"),true,version);}
        check("class EnclosingMemberTypes{static class Outer<E>{class Inner<U extends E>{U get(){return null;}}void declaration(Outer<?>.Inner<?> i){E value=i.get();}}static<T>void proper(Outer<T>.Inner<T> i){T value=i.get();}static void string(Outer<String>.Inner<String> i){String value=i.get();}public static void main(String[]args){System.out.println(7);}}",false,version);
    }
}

#[test]
fn enclosing_applications_survive_supertype_projection_and_common_supertype_inference() {
    for version in [8,21] {
        check(r#"import java.util.function.*;public class EnclosingMemberTypes {
            static class Outer<E>{E value;Outer(E value){this.value=value;}
                class Inner<U> implements Supplier<E>{U tag;Inner(U tag){this.tag=tag;}public E get(){return value;}}}
            static class Derived extends Outer<String>.Inner<Integer>{Derived(Outer<String> outer){outer.super(2);}}
            static<T>T identity(T value){return value;}static<T>T choose(T a,T b){return a;}
            public static void main(String[]args){
                Outer<String> outer=new Outer<String>("value");Outer<String>.Inner<Integer> first=outer.new Inner<Integer>(1);
                Derived second=new Derived(outer);Supplier<String> direct=first;Supplier<String> inherited=second;
                Supplier<String> inferred=identity(first);Outer<?>.Inner<?> common=choose(first,second);
                System.out.println(direct.get());System.out.println(inherited.get());System.out.println(inferred.get());System.out.println(common.get());
                System.out.println(Derived.class.getGenericSuperclass().getTypeName());
            }
        }"#,false,version);
        check("class EnclosingMemberTypes{static class Outer<E>{class Inner{}}static class Derived extends Outer<String>.Inner{Derived(Outer<String> outer){outer.super();}}void bad(Derived i){Outer<Integer>.Inner j=i;}}",true,version);
    }
}

#[test]
fn enclosing_declaration_variables_are_rigid_while_raw_member_bounds_are_erased() {
    for version in [8,21] {
        for source in [
            "class Outer<E>{class Inner{<Z extends E>void take(Z z){}}static<T>void bad(Outer<T>.Inner i){i.take(1);}}",
            "class Outer<E extends Number>{class Inner{<Z extends E>void take(Z z){}}static<T extends Number>void bad(Outer<T>.Inner i){i.take(1);}}",
            r#"class Outer<E extends Number>{class Inner{<Z extends E>void take(Z z){}}static void bad(Outer.Inner i){i.take("bad");}}"#,
        ] {check(source,true,version);}
        check(r#"public class EnclosingMemberTypes {
            static class Outer<E extends Number>{class Inner{
                <Z extends E>String take(Z value){return "typed";}String take(Object value){return "object";}
                String proper(){return take(1);}
            }}
            static<T extends Number>void proper(Outer<T>.Inner i,T value){i.take(value);}
            public static void main(String[]args){Outer<Number> outer=new Outer<Number>();Outer<Number>.Inner typed=outer.new Inner();
                System.out.println(typed.proper());Outer.Inner raw=typed;System.out.println(raw.take(1));proper(typed,2);}
        }"#,false,version);
    }
}

#[test]
fn static_member_types_keep_only_their_own_parameter_section() {
    for version in [8,21] {
        check("class Outer<E>{static class Nested<U>{}}class EnclosingMemberTypes{Outer<String>.Nested<Integer> bad;}",true,version);
        check("class Outer<E>{static class Nested<U>{}}class EnclosingMemberTypes{Outer.Nested<String,Integer> bad;}",true,version);
        check(r#"import java.util.*;public class EnclosingMemberTypes {
            static class Outer<E>{static class Nested<U>{U value;Nested(U value){this.value=value;}U get(){return value;}}}
            Outer.Nested<String> nested;Map.Entry<String,Integer> entry;
            public static void main(String[]args)throws Exception{
                Outer.Nested<String> nested=new Outer.Nested<String>("static");
                Map.Entry<String,Integer> entry=new AbstractMap.SimpleEntry<String,Integer>("entry",7);
                Map.Entry raw=entry;Map.Entry<String,Long> unchecked=raw;
                System.out.println(nested.get());System.out.println(entry.getKey()+":"+entry.getValue());System.out.println(unchecked==raw);
                System.out.println(Outer.Nested.class.getTypeParameters().length);System.out.println(Map.Entry.class.getTypeParameters().length);
                System.out.println(EnclosingMemberTypes.class.getDeclaredField("nested").getGenericType().getTypeName());
                System.out.println(EnclosingMemberTypes.class.getDeclaredField("entry").getGenericType().getTypeName());
            }
        }"#,false,version);
    }
}

#[test]
fn casts_compare_outer_and_inner_type_arguments_before_erasure() {
    for version in [8, 21] {
        for array in ["", "[]"] {
            for (target, reject) in [
                ("Outer<Integer>.Inner<Long>", false),
                ("Outer<? extends Number>.Inner<Long>", false),
                ("Outer<Integer>.Inner<? extends Number>", false),
                ("Outer<? extends Number>.Inner<? extends Number>", false),
                ("Outer<? super Number>.Inner<Long>", true),
                ("Outer<Integer>.Inner<? super Number>", true),
                ("Outer<? super Number>.Inner<? super Number>", true),
                ("Outer<? extends String>.Inner<Long>", true),
                ("Outer<Integer>.Inner<? extends String>", true),
                ("Outer<? super String>.Inner<Long>", true),
                ("Outer<Integer>.Inner<? super String>", true),
            ] {
                let source = format!("public class EnclosingMemberTypes {{ class Outer<S> {{ class Inner<T> {{}} }} Object test(Outer<Integer>.Inner<Long>{array} value) {{ return ({target}{array})value; }} public static void main(String[] args) {{ if(new EnclosingMemberTypes().test(null)!=null)throw new AssertionError(); }} }}");
                check(&source, reject, version);
            }
        }
    }
}

#[test]
fn invariant_cast_arguments_preserve_full_enclosing_type_identity() {
    for version in [8, 21] {
        for (target, reject) in [
            ("Outer<Integer>.Inner<Long>", false),
            ("Outer<Long>.Inner<Long>", true),
            ("Outer<Integer>.Inner<Integer>", true),
            ("Outer<? extends Number>.Inner<Long>", true),
        ] {
            let source = format!("public class EnclosingMemberTypes {{ class Outer<S> {{ class Inner<T> {{}} }} Object test(java.util.List<Outer<Integer>.Inner<Long>> value) {{ return (java.util.List<{target}>)value; }} public static void main(String[] args) {{ if(new EnclosingMemberTypes().test(null)!=null)throw new AssertionError(); }} }}");
            check(&source, reject, version);
        }
        check("public class EnclosingMemberTypes { class Outer<S> { class Inner<T>{} } Object test(java.util.List<Outer<?>.Inner<?>> value){return (java.util.List<Outer<? extends Object>.Inner<? extends Object>>)value;} public static void main(String[]args){if(new EnclosingMemberTypes().test(null)!=null)throw new AssertionError();}}", false, version);
    }
}

#[test]
fn lexical_inherited_and_local_member_types_preserve_enclosing_arguments() {
    for version in [8, 21] {
        check("class Base<T>{class B{T get(){return null;}}} class Fixed extends Base<String>{static class Nested{String read(B b){return b.get();}}} public class EnclosingMemberTypes<T>{T value;T read(){class Local{T get(){return value;}}return new Local().get();}public static void main(String[]args){EnclosingMemberTypes<String> o=new EnclosingMemberTypes<>();o.value=\"ok\";System.out.println(o.read());}}",false,version);
        check("class Base<T>{class B{T get(){return null;}}} class Fixed extends Base<String>{static class Nested{Integer read(B b){return b.get();}}}",true,version);
        check("class Base<T>{class B{T get(){return null;}}} class Generic<T>extends Base<T>{static class Nested{Object read(B b){return b.get();}}}",true,version);
        check("class Base<T>{class B{T get(){return null;}}} public class EnclosingMemberTypes<T>extends Base<T>{class Nested{T read(B b){return b.get();}}public static void main(String[]args){}}",false,version);
    }
}
