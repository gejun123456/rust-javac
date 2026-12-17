use rusty_javac::{CompilerConfig, compile};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};
static NEXT_TEMP_DIR: AtomicU64 = AtomicU64::new(0);

fn compile_rust(
    source: &Path,
    output: &Path,
    classpath: Option<&Path>,
    version: u32,
) -> Result<(), Vec<String>> {
    let mut config = CompilerConfig::new();
    config.java_version = version;
    config.source_files = vec![source.to_string_lossy().into_owned()];
    config.output_dir = output.to_string_lossy().into_owned();
    if let Some(classpath) = classpath {
        config.classpath = vec![classpath.to_string_lossy().into_owned()];
    }
    compile(config).map(|_| ())
}

#[test]
fn inherited_member_types_keep_enclosing_arguments_across_classfiles() {
    let java = PathBuf::from(std::env::var_os("JAVA_HOME").unwrap()).join("bin");
    for version in [8, 21] {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "rusty-javac-member-owner-{}-{stamp}-{}",
            std::process::id(),
            NEXT_TEMP_DIR.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&root).unwrap();
        let library = root.join("OwnerLibrary.java");
        fs::write(&library,r#"
public class OwnerLibrary<T> {
    public class Cell<U> {public T field;public T outer(T value){return value;}public U own(U value){return value;}}
    public static class Strings extends OwnerLibrary<String> {public class Values extends OwnerLibrary<String>.Cell<Integer>{}public Values values(){return new Values();}}
    public static class Longs extends OwnerLibrary<Long> {public class Values extends OwnerLibrary<Long>.Cell<String>{}public Values values(){return new Values();}}
    public static class Middle<X> extends OwnerLibrary<X> {public class Base extends OwnerLibrary<X>.Cell<Integer>{}}
    public static class Concrete extends Middle<String> {public class Deep extends Middle<String>.Base{}public Deep deep(){return new Deep();}}
}
"#).unwrap();
        let client = root.join("OwnerClient.java");
        fs::write(
            &client,
            r#"
public class OwnerClient {
    public static void main(String[] args){
        OwnerLibrary.Strings strings=new OwnerLibrary.Strings();
        OwnerLibrary.Strings.Values a=strings.values();
        String text=a.outer("text");Integer count=a.own(7);a.field="field";
        System.out.println(text+count+a.field.length());
        OwnerLibrary.Longs longs=new OwnerLibrary.Longs();
        OwnerLibrary.Longs.Values b=longs.values();
        Long number=b.outer(9L);String second=b.own("value");System.out.println(number+second);
        OwnerLibrary.Concrete concrete=new OwnerLibrary.Concrete();
        OwnerLibrary.Concrete.Deep deep=concrete.deep();
        String third=deep.outer("deep");Integer last=deep.own(3);System.out.println(third+last);
    }
}
"#,
        )
        .unwrap();
        let javac = |source: &Path, output: &Path, classpath: Option<&Path>, reject: bool| {
            let mut cmd = Command::new(java.join("javac.exe"));
            cmd.args(["-proc:none", "--release", &version.to_string(), "-d"])
                .arg(output);
            if let Some(classpath) = classpath {
                cmd.arg("-classpath").arg(classpath);
            }
            let result = cmd.arg(source).output().unwrap();
            assert_eq!(
                !result.status.success(),
                reject,
                "javac: {}",
                String::from_utf8_lossy(&result.stderr)
            );
        };
        for library_compiler in ["javac", "rust"] {
            let library_out = root.join(library_compiler);
            fs::create_dir_all(&library_out).unwrap();
            if library_compiler == "javac" {
                javac(&library, &library_out, None, false);
            } else {
                compile_rust(&library, &library_out, None, version).unwrap();
            }
            for client_compiler in ["javac", "rust"] {
                let output = root.join(format!("{library_compiler}-{client_compiler}"));
                fs::create_dir_all(&output).unwrap();
                if client_compiler == "javac" {
                    javac(&client, &output, Some(&library_out), false);
                } else {
                    compile_rust(&client, &output, Some(&library_out), version)
                        .unwrap_or_else(|errors| panic!("{}", errors.join("\n")));
                }
                let classpath = format!("{};{}", output.display(), library_out.display());
                let run = Command::new(java.join("java.exe"))
                    .args(["-Xverify:all", "-cp", &classpath, "OwnerClient"])
                    .output()
                    .unwrap();
                assert!(
                    run.status.success(),
                    "JVM: {}",
                    String::from_utf8_lossy(&run.stderr)
                );
                assert_eq!(
                    String::from_utf8_lossy(&run.stdout).replace("\r\n", "\n"),
                    "text75\n9value\ndeep3\n"
                );
            }
            let bad = root.join("OwnerBad.java");
            fs::write(&bad,"class OwnerBad{void test(OwnerLibrary.Strings.Values value){Long wrong=value.outer(\"text\");}}").unwrap();
            javac(&bad, &root.join("bad-javac"), Some(&library_out), true);
            assert!(
                compile_rust(&bad, &root.join("bad-rust"), Some(&library_out), version).is_err()
            );
        }
        fs::remove_dir_all(root).unwrap();
    }
}
