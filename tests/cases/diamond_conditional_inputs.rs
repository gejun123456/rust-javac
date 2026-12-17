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
        "rusty-javac-diamond-conditional-inputs-{}-{stamp}-{}",
        std::process::id(),
        NEXT_TEMP_DIR.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&root).unwrap();
    let source_file = root.join("DiamondConditionalInputs.java");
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
                .arg("DiamondConditionalInputs")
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
fn conditional_factory_arguments_keep_caller_variables_through_diamond() {
    let source=r#"import java.util.*;public class DiamondConditionalInputs<T>{
 static<T>Set<T>append(Collection<? extends T>c,Collection<? extends T>additions){Set<T>r=new LinkedHashSet<>((c!=null)?c:Collections.emptySet());if(additions!=null)r.addAll(additions);return Collections.unmodifiableSet(r);}
 static<T>Set<T>explicit(Collection<? extends T>c){return new LinkedHashSet<>((c!=null)?c:Collections.<T>emptySet());}
 Set<T>member(Collection<? extends T>c){return new LinkedHashSet<>((c!=null)?c:Collections.emptySet());}
 static<T>Set<List<T>>nested(Collection<? extends List<T>>c){return new LinkedHashSet<>((c!=null)?c:Collections.emptySet());}
 public static void main(String[]args){Set<String>a=append(Arrays.asList("a","b"),Arrays.asList("b","c"));System.out.println(a);System.out.println(append(null,Arrays.asList("z")));System.out.println(explicit(Arrays.asList(7)));System.out.println(new DiamondConditionalInputs<String>().member(Arrays.asList("m")));System.out.println(nested(Collections.singletonList(Arrays.asList("nested"))).iterator().next().get(0));}
}"#;
    for version in [8,21] { check(source,false,version); }
}
#[test]
fn conditional_diamond_inputs_preserve_constructor_descriptors_and_array_elements() {
    let source=r#"import java.util.*;public class DiamondConditionalInputs{
 static class B<E>{E value;B(E value){this.value=value;}}
 static class Chosen<E>extends LinkedHashSet<E>{final String chosen;Chosen(Collection<? extends E>c){super(c);chosen="collection";}Chosen(Iterable<? extends E>c){chosen="iterable";for(E value:c)add(value);}}
 static<T>Chosen<T>choose(Collection<? extends T>c){return new Chosen<>((c!=null)?c:Collections.emptySet());}
 static<T>Set<T[]>arrays(Collection<? extends T[]>c){return new LinkedHashSet<>((c!=null)?c:Collections.emptySet());}
 static<K,V>Map<K,V>maps(Map<K,V>m){return new LinkedHashMap<>((m!=null)?m:Collections.emptyMap());}
 public static void main(String[]args){Chosen<String>chosen=choose(Arrays.asList("x"));System.out.println(chosen.chosen+":"+chosen.iterator().next());String[]row={"first","second"};Set<String[]>values=arrays(Collections.singletonList(row));System.out.println(values.iterator().next()[1]);System.out.println(values.iterator().next().getClass().getName());System.out.println(DiamondConditionalInputs.<String>arrays(null).size());Map<String,Integer>m=new LinkedHashMap<String,Integer>();m.put("k",7);System.out.println(maps(m));B<? extends Number>number=new B<>(7);System.out.println(number.value.intValue());}
}"#;
    for version in [8,21] { check(source,false,version); }
}
#[test]
fn conditional_factory_arguments_do_not_relax_explicit_or_rigid_type_constraints() {
    for version in [8,21] {
        for source in [
            r#"import java.util.*;class DiamondConditionalInputs{static<T>Set<T>f(Collection<? extends T>c){return new LinkedHashSet<>((c!=null)?c:Collections.<String>emptySet());}}"#,
            r#"import java.util.*;class DiamondConditionalInputs{static<T>Set<T>f(Collection<String>c){return new LinkedHashSet<>((c!=null)?c:Collections.emptySet());}}"#,
            r#"import java.util.*;class DiamondConditionalInputs{static Set<Integer>f(Collection<Double>c){return new LinkedHashSet<>((c!=null)?c:Collections.emptySet());}}"#,
            r#"import java.util.*;class DiamondConditionalInputs{static<T>Set<T[]>f(Collection<? extends T[]>c){return new LinkedHashSet<>((c!=null)?c:Collections.<String[]>emptySet());}}"#,
            r#"import java.util.*;class DiamondConditionalInputs{static<T>Set<String>f(Collection<? extends T>c){return new LinkedHashSet<>((c!=null)?c:Collections.emptySet());}}"#,
            r#"import java.util.*;class DiamondConditionalInputs{static Set<Integer>f(Collection<Double>c){return new LinkedHashSet<Integer>((c!=null)?c:Collections.<Integer>emptySet());}}"#,
            r#"import java.util.*;class DiamondConditionalInputs{static Set<Integer>f(Collection<Integer>c){return new LinkedHashSet<>((c!=null)?c:Collections.<String>emptySet());}}"#,
            r#"import java.util.*;class DiamondConditionalInputs{static class B<E extends Number>{B(Collection<? extends E>c){}}static B<Integer>f(Collection<Double>c){return new B<>((c!=null)?c:Collections.emptySet());}}"#,
            r#"import java.util.*;class DiamondConditionalInputs{static Set<Number[]>f(Collection<String[]>c){return new LinkedHashSet<>((c!=null)?c:Collections.emptySet());}}"#,
            r#"import java.util.*;class DiamondConditionalInputs{static<E extends Number>Set<E>numbers(){return null;}static Set<String>f(Collection<String>c){return new LinkedHashSet<>((c!=null)?c:numbers());}}"#,
            r#"import java.util.*;class DiamondConditionalInputs{static<T>Set<T>f(Collection<? super T>c){return new LinkedHashSet<>((c!=null)?c:Collections.<T>emptySet());}}"#,
            r#"class DiamondConditionalInputs{static class B<E>{B(E value){}}static<T>B<? extends T>bad(String value){return new B<>(value);}}"#,
        ] { check(source,true,version); }
    }
}
