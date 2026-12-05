use rusty_javac::diagnostics::javac::DrawDiagnosticReport;
use std::{
    fs,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
};
static NEXT: AtomicU64 = AtomicU64::new(0);
const VERIFY: &str = r#"import java.lang.reflect.*;import java.util.*;public class KnownConversionVerify{static Object zero(Class<?> c){if(c==boolean.class)return false;if(c==byte.class)return (byte)0;if(c==short.class)return (short)0;if(c==char.class)return (char)0;if(c==int.class)return 0;if(c==long.class)return 0L;if(c==float.class)return 0F;if(c==double.class)return 0D;return null;}public static void main(String[]args)throws Exception{Class<?> c=Class.forName("Probe");Constructor<?> ctor=c.getDeclaredConstructor();ctor.setAccessible(true);Object instance=ctor.newInstance();Field[]fields=c.getDeclaredFields();Arrays.sort(fields,Comparator.comparing(Field::getName));for(Field f:fields){f.setAccessible(true);System.out.println(f.getType().getName()+":"+String.valueOf(f.get(instance)));}Method[] methods=c.getDeclaredMethods();Arrays.sort(methods,Comparator.comparing(Method::getName));for(Method m:methods){m.setAccessible(true);Object[]values=new Object[m.getParameterCount()];for(int i=0;i<values.length;i++)values[i]=zero(m.getParameterTypes()[i]);try{System.out.println(String.valueOf(m.invoke(Modifier.isStatic(m.getModifiers())?null:instance,values)));}catch(InvocationTargetException e){System.out.println(e.getCause().getClass().getName());}}}}"#;
fn check(source: &str, certificate: bool, accepted: bool, parse_only: bool) {
    for (version, variable) in [(8, "JAVA8_HOME"), (21, "JAVA_HOME")] {
        let root = std::env::temp_dir().join(format!(
            "rust-known-conversion-{}-{}",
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
        let direct = DrawDiagnosticReport::known_conversion_sources(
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
            assert!(!serialized.contains("prob.found.req"));
            assert!(!String::from_utf8_lossy(&reference.stderr).contains("prob.found.req"));
        }
        if accepted {
            let helper = root.join("KnownConversionVerify.java");
            fs::write(&helper, VERIFY).unwrap();
            fs::create_dir_all(root.join("helper")).unwrap();
            let built = Command::new(home.join("bin/javac.exe"))
                .arg("-d")
                .arg(root.join("helper"))
                .arg(helper)
                .output()
                .unwrap();
            assert!(
                built.status.success(),
                "{}",
                String::from_utf8_lossy(&built.stderr)
            );
            let mut values = Vec::new();
            for compiler in ["javac", "rust"] {
                let cp = std::env::join_paths([root.join("helper"), root.join(compiler)]).unwrap();
                let run = Command::new(home.join("bin/java.exe"))
                    .args(["-Xverify:all", "-cp"])
                    .arg(cp)
                    .arg("KnownConversionVerify")
                    .output()
                    .unwrap();
                assert!(
                    run.status.success(),
                    "{compiler} Java{version}: {}",
                    String::from_utf8_lossy(&run.stderr)
                );
                values.push(run.stdout);
            }
            assert_eq!(values[0], values[1], "Java{version}: {source}");
        }
        fs::remove_dir_all(root).unwrap();
    }
}
fn unknown(source: &str) {
    let root = std::env::temp_dir().join(format!(
        "rust-known-conversion-unknown-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&root).unwrap();
    let file = root.join("Probe.java");
    fs::write(&file, source).unwrap();
    let sources = vec![(file.to_string_lossy().into_owned(), source.to_owned())];
    assert!(
        DrawDiagnosticReport::known_conversion_sources(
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
fn reference_to_primitive_assignment_and_casts_follow_boxing_then_widening_rules() {
    for (source, target, cast, accepted) in [
        ("Number", "int", false, false),
        ("Number", "int", true, true),
        ("Number", "char", true, false),
        ("Number", "boolean", true, false),
        ("Number", "short", true, true),
        ("Integer", "short", true, false),
        ("Integer", "short", false, false),
        ("Integer", "byte", true, false),
        ("Integer", "long", true, true),
        ("Double", "float", false, false),
        ("Double", "float", true, false),
        ("Float", "int", true, false),
        ("Byte", "char", true, false),
        ("Comparable<Short>", "int", true, false),
        ("Comparable<Integer>", "int", true, true),
        ("Comparable<Integer>", "int", false, false),
        ("Comparable<Character>", "char", true, true),
        ("Comparable<Character>", "float", true, false),
        ("Object", "int", true, true),
        ("Object", "boolean", true, true),
        ("Object", "int", false, false),
        ("String", "char", true, false),
        ("int", "Float", false, false),
        ("int", "Long", false, false),
        ("int", "Number", false, true),
        ("char", "Number", false, false),
        ("int", "Comparable<Integer>", false, true),
        ("int", "Comparable<Short>", false, false),
    ] {
        let cast = if cast {
            format!("({target})")
        } else {
            String::new()
        };
        check(
            &format!(
                "class Probe {{static {target} convert({source} value){{return {cast}value;}}}}"
            ),
            !accepted,
            accepted,
            false,
        );
    }
}
#[test]
fn reifiable_array_casts_distinguish_reference_components_from_primitive_components() {
    for (source, target, accepted) in [
        ("Integer[]", "int[]", false),
        ("Object", "int[]", true),
        ("Object[]", "Integer[]", true),
        ("Integer[]", "Object[]", true),
        ("Number[]", "Integer[]", true),
        ("int[]", "long[]", false),
    ] {
        check(
            &format!(
                "class Probe {{static {target} convert({source} value){{return ({target})value;}}}}"
            ),
            !accepted,
            accepted,
            false,
        );
    }
    check(
        "class Probe {int[] target;void convert(Integer[] value){target=(int[])value;}}",
        true,
        false,
        false,
    );
    check(
        "class Probe {Object[] target;void convert(Integer[] value){target=(Object[])value;}}",
        false,
        true,
        false,
    );
}
#[test]
fn literal_constants_boxing_and_numeric_precision_use_actual_java_expression_types() {
    for (target, value, accepted) in [
        ("Byte", "127", true),
        ("Byte", "128", false),
        ("Character", "65", true),
        ("Long", "12L", true),
        ("Float", "3F", true),
        ("Float", "3", false),
        ("short", "128", true),
        ("byte", "128", false),
        ("byte", "'a'", true),
        ("Byte", "'a'", true),
        ("int", "null", false),
    ] {
        check(
            &format!("class Probe {{{target} field={value};}}"),
            !accepted,
            accepted,
            false,
        );
    }
    check("class Probe {{Float value=3;}}", true, false, false);
    check(
        "class Probe {void convert(){Long value=12;}}",
        true,
        false,
        false,
    );
    check("class Probe {static {Float value=3;}}", true, false, false);
    check(
        "class Probe {void convert(){byte value=-129;}}",
        true,
        false,
        false,
    );
    check("class Probe {Byte field=(byte)130;}", false, true, false);
}
#[test]
fn unknown_warnings_multiple_errors_and_independent_semantics_are_not_certified() {
    for source in [
        "class Probe {Float first=3;Long second=12;}",
        "class Probe {Missing missing;Float value=3;}",
        "class Probe {Float value=3;void extra(){unknown();}}",
        "public class Other {Float value=3;}",
        "class Probe {int same;int same;Float value=3;}",
        "class Probe {static int convert(Number value,Number value){return value;}}",
        "class Probe {Float value=3;int missingReturn(){}}",
        "class Probe {public static {Float value=3;}}",
        "class Probe<T> {Float value=3;}",
        "import java.util.List;class Probe {Float value=3;}",
        "class Probe {Float value=3;Comparable raw=(Comparable)1;}",
        "class Probe {Float value=3;Comparable<?> wildcard=1;}",
        "class Probe {Float value=3;Object value2=(Object)1;}",
        "class Probe {Float value=3;int[] array=new int[1];}",
        "class Probe {Long value=(int)1;}",
        "class Probe {String convert(Number value){return (char)value;}}",
        "class Probe {Byte value=(int)3.2F;}",
    ] {
        unknown(source);
    }
    for source in [
        "class Probe {int overflow=2147483648;Float value=3;}",
        "class Probe {Float value=3;int overflow=2147483648;}",
    ] {
        check(source, false, false, true);
    }
}
#[test]
fn closed_source_output_module_archive_and_bootstrap_shadow_boundaries_hold() {
    let source = "class Probe {Float value=3;}";
    let root = std::env::temp_dir().join(format!(
        "rust-known-conversion-boundary-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&root).unwrap();
    let sources = vec![(
        root.join("Probe.java").to_string_lossy().into_owned(),
        source.to_owned(),
    )];
    let out = root.join("output");
    let direct = |sources: &[(String, String)], cp: &[String]| {
        DrawDiagnosticReport::known_conversion_sources(sources, cp, out.to_str().unwrap())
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
    fs::write(root.join("Float.java"), "class Float {}").unwrap();
    assert!(direct(&sources, &[]).is_none());
    fs::remove_file(root.join("Float.java")).unwrap();
    fs::write(&out, b"not a directory").unwrap();
    assert!(direct(&sources, &[]).is_none());
    fs::remove_file(&out).unwrap();
    fs::create_dir_all(&out).unwrap();
    fs::write(out.join("module-info.class"), b"unknown").unwrap();
    assert!(direct(&sources, &[]).is_none());
    fs::remove_dir_all(root).unwrap();
}
