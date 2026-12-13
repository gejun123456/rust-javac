use rusty_javac::{CompilerConfig, compile};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

static NEXT_DIRECTORY: AtomicU64 = AtomicU64::new(0);

fn java_tool(home: &Path, name: &str) -> PathBuf {
    home.join("bin").join(if cfg!(windows) { format!("{name}.exe") } else { name.into() })
}

fn directory() -> PathBuf {
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let path = std::env::temp_dir().join(format!(
        "rust-javac-release-safety-{}-{stamp}-{}",
        std::process::id(), NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed),
    ));
    fs::create_dir_all(&path).unwrap();
    path
}

fn check(source: &str, release: u32, accepted: bool, run: bool) {
    let home = PathBuf::from(std::env::var_os("JAVA_HOME").expect("JAVA_HOME must point to JDK 21 or newer"));
    let root = directory();
    let file = root.join("ReleaseSafety.java");
    fs::write(&file, source).unwrap();
    let native_dir = root.join("javac");
    let rust_dir = root.join("rust");
    let native = Command::new(java_tool(&home, "javac"))
        .args(["--release", &release.to_string(), "-proc:none", "-d"])
        .arg(&native_dir).arg(&file).output().unwrap();
    assert_eq!(native.status.success(), accepted, "javac release {release}: {}\n{source}", String::from_utf8_lossy(&native.stderr));

    let mut config = CompilerConfig::new();
    config.java_version = release;
    config.source_files = vec![file.to_string_lossy().into_owned()];
    config.output_dir = rust_dir.to_string_lossy().into_owned();
    let result = compile(config);
    assert_eq!(result.is_ok(), accepted, "Rust release {release}: {result:?}\n{source}");
    if accepted {
        let bytes = fs::read(rust_dir.join("ReleaseSafety.class")).unwrap();
        assert_eq!(u16::from_be_bytes([bytes[6], bytes[7]]), (release + 44) as u16);
    }
    if accepted && run {
        let mut runtimes = vec![home];
        if release == 8 {
            runtimes.push(PathBuf::from(std::env::var_os("JAVA8_HOME").expect("JAVA8_HOME is required for actual Java 8 verification")));
        }
        for runtime in runtimes {
            let execute = |output: &Path| {
                let result = Command::new(java_tool(&runtime, "java"))
                    .args(["-Xverify:all", "-cp"]).arg(output).arg("ReleaseSafety")
                    .output().unwrap();
                assert!(result.status.success(), "JVM {runtime:?}, {output:?}: {}", String::from_utf8_lossy(&result.stderr));
                result.stdout
            };
            assert_eq!(execute(&rust_dir), execute(&native_dir));
        }
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn historical_releases_reject_platform_classes_and_members_added_later() {
    for (release, source) in [
        (8, "class ReleaseSafety { java.net.http.HttpClient client; }"),
        (8, "class ReleaseSafety { java.lang.Record record; }"),
        (11, "class ReleaseSafety { java.lang.Record record; }"),
        (11, "class ReleaseSafety { java.util.random.RandomGenerator random; }"),
        (17, "class ReleaseSafety { java.util.SequencedCollection<String> values; }"),
        (8, "class ReleaseSafety { boolean f(String text) { return text.isBlank(); } }"),
    ] {
        check(source, release, false, false);
    }
}

#[test]
fn historical_and_current_platform_apis_run_with_matching_class_versions() {
    for (release, source) in [
        (8, "public class ReleaseSafety { public static void main(String[] args) throws Exception { System.out.println(javax.crypto.Cipher.getInstance(\"AES\").getAlgorithm()); System.out.println(java.time.LocalDate.of(2020,1,2)); } }"),
        (11, "public class ReleaseSafety { public static void main(String[] args) { System.out.println(java.net.http.HttpClient.class.getName()); System.out.println(\" \".isBlank()); } }"),
        (17, "public class ReleaseSafety { public static void main(String[] args) { System.out.println(java.lang.Record.class.getName()); System.out.println(java.util.random.RandomGenerator.class.getName()); } }"),
        (21, "public class ReleaseSafety { public static void main(String[] args) { java.util.SequencedCollection<String> values = new java.util.ArrayList<>(); values.addFirst(\"first\"); System.out.println(values.getFirst()); } }"),
    ] {
        check(source, release, true, true);
    }
}

#[test]
fn resource_variables_must_remain_effectively_final_for_their_declaration() {
    for release in [11, 17, 21] {
        for source in [
            "class ReleaseSafety { void f() throws Exception { AutoCloseable c=()->{}; c=()->{}; try(c) {} } }",
            "class ReleaseSafety { void f() throws Exception { AutoCloseable c=()->{}; try(c) { c=()->{}; } } }",
            "class ReleaseSafety { void f() throws Exception { AutoCloseable c=()->{}; try(c) {} c=()->{}; } }",
            "class ReleaseSafety { void f(AutoCloseable c) throws Exception { try(c) {} c=()->{}; } }",
        ] {
            check(source, release, false, false);
        }
        check(
            "public class ReleaseSafety { public static void main(String[] args) throws Exception { { AutoCloseable c=()->{}; c=()->{}; } { AutoCloseable c=()->System.out.println(\"closed\"); try(c) { System.out.println(\"body\"); } } AutoCloseable later; later=()->System.out.println(\"later\"); try(later) {} } }",
            release, true, true,
        );
    }
}

#[test]
fn target_newer_than_installed_sdk_fails_with_an_explicit_diagnostic() {
    let home = std::env::var_os("JAVA8_HOME").expect("JAVA8_HOME is required");
    let root = directory();
    let file = root.join("ReleaseSafety.java");
    fs::write(&file, "class ReleaseSafety {}").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_rust-javac"))
        .env("JAVA_HOME", home)
        .args(["--release", "21", "-d"])
        .arg(root.join("classes")).arg(&file).output().unwrap();
    assert!(!output.status.success());
    let diagnostic = String::from_utf8_lossy(&output.stderr);
    assert!(diagnostic.contains("JDK 21 or newer") && diagnostic.contains("JDK 8"), "{diagnostic}");
    assert!(!root.join("classes/ReleaseSafety.class").exists());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn missing_historical_symbols_never_fall_back_to_a_newer_sdk() {
    let root = directory();
    let home = root.join("sdk");
    fs::create_dir_all(home.join("jmods")).unwrap();
    fs::create_dir_all(home.join("lib")).unwrap();
    fs::write(home.join("release"), "JAVA_VERSION=\"25.0.1\"\n").unwrap();
    // A valid empty ZIP models a trimmed SDK without copying an installed JDK.
    let empty_zip = [0x50, 0x4b, 0x05, 0x06, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    fs::write(home.join("jmods/java.base.jmod"), empty_zip).unwrap();
    let file = root.join("ReleaseSafety.java");
    fs::write(&file, "class ReleaseSafety {}").unwrap();
    for has_ct_sym in [false, true] {
        if has_ct_sym {
            fs::write(home.join("lib/ct.sym"), empty_zip).unwrap();
        }
        let output = Command::new(env!("CARGO_BIN_EXE_rust-javac"))
            .env("JAVA_HOME", &home)
            .args(["--release", "8", "-d"])
            .arg(root.join("classes")).arg(&file).output().unwrap();
        assert!(!output.status.success());
        let diagnostic = String::from_utf8_lossy(&output.stderr);
        assert!(diagnostic.contains("Java 8 platform signatures") && diagnostic.contains("ct.sym"), "{diagnostic}");
        assert!(!root.join("classes/ReleaseSafety.class").exists());
    }
    // An SDK with an unknown version cannot establish that host APIs are safe
    // for the target either; it must not restore the permissive fallback.
    fs::remove_file(home.join("release")).unwrap();
    fs::remove_file(home.join("lib/ct.sym")).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_rust-javac"))
        .env("JAVA_HOME", &home)
        .args(["--release", "8", "-d"])
        .arg(root.join("classes")).arg(&file).output().unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("Java 8 platform signatures"));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn incremental_requests_recheck_api_mode_and_reemit_the_requested_class_version() {
    let root = directory();
    let file = root.join("ReleaseSafety.java");
    fs::write(&file, "class ReleaseSafety { boolean blank(String text) { return text.isBlank(); } }").unwrap();
    let compile_mode = |release, host, output: &str| {
        let mut config = CompilerConfig::new();
        config.java_version = release;
        config.use_host_platform = host;
        config.incremental = true;
        config.source_files = vec![file.to_string_lossy().into_owned()];
        config.output_dir = root.join(output).to_string_lossy().into_owned();
        compile(config)
    };
    compile_mode(8, true, "mode-change").unwrap();
    assert!(compile_mode(8, false, "mode-change").is_err(), "an incremental request reused a host-API class in release 8 mode");

    fs::write(&file, "class ReleaseSafety {}").unwrap();
    for release in [8, 21, 8] {
        compile_mode(release, false, "target-change").unwrap();
        let bytes = fs::read(root.join("target-change/ReleaseSafety.class")).unwrap();
        assert_eq!(u16::from_be_bytes([bytes[6], bytes[7]]), (release + 44) as u16);
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn actual_java8_sdk_does_not_expose_newer_builtin_platform_stubs() {
    let home = PathBuf::from(std::env::var_os("JAVA8_HOME").expect("JAVA8_HOME is required"));
    let root = directory();
    let file = root.join("ReleaseSafety.java");
    for (index, source, accepted) in [
        (0, "class ReleaseSafety { java.lang.Record value; }", false),
        (1, "package java.lang; class ReleaseSafety { Record value; }", false),
        (2, "public class ReleaseSafety { public static void main(String[] args) { System.out.println(java.time.LocalDate.of(2020, 1, 2)); } }", true),
    ] {
        fs::write(&file, source).unwrap();
        let native_dir = root.join(format!("javac-{index}"));
        let rust_dir = root.join(format!("rust-{index}"));
        fs::create_dir_all(&native_dir).unwrap();
        let native = Command::new(java_tool(&home, "javac"))
            .args(["-source", "8", "-target", "8", "-proc:none", "-d"])
            .arg(&native_dir).arg(&file).output().unwrap();
        assert_eq!(native.status.success(), accepted, "native Java 8: {}", String::from_utf8_lossy(&native.stderr));
        let rust = Command::new(env!("CARGO_BIN_EXE_rust-javac"))
            .env("JAVA_HOME", &home)
            .args(["--release", "8", "-d"])
            .arg(&rust_dir).arg(&file).output().unwrap();
        assert_eq!(rust.status.success(), accepted, "Rust with Java 8 SDK: {}", String::from_utf8_lossy(&rust.stderr));
        if accepted {
            let bytes = fs::read(rust_dir.join("ReleaseSafety.class")).unwrap();
            assert_eq!(u16::from_be_bytes([bytes[6], bytes[7]]), 52);
            let execute = |output: &Path| {
                let result = Command::new(java_tool(&home, "java"))
                    .args(["-Xverify:all", "-cp"]).arg(output).arg("ReleaseSafety")
                    .output().unwrap();
                assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
                result.stdout
            };
            assert_eq!(execute(&rust_dir), execute(&native_dir));
        }
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn preview_platform_types_and_nonreflective_members_require_preview_support() {
    // Historical ct.sym signatures rewrite the marker descriptor to
    // jdk/internal/PreviewFeature+Annotation, unlike the current JDK's jmods.
    check("class ReleaseSafety { java.lang.runtime.SwitchBootstraps value; }", 17, false, false);
    check("class ReleaseSafety { com.sun.source.tree.CaseLabelTree value; }", 17, true, false);
    for source in [
        "class ReleaseSafety { java.lang.ScopedValue<String> value; }",
        "class ReleaseSafety { java.util.concurrent.StructuredTaskScope<Object> scope; }",
        "class ReleaseSafety { java.lang.foreign.MemorySegment segment; }",
        "class ReleaseSafety { boolean f(Module module) { return module.isNativeAccessEnabled(); } }",
        "class ReleaseSafety { java.util.function.BooleanSupplier f(Module module) { return module::isNativeAccessEnabled; } }",
        "class ReleaseSafety { Object f(java.lang.invoke.VarHandle handle, java.lang.invoke.MethodHandle to, java.lang.invoke.MethodHandle from) { return java.lang.invoke.MethodHandles.filterValue(handle,to,from); } }",
    ] {
        check(source, 21, false, false);
    }
    // Class.isUnnamedClass is PreviewFeature(reflective=true): javac permits
    // it with a warning, and ordinary Class/Module APIs must remain usable.
    check(
        "public class ReleaseSafety { public static void main(String[] args) { System.out.println(ReleaseSafety.class.isUnnamedClass()); System.out.println(ReleaseSafety.class.getModule().isNamed()); System.out.println(java.lang.invoke.MethodHandles.lookup().lookupClass().getName()); } }",
        21, true, true,
    );
}

#[test]
fn internal_preview_annotations_on_ordinary_classpath_libraries_match_javac() {
    let home = PathBuf::from(std::env::var_os("JAVA_HOME").expect("JAVA_HOME is required"));
    let root = directory();
    let helper = root.join("PreviewHelper.java");
    fs::write(&helper, r#"
import jdk.internal.javac.PreviewFeature;
@PreviewFeature(feature=PreviewFeature.Feature.FOREIGN)
public class PreviewHelper {
    @PreviewFeature(feature=PreviewFeature.Feature.FOREIGN)
    public static final int PREVIEW_CONSTANT = 42;
    @PreviewFeature(feature=PreviewFeature.Feature.FOREIGN)
    public PreviewHelper(String value) {}
    public PreviewHelper(Object value) {}
    @PreviewFeature(feature=PreviewFeature.Feature.FOREIGN)
    public static String choose(String value) { return "preview"; }
    public static String choose(Object value) { return "ordinary"; }
    @PreviewFeature(feature=PreviewFeature.Feature.FOREIGN, reflective=true)
    public static boolean reflective() { return true; }
}
"#).unwrap();
    let helper_dir = root.join("helper");
    fs::create_dir_all(&helper_dir).unwrap();
    let fixture = Command::new(java_tool(&home, "javac"))
        .args(["-source", "21", "-target", "21", "--add-exports", "java.base/jdk.internal.javac=ALL-UNNAMED", "-proc:none", "-d"])
        .arg(&helper_dir).arg(&helper).output().unwrap();
    assert!(fixture.status.success(), "{}", String::from_utf8_lossy(&fixture.stderr));
    let file = root.join("ReleaseSafety.java");
    for (index, source, accepted) in [
        (0, "public class ReleaseSafety { public static void main(String[] args) { System.out.println(PreviewHelper.choose(\"value\")); } }", true),
        (1, "public class ReleaseSafety { public static void main(String[] args) { new PreviewHelper(\"value\"); System.out.println(\"constructed\"); } }", true),
        (2, "public class ReleaseSafety { static final int VALUE = PreviewHelper.PREVIEW_CONSTANT; public static void main(String[] args) { System.out.println(VALUE); } }", true),
        (3, "public class ReleaseSafety { public static void main(String[] args) { new PreviewHelper((Object)\"value\"); System.out.println(PreviewHelper.choose((Object)\"value\")); System.out.println(PreviewHelper.reflective()); } }", true),
    ] {
        fs::write(&file, source).unwrap();
        let native_dir = root.join(format!("javac-{index}"));
        let rust_dir = root.join(format!("rust-{index}"));
        let native = Command::new(java_tool(&home, "javac"))
            .args(["--release", "21", "-proc:none", "-cp"])
            .arg(&helper_dir).arg("-d").arg(&native_dir).arg(&file).output().unwrap();
        assert_eq!(native.status.success(), accepted, "native: {}", String::from_utf8_lossy(&native.stderr));
        let mut config = CompilerConfig::new();
        config.classpath = vec![helper_dir.to_string_lossy().into_owned()];
        config.source_files = vec![file.to_string_lossy().into_owned()];
        config.output_dir = rust_dir.to_string_lossy().into_owned();
        let result = compile(config);
        assert_eq!(result.is_ok(), accepted, "Rust: {result:?}\n{source}");
        if accepted {
            let execute = |output: &Path| {
                let cp = std::env::join_paths([output, helper_dir.as_path()]).unwrap();
                let result = Command::new(java_tool(&home, "java"))
                    .args(["-Xverify:all", "-cp"]).arg(cp).arg("ReleaseSafety")
                    .output().unwrap();
                assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
                result.stdout
            };
            assert_eq!(execute(&rust_dir), execute(&native_dir));
        }
    }
    fs::remove_dir_all(root).unwrap();
}
