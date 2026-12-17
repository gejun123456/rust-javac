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
        "rusty-javac-dependent-input-bounds-{}-{stamp}-{}",
        std::process::id(),
        NEXT_TEMP_DIR.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&root).unwrap();
    let source_file = root.join("RigidTypeVariables.java");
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
                .arg("RigidTypeVariables")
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
fn dependent_lower_bounds_widen_direct_proper_arguments_without_widening_equalities() {
    let prefix="public class RigidTypeVariables{static<A,B extends A>A choose(A first,B second){return second;}static<A,B extends A,C extends B>A chain(A a,B b,C c){return c;}static<A,B extends A>A pinned(java.util.List<A>xs,A a,B b){return b;}static<A extends Number,B extends A>A number(A a,B b){return b;}";
    for version in [8,21] {
        check(&format!("{prefix}public static void main(String[]args){{Number n=Double.valueOf(2.5);System.out.println(choose(1,n));System.out.println(chain(1,2.0,n));System.out.println(number(1,n));System.out.println(choose(n,1));System.out.println(pinned(java.util.Arrays.asList(n),n,1));}}}}"),false,version);
        for body in ["void bad(){Integer x=choose(1,Double.valueOf(2.5));}","void bad(java.util.List<Integer> xs){pinned(xs,1,Double.valueOf(2.5));}",r#"void bad(){number(1,"bad");}"#,"<A>A bad(A x){return choose(x,1);}"] {
            check(&format!("{prefix}{body}}}"),true,version);
        }
    }
}
