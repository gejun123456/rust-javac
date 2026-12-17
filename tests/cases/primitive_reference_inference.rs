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
        "rusty-javac-primitive-reference-inference-{}-{stamp}-{}",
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
fn exact_primitive_reference_inputs_constrain_inferred_boxed_arguments() {
    let prefix="public class RigidTypeVariables{interface F<X>{void get(X x);}static void foo(long x){System.out.println(x);}static void bar(int x){System.out.println(x);}static<Z>void m1(F<Z>f,Z x){f.get(x);}static<Z>void m2(Z x,F<Z>f){f.get(x);}";
    for version in [8,21] {
        for body in ["void test(){m1(RigidTypeVariables::foo,23);}","void test(){m2(23,RigidTypeVariables::foo);}"] {
            check(&format!("{prefix}{body}}}"),true,version);
        }
        check(&format!("{prefix}public static void main(String[]args){{RigidTypeVariables.<Integer>m1(RigidTypeVariables::foo,23);F<Integer>f=RigidTypeVariables::foo;m1(f,23);m1((Integer v)->foo(v),23);m1(RigidTypeVariables::foo,23L);m1(RigidTypeVariables::bar,23);m2(23,RigidTypeVariables::bar);}}}}"),false,version);
        check(&format!("{prefix}void test(){{m1(RigidTypeVariables::foo,null);}} public static void main(String[]args){{}}}}"),false,version);
    }
}

#[test]
fn primitive_reference_constraints_preserve_proper_and_inexact_targets() {
    let prefix="public class RigidTypeVariables{interface F<X>{void get(X x);}static void foo(long x){System.out.println(x);}static<Z>void m(F<Z>f,Z x){f.get(x);}";
    for version in [8,21] {
        for body in ["<S>void test(S x){m(RigidTypeVariables::foo,x);}","void test(){m(RigidTypeVariables::foo,(short)1);}","void test(){m(RigidTypeVariables::foo,1.0);}"] {
            check(&format!("{prefix}{body}}}"),true,version);
        }
        check(&format!("{prefix}static void take(F<Integer>f,Integer x){{f.get(x);}}interface G<X>{{void get(X x);}}static void m(G<Integer>g,Integer x){{g.get(x);}}<S extends Long>void bound(S x){{m(RigidTypeVariables::foo,x);}}public static void main(String[]args){{take(RigidTypeVariables::foo,1);m(RigidTypeVariables::foo,2);new RigidTypeVariables().bound(3L);}}}}"),false,version);
        check(&format!("{prefix}static void foo(String x){{}}public static void main(String[]args){{m(RigidTypeVariables::foo,4);}}}}"),false,version);
    }
}
