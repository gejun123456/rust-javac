use rust_asm::{class_reader::ClassReader, constants::*, nodes::ClassNode};
use rusty_javac::{CompilerConfig, CompilerSession};
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

struct Case(PathBuf);

impl Case {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "rusty-javac-module-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed),
        ));
        fs::create_dir_all(&root).unwrap();
        Self(root)
    }

    fn config(&self, version: u32, files: &[(&str, &str)]) -> CompilerConfig {
        let mut config = CompilerConfig::new();
        config.java_version = version;
        config.output_dir = self.0.join("out").to_string_lossy().into_owned();
        for &(name, source) in files {
            let path = self.0.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, source).unwrap();
            config
                .source_files
                .push(path.to_string_lossy().into_owned());
        }
        config
    }

    fn descriptor(&self) -> ClassNode {
        let bytes = fs::read(self.0.join("out/module-info.class")).unwrap();
        ClassReader::new(&bytes).to_class_node().unwrap()
    }

    fn java(&self, args: &[&str]) -> String {
        let home = PathBuf::from(std::env::var_os("JAVA_HOME").unwrap());
        let result = Command::new(
            home.join("bin")
                .join(format!("java{}", std::env::consts::EXE_SUFFIX)),
        )
        .args(["-Xverify:all", "--module-path"])
        .arg(self.0.join("out"))
        .args(args)
        .output()
        .unwrap();
        assert!(result.status.success(), "{result:?}");
        String::from_utf8(result.stdout).unwrap()
    }
}

impl Drop for Case {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn lucene_module_fixture_runs_on_the_module_path() {
    let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/regressions/lucene-9.12-compat/module-descriptor");
    let case = Case::new();
    let mut config = case.config(11, &[]);
    config.source_files = ["module-info.java", "example/ModuleProbe.java"]
        .map(|name| fixture.join(name).to_string_lossy().into_owned())
        .into();
    rusty_javac::compile(config).unwrap();
    let class = case.descriptor();
    assert_eq!(class.major_version, V11);
    assert_eq!(class.access_flags, ACC_MODULE);
    assert!(class.super_name.is_none());
    assert_eq!(class.source_file.as_deref(), Some("module-info.java"));
    let module = class.module.unwrap();
    assert_eq!(module.name, "benchmark.probe");
    assert_eq!(module.requires[0].module, "java.base");
    assert_eq!(module.requires[0].access_flags, ACC_MANDATED);
    assert_eq!(module.exports[0].package, "example");
    assert_eq!(
        case.java(&["-m", "benchmark.probe/example.ModuleProbe"])
            .trim(),
        "module-ok"
    );
}

#[test]
fn services_imports_qualified_directives_and_optional_dependencies_round_trip() {
    let mut session = CompilerSession::new();
    for version in [11, 21] {
        let case = Case::new();
        let config = case.config(
            version,
            &[
                (
                    "api/Service.java",
                    "package api; public interface Service {}",
                ),
                (
                    "api/Main.java",
                    r#"package api;
                    public class Main {
                        public static void main(String[] args) {
                            int found = 0;
                            for (Service service : java.util.ServiceLoader.load(Service.class)) {
                                found++;
                            }
                            System.out.println(found);
                        }
                    }"#,
                ),
                (
                    "impl/Outer.java",
                    r#"package impl; public class Outer {
                public static final class Provider implements api.Service {}
                public static class Factory {
                    private Factory() {}
                    public static api.Service provider() { return new Provider(); }
                }
            }"#,
                ),
                (
                    "module-info.java",
                    r#"import impl.Outer;
                import impl.Outer.Factory;
                @SuppressWarnings("module") // the test framework is compiled later
                module sample.core {
                    requires java.logging;
                    requires static jdk.unsupported;
                    requires transitive static jdk.management;
                    exports api;
                    exports impl to sample.tests, sample.internal;
                    opens impl to sample.tests;
                    uses api.Service;
                    provides api.Service with
                        Outer.Provider, Factory;
                }"#,
                ),
            ],
        );
        session.compile(config).unwrap();
        let class = case.descriptor();
        assert_eq!(class.major_version, (44 + version) as u16);
        let module = class.module.unwrap();
        assert_eq!(module.requires.len(), 4);
        assert_eq!(module.requires[1].module, "java.logging");
        assert_eq!(module.requires[2].access_flags, ACC_STATIC_PHASE);
        assert_eq!(
            module.requires[3].access_flags,
            ACC_TRANSITIVE | ACC_STATIC_PHASE
        );
        assert_eq!(
            module.exports[1].modules,
            ["sample.tests", "sample.internal"]
        );
        assert_eq!(module.opens[0].modules, ["sample.tests"]);
        assert_eq!(module.uses, ["api/Service"]);
        assert_eq!(module.provides[0].service, "api/Service");
        assert_eq!(
            module.provides[0].providers,
            ["impl/Outer$Provider", "impl/Outer$Factory"]
        );
        assert!(
            class
                .inner_classes
                .iter()
                .any(|c| c.name == "impl/Outer$Provider")
        );
        assert!(
            case.java(&["--describe-module", "sample.core"])
                .contains("impl.Outer$Provider")
        );
        assert_eq!(case.java(&["-m", "sample.core/api.Main"]).trim(), "2");
    }
}

#[test]
fn open_module_and_explicit_base_have_distinct_flags() {
    let case = Case::new();
    rusty_javac::compile(case.config(
        9,
        &[(
            "module-info.java",
            r#"import java.util.Map.*;
               open m\u006fdule sample.open {
                   requires java.base;
                   uses java.lang.Runnable;
                   uses Entry;
               }"#,
        )],
    ))
    .unwrap();
    let module = case.descriptor().module.unwrap();
    assert_eq!(module.access_flags, ACC_OPEN);
    assert_eq!(module.requires.len(), 1);
    assert_eq!(module.requires[0].access_flags, 0);
    assert_eq!(module.uses, ["java/lang/Runnable", "java/util/Map$Entry"]);
}

#[test]
fn qualified_names_and_imports_share_module_visibility_in_cached_sessions() {
    let mut session = CompilerSession::new();
    for source in [
        "package api; import java.sql.Driver; public class Probe { Driver driver; }",
        "package api; public class Probe { java.util.List<java.sql.Driver> drivers; }",
        "package api; public class Probe extends java.sql.SQLException {}",
        "package api; public class Probe { Object type() { return java.sql.Driver.class; } }",
        "package api; public class Probe { int count() { return java.sql.DriverManager.getLoginTimeout(); } }",
    ] {
        for requires in [
            None,
            Some(""),
            Some("requires static java.sql;"),
            Some(""),
            None,
        ] {
            let case = Case::new();
            let mut config = case.config(11, &[("api/Probe.java", source)]);
            if let Some(requires) = requires {
                let module = case.0.join("module-info.java");
                fs::write(&module, format!("module sample {{ {requires} }}")).unwrap();
                config
                    .source_files
                    .push(module.to_string_lossy().into_owned());
            }
            let result = session.compile(config);
            assert_eq!(
                result.is_ok(),
                requires != Some(""),
                "{source} {requires:?} {result:?}"
            );
        }
    }
}

#[test]
fn readable_dependencies_follow_transitive_exports_but_hide_internal_packages() {
    let mut session = CompilerSession::new();
    for version in [11, 21] {
        let case = Case::new();
        session
            .compile(case.config(
                version,
                &[
                    ("module-info.java", "module sample { requires java.sql; }"),
                    (
                        "api/Probe.java",
                        "package api; public class Probe { java.util.logging.Logger logger; }",
                    ),
                ],
            ))
            .unwrap();
    }
    let case = Case::new();
    assert!(
        session
            .compile(case.config(
                21,
                &[
                    ("module-info.java", "module sample {}"),
                    (
                        "api/Probe.java",
                        "package api; public class Probe { jdk.internal.misc.Unsafe unsafe; }"
                    ),
                ]
            ))
            .is_err()
    );
}

#[test]
fn named_modules_do_not_read_the_unnamed_classpath() {
    let lib = Case::new();
    let mut session = CompilerSession::new();
    session
        .compile(lib.config(
            11,
            &[("lib/Data.java", "package lib; public class Data {}")],
        ))
        .unwrap();
    for named in [false, true, false] {
        let case = Case::new();
        let mut files = vec![(
            "api/Probe.java",
            "package api; public class Probe { lib.Data data; }",
        )];
        if named {
            files.push(("module-info.java", "module sample {}"));
        }
        let mut config = case.config(11, &files);
        config
            .classpath
            .push(lib.0.join("out").to_string_lossy().into_owned());
        let result = session.compile(config);
        assert_eq!(result.is_ok(), !named, "{result:?}");
    }
}

#[test]
fn module_is_only_emitted_after_the_ordinary_sources_compile() {
    let mut session = CompilerSession::new();
    for (file, source) in [
        (
            "Probe.java",
            "package api; public class Probe { int value() { return false; } }",
        ),
        ("second/module-info.java", "module second {}"),
        ("NoPackage.java", "public class NoPackage {}"),
    ] {
        let case = Case::new();
        let result = session.compile(case.config(
            11,
            &[("module-info.java", "module sample {}"), (file, source)],
        ));
        assert!(result.is_err(), "{source}");
        assert!(!case.0.join("out/module-info.class").exists());
    }
}

#[test]
fn rejects_invalid_descriptors_without_leaving_module_artifacts() {
    let mut session = CompilerSession::new();
    for (version, descriptor, expected) in [
        (8, "module sample {}", "Java 9"),
        (11, "module sample { exports api }", "expected ';'"),
        (
            11,
            "module sample { mystery api; }",
            "expected module directive",
        ),
        (
            11,
            "module sample {} class Extra {}",
            "unexpected declaration",
        ),
        (
            11,
            "@Unknown module sample {}",
            "unsupported module annotation",
        ),
        (
            11,
            "@SuppressWarnings(1) module sample {}",
            "string literal",
        ),
        (
            11,
            "module sample { requires static static java.sql; }",
            "repeated requires",
        ),
        (
            11,
            "module sample { exports api to t, t; }",
            "duplicate name",
        ),
        (
            11,
            "module sample { requires java.sql; requires java.sql; }",
            "duplicate requires",
        ),
        (
            11,
            "module sample { requires sample; }",
            "cyclic dependence",
        ),
        (11, "open module sample { opens api; }", "open module"),
        (11, "module sample { exports missing; }", "package is empty"),
        (
            11,
            "module sample { requires static nowhere; }",
            "module not found",
        ),
        (
            11,
            "module sample { requires jdk.jpackage; }",
            "module not found",
        ),
        (11, "module sample { uses java.sql.Driver; }", "not visible"),
        (11, "module sample { uses api.Missing; }", "type not found"),
        (
            11,
            "module sample { uses api.Probe; uses api.Probe; }",
            "duplicate uses",
        ),
        (
            11,
            "module sample { provides Runnable with api.Probe; }",
            "not a subtype",
        ),
        (
            11,
            "module sample { provides Runnable with api.Probe.Bad; }",
            "no public no-argument",
        ),
        (
            11,
            "module sample { provides Runnable with Thread; }",
            "not in this module",
        ),
        (11, "import missing.Api; module sample {}", "type not found"),
    ] {
        let case = Case::new();
        let config = case.config(version, &[
            ("module-info.java", descriptor), ("api/Probe.java",
                r#"package api; public class Probe {
                    public static class Bad implements Runnable { private Bad() {} public void run() {} }
                }"#),
        ]);
        let errors = session.compile(config).expect_err(descriptor).join("\n");
        assert!(errors.contains(expected), "{descriptor}\n{errors}");
        assert!(!case.0.join("out/module-info.class").exists());
    }
}
