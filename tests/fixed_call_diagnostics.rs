use rusty_javac::diagnostics::javac::DrawDiagnosticReport;
use std::{
    fs,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
};
static NEXT: AtomicU64 = AtomicU64::new(0);
const VERIFY: &str = r#"import java.lang.reflect.*;import java.util.*;public class FixedCallVerify{static Object zero(Class<?> c){if(c==boolean.class)return false;if(c==byte.class)return (byte)0;if(c==short.class)return (short)0;if(c==char.class)return (char)0;if(c==int.class)return 0;if(c==long.class)return 0L;if(c==float.class)return 0F;if(c==double.class)return 0D;return null;}public static void main(String[]args)throws Exception{Class<?> c=Class.forName("Probe");Constructor<?> ctor=c.getDeclaredConstructors()[0];ctor.setAccessible(true);Object[] a=new Object[ctor.getParameterCount()];for(int i=0;i<a.length;i++)a[i]=zero(ctor.getParameterTypes()[i]);Object instance=ctor.newInstance(a);Field[] fs=c.getDeclaredFields();Arrays.sort(fs,Comparator.comparing(Field::getName));for(Field f:fs){f.setAccessible(true);System.out.println(f.getType().getName()+":"+(f.get(instance)==null?"null":"set"));}Method[] ms=c.getDeclaredMethods();Arrays.sort(ms,Comparator.comparing(Method::getName));for(Method m:ms){m.setAccessible(true);Object[] v=new Object[m.getParameterCount()];for(int i=0;i<v.length;i++)v[i]=zero(m.getParameterTypes()[i]);m.invoke(Modifier.isStatic(m.getModifiers())?null:instance,v);System.out.println(m.getName());}}}"#;
fn check(source: &str, certificate: bool, accepted: bool, parse_only: bool) {
    for (version, variable) in [(8, "JAVA8_HOME"), (21, "JAVA_HOME")] {
        let root = std::env::temp_dir().join(format!(
            "rust-fixed-call-{}-{}",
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
                "-proc:none",
                "-encoding",
                "UTF-8",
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
        let cp = root.join("cp.txt");
        fs::write(&cp, root.join("input").to_string_lossy().as_bytes()).unwrap();
        let report = root.join("report.json");
        let actual = Command::new(env!("CARGO_BIN_EXE_javac-comparison-driver"))
            .env("JAVA_HOME", &home)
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
        let direct = DrawDiagnosticReport::fixed_call_sources(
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
            assert!(!serialized.contains("cant.apply.symbol"));
            assert!(!String::from_utf8_lossy(&reference.stderr).contains("cant.apply.symbol"));
        }
        if accepted {
            let helper = root.join("FixedCallVerify.java");
            fs::write(&helper, VERIFY).unwrap();
            fs::create_dir_all(root.join("helper")).unwrap();
            let compiled = Command::new(home.join("bin/javac.exe"))
                .arg("-d")
                .arg(root.join("helper"))
                .arg(helper)
                .output()
                .unwrap();
            assert!(
                compiled.status.success(),
                "{}",
                String::from_utf8_lossy(&compiled.stderr)
            );
            let mut values = Vec::new();
            for compiler in ["javac", "rust"] {
                let cp = std::env::join_paths([root.join("helper"), root.join(compiler)]).unwrap();
                let run = Command::new(home.join("bin/java.exe"))
                    .args(["-Xverify:all", "-cp"])
                    .arg(cp)
                    .arg("FixedCallVerify")
                    .output()
                    .unwrap();
                assert!(
                    run.status.success(),
                    "{compiler} Java{version}: {}",
                    String::from_utf8_lossy(&run.stderr)
                );
                values.push(run.stdout);
            }
            assert_eq!(values[0], values[1]);
        }
        fs::remove_dir_all(root).unwrap();
    }
}
fn unknown(source: &str) {
    let root = std::env::temp_dir().join(format!(
        "rust-fixed-call-unknown-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&root).unwrap();
    let source_path = root.join("Probe.java");
    let sources = vec![(
        source_path.to_string_lossy().into_owned(),
        source.to_owned(),
    )];
    assert!(
        DrawDiagnosticReport::fixed_call_sources(
            &sources,
            &[],
            root.join("rust").to_str().unwrap()
        )
        .is_none(),
        "{source}"
    );
    fs::remove_dir_all(root).unwrap();
}
#[test]
fn method_and_constructor_arity_and_argument_diagnostics_match_native_symbols() {
    for source in [
        "class Probe {void zero(){}void one(int value){}void test(){zero(1);one();}}",
        "class Probe {Probe(Integer value){}void test(){new Probe(\"\"){};}}",
        "class Probe {Other value=new Other(0);}class Other {Other(String value){}}",
        "class Probe {void test(){new Probe(1){};}}",
        "class Probe {void take(int value){}void test(){take(null);}}",
        "class Probe {void take(String value,int other){}void test(){take(1);}}",
        "class Probe {void take(String value,int other){}void test(){take(1,\"\");}}",
        "class Probe {void take(Integer value,String other){}void test(){take(1,1);}}",
        "class Probe {void take(int[] value){}void test(Integer[] value){take(value);}}",
        "class Probe {Probe(Integer value){}void take(int value){}void test(){new Probe(\"\"){};take();new Probe(\"\");}}",
    ] {
        check(source, true, false, false);
    }
}
#[test]
fn invocation_conversions_do_not_allow_assignment_constant_narrowing_or_widen_then_box() {
    for source in [
        "class Probe {void take(byte value){}void test(){take(127);}}",
        "class Probe {void take(Byte value){}void test(){take(127);}}",
        "class Probe {void take(Long value){}void test(){take(1);}}",
        "class Probe {void take(int value){}void test(){take(3.0);}}",
        "class Probe {void take(byte value){}void test(Short value){take(value);}}",
        "class Probe {void take(boolean value){}void test(){take(1);}}",
    ] {
        check(source, true, false, false);
    }
}
#[test]
fn valid_calls_empty_anonymous_classes_and_boxing_keep_codegen_and_runtime_behavior() {
    for source in [
        "class Probe {void take(Number value){}void test(){take(1);}}",
        "class Probe {void take(Integer value){}void test(){take(1);}}",
        "class Probe {void take(long value){}void test(){take('a');}}",
        "class Probe {void take(int[] value){}void test(int[] value){take(value);}}",
        "class Probe {Probe(Integer value){}void test(){new Probe(null){};}}",
        "class Probe {Other value=new Other(\"\");}class Other {Other(String value){}}",
        "class Probe {void test(){new Probe(){};}}",
        "class Probe {static void take(int value){}static void test(){take(1);}}",
    ] {
        check(source, false, true, false);
    }
}
#[test]
fn unknown_source_errors_member_order_and_recovery_are_never_certified() {
    for source in [
        "class Probe {Missing value;void take(int value){}void test(){take();}}",
        "class Probe {void take(int value){}void test(){take(missing);}}",
        "class Probe {void take(int value){}static void test(){take();}}",
        "class Probe {void take(int value){}void test(){Probe.take();}}",
        "class Probe {void take(int value){}void first(){take();}void second(){take();}}",
        "class Probe {void take(int value){}void test(){take();int value;int another=value;}}",
        "class Probe {void take(int value){}void test(){take();unknown();}}",
        "class Probe {Other value=new Other(0);}class Other {private Other(String value){}}",
        "class Probe {Probe(Integer value){}void test(){new Probe(\"\"){void extra(){}};}}",
        "public class Other {void take(int value){}void test(){take();}}",
        "class Probe {void take(int value){}void take(String value){}void test(){take();}}",
        "class Probe {void take(int... value){}void test(){take(\"\");}}",
        "class Probe {<T> void take(T value){}void test(){take();}}",
        "class Probe extends Exception {void take(int value){}void test(){take();}}",
        "import java.util.List;class Probe {void take(int value){}void test(){take();}}",
        "class Probe {Float value=3;void take(int value){}void test(){take();}}",
        "class Probe {void getClass(int value){}void test(){getClass();}}",
    ] {
        unknown(source);
    }
    for source in [
        "class Probe {int overflow=2147483648;void take(int value){}void test(){take();}}",
        "class Probe {void take(int value){}void test(){take();}int overflow=2147483648;}",
    ] {
        check(source, false, false, true);
    }
}
#[test]
fn classpath_output_and_multi_source_boundaries_remain_closed() {
    let root = std::env::temp_dir().join(format!(
        "rust-fixed-call-boundary-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&root).unwrap();
    let out = root.join("out");
    let sources = vec![(
        root.join("Probe.java").to_string_lossy().into_owned(),
        "class Probe {void take(int value){}void test(){take();}}".into(),
    )];
    let direct = |sources: &[(String, String)], cp: &[String]| {
        DrawDiagnosticReport::fixed_call_sources(sources, cp, out.to_str().unwrap())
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
    fs::write(root.join("Integer.java"), "class Integer {}").unwrap();
    assert!(direct(&sources, &[]).is_none());
    fs::remove_file(root.join("Integer.java")).unwrap();
    fs::write(&out, b"not a directory").unwrap();
    assert!(direct(&sources, &[]).is_none());
    fs::remove_file(&out).unwrap();
    fs::create_dir_all(&out).unwrap();
    fs::write(out.join("module-info.class"), b"unknown").unwrap();
    assert!(direct(&sources, &[]).is_none());
    fs::remove_dir_all(root).unwrap();
}
