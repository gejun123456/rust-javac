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
        "rusty-javac-nested-lambda-calls-{}-{stamp}-{}",
        std::process::id(),
        NEXT_TEMP_DIR.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&root).unwrap();
    let source_file = root.join("NestedLambdaCalls.java");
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
                .arg("NestedLambdaCalls")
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
fn nested_lambda_results_filter_inapplicable_overloads() {
    for version in [8, 21] {
        for generic in [false, true] {
            let mut overloads = String::new();
            for index in 0..5 {
                overloads.push_str(&format!("static class A{index}{{}}"));
                overloads.push_str(&if generic {
                    format!("<Z extends A{index}>Z m(A{index} value,java.util.concurrent.Callable<Z> action){{System.out.println(\"bad\");return null;}}")
                } else {
                    format!("String m(A{index} value,java.util.concurrent.Callable<A{index}> action){{return \"bad\";}}")
                });
            }
            overloads.push_str(if generic {"<Z>Z m(Object value,java.util.concurrent.Callable<Z> action){return null;}"}else{"String m(Object value,java.util.concurrent.Callable<String> action){return \"ok\";}"});
            let mut expression = "(java.util.concurrent.Callable<String>)null".to_owned();
            for _ in 0..16 {
                expression = format!("()->m(null,{expression})");
            }
            let source = format!(
                "public class NestedLambdaCalls{{{overloads}String test(){{return m(null,{expression});}}public static void main(String[] args){{System.out.println(new NestedLambdaCalls().test());}}}}"
            );
            check(&source, false, version);
        }
    }
}

#[test]
fn implicit_parameter_results_do_not_resolve_overload_ambiguity() {
    for version in [8, 21] {
        check(
            "class NestedLambdaCalls{interface A{String f(String value);}interface B{int f(Integer value);}void m(A action){}void m(B action){}void test(){m(value->1);}}",
            true,
            version,
        );
    }
}

#[test]
fn deep_member_and_string_chains_keep_default_compiler_stacks() {
    let chain = ".same()".repeat(64);
    let parts = (0..768).map(|index| if index % 8 == 0 { "value" } else { "\"x\"" }).collect::<Vec<_>>().join("+");
    let source = format!(
        "public class NestedLambdaCalls{{int calls;NestedLambdaCalls same(){{calls++;return this;}}static String text(String value){{return \"\"+{parts};}}static int next(int x){{System.out.print(x);return x;}}public static void main(String[]args){{NestedLambdaCalls c=new NestedLambdaCalls(){chain};System.out.println(c.calls);System.out.println(text(\"y\").length());System.out.println(\"\"+(next(1)+next(2))+next(3)+next(4));}}}}"
    );
    for version in [8, 21] { check(&source, false, version); }
}

#[test]
fn deeply_nested_overloaded_lambdas_converge_without_exponential_blowup() {
    let mut expr = "(java.util.concurrent.Callable<String>)null".to_string();
    for _ in 0..31 {
        expr = format!("() -> m(null, {expr})");
    }
    let expr = format!("m(null, {expr})");
    let source = format!(
        "import java.util.concurrent.Callable;\npublic class NestedLambdaCalls {{\nstatic class A0{{}} static class A1{{}} static class A2{{}} static class A3{{}} static class A4{{}}\n<Z extends A0> Z m(A0 t, Callable<Z> ct){{return null;}} <Z extends A1> Z m(A1 t, Callable<Z> ct){{return null;}} <Z extends A2> Z m(A2 t, Callable<Z> ct){{return null;}} <Z extends A3> Z m(A3 t, Callable<Z> ct){{return null;}} <Z extends A4> Z m(A4 t, Callable<Z> ct){{return null;}} <Z> Z m(Object o, Callable<Z> co){{return null;}}\nvoid test(){{ {expr}; }}\npublic static void main(String[] args){{ new NestedLambdaCalls().test(); }}\n}}"
    );
    for version in [8, 21] { check(&source, false, version); }
}
