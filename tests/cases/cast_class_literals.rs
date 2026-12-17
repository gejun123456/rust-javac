use rusty_javac::{
    CompilerConfig,
    ast::{JavaSyntaxKind as K, JavaSyntaxNode},
    compile,
    parser::Parser,
};
use std::{
    fs,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
};
static NEXT: AtomicU64 = AtomicU64::new(0);
#[test]
fn casts_before_primitive_void_and_array_class_literals_have_the_correct_tree() {
    for literal in [
        "boolean.class",
        "byte.class",
        "short.class",
        "char.class",
        "int.class",
        "long.class",
        "float.class",
        "double.class",
        "void.class",
        "int[][].class",
        "String[].class",
    ] {
        for target in ["Class<T>", "Class<?>", "Object"] {
            let source = format!(
                "class Probe {{static <T> Object value(){{return ({target}) {literal};}}}}"
            );
            let parse = Parser::parse(&source);
            assert!(parse.errors.is_empty(), "{source}: {:?}", parse.errors);
            let tree = JavaSyntaxNode::new_root(parse.green_node);
            assert_eq!(
                tree.descendants()
                    .filter(|node| node.kind() == K::CastExpr)
                    .count(),
                1,
                "{source}"
            );
            assert_eq!(
                tree.descendants()
                    .filter(|node| node.kind() == K::ClassLiteralExpr)
                    .count(),
                1,
                "{source}"
            );
        }
    }
    for source in [
        "class Probe{Object f(){return (Class<?>) int;}}",
        "class Probe{Object f(){return (Class<?>) void;}}",
        "class Probe{Object f(){return (Class<?>) int[];}}",
        "class Probe{Object f(){return (Class<?>) void[].class;}}",
    ] {
        assert!(
            !Parser::parse(source).errors.is_empty(),
            "accepted malformed primitive operand: {source}"
        );
    }
}
#[test]
fn generic_class_casts_keep_real_primitive_class_objects_on_java8_and_java21() {
    let source = r#"class Probe {
@SuppressWarnings("unchecked")static <T> Class<T> unwrap(Class<T> type){
if(type==Boolean.class)return (Class<T>)boolean.class;
if(type==Byte.class)return (Class<T>)byte.class;
if(type==Short.class)return (Class<T>)short.class;
if(type==Character.class)return (Class<T>)char.class;
if(type==Integer.class)return (Class<T>)int.class;
if(type==Long.class)return (Class<T>)long.class;
if(type==Float.class)return (Class<T>)float.class;
if(type==Double.class)return (Class<T>)double.class;
if(type==Void.class)return (Class<T>)void.class;return type;}
public static void main(String[] args){
System.out.println(unwrap(Boolean.class).getName());System.out.println(unwrap(Byte.class).getName());
System.out.println(unwrap(Short.class).getName());System.out.println(unwrap(Character.class).getName());
System.out.println(unwrap(Integer.class).getName());System.out.println(unwrap(Long.class).getName());
System.out.println(unwrap(Float.class).getName());System.out.println(unwrap(Double.class).getName());
System.out.println(unwrap(Void.class).getName());System.out.println(unwrap(String.class).getName());
System.out.println(((Class<?>)int[][].class).getName());System.out.println(((Class<?>)void.class).isPrimitive());}}
"#;
    for (version, variable) in [(8, "JAVA8_HOME"), (21, "JAVA_HOME")] {
        let root = std::env::temp_dir().join(format!(
            "rust-cast-class-literal-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(root.join("javac")).unwrap();
        let file = root.join("Probe.java");
        fs::write(&file, source).unwrap();
        let home = PathBuf::from(std::env::var_os(variable).unwrap());
        let native = Command::new(home.join("bin/javac.exe"))
            .args(["-encoding", "UTF-8", "-proc:none", "-d"])
            .arg(root.join("javac"))
            .arg(&file)
            .output()
            .unwrap();
        assert!(
            native.status.success(),
            "native{version}: {}",
            String::from_utf8_lossy(&native.stderr)
        );
        let mut config = CompilerConfig::new();
        config.java_version = version;
        config.source_files = vec![file.to_string_lossy().into_owned()];
        config.output_dir = root.join("rust").to_string_lossy().into_owned();
        let result = compile(config);
        assert!(result.is_ok(), "Rust{version}: {result:?}");
        let mut outputs = Vec::new();
        for compiler in ["javac", "rust"] {
            let run = Command::new(home.join("bin/java.exe"))
                .args(["-Xverify:all", "-cp"])
                .arg(root.join(compiler))
                .arg("Probe")
                .output()
                .unwrap();
            assert!(
                run.status.success(),
                "{compiler} Java{version}: {}",
                String::from_utf8_lossy(&run.stderr)
            );
            outputs.push(run.stdout);
        }
        assert_eq!(outputs[0], outputs[1]);
        fs::remove_dir_all(root).unwrap();
    }
}
