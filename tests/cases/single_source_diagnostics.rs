use rusty_javac::{CompilerConfig, CompilerSession};
use std::{fs, path::PathBuf, process::Command};

#[test]
fn one_file_diagnostics_reparse_each_request_and_preserve_error_kinds() {
    let home =
        PathBuf::from(std::env::var_os("JAVA_HOME").expect("JAVA_HOME must point to JDK 21"));
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "single-source-diagnostics-{}-{stamp}",
        std::process::id()
    ));
    fs::create_dir_all(&root).unwrap();
    let source = root.join("DiagnosticProbe.java");
    let mut session = CompilerSession::new();
    let cases = [
        (
            "public class DiagnosticProbe {public static void main(String[] args){System.out.println(\"first\");}}",
            Some("first\n"),
            None,
        ),
        (
            "public class DiagnosticProbe {String value=1;}",
            None,
            Some("compiler.err.prob.found.req"),
        ),
        (
            "public class DiagnosticProbe {static void f(int x){} void g(){f();}}",
            None,
            Some("compiler.err.cant.apply.symbol"),
        ),
        (
            "package p;import java.util.List;public class DiagnosticProbe{public static void main(String[] args){System.out.println(List.of(\"imported\").get(0));}}",
            Some("imported\n"),
            None,
        ),
        (
            "package p;public class DiagnosticProbe{String value=1;}",
            None,
            None,
        ),
        (
            "import java.util.List;public class DiagnosticProbe{String value=1;}",
            None,
            None,
        ),
        (
            "/* package p;import q.X; */public class DiagnosticProbe{String value=1;}",
            None,
            Some("compiler.err.prob.found.req"),
        ),
        (
            "public class DiagnosticProbe{int value=\"import package\";}",
            None,
            Some("compiler.err.prob.found.req"),
        ),
        (
            "public class DiagnosticProbe {public static void main(String[] args){System.out.println(\"updated\");}}",
            Some("updated\n"),
            None,
        ),
    ];
    for (index, (text, expected, diagnostic)) in cases.iter().enumerate() {
        fs::write(&source, text).unwrap();
        let native = root.join(format!("javac-{index}"));
        let rust = root.join(format!("rust-{index}"));
        let reference = Command::new(
            home.join("bin")
                .join(format!("javac{}", std::env::consts::EXE_SUFFIX)),
        )
        .args(["--release", "21", "-proc:none", "-XDrawDiagnostics", "-d"])
        .arg(&native)
        .arg(&source)
        .output()
        .unwrap();
        assert_eq!(
            reference.status.success(),
            expected.is_some(),
            "{}",
            String::from_utf8_lossy(&reference.stderr)
        );
        let mut config = CompilerConfig::new();
        config.java_version = 21;
        config.source_files = vec![source.to_string_lossy().into_owned()];
        config.output_dir = rust.to_string_lossy().into_owned();
        let result = session.compile(config);
        assert_eq!(result.is_ok(), expected.is_some(), "{result:?}");
        if let Some(diagnostic) = diagnostic {
            assert!(String::from_utf8_lossy(&reference.stderr).contains(diagnostic));
            let errors = result.unwrap_err().join("\n");
            assert!(errors.contains(diagnostic), "{errors}");
        }
        if let Some(expected) = expected {
            for classes in [&native, &rust] {
                let run = Command::new(
                    home.join("bin")
                        .join(format!("java{}", std::env::consts::EXE_SUFFIX)),
                )
                .args(["-Xverify:all", "-cp"])
                .arg(classes)
                .arg(if text.starts_with("package p;") {
                    "p.DiagnosticProbe"
                } else {
                    "DiagnosticProbe"
                })
                .output()
                .unwrap();
                assert!(
                    run.status.success(),
                    "{}",
                    String::from_utf8_lossy(&run.stderr)
                );
                assert_eq!(
                    String::from_utf8(run.stdout).unwrap().replace("\r\n", "\n"),
                    *expected
                );
            }
        }
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn packaged_and_imported_sources_remain_outside_all_closed_proof_grammars() {
    use rusty_javac::diagnostics::javac::DrawDiagnosticReport;
    let checkers: [fn(&[(String, String)], &[String], &str) -> Option<DrawDiagnosticReport>; 7] = [
        DrawDiagnosticReport::bad_member_sources,
        DrawDiagnosticReport::missing_interface_sources,
        DrawDiagnosticReport::array_limit_sources,
        DrawDiagnosticReport::ambiguous_return_sources,
        DrawDiagnosticReport::reference_overload_sources,
        DrawDiagnosticReport::known_conversion_sources,
        DrawDiagnosticReport::fixed_call_sources,
    ];
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "closed-proof-boundary-{}-{stamp}",
        std::process::id()
    ));
    fs::create_dir_all(&root).unwrap();
    let output = root.to_string_lossy();
    for prefix in ["package p;", "import java.util.List;"] {
        let sources = vec![(
            "DiagnosticProbe.java".to_owned(),
            format!("{prefix}public class DiagnosticProbe{{String value=1;}}"),
        )];
        for check in checkers {
            assert!(check(&sources, &[], &output).is_none());
        }
    }
    fs::remove_dir_all(&root).unwrap();
}
