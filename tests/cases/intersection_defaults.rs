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
    check_reference(source, reject, version, false);
}

fn check_reference(source: &str, reject: bool, version: u32, modern_java8: bool) {
    check_using(source, reject, version, modern_java8, None);
}

fn check_using(
    source: &str,
    reject: bool,
    version: u32,
    modern_java8: bool,
    provider: Option<&str>,
) {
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
        "rusty-intersection-defaults-{}-{stamp}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(root.join("javac")).unwrap();
    fs::create_dir_all(root.join("binary")).unwrap();
    let file = root.join("IntersectionDefaults.java");
    fs::write(&file, source).unwrap();
    let bin = PathBuf::from(home).join("bin");
    let compiler = if modern_java8 {
        PathBuf::from(std::env::var_os("JAVA_HOME").unwrap()).join("bin/javac.exe")
    } else {
        bin.join("javac.exe")
    };
    let command = || {
        let mut command = Command::new(&compiler);
        command.args(["-encoding", "UTF-8", "-proc:none"]);
        if version == 8 && !modern_java8 {
            command.args(["-source", "8", "-target", "8"]);
        } else {
            command.args(["--release", &version.to_string()]);
        }
        command
    };
    if let Some(provider) = provider {
        let provider_file = root.join("BridgeTypes.java");
        fs::write(&provider_file, provider).unwrap();
        let result = command()
            .arg("-d")
            .arg(root.join("binary"))
            .arg(provider_file)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "binary provider: {}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
    if modern_java8 {
        fs::create_dir_all(root.join("native8")).unwrap();
        let native = Command::new(bin.join("javac.exe"))
            .args(["-source", "8", "-target", "8", "-d"])
            .arg(root.join("native8"))
            .arg(&file)
            .output()
            .unwrap();
        assert!(
            !native.status.success(),
            "native javac 8 unexpectedly accepted the combination of nonfunctional bounds"
        );
    }
    let reference = command()
        .arg("-classpath")
        .arg(root.join("binary"))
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
    config.classpath = vec![root.join("binary").to_string_lossy().into_owned()];
    let result = compile(config);
    if reject {
        assert!(result.is_err(), "invalid Java accepted: {source}");
    } else {
        result.unwrap_or_else(|errors| panic!("source: {source}\n{}", errors.join("\n")));
        let run = |directory: &str| {
            let output = Command::new(bin.join("java.exe"))
                .args(["-Xverify:all", "-cp"])
                .arg(std::env::join_paths([root.join(directory), root.join("binary")]).unwrap())
                .arg("IntersectionDefaults")
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{directory} JVM: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            output.stdout
        };
        assert_eq!(run("rust"), run("javac"), "source: {source}");
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn binary_interface_bridges_do_not_become_conflicting_defaults_or_sam_candidates() {
    let provider = "package api;public class BridgeTypes{public interface Parent<T>{T map(T value);}public interface Special extends Parent<String>{String map(String value);}public interface Defaults extends Special{default String map(String value){return \"default:\"+value;}}}";
    let source = r#"
import api.BridgeTypes.*;
import java.io.Serializable;
public class IntersectionDefaults {
    interface C{String c(String value);}
    public static void main(String[] args){
        Object abstractValue=(Special&Serializable)(text->"lambda:"+text);
        System.out.println(((Parent<String>)abstractValue).map("a"));
        Object defaultValue=(Special&Defaults&C)(text->"c:"+text);
        System.out.println(((Parent<String>)defaultValue).map("b"));
        System.out.println(((C)defaultValue).c("c"));
    }
}
"#;
    for version in [8, 21] {
        check_using(source, false, version, false, Some(provider));
    }
}

#[test]
fn intersection_defaults_remove_only_overridden_abstract_methods_in_every_order() {
    let prefix = r#"
public class IntersectionDefaults {
    interface A {void a();}
    interface B {int b(int value);}
    interface C {String c(String value);}
    interface AB extends A,B {default void a(){System.out.println("a");}default int b(int value){return value+1;}}
    interface All {int a();int b();int c();}
    interface DA extends All {default int a(){return 1;}}
    interface DB extends All {default int b(){return 2;}}
    public static void main(String[] args) {
    "#;
    let mut source = prefix.to_owned();
    for a in ["A", "B", "AB", "C"] {
        for b in ["A", "B", "AB", "C"] {
            for c in ["A", "B", "AB", "C"] {
                for d in ["A", "B", "AB", "C"] {
                    if [a, b, c, d]
                        .iter()
                        .collect::<std::collections::HashSet<_>>()
                        .len()
                        != 4
                    {
                        continue;
                    }
                    source.push_str(&format!("{{Object value=({a}&{b}&{c}&{d})(text->text+\"!\");((A)value).a();System.out.println(((B)value).b(4));System.out.println(((C)value).c(\"c\"));}}\n"));
                }
            }
        }
    }
    source.push_str("}}");
    for version in [8, 21] {
        check(&source, false, version);
    }
    // Javac 8 rejects this legal combination because neither individual bound
    // is functional. Javac 21's release-8 output and Rust both run on the 8 JVM.
    let mut combined = source[..source.len() - 2].to_owned();
    combined.push_str("Object combined=(DA&DB)(()->3);System.out.println(((All)combined).a()+((All)combined).b()+((All)combined).c());}}");
    check(&combined, false, 21);
    check_reference(&combined, false, 8, true);
}

#[test]
fn intersection_sam_bridges_follow_the_remaining_name_and_instantiated_parameters() {
    let source = r#"
public class IntersectionDefaults {
    interface G<T>{T map(T value);}
    interface GS extends G<String>{}
    interface H{CharSequence map(String value);}
    interface DG extends G<String>{default String map(String value){return "default:"+value;}}
    interface C{String c(String value);}
    interface IntApply{int apply(int value);}
    interface DefaultInt extends IntApply{default int apply(int value){return value+1;}}
    interface StringApply{String apply(String value);}
    interface A{void a();}
    interface B{int b();}
    interface AB extends A,B{default void a(){System.out.println("default:a");}default int b(){return 2;}}
    interface Reabstract extends AB{void a();}
    public static void main(String[] args){
        Object generic=(GS&H)(text->"lambda:"+text);
        System.out.println(((G<String>)generic).map("g"));System.out.println(((H)generic).map("h"));
        Object defaults=(GS&DG&C)(text->"c:"+text);
        System.out.println(((G<String>)defaults).map("g"));System.out.println(((C)defaults).c("c"));
        Object overloaded=(IntApply&DefaultInt&StringApply)(text->"apply:"+text);
        System.out.println(((IntApply)overloaded).apply(4));System.out.println(((StringApply)overloaded).apply("s"));
        Object reabstract=(A&B&AB&Reabstract)(()->System.out.println("abstract:a"));
        ((A)reabstract).a();System.out.println(((B)reabstract).b());
        Object comparator=(java.util.Comparator<String>&java.io.Serializable)((first,second)->first.compareTo(second));
        System.out.println(((java.util.Comparator<String>)comparator).compare("a","b"));
        Object comparable=(Comparable<String>&java.io.Serializable)(text->text.length());
        System.out.println(((Comparable<String>)comparable).compareTo("abc"));
    }
}
"#;
    for version in [8, 21] {
        check(source, false, version);
    }
}

#[test]
fn intersection_default_conflicts_reabstracted_methods_and_missing_sams_are_rejected() {
    let prefix = "class IntersectionDefaults{interface A{void a();}interface B{void b();}interface C{void c();}interface AB extends A,B{default void a(){}default void b(){}}interface R extends AB{void a();}interface D1{default void a(){}}interface D2{default void a(){}}interface Different extends A{default void a(int value){}}";
    for version in [8, 21] {
        for bounds in ["A&B&AB", "A&B&AB&R&C", "D1&D2&C", "A&D1&C", "A&Different&B"] {
            check(
                &format!("{prefix}Object value=({bounds})(()->{{}});}}"),
                true,
                version,
            );
        }
        check(
            "class IntersectionDefaults{interface G<T>{T map(T value);}interface H{String map(String value);}Object value=(G<String>&H)(text->text);}",
            true,
            version,
        );
        check(
            "class IntersectionDefaults{interface G<T>{T map(T value);}interface H<U>{U map(U value);}Object value=(G<String>&H<String>)(text->text);}",
            true,
            version,
        );
        check(
            "class IntersectionDefaults{interface G<T>{T map(T value);}interface DG extends G<String>{default String map(String value){return value;}}interface C{String c(String value);}Object value=(G<String>&DG&C)(text->text);}",
            true,
            version,
        );
    }
}

#[test]
fn generic_intersection_targets_see_later_source_defaults_and_keep_all_runtime_interfaces() {
    let source = r#"
public class IntersectionDefaults {
    static int hits;
    static void hit(){hits++;}
    static <T extends Object&A&B> void consume(T value){((A)value).a();((B)value).c();}
    static <T extends Object&A&B&java.io.Serializable> void serial(T value){((A)value).a();((B)value).c();System.out.println(value instanceof java.io.Serializable);}
    public static void main(String[] args){consume(IntersectionDefaults::hit);consume(()->hit());consume(System::gc);serial(IntersectionDefaults::hit);System.out.println(hits);}
    interface C{void c();}
    interface A extends C{void a();}
    interface B extends C{default void c(){System.out.println("default");}}
}
"#;
    check(source, false, 21);
    check_reference(source, false, 8, true);
    let simple = r#"
public class IntersectionDefaults {
    static <T extends A> void consume(T value){((A)value).a();((A)value).c();}
    public static void main(String[] args){consume(System::gc);consume(()->System.out.println("lambda"));}
    interface C{void c();}
    interface A extends C{void a();default void c(){System.out.println("default");}}
}
"#;
    for version in [8, 21] {
        check(simple, false, version);
    }
    for version in [8, 21] {
        check(
            &simple.replace("default void c()", "void c()"),
            true,
            version,
        );
    }
    let different = source.replace("default void c()", "default void c(int ignored)");
    check(&different, true, 21);
    for version in [8, 21] {
        let private = if version == 21 {
            "private void hidden(){System.out.println(\"private\");}"
        } else {
            ""
        };
        let call = if version == 21 { "hidden();" } else { "" };
        check(
            &format!(
                "public class IntersectionDefaults{{static <T extends F>void consume(T value){{((F)value).run();((F)value).extra();}}public static void main(String[] args){{consume(()->System.out.println(\"run\"));}}interface F{{void run();default void extra(){{{call}staticHelper();}}{private}static void staticHelper(){{System.out.println(\"static\");}}}}}}"
            ),
            false,
            version,
        );
    }
}
