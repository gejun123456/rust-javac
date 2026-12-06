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
        "rusty-javac-context-pair-inference-{}-{stamp}-{}",
        std::process::id(),
        NEXT_TEMP_DIR.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&root).unwrap();
    let source_file = root.join("ContextPairInference.java");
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
        assert!(result.is_err(), "invalid Java was accepted: {source}");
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
                .arg("ContextPairInference")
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
fn chained_extractors_supply_forward_entry_types_to_inexact_siblings() {
 for version in [8,21] {
  for source in [
   r#"import java.util.*;import java.util.function.*;public class ContextPairInference<T>{
 interface X<E>{String key(E e);Object value(E e);}final T sample;final StringBuilder out=new StringBuilder();ContextPairInference(T sample){this.sample=sample;}
 <E,V>void add(Function<T,Iterable<E>>a,Function<E,String>b,Function<E,V>c){for(E e:a.apply(sample)){out.append(b.apply(e)).append('=').append(c.apply(e)).append(';');}}
 <E,V>void add(Function<T,Iterable<E>>a,X<E>b){}
<K,V>void go(Function<T,Map<String,V>>f){add(f.andThen(Map::entrySet),Map.Entry::getKey,Map.Entry::getValue);}public static void main(String[]args){Map<String,Integer>m=new LinkedHashMap<String,Integer>();m.put("a",7);m.put("b",9);ContextPairInference<Map<String,Integer>>p=new ContextPairInference<Map<String,Integer>>(m);Function<Map<String,Integer>,Map<String,Integer>>f=x->x;p.go(f);System.out.println(p.out);}}"#,
   r#"import java.util.*;import java.util.function.*;public class ContextPairInference<T>{
 interface X<E>{String key(E e);Object value(E e);}final T sample;final StringBuilder out=new StringBuilder();ContextPairInference(T sample){this.sample=sample;}
 <E,V>void add(Function<T,Iterable<E>>a,Function<E,String>b,Function<E,V>c){for(E e:a.apply(sample)){out.append(b.apply(e)).append('=').append(c.apply(e)).append(';');}}
 <E,V>void add(Function<T,Iterable<E>>a,X<E>b){}
<K,V>void go(Function<T,Map<String,V>>f){add(t->f.apply(t).entrySet(),Map.Entry::getKey,Map.Entry::getValue);}public static void main(String[]args){Map<String,Integer>m=new LinkedHashMap<String,Integer>();m.put("a",7);m.put("b",9);ContextPairInference<Map<String,Integer>>p=new ContextPairInference<Map<String,Integer>>(m);Function<Map<String,Integer>,Map<String,Integer>>f=x->x;p.go(f);System.out.println(p.out);}}"#,
   r#"import java.util.*;import java.util.function.*;public class ContextPairInference<T>{
 interface X<E>{String key(E e);Object value(E e);}final T sample;final StringBuilder out=new StringBuilder();ContextPairInference(T sample){this.sample=sample;}
 <E,V>void add(Function<T,Iterable<E>>a,Function<E,String>b,Function<E,V>c){for(E e:a.apply(sample)){out.append(b.apply(e)).append('=').append(c.apply(e)).append(';');}}
 <E,V>void add(Function<T,Iterable<E>>a,X<E>b){}
<K,V>void go(Function<T,Map<String,V>>f){add(f.<Iterable<Map.Entry<String,V>>>andThen(Map::entrySet),Map.Entry::getKey,Map.Entry::getValue);}public static void main(String[]args){Map<String,Integer>m=new LinkedHashMap<String,Integer>();m.put("a",7);m.put("b",9);ContextPairInference<Map<String,Integer>>p=new ContextPairInference<Map<String,Integer>>(m);Function<Map<String,Integer>,Map<String,Integer>>f=x->x;p.go(f);System.out.println(p.out);}}"#,
   r#"import java.util.*;import java.util.function.*;public class ContextPairInference<T>{
 interface X<E>{String key(E e);Object value(E e);}final T sample;final StringBuilder out=new StringBuilder();ContextPairInference(T sample){this.sample=sample;}
 <E,V>void add(Function<T,Iterable<E>>a,Function<E,String>b,Function<E,V>c){for(E e:a.apply(sample)){out.append(b.apply(e)).append('=').append(c.apply(e)).append(';');}}
 <E,V>void add(Function<T,Iterable<E>>a,X<E>b){}
<K,V>void go(Function<T,Map<String,V>>f){add(f.andThen(m->m.entrySet()),Map.Entry::getKey,Map.Entry::getValue);}public static void main(String[]args){Map<String,Integer>m=new LinkedHashMap<String,Integer>();m.put("a",7);m.put("b",9);ContextPairInference<Map<String,Integer>>p=new ContextPairInference<Map<String,Integer>>(m);Function<Map<String,Integer>,Map<String,Integer>>f=x->x;p.go(f);System.out.println(p.out);}}"#,
   r#"import java.util.*;import java.util.function.*;public class ContextPairInference<T>{
 interface X<E>{String key(E e);Object value(E e);}final T sample;final StringBuilder out=new StringBuilder();ContextPairInference(T sample){this.sample=sample;}
 <E,V>void add(Function<T,Iterable<E>>a,Function<E,String>b,Function<E,V>c){for(E e:a.apply(sample)){out.append(b.apply(e)).append('=').append(c.apply(e)).append(';');}}
 <E,V>void add(Function<T,Iterable<E>>a,X<E>b){}
<K,V>void go(Function<T,Map<String,V>>f){add(f.andThen(Map::entrySet),e->e.getKey(),e->e.getValue());}public static void main(String[]args){Map<String,Integer>m=new LinkedHashMap<String,Integer>();m.put("a",7);m.put("b",9);ContextPairInference<Map<String,Integer>>p=new ContextPairInference<Map<String,Integer>>(m);Function<Map<String,Integer>,Map<String,Integer>>f=x->x;p.go(f);System.out.println(p.out);}}"#,
   r#"import java.util.*;import java.util.function.*;public class ContextPairInference<T>{
 interface X<E>{String key(E e);Object value(E e);}final T sample;final StringBuilder out=new StringBuilder();ContextPairInference(T sample){this.sample=sample;}
 <E,V>void add(Function<T,Iterable<E>>a,Function<E,String>b,Function<E,V>c){for(E e:a.apply(sample)){out.append(b.apply(e)).append('=').append(c.apply(e)).append(';');}}
 <E,V>void add(Function<T,Iterable<E>>a,X<E>b){}
<K,V>void go(Function<T,Map<String,V>>f){Function<T,Set<Map.Entry<String,V>>>g=f.andThen(Map::entrySet);out.append(g.apply(sample).iterator().next().getValue());}public static void main(String[]args){Map<String,Integer>m=new LinkedHashMap<String,Integer>();m.put("a",7);m.put("b",9);ContextPairInference<Map<String,Integer>>p=new ContextPairInference<Map<String,Integer>>(m);Function<Map<String,Integer>,Map<String,Integer>>f=x->x;p.go(f);System.out.println(p.out);}}"#,
   r#"import java.util.*;import java.util.function.*;public class ContextPairInference<T>{
 interface X<E>{String key(E e);Object value(E e);}final T sample;final StringBuilder out=new StringBuilder();ContextPairInference(T sample){this.sample=sample;}
 <E,V>void add(Function<T,Iterable<E>>a,Function<E,String>b,Function<E,V>c){for(E e:a.apply(sample)){out.append(b.apply(e)).append('=').append(c.apply(e)).append(';');}}
 <E,V>void add(Function<T,Iterable<E>>a,X<E>b){}
<K,V>void go(Function<T,Map<String,V>>f){Function<T,Iterable<Map.Entry<String,V>>>g=f.andThen(Map::entrySet);add(g,Map.Entry::getKey,Map.Entry::getValue);}public static void main(String[]args){Map<String,Integer>m=new LinkedHashMap<String,Integer>();m.put("a",7);m.put("b",9);ContextPairInference<Map<String,Integer>>p=new ContextPairInference<Map<String,Integer>>(m);Function<Map<String,Integer>,Map<String,Integer>>f=x->x;p.go(f);System.out.println(p.out);}}"#,
   r#"import java.util.*;import java.util.function.*;public class ContextPairInference<T>{
 interface X<E>{String key(E e);Object value(E e);}final T sample;final StringBuilder out=new StringBuilder();ContextPairInference(T sample){this.sample=sample;}
 <E,V>void add(Function<T,Iterable<E>>a,Function<E,String>b,Function<E,V>c){for(E e:a.apply(sample)){out.append(b.apply(e)).append('=').append(c.apply(e)).append(';');}}
 <E,V>void add(Function<T,Iterable<E>>a,X<E>b){}
<K,V>void go(Function<T,Map<String,V>>f){add(f.andThen(Map<String,V>::entrySet),Map.Entry<String,V>::getKey,Map.Entry<String,V>::getValue);}public static void main(String[]args){Map<String,Integer>m=new LinkedHashMap<String,Integer>();m.put("a",7);m.put("b",9);ContextPairInference<Map<String,Integer>>p=new ContextPairInference<Map<String,Integer>>(m);Function<Map<String,Integer>,Map<String,Integer>>f=x->x;p.go(f);System.out.println(p.out);}}"#,
  ] {check(source,false,version);}
 }
}
#[test]
fn repeated_declarations_and_raw_receivers_keep_independent_invocation_types() {
 let source=r#"import java.util.*;import java.util.function.*;public class ContextPairInference<T>{
 static class Data{final Map<String,Integer>numbers=new LinkedHashMap<String,Integer>();final Map<String,String>words=new LinkedHashMap<String,String>();}
 static class Holder<E>{E value;Holder(E value){this.value=value;}E get(){return value;}}
 final T sample;final StringBuilder out=new StringBuilder();ContextPairInference(T sample){this.sample=sample;}
 <E,V>void add(Function<T,Iterable<E>>f,Function<E,String>k,Function<E,V>v){for(E e:f.apply(sample)){out.append(k.apply(e)).append('=').append(v.apply(e)).append(';');}}
 void both(Function<T,Map<String,Integer>>numbers,Function<T,Map<String,String>>words){add(numbers.andThen(Map::entrySet),Map.Entry::getKey,Map.Entry::getValue);add(words.andThen(Map::entrySet),Map.Entry::getKey,Map.Entry::getValue);}
 public static void main(String[]args){Data d=new Data();d.numbers.put("n",7);d.words.put("s","word");ContextPairInference<Data>p=new ContextPairInference<Data>(d);p.both(x->x.numbers,x->x.words);System.out.println(p.out);Holder raw=new Holder("raw");Function<Holder,Object>read=Holder::get;System.out.println(read.apply(raw));}
}"#;
 for version in [8,21]{check(source,false,version);}
}
#[test]
fn inexact_siblings_do_not_resolve_ambiguity_or_change_fixed_entry_types() {
 for version in [8,21] {
  for source in [
   r#"import java.util.*;class ContextPairInference{interface F{Set<Map.Entry<String,Integer>>get(Map<String,Integer>m);}interface G{Collection<Map.Entry<String,Integer>>get(Map<String,Integer>m);}static void choose(F f){}static void choose(G g){}void bad(){choose(Map::entrySet);}}"#,
   r#"import java.util.*;import java.util.function.*;class ContextPairInference<T>{<E,V>void add(Function<T,Iterable<E>>f,Function<E,String>k,Function<E,V>v){}<V>void bad(Function<T,Map<Integer,V>>f){add(f.andThen(Map::entrySet),Map.Entry::getKey,Map.Entry::getValue);}}"#,
   r#"import java.util.*;import java.util.function.*;class ContextPairInference<T>{<E>void text(Function<T,Iterable<E>>f,Function<E,String>k,Function<E,String>v){}void bad(Function<T,Map<String,Integer>>f){text(f.andThen(Map::entrySet),Map.Entry::getKey,Map.Entry::getValue);}}"#,
   r#"import java.util.*;import java.util.function.*;class ContextPairInference<T>{<E>void text(Function<T,Iterable<E>>f,Function<E,String>k,Function<E,String>v){}<V>void bad(Function<T,Map<String,V>>f){text(f.andThen(Map::entrySet),Map.Entry::getKey,Map.Entry::getValue);}}"#,
   r#"import java.util.*;import java.util.function.*;class ContextPairInference<T>{<E,V>void add(Function<T,Iterable<E>>f,Function<E,String>k,Function<E,V>v){}<T,V>void bad(Function<T,Map<String,V>>f){add(f.andThen(Map::entrySet),Map.Entry::getKey,Map.Entry::getValue);}}"#,
   r#"import java.util.*;import java.util.function.*;class ContextPairInference{static<T>void same(Function<T,String>a,Function<T,Integer>b){}void bad(){same(String::trim,Integer::intValue);}}"#,
  ] {check(source,true,version);}
 }
}
