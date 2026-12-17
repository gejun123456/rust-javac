use rusty_javac::diagnostics::javac::DrawDiagnosticReport;
use std::{
    fs,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
};
static NEXT: AtomicU64 = AtomicU64::new(0);
const VERIFY: &str = r#"import java.lang.reflect.*;public class ArrayLimitVerify{static int rank(Class<?> t){int n=0;while(t.isArray()){n++;t=t.getComponentType();}return n;}public static void main(String[]args)throws Exception{Class<?> c=Class.forName("Probe",true,ArrayLimitVerify.class.getClassLoader());Object instance=null;if(!Modifier.isAbstract(c.getModifiers())){Constructor<?> constructor=c.getDeclaredConstructor();constructor.setAccessible(true);instance=constructor.newInstance();}int declared=0,actual=0;for(Field f:c.getDeclaredFields()){declared+=rank(f.getType());f.setAccessible(true);if(Modifier.isStatic(f.getModifiers())||instance!=null){Object value=f.get(Modifier.isStatic(f.getModifiers())?null:instance);if(value!=null)actual+=rank(value.getClass());}}for(Method m:c.getDeclaredMethods()){declared+=rank(m.getReturnType());for(Class<?> t:m.getParameterTypes())declared+=rank(t);}System.out.println(declared+":"+actual);}}"#;
fn check(inputs: &[(&str, String)], certificate: bool, accepted: bool, parse_only: bool) {
    for (version, variable) in [(8, "JAVA8_HOME"), (21, "JAVA_HOME")] {
        let home = PathBuf::from(std::env::var_os(variable).unwrap());
        let root = std::env::temp_dir().join(format!(
            "rust-array-diagnostic-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(root.join("javac")).unwrap();
        let sources = inputs
            .iter()
            .map(|(name, source)| {
                let file = root.join(name);
                fs::write(&file, source).unwrap();
                (file.to_string_lossy().into_owned(), source.clone())
            })
            .collect::<Vec<_>>();
        let reference = Command::new(home.join("bin/javac.exe"))
            .args([
                "-J-Duser.language=en",
                "-J-Duser.country=US",
                "-encoding",
                "UTF-8",
                "-proc:none",
                "-XDrawDiagnostics",
                "-d",
            ])
            .arg(root.join("javac"))
            .args(sources.iter().map(|(name, _)| name))
            .output()
            .unwrap();
        assert_eq!(
            reference.status.success(),
            accepted,
            "native{version}: {}",
            String::from_utf8_lossy(&reference.stderr)
        );
        let requested = root.join("sources.txt");
        fs::write(
            &requested,
            sources
                .iter()
                .map(|(name, _)| name.as_str())
                .collect::<Vec<_>>()
                .join("\n"),
        )
        .unwrap();
        let report = root.join("report.json");
        let output = root.join("rust");
        let actual = Command::new(env!("CARGO_BIN_EXE_javac-comparison-driver"))
            .arg("--sources")
            .arg(requested)
            .arg("--release")
            .arg(version.to_string())
            .arg("--output-dir")
            .arg(&output)
            .arg("--draw-diagnostics")
            .arg("--diagnostics-file")
            .arg(&report)
            .output()
            .unwrap();
        assert_eq!(
            actual.status.success(),
            accepted,
            "Rust{version}: {}",
            String::from_utf8_lossy(&actual.stderr)
        );
        let direct =
            DrawDiagnosticReport::array_limit_sources(&sources, &[], output.to_str().unwrap());
        assert_eq!(
            direct.is_some(),
            certificate,
            "source envelope status changed: {inputs:?}"
        );
        let serialized = fs::read_to_string(report).unwrap();
        if !parse_only {
            assert!(
                serialized.contains(&format!("\"complete\":{}", certificate && version == 21)),
                "{serialized}"
            );
        }
        if certificate && version == 21 {
            assert!(!output.join("Probe.class").exists(), "a rejected array class was written");
            assert_eq!(
                String::from_utf8_lossy(&actual.stderr).replace("\r\n", "\n"),
                String::from_utf8_lossy(&reference.stderr).replace("\r\n", "\n")
            );
            assert_eq!(
                direct.unwrap().output,
                String::from_utf8_lossy(&reference.stderr).replace("\r\n", "\n")
            );
        }
        if parse_only {
            assert!(!String::from_utf8_lossy(&reference.stderr).contains("limit.dimensions"));
            assert!(!serialized.contains("compiler.err.limit.dimensions"));
        }
        if accepted {
            let helper = root.join("ArrayLimitVerify.java");
            fs::write(&helper, VERIFY).unwrap();
            fs::create_dir_all(root.join("helper")).unwrap();
            let compiled = Command::new(home.join("bin/javac.exe"))
                .args(["-encoding", "UTF-8", "-d"])
                .arg(root.join("helper"))
                .arg(helper)
                .output()
                .unwrap();
            assert!(compiled.status.success());
            let mut outputs = Vec::new();
            for compiler in ["javac", "rust"] {
                let cp = std::env::join_paths([root.join("helper"), root.join(compiler)]).unwrap();
                let run = Command::new(home.join("bin/java.exe"))
                    .args(["-Xverify:all", "-cp"])
                    .arg(cp)
                    .arg("ArrayLimitVerify")
                    .output()
                    .unwrap();
                assert!(
                    run.status.success(),
                    "{compiler}: {}",
                    String::from_utf8_lossy(&run.stderr)
                );
                assert!(run.stderr.is_empty());
                outputs.push(run.stdout);
            }
            assert_eq!(outputs[0], outputs[1]);
        }
        fs::remove_dir_all(root).unwrap();
    }
}
#[test]
fn ranks_255_256_257_keep_declaration_return_and_creation_positions() {
    for rank in [255, 256, 257] {
        let dimensions = "[]".repeat(rank);
        let tail = "[]".repeat(rank - 1);
        for source in [
            format!("class Probe {{int{dimensions} value;}}"),
            format!("class Probe {{int value{dimensions};}}"),
            format!(
                "class Probe {{int{} value{};}}",
                "[]".repeat(128),
                "[]".repeat(rank - 128)
            ),
            format!("abstract class Probe {{abstract int{dimensions} f();}}"),
            format!("abstract class Probe {{abstract int f(){dimensions};}}"),
            format!(
                "class Probe {{static Object value=(Object)new Object{};}}",
                "[1]".repeat(rank)
            ),
            format!("class Probe {{static Object value=new Object[1]{tail};}}"),
        ] {
            check(&[("Probe.java", source)], rank > 255, rank == 255, false);
        }
    }
}
#[test]
fn generation_orders_field_normalization_instance_initializers_methods_and_clinit() {
    let dimensions = "[]".repeat(256);
    let tail = "[]".repeat(255);
    for source in [
        format!("class Probe {{int{dimensions} a,b;}}"),
        format!("class Probe {{static Object{dimensions} value=new Object[1]{tail};}}"),
        format!(
            "abstract class Probe {{static Object a=new Object[1]{tail};abstract int{dimensions} f();Object b=new Object[1]{tail};int{dimensions} c;}}"
        ),
        format!("class Probe {{int{dimensions} f(int{dimensions} arg){{return null;}}}}"),
        format!("class Probe {{void f(int{dimensions} arg){{}}}}"),
        format!(
            "abstract class Probe {{abstract int{dimensions} f(int{dimensions} a,int{dimensions} b);}}"
        ),
    ] {
        check(&[("Probe.java", source)], true, false, false);
    }
}
#[test]
fn parse_priority_and_unmodeled_enter_or_attribution_errors_never_add_certified_limits() {
    let dimensions = "[]".repeat(256);
    for source in [
        format!("class Probe {{int value=2147483648;int{dimensions} array;}}"),
        format!("class Probe {{int{dimensions} array;int value=2147483648;}}"),
    ] {
        check(&[("Probe.java", source)], false, false, true);
    }
    for source in [
        format!("class Probe {{Missing other;int{dimensions} array;}}"),
        format!("class Probe {{int{dimensions} array;Missing other;}}"),
        format!("class Probe {{int{dimensions} array;void f(){{unknown();}}}}"),
        format!("public class Wrong {{int{dimensions} array;}}"),
        format!("class Probe {{final int{dimensions} array;}}"),
        format!(
            "class Probe {{Object value=new Object[unknown]{};}}",
            "[]".repeat(255)
        ),
    ] {
        check(&[("Probe.java", source)], false, false, false);
    }
    check(
        &[
            (
                "First.java",
                format!("class First {{int{dimensions} value;}}"),
            ),
            (
                "Second.java",
                format!("class Second {{int{dimensions} value;}}"),
            ),
        ],
        false,
        false,
        false,
    );
    check(
        &[
            (
                "First.java",
                format!("class First {{int{dimensions} value;}}"),
            ),
            ("Second.java", "class Second {Missing other;}".into()),
        ],
        false,
        false,
        false,
    );
}

#[test]
fn java8_null_array_casts_have_extra_diagnostics_and_cannot_share_a_java21_certificate() {
    let dimensions = "[]".repeat(256);
    for source in [
        format!("class Probe {{int{dimensions} value=null;}}"),
        format!("class Probe {{int{dimensions} f(){{return null;}}}}"),
    ] {
        for (version, variable, count) in [(8, "JAVA8_HOME", 2), (21, "JAVA_HOME", 1)] {
            let home = PathBuf::from(std::env::var_os(variable).unwrap());
            let root = std::env::temp_dir().join(format!(
                "rust-array-null-cast-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(root.join("classes")).unwrap();
            let file = root.join("Probe.java");
            fs::write(&file, &source).unwrap();
            let result = Command::new(home.join("bin/javac.exe"))
                .args([
                    "-J-Duser.language=en",
                    "-proc:none",
                    "-XDrawDiagnostics",
                    "-d",
                ])
                .arg(root.join("classes"))
                .arg(&file)
                .output()
                .unwrap();
            assert!(!result.status.success());
            assert_eq!(
                String::from_utf8_lossy(&result.stderr)
                    .matches("compiler.err.limit.dimensions")
                    .count(),
                count,
                "native{version}: {}",
                String::from_utf8_lossy(&result.stderr)
            );
            fs::remove_dir_all(root).unwrap();
        }
        check(&[("Probe.java", source)], true, false, false);
    }
}

#[test]
fn shadowed_platform_names_archives_and_large_unproved_classes_cannot_be_certified() {
    let root = std::env::temp_dir().join(format!(
        "rust-array-proof-context-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&root).unwrap();
    let file = root.join("Probe.java");
    let source = format!(
        "class Probe {{static Object value=new Object[1]{};}}",
        "[]".repeat(255)
    );
    fs::write(&file, &source).unwrap();
    let inputs = vec![(file.to_string_lossy().into_owned(), source)];
    let cp = root.join("input");
    fs::create_dir_all(&cp).unwrap();
    for name in ["Object.class", "Object.java", "String.class", "String.java"] {
        let path = cp.join(name);
        fs::write(&path, b"unknown input").unwrap();
        assert!(
            DrawDiagnosticReport::array_limit_sources(
                &inputs,
                &[cp.to_string_lossy().into_owned()],
                root.join("out").to_str().unwrap()
            )
            .is_none()
        );
        fs::remove_file(path).unwrap();
    }
    let archive = root.join("unknown.jar");
    fs::write(&archive, b"unknown archive").unwrap();
    assert!(
        DrawDiagnosticReport::array_limit_sources(
            &inputs,
            &[archive.to_string_lossy().into_owned()],
            root.join("out").to_str().unwrap()
        )
        .is_none()
    );
    let source = format!(
        "class Probe {{int{} value;{}}}",
        "[]".repeat(256),
        (0..33)
            .map(|index| format!("Object field{index}=null;"))
            .collect::<String>()
    );
    let inputs = vec![(file.to_string_lossy().into_owned(), source)];
    assert!(
        DrawDiagnosticReport::array_limit_sources(&inputs, &[], root.join("out").to_str().unwrap())
            .is_none()
    );
    fs::remove_dir_all(root).unwrap();
}
