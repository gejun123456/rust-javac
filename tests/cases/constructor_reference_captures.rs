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
        "rusty-constructor-captures-{}-{stamp}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(root.join("javac")).unwrap();
    let file = root.join("ConstructorCaptures.java");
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
                .arg("ConstructorCaptures")
                .output()
                .unwrap();
            assert!(output.status.success(), "{directory} JVM: {}", String::from_utf8_lossy(&output.stderr));
            output.stdout
        };
        assert_eq!(run("rust"), run("javac"), "source: {source}");
    }
    fs::remove_dir_all(root).unwrap();
}


#[test]
fn local_constructor_references_capture_hidden_arguments_for_later_invocations() {
    let source=r#"public class ConstructorCaptures {
    interface Read {String get();}
    static java.util.function.Function<String,Read> make(String suffix,long number,double fraction,boolean flag){
        class Local implements Read {final String value;Local(String value){this.value=value+suffix+number+fraction;}public String get(){return value;}}
        return flag?Local::new:Local::new;
    }
    static java.util.function.Supplier<Read> empty(String suffix){class Local implements Read{public String get(){return suffix;}}return Local::new;}
    static java.util.function.BiFunction<String,Integer,Read> pair(String suffix){class Local implements Read{final String value;Local(String value,Integer number){this.value=value+number+suffix;}public String get(){return value;}}return Local::new;}
    public static void main(String[]args){System.out.println(make("-capture",7L,0.5,true).apply("local").get());System.out.println(make("-capture",8L,0.25,false).apply("local").get());System.out.println(empty("empty").get().get());System.out.println(pair("-pair").apply("item",2).get());}
}"#;
    for version in [8,21] {check(source,false,version);}
}

#[test]
fn member_constructor_references_capture_the_enclosing_instance() {
    let source=r#"public class ConstructorCaptures {
    interface Read {String get();}
    String prefix="first:";
    class Inner implements Read{final String value;Inner(String value){this.value=prefix+value;}public String get(){return value;}}
    java.util.function.Function<String,Read> make(boolean flag){return flag?Inner::new:Inner::new;}
    public static void main(String[]args){ConstructorCaptures owner=new ConstructorCaptures();java.util.function.Function<String,Read> first=owner.make(true);java.util.function.Function<String,Read> second=owner.make(false);owner.prefix="later:";System.out.println(first.apply("one").get());System.out.println(second.apply("two").get());}
}"#;
    for version in [8,21] {check(source,false,version);}
}

#[test]
fn constructor_references_inside_lambdas_capture_each_lexical_scope() {
    let source=r#"public class ConstructorCaptures {
    interface Read{String get();}
    static java.util.function.Function<String,java.util.function.Function<String,Read>> make(String suffix){
        return prefix->{class Local implements Read{final String value;Local(String value){this.value=value+suffix;}public String get(){return value;}}return Local::new;};
    }
    static java.util.function.Function<String,java.util.function.Function<String,Read>> inner(){
        return prefix->{class Local implements Read{final String value;Local(String value){this.value=prefix+value;}public String get(){return value;}}return Local::new;};
    }
    public static void main(String[]args){System.out.println(make("-outer").apply("ignored").apply("local").get());System.out.println(inner().apply("lambda:").apply("local").get());}
}"#;
    for version in [8,21] {check(source,false,version);}
}

#[test]
fn generic_local_constructor_references_forward_captures_without_erasing_source_inputs() {
    let source=r#"public class ConstructorCaptures {
    interface Read{String get();}
    static java.util.function.Function<String,Read> make(String suffix){class Local<T>implements Read{final T value;Local(T value){this.value=value;}public String get(){return value+suffix;}}return Local<String>::new;}
    static java.util.function.Function<String,Read> generic(String suffix){class Local implements Read{final String value;<T>Local(T value){this.value=value+suffix;}public String get(){return value;}}return Local::new;}
    public static void main(String[]args){System.out.println(make("-parameterized").apply("local").get());System.out.println(generic("-generic").apply("local").get());}
}"#;
    for version in [8,21] {check(source,false,version);}
}

#[test]
fn constructor_references_require_assigned_and_effectively_final_hidden_captures() {
    for version in [8,21] {
        check(r#"class ConstructorCaptures{interface Read{String get();}static void test(){String suffix;class Local implements Read{public String get(){return suffix;}}java.util.function.Supplier<Read> factory=Local::new;suffix="later";}}"#,true,version);
        check(r#"class ConstructorCaptures{interface Read{String get();}static void test(String suffix){class Local implements Read{public String get(){return suffix;}}java.util.function.Supplier<Read> factory=Local::new;suffix="later";}}"#,true,version);
    }
}
