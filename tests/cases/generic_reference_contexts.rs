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
        "rusty-javac-generic-reference-contexts-{}-{stamp}-{}",
        std::process::id(),
        NEXT_TEMP_DIR.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&root).unwrap();
    let source_file = root.join("GenericReferenceContexts.java");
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
                .arg("GenericReferenceContexts")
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
fn generic_method_reference_inputs_receive_rigid_context_from_other_arguments() {
    for version in [8, 21] {
        check(
            r#"
import java.util.*;import java.util.function.*;
public class GenericReferenceContexts<T>{
 interface Extractor<E>{<N>N name(E e);<V>V value(E e);}
 static class Text implements Extractor<String>{public<N>N name(String e){return(N)e;}public<V>V value(String e){return(V)Integer.valueOf(e.length());}}
 T sample;String result;GenericReferenceContexts(T sample){this.sample=sample;}
 <E>GenericReferenceContexts<T>pairs(BiConsumer<T,Consumer<E>>elements,Extractor<E>x){return pairs(elements,x::name,x::value);}
 <W>GenericReferenceContexts<T>renamed(BiConsumer<T,Consumer<W>>elements,Extractor<W>x){return pairs(elements,x::name,x::value);}
 <E>GenericReferenceContexts<T>explicit(BiConsumer<T,Consumer<E>>elements,Extractor<E>x){return this.<E,Object,Object>pairs(elements,x::name,x::value);}
 <E,N,V>GenericReferenceContexts<T>pairs(BiConsumer<T,Consumer<E>>elements,Function<E,N>names,Function<E,V>values){StringBuilder out=new StringBuilder();elements.accept(sample,e->out.append(names.apply(e)).append('=').append(values.apply(e)).append(';'));result=out.toString();return this;}
 public static void main(String[]args){GenericReferenceContexts<List<String>>c=new GenericReferenceContexts<List<String>>(Arrays.asList("abc","d"));BiConsumer<List<String>,Consumer<String>>elements=(rows,sink)->rows.forEach(sink);Extractor<String>x=new Text();if(!c.pairs(elements,x).result.equals("abc=3;d=1;")||!c.renamed(elements,x).result.equals("abc=3;d=1;")||!c.explicit(elements,x).result.equals("abc=3;d=1;"))throw new AssertionError(c.result);System.out.println(c.result);}
}
"#,
            false,
            version,
        );
    }
}
#[test]
fn bounded_and_unbound_generic_references_keep_selected_input_contexts() {
    for version in [8, 21] {
        check(
            r#"
import java.util.*;import java.util.function.*;
public class GenericReferenceContexts<T>{
 interface Extractor<E>{<N>N name(E e);<V>V value(E e);}
 static class Numbers implements Extractor<Integer>{public<N>N name(Integer e){return(N)("n"+e);}public<V>V value(Integer e){return(V)e;}}
 T sample;String result;GenericReferenceContexts(T sample){this.sample=sample;}
 <E extends Number>GenericReferenceContexts<T>bounded(BiConsumer<T,Consumer<E>>elements,Extractor<E>x){return bounded(elements,x::name,x::value);}
 <E extends Number,N,V>GenericReferenceContexts<T>bounded(BiConsumer<T,Consumer<E>>elements,Function<E,N>names,Function<E,V>values){StringBuilder out=new StringBuilder();elements.accept(sample,e->out.append(names.apply(e)).append('=').append(values.apply(e)).append(';'));result=out.toString();return this;}
 <E>GenericReferenceContexts<T>unbound(BiConsumer<T,Consumer<E>>elements,Extractor<E>x){return unbound(elements,x,Extractor<E>::name);}
 <E,N>GenericReferenceContexts<T>unbound(BiConsumer<T,Consumer<E>>elements,Extractor<E>x,BiFunction<Extractor<E>,E,N>names){StringBuilder out=new StringBuilder();elements.accept(sample,e->out.append(names.apply(x,e)).append(';'));result=out.toString();return this;}
 public static void main(String[]args){GenericReferenceContexts<List<Integer>>c=new GenericReferenceContexts<List<Integer>>(Arrays.asList(2,7));BiConsumer<List<Integer>,Consumer<Integer>>elements=(rows,sink)->rows.forEach(sink);Extractor<Integer>x=new Numbers();if(!c.bounded(elements,x).result.equals("n2=2;n7=7;")||!c.unbound(elements,x).result.equals("n2;n7;"))throw new AssertionError(c.result);System.out.println(c.result);}
}
"#,
            false,
            version,
        );
    }
}
#[test]
fn inexact_references_do_not_choose_overloads_or_discard_fixed_input_return_and_throws_constraints()
{
    for version in [8, 21] {
        for source in [
            r#"public class GenericReferenceContexts{static<R>R id(String x){return(R)x;}static<R>R id(Integer x){return(R)x;}interface F{String f(String x);}interface G{Integer f(Integer x);}static void choose(F f){}static void choose(G g){}void bad(){choose(GenericReferenceContexts::id);}}"#,
            r#"import java.util.function.*;public class GenericReferenceContexts{interface X<E>{<N>N name(E e);}<E>void bad(Consumer<E>values,X<String>x){use(values,x::name);}static<E,N>void use(Consumer<E>values,Function<E,N>f){}}"#,
            r#"import java.util.function.*;public class GenericReferenceContexts{interface X<E>{<N extends Number>N name(E e);}<E>Function<E,String>bad(X<E>x){return x::name;}}"#,
            r#"import java.util.function.*;import java.io.*;public class GenericReferenceContexts{interface X<E>{<N>N name(E e)throws IOException;}<E>Function<E,Object>bad(X<E>x){return x::name;}}"#,
            r#"import java.util.function.*;public class GenericReferenceContexts{interface X<E>{<N>N name(E e);}<E>void bad(Consumer<E>values,X<E>x){GenericReferenceContexts.<String,Object>use(values,x::name);}static<E,N>void use(Consumer<E>values,Function<E,N>f){}}"#,
        ] {
            check(source, true, version);
        }
    }
}
