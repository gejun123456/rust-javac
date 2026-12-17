use rusty_javac::{CompilerConfig, compile};
use std::{collections::BTreeSet, fs, path::Path, process::Command, time::{SystemTime, UNIX_EPOCH}};

fn class_references(home: &Path, path: &Path) -> BTreeSet<String> {
    let result = Command::new(home.join("bin").join(format!("javap{}", std::env::consts::EXE_SUFFIX)))
        .arg("-v").arg(path).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    String::from_utf8_lossy(&result.stdout).lines()
        .filter(|line| line.contains("= Class"))
        .filter_map(|line| line.split_once("//").map(|(_, name)| name.trim().to_owned()))
        .collect()
}

#[test]
fn folded_initializers_and_branches_retain_constant_qualifiers_without_initializing_them() {
    let home = std::path::PathBuf::from(std::env::var_os("JAVA_HOME").expect("JAVA_HOME required"));
    for release in [8, 21] {
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let root = std::env::temp_dir().join(format!("inlined-constant-refs-{}-{stamp}-{release}", std::process::id()));
        fs::create_dir_all(root.join("other")).unwrap();
        let inputs = [
            ("other/Values.java", "package other; public class Values { public static final int NUMBER=2; public static final String TEXT=\"value\"; static { System.out.print(\"INITIALIZED\"); } }"),
            ("other/Derived.java", "package other; public class Derived extends Values {}"),
            ("other/Conditional.java", "package other; public class Conditional { public static final int FLAG=1; static { System.out.print(\"INITIALIZED\"); } }"),
            ("other/Imported.java", "package other; public class Imported { public static final int VALUE=3; static { System.out.print(\"INITIALIZED\"); } }"),
            ("other/Unused.java", "package other; public class Unused { public static final int UNUSED=10; }"),
            ("InlineRefs.java", r#"import static other.Imported.VALUE;
import static other.Unused.UNUSED;
public class InlineRefs {
 static final int FOLDED = (other.Values.NUMBER + 1) * -2;
 int inherited = other.Derived.NUMBER;
 String text = (other.Values.TEXT);
 static int branch() { if (other.Conditional.FLAG == 1) return VALUE; else return 0; }
 public static void main(String[] args) {
  InlineRefs ref = new InlineRefs();
  System.out.println(FOLDED + ":" + ref.inherited + ":" + ref.text + ":" + branch());
 }
}"#),
        ];
        let sources: Vec<_> = inputs.iter().map(|(name, source)| {
            let file = root.join(name); fs::write(&file, source).unwrap(); file
        }).collect();
        let rust = root.join("rust");
        let native = root.join("javac");
        let mut config = CompilerConfig::new();
        config.java_version = release;
        config.source_files = sources.iter().map(|p| p.to_string_lossy().into_owned()).collect();
        config.output_dir = rust.to_string_lossy().into_owned();
        compile(config).unwrap();
        let result = Command::new(home.join("bin").join(format!("javac{}", std::env::consts::EXE_SUFFIX)))
            .args(["--release", &release.to_string(), "-proc:none", "-d"])
            .arg(&native).args(&sources).output().unwrap();
        assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
        let expected = ["other/Values", "other/Derived", "other/Conditional", "other/Imported"];
        for output in [&native, &rust] {
            let references = class_references(&home, &output.join("InlineRefs.class"));
            for name in expected { assert!(references.contains(name), "{output:?} lacks {name}: {references:?}"); }
            assert!(!references.contains("other/Unused"), "unused imports must not add class references");
            let result = Command::new(home.join("bin").join(format!("java{}", std::env::consts::EXE_SUFFIX)))
                .args(["-Xverify:all", "-cp"]).arg(output).arg("InlineRefs").output().unwrap();
            assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
            assert_eq!(String::from_utf8_lossy(&result.stdout).trim(), "-6:2:value:3");
        }
        fs::remove_dir_all(root).unwrap();
    }
}
