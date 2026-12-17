use rusty_javac::{CompilerConfig, compile};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
};

static NEXT: AtomicU64 = AtomicU64::new(0);

#[test]
fn broad_enum_selectors_keep_enum_identity_and_capture_restrictions() {
    Fixture::new(r#"
public class PatternProbe {
    enum First {A,B}
    enum Second {A,B}
    static int choose(Enum value){return switch(value){case First.A->1;case Second.A->2;default->0;};}
    public static void main(String[] args){System.out.println(choose(First.A)+":"+choose(Second.A)+":"+choose(First.B)+":"+choose(Second.B));}
}
"#).run();
    Fixture::new("class PatternProbe {enum First{A}enum Second{A}int choose(Enum<?> value){return switch(value){case First.A->1;case Second.A->2;default->0;};}}")
        .rejects("incompatible types");
    Fixture::new("class PatternProbe {enum First{A}enum Second{A}<T extends Enum<?>> int choose(T value){return switch(value){case First.A->1;case Second.A->2;default->0;};}}")
        .rejects("case constant is not compatible");
}

#[test]
fn sealed_source_metadata_and_implicit_enum_subclasses_survive_reflection() {
    Fixture::new(r#"
import java.util.Arrays;
public class PatternProbe {
    sealed interface Root permits Leaf, Open {}
    final static class Leaf implements Root {}
    non-sealed static class Open implements Root {}
    sealed interface Inferred {}
    final static class InferredChild implements Inferred {}
    enum EnumBody { A {int number(){return 1;}}, B; int number(){return 0;} }
    static String names(Class<?> type){Class<?>[] types=type.getPermittedSubclasses();String[] names=new String[types.length];for(int i=0;i<types.length;i++)names[i]=types[i].getSimpleName();Arrays.sort(names);return Arrays.toString(names);}
    public static void main(String[] args){
        System.out.println(Root.class.isSealed()+":"+names(Root.class));
        System.out.println(Inferred.class.isSealed()+":"+names(Inferred.class));
        System.out.println(EnumBody.class.isSealed()+":"+EnumBody.class.getPermittedSubclasses().length);
        System.out.println(Leaf.class.isSealed()+":"+Open.class.isSealed());
    }
}
"#).run();
}

#[test]
fn qualified_enum_labels_keep_declaring_enum_identity_and_sealed_coverage() {
    Fixture::new(r#"
public class PatternProbe {
    sealed interface Root permits First,Second {}
    enum First implements Root {A,B}
    enum Second implements Root {A,B}
    static int closed(Root value){return switch(value){case First.A->1;case First.B->2;case Second.A->3;case Second.B->4;};}
    static int statement(Root value){switch(value){case First.A:return 1;case First.B:return 2;case Second.A:return 3;case Second.B:return 4;}}
    static int open(Object value){return switch(value){case First.A->1;case Second.A->3;default->9;};}
    public static void main(String[] args){System.out.println(closed(First.A)+":"+closed(First.B)+":"+closed(Second.A)+":"+closed(Second.B));System.out.println(statement(First.A)+":"+statement(Second.A));System.out.println(open(First.A)+":"+open(Second.A)+":"+open("A"));}
}
"#).run();
}

#[test]
fn sealed_hierarchies_reject_unpermitted_and_incomplete_declarations() {
    for (source, message) in [
        ("sealed record PatternProbe() {}", "require a class or interface"),
        ("non-sealed enum PatternProbe {A}", "require a class or interface"),
        (
            "sealed interface Root permits First {} final class First implements Root {} final class Other implements Root {}",
            "not a permitted subclass",
        ),
        (
            "sealed interface Root permits First {} class First implements Root {}",
            "must be final, sealed or non-sealed",
        ),
        (
            "non-sealed class PatternProbe {}",
            "requires a sealed direct",
        ),
        (
            "sealed interface Root permits First {} final class First {}",
            "must directly extend or implement",
        ),
        (
            "sealed interface Root permits First,First {} final class First implements Root {}",
            "duplicate permitted",
        ),
        ("sealed class PatternProbe {}", "no permitted subclasses"),
        (
            "class Root permits First {} final class First extends Root {}",
            "permits clause requires",
        ),
        (
            "sealed final class Root permits First {} final class First extends Root {}",
            "illegal combination",
        ),
        (
            "sealed interface Root permits First {} non-sealed final class First implements Root {}",
            "illegal combination",
        ),
        (
            "class PatternProbe {enum First{A}int check(Object value){return switch(value){case First.A->1;case First.A->2;default->0;};}}",
            "duplicate enum case",
        ),
    ] {
        Fixture::new(source).rejects(message);
    }
}

struct Fixture(PathBuf);
impl Fixture {
    fn new(source: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "rust-sealed-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).unwrap();
        fs::write(path.join("PatternProbe.java"), source).unwrap();
        Self(path)
    }
    fn compile(&self) -> Result<(), Vec<String>> {
        self.compile_version(21)
    }
    fn compile_version(&self, version: u32) -> Result<(), Vec<String>> {
        let mut config = CompilerConfig::new();
        config.java_version = version;
        config.source_files = vec![
            self.0
                .join("PatternProbe.java")
                .to_string_lossy()
                .into_owned(),
        ];
        config.output_dir = self.0.join("rust").to_string_lossy().into_owned();
        compile(config).map(|_| ())
    }
    fn reference(&self) -> Option<std::process::Output> {
        self.reference_version(21)
    }
    fn reference_version(&self, version: u32) -> Option<std::process::Output> {
        let home = std::env::var("JAVA_HOME").ok()?;
        Some(
            Command::new(Path::new(&home).join("bin/javac.exe"))
                .args([
                    "-encoding",
                    "UTF-8",
                    "-proc:none",
                    "--release",
                    &version.to_string(),
                    "-d",
                ])
                .arg(self.0.join("javac"))
                .arg(self.0.join("PatternProbe.java"))
                .output()
                .unwrap(),
        )
    }
    fn run(&self) {
        self.compile()
            .unwrap_or_else(|errors| panic!("{}", errors.join("\n")));
        if let Some(reference) = self.reference() {
            assert!(
                reference.status.success(),
                "javac: {}",
                String::from_utf8_lossy(&reference.stderr)
            );
            let home = std::env::var("JAVA_HOME").unwrap();
            let run = |dir: &str| {
                Command::new(Path::new(&home).join("bin/java.exe"))
                    .args(["-Xverify:all", "-cp"])
                    .arg(self.0.join(dir))
                    .arg("PatternProbe")
                    .output()
                    .unwrap()
            };
            let actual = run("rust");
            let expected = run("javac");
            assert!(
                actual.status.success(),
                "java: {}",
                String::from_utf8_lossy(&actual.stderr)
            );
            assert!(
                expected.status.success(),
                "javac runtime: {}",
                String::from_utf8_lossy(&expected.stderr)
            );
            assert_eq!(actual.stdout, expected.stdout);
        }
    }
    fn rejects(&self, message: &str) {
        let errors = self
            .compile()
            .expect_err("invalid source accepted")
            .join("\n");
        assert!(errors.contains(message), "{errors}");
        if let Some(reference) = self.reference() {
            assert!(
                !reference.status.success(),
                "javac accepted invalid fixture"
            );
        }
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn sealed_features_obey_the_requested_classfile_version() {
    let sealed =
        Fixture::new("sealed interface Root permits Child {} final class Child implements Root {}");
    let errors = sealed
        .compile_version(8)
        .expect_err("sealed source accepted for Java 8")
        .join("\n");
    assert!(errors.contains("Java 17"), "{errors}");
    if let Some(reference) = sealed.reference_version(8) {
        assert!(!reference.status.success());
    }
    let enumeration = Fixture::new(
        "public class PatternProbe {enum E {A {int number(){return 1;}};abstract int number();}public static void main(String[] args){System.out.println(E.A.number());}}",
    );
    enumeration.compile_version(8).unwrap();
    let bytes = fs::read(enumeration.0.join("rust/PatternProbe$E.class")).unwrap();
    assert!(
        !bytes
            .windows(b"PermittedSubclasses".len())
            .any(|window| window == b"PermittedSubclasses")
    );
    if let Some(reference) = enumeration.reference_version(8) {
        assert!(
            reference.status.success(),
            "{}",
            String::from_utf8_lossy(&reference.stderr)
        );
        let home = std::env::var("JAVA_HOME").unwrap();
        let run = |dir: &str| {
            Command::new(Path::new(&home).join("bin/java.exe"))
                .args(["-Xverify:all", "-cp"])
                .arg(enumeration.0.join(dir))
                .arg("PatternProbe")
                .output()
                .unwrap()
        };
        let actual = run("rust");
        let expected = run("javac");
        assert!(
            actual.status.success(),
            "{}",
            String::from_utf8_lossy(&actual.stderr)
        );
        assert!(
            expected.status.success(),
            "{}",
            String::from_utf8_lossy(&expected.stderr)
        );
        assert_eq!(actual.stdout, expected.stdout);
    }
}

#[test]
fn classpath_sealed_metadata_controls_enum_coverage_and_subclass_validation() {
    let fixture = Fixture::new(
        r#"
public class PatternProbe {
    static int choose(SourceRoot value){return switch(value){case Alpha.SAME->1;case Beta.SAME->2;};}
    public static void main(String[] args){System.out.println(SourceRoot.class.isSealed()+":"+choose(Alpha.SAME)+":"+choose(Beta.SAME));}
}
"#,
    );
    let library = fixture.0.join("Library.java");
    fs::write(&library, "sealed interface SourceRoot permits Alpha,Beta {} enum Alpha implements SourceRoot {SAME} enum Beta implements SourceRoot {SAME}").unwrap();
    let rust_library = fixture.0.join("rust-library");
    let mut config = CompilerConfig::new();
    config.source_files = vec![library.to_string_lossy().into_owned()];
    config.output_dir = rust_library.to_string_lossy().into_owned();
    compile(config).unwrap();
    let mut config = CompilerConfig::new();
    config.source_files = vec![
        fixture
            .0
            .join("PatternProbe.java")
            .to_string_lossy()
            .into_owned(),
    ];
    config.output_dir = fixture.0.join("rust").to_string_lossy().into_owned();
    config.classpath = vec![rust_library.to_string_lossy().into_owned()];
    compile(config).unwrap_or_else(|errors| panic!("{}", errors.join("\n")));
    if let Ok(home) = std::env::var("JAVA_HOME") {
        let java_library = fixture.0.join("java-library");
        let javac = Path::new(&home).join("bin/javac.exe");
        let result = Command::new(&javac)
            .args(["--release", "21", "-d"])
            .arg(&java_library)
            .arg(&library)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let result = Command::new(&javac)
            .args(["--release", "21", "-d"])
            .arg(fixture.0.join("javac"))
            .arg("-cp")
            .arg(&java_library)
            .arg(fixture.0.join("PatternProbe.java"))
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let run = |dir: &str, library: &Path| {
            Command::new(Path::new(&home).join("bin/java.exe"))
                .args(["-Xverify:all", "-cp"])
                .arg(std::env::join_paths([fixture.0.join(dir), library.to_path_buf()]).unwrap())
                .arg("PatternProbe")
                .output()
                .unwrap()
        };
        let actual = run("rust", &rust_library);
        let expected = run("javac", &java_library);
        assert!(
            actual.status.success(),
            "{}",
            String::from_utf8_lossy(&actual.stderr)
        );
        assert!(
            expected.status.success(),
            "{}",
            String::from_utf8_lossy(&expected.stderr)
        );
        assert_eq!(actual.stdout, expected.stdout);
    }
    let other = fixture.0.join("Other.java");
    fs::write(&other, "final class Other implements SourceRoot {}").unwrap();
    let mut config = CompilerConfig::new();
    config.source_files = vec![other.to_string_lossy().into_owned()];
    config.output_dir = fixture.0.join("invalid").to_string_lossy().into_owned();
    config.classpath = vec![rust_library.to_string_lossy().into_owned()];
    assert!(
        compile(config)
            .expect_err("unpermitted classpath subclass accepted")
            .join("\n")
            .contains("not a permitted subclass")
    );
    if let Ok(home) = std::env::var("JAVA_HOME") {
        let result = Command::new(Path::new(&home).join("bin/javac.exe"))
            .args(["--release", "21", "-d"])
            .arg(fixture.0.join("java-invalid"))
            .arg("-cp")
            .arg(fixture.0.join("java-library"))
            .arg(&other)
            .output()
            .unwrap();
        assert!(
            !result.status.success(),
            "javac accepted unpermitted classpath subclass"
        );
    }
}

#[test]
fn unnamed_module_permitted_subclasses_stay_in_the_same_package() {
    let fixture = Fixture::new("class PatternProbe {}");
    let parent = fixture.0.join("p/Root.java");
    let child = fixture.0.join("q/Child.java");
    fs::create_dir_all(parent.parent().unwrap()).unwrap();
    fs::create_dir_all(child.parent().unwrap()).unwrap();
    fs::write(
        &parent,
        "package p;public sealed interface Root permits q.Child {}",
    )
    .unwrap();
    fs::write(
        &child,
        "package q;public final class Child implements p.Root {}",
    )
    .unwrap();
    let mut config = CompilerConfig::new();
    config.source_files = vec![
        parent.to_string_lossy().into_owned(),
        child.to_string_lossy().into_owned(),
    ];
    config.output_dir = fixture.0.join("invalid").to_string_lossy().into_owned();
    let errors = compile(config)
        .expect_err("cross-package permitted subclass accepted")
        .join("\n");
    assert!(
        errors.contains("same package in the unnamed module"),
        "{errors}"
    );
    if let Ok(home) = std::env::var("JAVA_HOME") {
        let result = Command::new(Path::new(&home).join("bin/javac.exe"))
            .args(["--release", "21", "-d"])
            .arg(fixture.0.join("java-invalid"))
            .arg(&parent)
            .arg(&child)
            .output()
            .unwrap();
        assert!(
            !result.status.success(),
            "javac accepted cross-package permitted subclass"
        );
    }
}
