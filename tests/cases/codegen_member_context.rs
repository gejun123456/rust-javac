use rusty_javac::{CompilerConfig, compile};
use std::{fs, path::PathBuf, process::Command, sync::atomic::{AtomicU64, Ordering}};

static NEXT: AtomicU64 = AtomicU64::new(0);

fn check(source: &str, expected: &str) {
    let home = PathBuf::from(std::env::var_os("JAVA_HOME").expect("JAVA_HOME must point to JDK 21"));
    for release in [8, 21] {
        let root = std::env::temp_dir().join(format!("rust-member-context-{}-{}",
            std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        fs::create_dir_all(&root).unwrap();
        let input = root.join("MemberContextProbe.java");
        fs::write(&input, source).unwrap();
        let native = root.join("javac");
        let rust = root.join("rust");
        let result = Command::new(home.join("bin").join(format!("javac{}", std::env::consts::EXE_SUFFIX)))
            .args(["--release", &release.to_string(), "-proc:none", "-d"])
            .arg(&native).arg(&input).output().unwrap();
        assert!(result.status.success(), "javac: {}", String::from_utf8_lossy(&result.stderr));
        let mut config = CompilerConfig::new();
        config.java_version = release;
        config.source_files = vec![input.to_string_lossy().into_owned()];
        config.output_dir = rust.to_string_lossy().into_owned();
        compile(config).unwrap_or_else(|e| panic!("{}", e.join("\n")));
        for classes in [&native, &rust] {
            let result = Command::new(home.join("bin").join(format!("java{}", std::env::consts::EXE_SUFFIX)))
                .args(["-Xverify:all", "-cp"]).arg(classes).arg("MemberContextProbe").output().unwrap();
            assert!(result.status.success(), "JVM: {}", String::from_utf8_lossy(&result.stderr));
            assert_eq!(String::from_utf8(result.stdout).unwrap().replace("\r\n", "\n"), expected);
        }
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn borrowed_members_preserve_overloads_side_effects_and_separate_local_scopes() {
    check(r#"import java.util.function.*;
public class MemberContextProbe {
 static String trace="";
 static <T>T tap(String name,T value){trace+=name;return value;}
 static String pick(String value){return "S:"+value;}
 static String pick(Integer value){return "I:"+value;}
 static String chain(){return new StringBuilder().append(tap("a","one")).append(tap("b",2)).append(tap("c","three")).toString();}
 public static void main(String[] args){
  System.out.println(chain());System.out.println(trace);
  {String value="word";System.out.println(pick(tap("d",value)));}
  {Integer value=7;System.out.println(pick(tap("e",value)));}
  Function<String,String> f=value->tap("f",value.trim());
  Supplier<Integer> g=()->tap("g",9);
  System.out.println(pick(f.apply(" x ")));System.out.println(pick(g.get()));
  System.out.println(trace);
 }
}"#, "one2three\nabc\nS:word\nI:7\nS:x\nI:9\nabcdefg\n");
}

#[test]
fn method_type_parameters_shadow_member_types_without_losing_constructor_bounds() {
    check(r#"public class MemberContextProbe {
 static class Shadow {static class T{} <T>T echo(T value){return value;}}
 static class Box<T>{T value;<U extends Number>Box(U tag,T value){this.value=value;}<T extends Number>T number(T value){return value;}}
 public static void main(String[] args){
  Shadow shadow=new Shadow();String a=shadow.echo("shadow");Integer b=shadow.echo(3);
  Box<String> box=new Box<String>(7,"stored");Integer c=box.number(11);
  System.out.println(a);System.out.println(b);System.out.println(box.value);System.out.println(c);
 }
}"#, "shadow\n3\nstored\n11\n");
}
