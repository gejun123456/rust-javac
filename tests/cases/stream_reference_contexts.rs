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
        "rusty-javac-stream-reference-contexts-{}-{stamp}-{}",
        std::process::id(),
        NEXT_TEMP_DIR.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&root).unwrap();
    let source_file = root.join("StreamReferenceContexts.java");
    fs::write(&source_file, source).unwrap();
    let java = PathBuf::from(home).join("bin");
    let oracle = if version == 8 {
        PathBuf::from(std::env::var_os("JAVA8_HOME").expect("JAVA8_HOME is required"))
            .join("bin")
    } else { java.clone() };
    fs::create_dir_all(root.join("javac")).unwrap();
    let mut command = Command::new(oracle.join("javac.exe"));
    command.args(["-encoding", "UTF-8", "-proc:none"]);
    if version == 8 { command.args(["-source", "8", "-target", "8"]); }
    else { command.args(["--release", "21"]); }
    let javac = command.arg("-d").arg(root.join("javac"))
        .arg(&source_file).output().unwrap();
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
        assert!(result.is_err(), "invalid Java was accepted");
    } else {
        result.unwrap_or_else(|errors| panic!("{}", errors.join("\n")));
        let run = |directory: &str| {
            let runtime = if version == 8 {
                std::env::var_os("JAVA8_HOME")
                    .map(PathBuf::from)
                    .map(|home| home.join("bin/java.exe"))
                    .unwrap_or_else(|| java.join("java.exe"))
            } else {
                java.join("java.exe")
            };
            let out = Command::new(runtime)
                .args(["-Xverify:all", "-cp"])
                .arg(root.join(directory))
                .arg("StreamReferenceContexts")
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
fn referenced_results_flow_forward_through_stream_receivers() {
    for version in [8,21] {
        for source in [
            r#"import java.util.*; import java.util.stream.*; import java.lang.reflect.*;
public class StreamReferenceContexts {static class C {String getPath(){return "ok";}}
static String test(Object[] a){return Arrays.stream(a).filter(C.class::isInstance).map(C.class::cast).map(C::getPath).map(p->p.isEmpty()?"/":p).findFirst().orElse("");}public static void main(String[]args){System.out.println(test(new Object[]{new C()}));}}"#,
            r#"import java.util.*; import java.util.stream.*; import java.lang.reflect.*;
public class StreamReferenceContexts {static class C {String getPath(){return "ok";}}
static String test(Object[] a){return Arrays.stream(a).filter(C.class::isInstance).<C>map(C.class::cast).map(C::getPath).map(p->p.isEmpty()?"/":p).findFirst().orElse("");}public static void main(String[]args){System.out.println(test(new Object[]{new C()}));}}"#,
            r#"import java.util.*; import java.util.stream.*; import java.lang.reflect.*;
public class StreamReferenceContexts {static class C {String getPath(){return "ok";}}
static C test(Object[] a){return Arrays.stream(a).map(C.class::cast).findFirst().orElse(null);}public static void main(String[]args){System.out.println(test(new Object[]{new C()}).getPath());}}"#,
            r#"import java.util.*; import java.util.stream.*; import java.lang.reflect.*;
public class StreamReferenceContexts {static class C {String getPath(){return "ok";}}
static String test(Object[] a){Stream<C> s=Arrays.stream(a).filter(C.class::isInstance).map(C.class::cast);return s.map(C::getPath).map(p->p.isEmpty()?"/":p).findFirst().orElse("");}public static void main(String[]args){System.out.println(test(new Object[]{new C()}));}}"#,
            r#"import java.util.*; import java.util.stream.*; import java.lang.reflect.*;
public class StreamReferenceContexts {static class C {String getPath(){return "ok";}}
static Class<?> test(List<Method> m){return m.stream().map(Method::getParameterTypes).<Class<?>>flatMap(Arrays::stream).filter(t->!t.isPrimitive()).findFirst().orElse(null);}public static void sample(String text,int count){}public static void main(String[]args)throws Exception{System.out.println(test(Arrays.asList(StreamReferenceContexts.class.getDeclaredMethod("sample",String.class,int.class))));}}"#,
            r#"import java.util.*; import java.util.stream.*; import java.lang.reflect.*;
public class StreamReferenceContexts {static class C {String getPath(){return "ok";}}
static Class<?> test(List<Method> m){return m.stream().map(Method::getParameterTypes).flatMap(Arrays::stream).filter(t->!t.isPrimitive()).findFirst().orElse(null);}public static void sample(String text,int count){}public static void main(String[]args)throws Exception{System.out.println(test(Arrays.asList(StreamReferenceContexts.class.getDeclaredMethod("sample",String.class,int.class))));}}"#,
            r#"import java.util.*; import java.util.stream.*; import java.lang.reflect.*;
public class StreamReferenceContexts {static class C {String getPath(){return "ok";}}
static Class<?> test(List<Method> m){return m.stream().map(Method::getParameterTypes).flatMap(a->Arrays.stream(a)).filter(t->!t.isPrimitive()).findFirst().orElse(null);}public static void sample(String text,int count){}public static void main(String[]args)throws Exception{System.out.println(test(Arrays.asList(StreamReferenceContexts.class.getDeclaredMethod("sample",String.class,int.class))));}}"#,
            r#"import java.util.*; import java.util.stream.*; import java.lang.reflect.*;
public class StreamReferenceContexts {static class C {String getPath(){return "ok";}}
static Class<?> test(List<Method> m){Stream<Class<?>> s=m.stream().map(Method::getParameterTypes).flatMap(Arrays::stream);return s.filter(t->!t.isPrimitive()).findFirst().orElse(null);}public static void sample(String text,int count){}public static void main(String[]args)throws Exception{System.out.println(test(Arrays.asList(StreamReferenceContexts.class.getDeclaredMethod("sample",String.class,int.class))));}}"#,
        ] { check(source,false,version); }
    }
}

#[test]
fn generic_references_keep_proper_targets_and_caller_variables() {
    let source=r#"import java.util.*;import java.util.stream.*;import java.util.function.*;
public class StreamReferenceContexts {
 static<T>Function<T[],Stream<T>> same(){return Arrays::stream;}
 static Stream<Object> widened(String[]values){Function<String[],Stream<Object>> f=Arrays::stream;return f.apply(values);}
 static Stream<? extends CharSequence> upper(String[]values){Function<String[],Stream<? extends CharSequence>> f=Arrays::stream;return f.apply(values);}
 public static void main(String[]args){System.out.println(StreamReferenceContexts.<String>same().apply(new String[]{"x"}).findFirst().get());System.out.println(widened(new String[]{"y"}).findFirst().get());System.out.println(upper(new String[]{"z"}).findFirst().get());}
}"#;
    for version in [8,21] { check(source,false,version); }
}

#[test]
fn stream_lambda_inputs_do_not_change_fixed_parameters_or_standalone_receivers() {
    for version in [8,21] {
        for source in [
            r#"import java.util.stream.*;public class StreamReferenceContexts{static class C{String getPath(){return "x";}}void bad(Stream<C>s){s.map(C::getPath).map((Integer p)->p.intValue());}}"#,
            r#"import java.util.stream.*;public class StreamReferenceContexts{static class C{String getPath(){return "x";}}void bad(Stream<C>s){s.map(C::getPath).map(p->p.intValue());}}"#,
            r#"import java.util.stream.*;public class StreamReferenceContexts{void bad(Stream<Object>s){s.map(Object::toString).map((Object p)->p.isEmpty());}}"#,
            r#"import java.util.stream.*;public class StreamReferenceContexts{<X>Stream<X>bad(Stream<String>s){return s.map(String::trim);}}"#,
            r#"import java.util.stream.*;public class StreamReferenceContexts{Stream<String>bad(){return Stream.empty().map(s->s.trim());}}"#,
            r#"import java.util.stream.*;public class StreamReferenceContexts{Stream<String>bad(Stream<Object>s){return s.map(o->o.trim());}}"#,
            r#"import java.util.*;import java.util.stream.*;public class StreamReferenceContexts{<T>Stream<T>bad(Stream<String[]>s){return s.flatMap(Arrays::stream);}}"#,
            r#"import java.util.*;import java.util.stream.*;import java.util.function.*;public class StreamReferenceContexts{<T>Function<T[],Stream<String>>bad(){return Arrays::stream;}}"#,
            r#"import java.util.*;import java.util.stream.*;import java.util.function.*;public class StreamReferenceContexts{Function<String[],Stream<Integer>>bad(){return Arrays::stream;}}"#,
            r#"import java.util.stream.*;public class StreamReferenceContexts{<X>Stream<String>bad(Stream<X>s){return s.map(x->x).map(y->y.trim());}}"#,
            r#"import java.util.stream.*;public class StreamReferenceContexts{Stream<String>bad(Stream<Object>s){return s.map(x->x).map(String::trim);}}"#,
        ] { check(source,true,version); }
    }
}

#[test]
fn conditional_wildcard_results_remain_existential_until_the_invocation_captures_them() {
    for version in [8,21] {
        check(r#"import java.util.*;import java.util.stream.*;import java.lang.reflect.*;
public class StreamReferenceContexts{
 static List<Class<?>>direct(Stream<Class<?>>s){return s.map(t->t.isArray()?t.getComponentType():t).collect(Collectors.toList());}
 static List<Class<?>>reflected(Collection<Method>methods){return methods.stream().map(Method::getParameterTypes).flatMap(Stream::of).filter(t->!t.isPrimitive()&&!t.equals(String.class)).map(t->t.isArray()?t.getComponentType():t).collect(Collectors.toList());}
 public static void sample(String[]text,int count){}
 public static void main(String[]args)throws Exception{List<Class<?>>result=direct(Stream.<Class<?>>of(String[].class,Integer.class));System.out.println(result.get(0).getName()+":"+result.get(1).getName());System.out.println(reflected(Arrays.asList(StreamReferenceContexts.class.getDeclaredMethod("sample",String[].class,int.class))).get(0).getName());}
}"#,false,version);
        if version == 21 {
            check(r#"import java.util.*;import java.util.stream.*;public class StreamReferenceContexts{
                static Collection<Class<?>>values(Stream<Class<?>>s){return s.map(t->t.isArray()?t.getComponentType():t).toList();}
                public static void main(String[]args){System.out.println(values(Stream.<Class<?>>of(String[].class,Integer.class)).size());}
            }"#,false,version);
        }
        for source in [
            r#"import java.util.function.*;public class StreamReferenceContexts{Function<Class<?>,Class<String>>bad(){return t->t.isArray()?t.getComponentType():t;}}"#,
            r#"import java.util.function.*;public class StreamReferenceContexts{<T>Function<Class<?>,Class<T>>bad(){return t->t.isArray()?t.getComponentType():t;}}"#,
            r#"import java.util.function.*;public class StreamReferenceContexts{static<T>Class<T>id(Class<T>t){return t;}Function<Class<?>,Class<String>>bad(boolean flag){return t->flag?id(t):id(t);}}"#,
        ] { check(source,true,version); }
    }
}
