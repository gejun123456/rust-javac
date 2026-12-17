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
        "rusty-javac-conditional-assignment-targets-{}-{stamp}-{}",
        std::process::id(),
        NEXT_TEMP_DIR.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&root).unwrap();
    let source_file = root.join("ConditionalAssignmentTargets.java");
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
                std::env::var_os("JAVA8_HOME").map(PathBuf::from)
                    .map(|home| home.join("bin/java.exe")).unwrap_or_else(|| java.join("java.exe"))
            } else { java.join("java.exe") };
            let out = Command::new(runtime)
                .args(["-Xverify:all", "-cp"])
                .arg(root.join(directory))
                .arg("ConditionalAssignmentTargets")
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
fn reference_conditionals_use_each_operand_target_without_changing_numeric_promotion() {
 for version in [8,21] {
 check(r#"
import java.util.*;
public class ConditionalAssignmentTargets {
 static <T> List<T> copy(Collection<? extends T> values){return new ArrayList<T>(values);}
 static List<Number> numbers(Collection<? extends Number> values,boolean use){return use?copy(values):Collections.emptyList();}
 static Set<Class<?>> classes(boolean use){return use?Collections.singleton(String.class):Collections.emptySet();}
 static List<Class<? extends Number>> types(Class<? extends Number>[] values,boolean use){return use?Arrays.asList(values):Collections.singletonList(Integer.class);}
 static <T> List<T> proper(Collection<? extends T> values,boolean use){return use?copy(values):Collections.emptyList();}
 static List<Number> nested(boolean first,boolean second){return first?(second?copy(Arrays.asList(1)):Collections.emptyList()):copy(Arrays.asList(2.0));}
 static <T> T id(T value){return value;}
 public static void main(String[]args){
  for(boolean use:new boolean[]{false,true}){
   System.out.println(numbers(Arrays.asList(1,2),use));System.out.println(classes(use));System.out.println(types(new Class[]{Double.class},use));System.out.println(proper(Arrays.asList("yes"),use));
   System.out.println(nested(use,true));System.out.println(nested(use,false));
   Number promoted=use?Integer.valueOf(1):Double.valueOf(2);System.out.println(promoted.getClass().getName()+":"+promoted);
   Number reference=use?id(1):id(2.0);System.out.println(reference.getClass().getName()+":"+reference);
   Integer nullable=use?null:1;System.out.println(nullable);
   Object boxed=use?1:2.0;System.out.println(boxed.getClass().getName()+":"+boxed);
  }
 }
}
"#,false,version);
 }
}

#[test]
fn conditional_context_preserves_invariance_proper_variables_and_numeric_rejection() {
 for version in [8,21] {
 check(r#"import java.util.*; public class ConditionalAssignmentTargets {static List<String> bad(boolean b){return b?Arrays.asList(1):Collections.emptyList();}}"#,true,version);
 check(r#"import java.util.*; public class ConditionalAssignmentTargets {static <X> List<String> bad(Collection<X> x,boolean b){return b?new ArrayList<X>(x):Collections.emptyList();}}"#,true,version);
 check(r#"import java.util.*; public class ConditionalAssignmentTargets {static <X> List<String> bad(Collection<X> x,boolean b){return b?copy(x):Collections.emptyList();}static<T>List<T>copy(Collection<? extends T>x){return new ArrayList<T>(x);}}"#,true,version);
 check(r#"import java.util.*; public class ConditionalAssignmentTargets {static List<Number> bad(List<Integer> x,boolean b){return b?x:Collections.emptyList();}}"#,true,version);
 check(r#"public class ConditionalAssignmentTargets {static byte bad(boolean b){return b?1:300;}}"#,true,version);
 check(r#"public class ConditionalAssignmentTargets {static Integer bad(boolean b){return b?1:2.0;}}"#,true,version);
 check(r#"public class ConditionalAssignmentTargets {static String bad(boolean b){return b?1:"yes";}}"#,true,version);
 }
}
