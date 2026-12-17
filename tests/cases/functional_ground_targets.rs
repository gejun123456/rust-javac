use rusty_javac::{CompilerConfig, compile};
use std::{
    fs,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

static NEXT: AtomicU64 = AtomicU64::new(0);

fn check(source: &str, reject: bool, version: u32) {
    check_runtime(source, reject, version, None);
}

fn check_runtime(source: &str, reject: bool, version: u32, failure: Option<&str>) {
    let home = std::env::var_os(if version == 8 {
        "JAVA8_HOME"
    } else {
        "JAVA_HOME"
    })
    .unwrap();
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "rusty-functional-ground-{}-{stamp}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(root.join("javac")).unwrap();
    let file = root.join("GroundTarget.java");
    fs::write(&file, source).unwrap();
    let bin = PathBuf::from(home).join("bin");
    let mut command = Command::new(bin.join("javac.exe"));
    command.args(["-encoding", "UTF-8", "-proc:none"]);
    if version == 8 {
        command.args(["-source", "8", "-target", "8"]);
    } else {
        command.args(["--release", &version.to_string()]);
    }
    let reference = command
        .arg("-d")
        .arg(root.join("javac"))
        .arg(&file)
        .output()
        .unwrap();
    assert_eq!(
        !reference.status.success(),
        reject,
        "source: {source}\njavac: {}",
        String::from_utf8_lossy(&reference.stderr)
    );
    let mut config = CompilerConfig::new();
    config.java_version = version;
    config.source_files = vec![file.to_string_lossy().into_owned()];
    config.output_dir = root.join("rust").to_string_lossy().into_owned();
    let result = compile(config);
    if reject {
        assert!(result.is_err(), "invalid Java accepted: {source}");
    } else {
        result.unwrap_or_else(|errors| panic!("source: {source}\n{}", errors.join("\n")));
        let run = |directory: &str| {
            let output = Command::new(bin.join("java.exe"))
                .args(["-Xverify:all", "-cp"])
                .arg(root.join(directory))
                .arg("GroundTarget")
                .output()
                .unwrap();
            if let Some(failure) = failure {
                assert!(!output.status.success() && String::from_utf8_lossy(&output.stderr).contains(failure), "{directory} JVM: {}", String::from_utf8_lossy(&output.stderr));
            } else {
                assert!(output.status.success(), "{directory} JVM: {}", String::from_utf8_lossy(&output.stderr));
            }
            output.stdout
        };
        assert_eq!(run("rust"), run("javac"), "source: {source}");
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn implicit_and_reference_wildcard_targets_must_be_well_formed_after_grounding() {
    let prefix = "public class GroundTarget{static class X1{}static class X3{}interface SAM<P1 extends X1,P2 extends P1,P3 extends X3>{P3 apply(P1 p1,P2 p2);}interface I<T>{}static X3 make(X1 first,Object second){return new X3();}";
    for version in [8,21] {
        for target in ["SAM<?,?,?>", "SAM<?,?,?>&I<?>"] {
            for value in ["GroundTarget::make", "(first,second)->new X3()"] {
                check(&format!("{prefix}Object value=({target}){value};}}"),true,version);
            }
        }
        for value in ["()->\"x\"", "String::new"] {
            check(&format!("class GroundTarget{{interface F<T extends Comparable<T>>{{T get();}}F<?> value={value};}}"),true,version);
        }
    }
}

#[test]
fn explicit_lambda_parameters_are_inferred_before_removing_the_remaining_wildcards() {
    let source = r#"
public class GroundTarget {
    static class X1{}static class X3{}
    interface SAM<P1 extends X1,P2 extends P1,P3 extends X3>{P3 apply(P1 p1,P2 p2);}
    interface I<T>{}
    interface Copy<T extends Comparable<T>>{T copy(T value);}
    static X3 make(X1 first,Object second){return new X3();}
    public static void main(String[] args){
        SAM<?,?,?> explicit=(X1 first,X1 second)->new X3();
        SAM<?,?,?> intersection=(SAM<?,?,?>&I<?>)(X1 first,X1 second)->new X3();
        Object concrete=(SAM<X1,X1,X3>&I<?>)GroundTarget::make;
        Copy<?> copy=(String value)->value;
        System.out.println(explicit.apply(null,null).getClass().getSimpleName());
        System.out.println(intersection.apply(null,null).getClass().getSimpleName());
        System.out.println(((SAM<X1,X1,X3>)concrete).apply(null,null).getClass().getSimpleName());
        System.out.println(copy.copy(null));
    }
}
"#;
    for version in [8,21] {check(source,false,version);}
}

#[test]
fn independent_bounds_use_declared_upper_bounds_and_wildcard_glbs() {
    let source = r#"
public class GroundTarget {
    static class X1{}static class X3{}
    interface SAM<P1 extends X1,P2 extends X1,P3 extends X3>{P3 apply(P1 first,P2 second);}
    interface I<T>{}
    interface A{void a();}interface B{void b();}
    interface F<T extends A&B>{void accept(T value);}
    interface N<T extends Number>{void accept(T value);}
    interface R<T extends Runnable>{void accept(T value);}
    static X3 make(X1 first,Object second){return new X3();}
    public static void main(String[] args){
        SAM<?,?,?> sam=GroundTarget::make;
        SAM<?,?,?> intersection=(SAM<?,?,?>&I<?>)GroundTarget::make;
        F<?> both=value->System.out.println(value==null);
        N<? extends Integer> number=value->System.out.println(value);
        N<? extends Runnable> upper=value->System.out.println(value==null);
        System.out.println(sam.apply(null,null).getClass().getSimpleName());
        System.out.println(intersection.apply(null,null).getClass().getSimpleName());
        both.accept(null);number.accept(null);upper.accept(null);
    }
}

"#;
    for version in [8,21] {check(source,false,version);}
}

#[test]
fn interface_bound_glb_preserves_javac_21_bootstrap_failure() {
    check_runtime("public class GroundTarget{interface R<T extends Runnable>{void accept(T value);}public static void main(String[] args){R<? extends Number> value=x->{};value.accept(null);}}", false, 21, Some("LambdaConversionException"));
}
