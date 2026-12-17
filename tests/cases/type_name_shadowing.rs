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
        "rusty-type-shadow-{}-{stamp}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(root.join("javac")).unwrap();
    let file = root.join("ScopeShadow.java");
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
                .arg("ScopeShadow")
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
fn member_types_shadow_class_variables_but_method_variables_are_nearer() {
    for version in [8, 21] {
        for member in [
            "class Inner<S extends NumberList<Y>> {}",
            "NumberList<Y> field;",
            "<X extends NumberList<Y>> void method() {}",
            "class Inner { NumberList<Y> field; }",
            "<Y extends Number> void method(){ class Local{ class Y{} NumberList<Y> field; } }",
        ] {
            check(
                &format!(
                    "class NumberList<T extends Number>{{}} class ScopeShadow<Y extends Number>{{static class Y{{}}{member}}}"
                ),
                true,
                version,
            );
        }
        check(
            r#"
class Parent<T> {}
class NumberList<T extends Number> {}
public class ScopeShadow<Y extends Number,Z extends NumberList<Y>> extends Parent<Y> {
    static class Y { static class Nested {} }
    Y member;
    Y.Nested selected;
    class Inner { Y member; }
    class Generic<Y extends Number> { NumberList<Y> value; }
    static class Static { Y member; }
    static class Bound { static class Nested {} }
    <Y extends Number,Z extends NumberList<Y>> Y method(Y value) { NumberList<Y> list=null;return value; }
    <Y extends Bound> Y.Nested qualified() { return null; }
    <Y extends Number> ScopeShadow(NumberList<Y> value) {}
    public static void main(String[] args) throws Exception {
        System.out.println(ScopeShadow.class.getDeclaredField("member").getType().getName());
        System.out.println(ScopeShadow.class.getDeclaredField("selected").getType().getName());
        System.out.println(ScopeShadow.class.getGenericSuperclass().getTypeName());
        System.out.println(ScopeShadow.class.getDeclaredMethod("method",Number.class).getGenericReturnType().getTypeName());
        System.out.println(ScopeShadow.class.getDeclaredMethod("qualified").getGenericReturnType().getTypeName());
    }
}
"#,
            false,
            version,
        );
        check(
            r#"
class NumberList<T extends Number>{}
class Parent { static class Y{} }
public class ScopeShadow<Y extends Number> extends Parent {
    NumberList<Y> value;Y field;
    class Inner { NumberList<Y> value; }
    public static void main(String[] args)throws Exception{
        System.out.println(ScopeShadow.class.getDeclaredField("field").getGenericType().getTypeName());
    }
}
"#,
            false,
            version,
        );
        check(
            "class NumberList<T extends Number>{}class Parent{static class Y{}}class ScopeShadow<Y extends Number>{class Inner extends Parent{NumberList<Y> value;}}",
            true,
            version,
        );
        check(
            "class ScopeShadow<Y>{static class Inner{Y field;}}",
            true,
            version,
        );
        check(
            "class Box<X>{}class Outer{static class Nested{}}class ScopeShadow<T extends Outer> extends Box<T.Nested>{}",
            true,
            version,
        );
        check(
            "class Box<X>{}class Outer{static class Nested{}}class ScopeShadow<T extends Box<U.Nested>,U extends Outer>{}",
            true,
            version,
        );
        check(
            "class Box<X>{}class Outer{static class Nested{}}public class ScopeShadow<T extends Outer,U extends Box<T.Nested>>{class Inner extends Box<T.Nested>{}public static void main(String[] args){System.out.println(7);}}",
            false,
            version,
        );
    }
}

#[test]
fn local_type_shadowing_starts_at_its_declaration_and_ends_with_the_block() {
    for version in [8, 21] {
        check(
            "class NumberList<T extends Number>{} class ScopeShadow { <Y extends Number> void method(){NumberList<Y> before=null;class Y{}NumberList<Y> after=null;} }",
            true,
            version,
        );
        check(
            r#"
class NumberList<T extends Number>{}
public class ScopeShadow {
    <Y extends Number> void method(){NumberList<Y> before=null;{class Y{}}NumberList<Y> after=null;}
    <Y extends Number> void local(){NumberList<Y> before=null;class Y{}Y value=new Y();class Holder{Y field;}System.out.println(value.getClass().getSimpleName());}
    <Y extends Number> void cases(int value){switch(value){case 0:class Y{}case 1:Y local=null;break;}NumberList<Y> after=null;}
    public static void main(String[] args){new ScopeShadow().method();new ScopeShadow().local();new ScopeShadow().cases(1);}
}
"#,
            false,
            version,
        );
    }
    check(
        "class NumberList<T extends Number>{} class ScopeShadow { <Y extends Number> void method(){static class Y{}class Holder<S extends NumberList<Y>>{}} }",
        true,
        21,
    );
}
