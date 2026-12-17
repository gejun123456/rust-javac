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
        "rusty-javac-exception-roots-{}-{stamp}-{}",
        std::process::id(),
        NEXT_TEMP_DIR.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&root).unwrap();
    let source_file = root.join("ExceptionRoots.java");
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
        assert!(result.is_err(), "invalid Java was accepted");
    } else {
        result.unwrap_or_else(|errors| panic!("{}", errors.join("\n")));
        let run = |directory: &str| {
            let out = Command::new(java.join("java.exe"))
                .args(["-Xverify:all", "-cp"])
                .arg(root.join(directory))
                .arg("ExceptionRoots")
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
fn an_enclosing_catch_does_not_handle_checked_exceptions_from_a_lambda() {
    for version in [8, 21] {
        for source in [
            "import java.io.*;class ExceptionRoots{void f(){try{Runnable r=()->{throw new IOException();};}catch(Exception ex){}}}",
            "import java.io.*;class ExceptionRoots{static void throwing()throws IOException{}void f(){try{Runnable r=ExceptionRoots::throwing;}catch(Throwable ex){}}}",
            "import java.util.function.*;class ExceptionRoots{void f(){try{Supplier<String> r=()->{throw new Exception();};}catch(Throwable ex){}}}",
        ] {
            check(source, true, version);
        }
        check(
            r#"
import java.io.*;import java.util.concurrent.*;
public class ExceptionRoots {
    public static void main(String[]args)throws Exception {
        Runnable runnable=()->{try{throw new IOException("inner");}catch(IOException value){System.out.println(value.getMessage());}};
        runnable.run();
        Callable<String> callable=()->{throw new IOException("checked");};
        try{callable.call();}catch(Exception value){System.out.println(value.getMessage());}
    }
}
"#,
            false,
            version,
        );
    }
}

#[test]
fn nested_throwing_functions_retain_outer_lambda_parameter_types() {
    for version in [8, 21] {
        check(
            r#"
import java.util.*;import java.util.function.*;import java.io.*;import java.net.*;
public class ExceptionRoots {
    interface F<T,R,E extends Exception>{R apply(T value)throws E;}
    interface B<T,U,R,E extends Exception>{R apply(T first,U second)throws E;}
    static<T,R,E extends Exception>Function<T,R> wrap(F<T,R,E> function)throws E {
        return value->{try{return function.apply(value);}catch(Exception ex){throw new RuntimeException(ex);}};
    }
    static<T,U,R,E extends Exception>BiFunction<T,U,R> wrap(B<T,U,R,E> function)throws E {
        return (first,second)->{try{return function.apply(first,second);}catch(Exception ex){throw new RuntimeException(ex);}};
    }
    static String create(String value)throws UnsupportedEncodingException,BindException{return value+"!";}
    public static void main(String[]args) {
        try {
            BiFunction<String,String,Optional<String>> function=wrap((first,second)-> {
                return Optional.of(first).map(wrap(value->create(value)));
            });
            System.out.println(function.apply("typed","unused").get());
        }catch(Exception ex){throw new AssertionError(ex);}
    }
}

"#,
            false,
            version,
        );
    }
}

#[test]
fn generic_factory_inputs_receive_the_selected_invocation_parameter_type() {
    for version in [8, 21] {
        check(r#"
import java.io.*;
public class ExceptionRoots {
    interface Input<T,E extends Exception>{}
    static final class Token{}
    static<T,E extends Exception>T invoke(Input<T,E> value)throws IOException,E {
        System.out.println(value==null);return null;
    }
    static<T>T any(){return null;}
    static<T>void when(T value){}
    static void token(Token value){System.out.println(value==null);}
    static void tokens(Token... values){System.out.println(values==null);}
    public static void main(String[]args)throws IOException{
        when(invoke(any()));token(any());tokens(any());
    }
}
"#, false, version);
        for source in [
            "public class ExceptionRoots{interface Input{} static<T>T any(){return null;} static void invoke(Input x){} static void test(){invoke(ExceptionRoots.<Object>any());}}",
            "public class ExceptionRoots{interface Input{} static Object any(){return null;} static void invoke(Input x){} static void test(){invoke(any());}}",
            "public class ExceptionRoots{static final class Input{} static<T extends String>T any(){return null;} static void invoke(Input x){} static void test(){invoke(any());}}",
            "public class ExceptionRoots{interface Input{} static void invoke(Input x){} static<T>void test(T value){invoke(value);}}",
            "public class ExceptionRoots{interface Input{} interface Other{} static<T>T any(){return null;} static void invoke(Input x){} static void invoke(Other x){} static void test(){invoke(any());}}",
            "public class ExceptionRoots<T>{interface Input{} T any(){return null;} void invoke(Input x){} void test(){invoke(any());}}",
            "public class ExceptionRoots{interface Input<T,E extends Exception>{} static<T>T any(){return null;} static<T,E extends Exception>T invoke(Input<T,E>x)throws java.io.IOException,E{return null;} static void test(){invoke(any());}}",
            "public class ExceptionRoots{interface Input{} static<T>T any(){return null;} static void invoke(Input x)throws java.io.IOException{} static void test(){invoke(any());}}",
            "public class ExceptionRoots{interface Input<T,E extends Exception>{} static<T>T any(){return null;} static<T,E extends Exception>T invoke(Input<T,E>x)throws E{return null;} static<X extends Exception>void test(){invoke(ExceptionRoots.<Input<Object,X>>any());}}",
            "public class ExceptionRoots{interface Input<T,E extends Exception>{} static<T>T any(){return null;} static<T,E extends Exception>T invoke(Input<T,E>x)throws E{return null;} static void test(){invoke(ExceptionRoots.<Input<Object,java.io.IOException>>any());}}",
        ] { check(source, true, version); }
    }
}

#[test]
fn throws_inference_defaults_only_unconstrained_exception_variables() {
    for version in [8, 21] {
        check(r#"
public class ExceptionRoots {
    interface Source<E extends Throwable,R>{R get()throws E;}
    interface ExceptionSource<E extends Exception,R>{R get()throws E;}
    static<E extends Throwable,R>Source<E,R> checked(Source<E,R> source){return source;}
    static<E extends Exception,R>ExceptionSource<E,R> checkedException(ExceptionSource<E,R> source){return source;}
    static<E extends Throwable,R>Source<E,R> both(Source<E,R> first,Source<E,R> second){return second;}
    static String value(){return "reference";}
    public static void main(String[]args){
        System.out.println(checked(()->"lambda").get());
        System.out.println(checked(ExceptionRoots::value).get());
        System.out.println(checkedException(()->"exception").get());
        Object unused=checked(()->null).get();
        try{both(()->"empty",()->{throw new java.io.IOException("checked");}).get();}
        catch(java.io.IOException ex){System.out.println(ex.getMessage());}
        try{both(()->{throw new java.io.IOException();},()->"empty").get();}
        catch(java.io.IOException ex){throw new AssertionError(ex);}
    }
}
"#, false, version);
        for source in [
            "public class ExceptionRoots{interface S<E extends java.io.IOException>{void get()throws E;} static<E extends java.io.IOException>S<E> checked(S<E>s){return s;} static void test(){checked(()->{}).get();}}",
            "public class ExceptionRoots{interface Marker{} interface S<E extends Exception & Marker>{void get()throws E;} static<E extends Exception & Marker>S<E> checked(S<E>s){return s;} static void test(){checked(()->{}).get();}}",
            "public class ExceptionRoots{interface S<E extends Exception>{void get()throws E;} static void test(){S<java.io.IOException> s=()->{};s.get();}}",
            "public class ExceptionRoots{interface S<E extends Throwable>{void get()throws E;} static<X extends Throwable>void test(S<X>s){s.get();}}",
            "public class ExceptionRoots{interface S<E extends Exception>{void get()throws E;} static<X extends Exception>void test(){S<X>s=()->{};s.get();}}",
            "public class ExceptionRoots{interface S<E extends Throwable>{void get()throws E;} static<E extends Throwable>S<E> checked(S<E>s){return s;} static void test(){checked(()->{throw new java.io.IOException();}).get();}}",
            "public class ExceptionRoots{interface S<E extends Throwable>{void get()throws E;} static<E extends Throwable>S<E> checked(S<E>s){return s;} static void value()throws java.io.IOException{} static void test(){checked(ExceptionRoots::value).get();}}",
            "public class ExceptionRoots{interface S<E extends Exception>{E get()throws E;} static<E extends Exception>S<E> checked(S<E>s){return s;} static void test(){checked(()->new java.io.IOException()).get();}}",
            "public class ExceptionRoots{interface S<E extends Exception>{void get()throws E;} static<E extends Exception>S<E> both(S<E>a,S<E>b){return b;} static void test(){both(()->{},()->{throw new java.io.IOException();}).get();}}",
            "public class ExceptionRoots{interface S<E extends Exception>{void get()throws E;} static<E extends Exception>S<E> both(S<E>a,S<E>b){return b;} static void test(){both(()->{throw new java.io.IOException();},()->{}).get();}}",
            "public class ExceptionRoots{interface S<E extends Exception>{void get()throws E;} static<E extends Exception>S<E> checked(S<E>s,E witness){return s;} static void test(){checked(()->{},new java.io.IOException()).get();}}",
            "public class ExceptionRoots{interface S<E extends Throwable>{void get()throws E;} static<E extends Throwable>S<E> checked(S<E>s){return s;} static void test(){ExceptionRoots.<java.io.IOException>checked(()->{}).get();}}",
            "public class ExceptionRoots{interface S<E extends java.io.IOException>{void get()throws E;} static<E extends java.io.IOException>S<E> checked(S<E>s){return s;} static void value(){} static void test(){checked(ExceptionRoots::value).get();}}",
            "public class ExceptionRoots{static void test(){java.util.concurrent.Callable<String>s=()->null;s.call();}}",
        ] { check(source, true, version); }
    }
}
