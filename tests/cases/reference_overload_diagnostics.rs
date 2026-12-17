use rusty_javac::diagnostics::javac::DrawDiagnosticReport;
use std::{
    fs,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
};
static NEXT: AtomicU64 = AtomicU64::new(0);
const VERIFY: &str = r#"import java.lang.reflect.*;public class ReferenceOverloadVerify{public static void main(String[] args)throws Exception{Class<?> c=Class.forName("Probe");Constructor<?> ctor=c.getDeclaredConstructors()[0];ctor.setAccessible(true);Object instance=ctor.newInstance(new Object[ctor.getParameterCount()]);int count=0;for(Method m:c.getDeclaredMethods()){m.setAccessible(true);m.invoke(Modifier.isStatic(m.getModifiers())?null:instance,new Object[m.getParameterCount()]);count++;}System.out.println(count);}}"#;
fn check(source: &str, certificate: bool, accepted: bool, parse_only: bool) {
    for (version, variable) in [(8, "JAVA8_HOME"), (21, "JAVA_HOME")] {
        let root = std::env::temp_dir().join(format!(
            "rust-reference-overload-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(root.join("javac")).unwrap();
        fs::create_dir_all(root.join("input")).unwrap();
        let file = root.join("Probe.java");
        fs::write(&file, source).unwrap();
        let sources = vec![(file.to_string_lossy().into_owned(), source.to_owned())];
        let home = PathBuf::from(std::env::var_os(variable).unwrap());
        let reference = Command::new(home.join("bin/javac.exe"))
            .args([
                "-J-Duser.language=en",
                "-J-Duser.country=US",
                "-encoding",
                "UTF-8",
                "-proc:none",
                "-XDrawDiagnostics",
                "-cp",
            ])
            .arg(root.join("input"))
            .arg("-d")
            .arg(root.join("javac"))
            .arg(&file)
            .output()
            .unwrap();
        assert_eq!(
            reference.status.success(),
            accepted,
            "native{version}: {}\n{source}",
            String::from_utf8_lossy(&reference.stderr)
        );
        let manifest = root.join("sources.txt");
        fs::write(&manifest, &sources[0].0).unwrap();
        let report = root.join("report.json");
        let cp = root.join("cp.txt");
        fs::write(&cp, root.join("input").to_string_lossy().as_bytes()).unwrap();
        let actual = Command::new(env!("CARGO_BIN_EXE_javac-comparison-driver"))
            .arg("--sources")
            .arg(manifest)
            .arg("--classpath-file")
            .arg(cp)
            .args(["--release", &version.to_string(), "--output-dir"])
            .arg(root.join("rust"))
            .arg("--draw-diagnostics")
            .arg("--diagnostics-file")
            .arg(&report)
            .output()
            .unwrap();
        assert_eq!(
            actual.status.success(),
            accepted,
            "Rust{version}: {}\n{source}",
            String::from_utf8_lossy(&actual.stderr)
        );
        let direct = DrawDiagnosticReport::reference_overload_sources(
            &sources,
            &[root.join("input").to_string_lossy().into_owned()],
            root.join("rust").to_str().unwrap(),
        );
        assert_eq!(direct.is_some(), certificate, "{source}");
        let serialized = fs::read_to_string(report).unwrap();
        if !parse_only {
            assert!(
                serialized.contains(&format!("\"complete\":{}", certificate && version == 21)),
                "{serialized}"
            );
        }
        if certificate {
            assert_eq!(
                direct.unwrap().output,
                String::from_utf8_lossy(&reference.stderr).replace("\r\n", "\n"),
                "native{version}: {source}"
            );
            if version == 21 {
                assert_eq!(
                    String::from_utf8_lossy(&actual.stderr).replace("\r\n", "\n"),
                    String::from_utf8_lossy(&reference.stderr).replace("\r\n", "\n")
                );
            }
            assert!(!root.join("rust/Probe.class").exists());
        }
        if parse_only {
            assert!(!serialized.contains("ref.ambiguous"));
            assert!(!String::from_utf8_lossy(&reference.stderr).contains("ref.ambiguous"));
        }
        if accepted {
            let helper = root.join("ReferenceOverloadVerify.java");
            fs::write(&helper, VERIFY).unwrap();
            fs::create_dir_all(root.join("helper")).unwrap();
            let built = Command::new(home.join("bin/javac.exe"))
                .arg("-d")
                .arg(root.join("helper"))
                .arg(helper)
                .output()
                .unwrap();
            assert!(built.status.success());
            let mut values = Vec::new();
            for compiler in ["javac", "rust"] {
                let cp = std::env::join_paths([root.join("helper"), root.join(compiler)]).unwrap();
                let run = Command::new(home.join("bin/java.exe"))
                    .args(["-Xverify:all", "-cp"])
                    .arg(cp)
                    .arg("ReferenceOverloadVerify")
                    .output()
                    .unwrap();
                assert!(
                    run.status.success(),
                    "{compiler} native{version}: {}",
                    String::from_utf8_lossy(&run.stderr)
                );
                values.push(run.stdout);
            }
            assert_eq!(values[0], values[1]);
        }
        fs::remove_dir_all(root).unwrap();
    }
}
fn uncertified(source: &str) {
    let root = std::env::temp_dir().join(format!(
        "rust-reference-overload-unknown-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&root).unwrap();
    let file = root.join("Probe.java");
    fs::write(&file, source).unwrap();
    let sources = vec![(file.to_string_lossy().into_owned(), source.to_owned())];
    assert!(
        DrawDiagnosticReport::reference_overload_sources(
            &sources,
            &[],
            root.join("rust").to_str().unwrap()
        )
        .is_none(),
        "{source}"
    );
    let manifest = root.join("sources.txt");
    fs::write(&manifest, &sources[0].0).unwrap();
    let report = root.join("report.json");
    let _actual = Command::new(env!("CARGO_BIN_EXE_javac-comparison-driver"))
        .arg("--sources")
        .arg(manifest)
        .args(["--release", "21", "--output-dir"])
        .arg(root.join("rust"))
        .arg("--draw-diagnostics")
        .arg("--diagnostics-file")
        .arg(&report)
        .output()
        .unwrap();
    assert!(
        fs::read_to_string(report)
            .unwrap()
            .contains("\"complete\":false"),
        "{source}"
    );
    fs::remove_dir_all(root).unwrap();
}
#[test]
fn ordinary_null_reference_overloads_and_known_hierarchy_are_structural() {
    for source in [
        "class Probe {void choose(String x){}void choose(Integer x){}void test(){choose(null);}}",
        "class Probe {void choose(Integer x){}void choose(String x){}void test(){choose(null);}}",
        "class Probe {void choose(String x,Object y){}void choose(Object x,String y){}void test(){choose(null,null);}}",
        "class Probe {Probe(String x){}Probe(Integer x){}void test(){new Probe(null);}}",
        "class Probe {interface A{}interface B{}void choose(A x){}void choose(B x){}void test(){choose(null);}}",
    ] {
        check(source, true, false, false);
    }
    for source in [
        "class Probe {void choose(Object x){}void choose(String x){}void test(){choose(null);}}",
        "class Probe {interface A{}interface B extends A{}void choose(A x){}void choose(B x){}void test(){choose(null);}}",
        "class Probe {void choose(Number x){}void choose(Long x){}void test(){choose(null);}}",
    ] {
        check(source, false, true, false);
    }
}
#[test]
fn variable_arity_methods_and_constructors_follow_javac_adjust_args() {
    for source in [
        "class Probe {interface A{}interface B extends A{}void choose(A... x){}void choose(A x,A... y){}void test(B value){choose(value);}}",
        "class Probe {interface A{}interface B extends A{}Probe(A... x){}Probe(A x,A... y){}void test(B value){new Probe(value);}}",
        "class Probe {void test(){choose(null,new Exception());}void choose(Long x){}void choose(Exception... x){}void choose(Long x,Exception... y){}}",
        "class Probe {void test(){choose(null,new Exception());}void choose(Long x,Exception... y){}void choose(Exception... x){}void choose(Long x){}}",
        "class Probe {interface A{}void choose(A... x){}void choose(A x,A... y){}void test(){choose(null,null,null);}}",
        "class Probe {interface A{}void array(A... values){}void choose(String x){}void choose(Integer x){}void test(A[] values){array(values);choose(null);choose(null);}}",
    ] {
        check(source, true, false, false);
    }
}
#[test]
fn fixed_arity_phase_and_subtyping_keep_positive_codegen_and_jvm_verification() {
    for source in [
        "class Probe {void choose(Object x){}void choose(String... x){}void test(){choose(new String());choose(new Object());}}",
        "class Probe {interface A{}interface B extends A{}void choose(A... x){}void choose(A x,A... y){}void test(B[] value){choose(value);}}",
        "class Probe {void choose(Exception... x){}void choose(Long x,Exception... y){}void test(){choose(new Exception());choose();}}",
        "class Probe {interface A{}interface B extends A{}void choose(A... x){}void choose(B... x){}void test(B value){choose(value);}}",
    ] {
        check(source, false, true, false);
    }
}
#[test]
fn independent_errors_parse_priority_and_unknown_semantics_never_receive_a_certificate() {
    for source in [
        "class Probe {Missing x;void choose(String x){}void choose(Integer x){}void test(){choose(null);}}",
        "class Probe {void choose(String x){}void choose(Integer x){}void test(){unknown();choose(null);}}",
        "public class Other {void choose(String x){}void choose(Integer x){}void test(){choose(null);}}",
        "class Probe {interface A extends B{}interface B extends A{}void choose(A x){}void choose(B x){}void test(){choose(null);}}",
        "class Probe {void choose(String x){}void choose(String x){}void test(){choose(null);}}",
        "class Probe {void choose(String x){}void choose(Integer x){}static void test(){choose(null);}}",
        "class Probe {void choose(String x){}void choose(Integer x){}void choose(Exception x){}void test(){choose(null);}}",
        "class Probe {void choose(String... x){}void test(){choose(null);}}",
        "class Probe {void array(Object... x){}void choose(String x){}void choose(Integer x){}void test(String[] value){array(value);choose(null);}}",
        "class Probe {void array(String... x){}void choose(String x){}void choose(Integer x){}void test(){array(null);choose(null);}}",
        "import java.util.List;class Probe {void test(){}}",
        "class Probe {<T> void choose(T x){}void choose(String x){}void test(){choose(null);}}",
        "class Probe {void choose(int x){}void choose(Integer x){}void test(){choose(null);}}",
        "class Probe {interface F{void run();}void choose(F x){}void choose(String x){}void test(){choose(this::test);}}",
        "class Probe extends Exception {void choose(String x){}void choose(Integer x){}void test(){choose(null);}}",
    ] {
        uncertified(source);
    }
    for source in [
        "class Probe {int x=2147483648;void choose(String x){}void choose(Integer x){}void test(){choose(null);}}",
        "class Probe {void choose(String x){}void choose(Integer x){}void test(){choose(null);}int x=2147483648;}",
    ] {
        check(source, false, false, true);
    }
}
#[test]
fn whole_source_classpath_and_module_boundaries_are_preserved() {
    let source =
        "class Probe {void choose(String x){}void choose(Integer x){}void test(){choose(null);}}";
    let root = std::env::temp_dir().join(format!(
        "rust-reference-overload-boundary-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&root).unwrap();
    let sources = vec![(
        root.join("Probe.java").to_string_lossy().into_owned(),
        source.to_owned(),
    )];
    let output = root.join("output");
    let direct = |sources: &[(String, String)], cp: &[String]| {
        DrawDiagnosticReport::reference_overload_sources(sources, cp, output.to_str().unwrap())
    };
    assert!(direct(&sources, &[]).is_some());
    let mut multi = sources.clone();
    multi.push((
        root.join("Extra.java").to_string_lossy().into_owned(),
        "class Extra {}".into(),
    ));
    assert!(direct(&multi, &[]).is_none());
    let archive = root.join("input.jar");
    fs::write(&archive, b"unknown").unwrap();
    assert!(direct(&sources, &[archive.to_string_lossy().into_owned()]).is_none());
    fs::write(root.join("String.java"), "class String {}").unwrap();
    assert!(direct(&sources, &[]).is_none());
    fs::remove_file(root.join("String.java")).unwrap();
    fs::create_dir_all(&output).unwrap();
    fs::write(output.join("module-info.class"), b"unknown").unwrap();
    assert!(direct(&sources, &[]).is_none());
    fs::remove_dir_all(root).unwrap();
}
