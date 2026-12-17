use rusty_javac::{compile, CompilerConfig};
use std::{fs, path::{Path,PathBuf},process::Command,time::{SystemTime,UNIX_EPOCH}};

fn rust(source: &Path, output: &Path, classpath: Option<&Path>, version: u32) -> Result<(),Vec<String>> {
    let mut config=CompilerConfig::new();config.java_version=version;
    config.source_files=vec![source.to_string_lossy().into_owned()];config.output_dir=output.to_string_lossy().into_owned();
    if let Some(classpath)=classpath {config.classpath=vec![classpath.to_string_lossy().into_owned()];}
    compile(config)
}
fn javac(source:&Path,output:&Path,classpath:Option<&Path>,version:u32)->std::process::Output {
    fs::create_dir_all(output).unwrap();
    let home=if version==8 {std::env::var_os("JAVA8_HOME").expect("JAVA8_HOME")} else {std::env::var_os("JAVA_HOME").expect("JAVA_HOME")};
    let mut command=Command::new(PathBuf::from(home).join("bin/javac.exe"));
    command.args(["-encoding","UTF-8","-proc:none","-XDrawDiagnostics"]);
    if version==8 {command.args(["-source","8","-target","8"]);}else{command.args(["--release","21"]);}
    if let Some(classpath)=classpath{command.arg("-classpath").arg(classpath);}
    command.arg("-d").arg(output).arg(source).output().unwrap()
}
#[test]
fn binary_member_types_retain_outer_applications_and_erased_descriptors() {
    for version in [8,21] {
        let stamp=SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let root=std::env::temp_dir().join(format!("rust-enclosing-binary-{}-{version}-{stamp}",std::process::id()));
        fs::create_dir_all(&root).unwrap();let library=root.join("Library.java");
        fs::write(&library,r#"package lib;public class Library<E>{
            private E value;public Library(E value){this.value=value;}
            public class Inner{public Inner(){}public E get(){return value;}public<Z extends E>void take(Z value){System.out.println(value);}}
            public static class Bounded<B extends Number>{public class Node{public Node(){}public<Z extends B>void take(Z value){}public B get(){return null;}}}
        }"#).unwrap();
        let rustlib=root.join("rustlib");let reflib=root.join("reflib");
        let reference=javac(&library,&reflib,None,version);assert!(reference.status.success(),"{}",String::from_utf8_lossy(&reference.stderr));
        rust(&library,&rustlib,None,version).unwrap_or_else(|e|panic!("library: {}",e.join("\n")));
        let client=root.join("EnclosingBinaryTypes.java");
        fs::write(&client,r#"import lib.Library;public class EnclosingBinaryTypes{
            Library<String>.Inner field;
            public static void main(String[]args)throws Exception{
                Library<String> library=new Library<String>("binary");Library<String>.Inner value=library.new Inner();
                String result=value.get();System.out.println(result);value.take("proper");
                Library.Inner raw=value;raw.take(1);Library<Integer>.Inner unchecked=raw;System.out.println(unchecked==raw);
                Library.Bounded<Number> bounded=new Library.Bounded<Number>();Library.Bounded<Number>.Node node=bounded.new Node();
                Library.Bounded.Node rawNode=node;Number number=rawNode.get();System.out.println(number);
                System.out.println(EnclosingBinaryTypes.class.getDeclaredField("field").getGenericType().getTypeName());
            }
        }"#).unwrap();
        let refclient=root.join("refclient");let rustclient=root.join("rustclient");
        let reference=javac(&client,&refclient,Some(&reflib),version);assert!(reference.status.success(),"{}",String::from_utf8_lossy(&reference.stderr));
        rust(&client,&rustclient,Some(&rustlib),version).unwrap_or_else(|e|panic!("client: {}",e.join("\n")));
        let home=if version==8 {std::env::var_os("JAVA8_HOME").unwrap()}else{std::env::var_os("JAVA_HOME").unwrap()};
        let run=|classes:&Path,library:&Path|{
            let classpath=std::env::join_paths([classes,library]).unwrap();
            let result=Command::new(PathBuf::from(&home).join("bin/java.exe")).args(["-Xverify:all","-cp"]).arg(classpath).arg("EnclosingBinaryTypes").output().unwrap();
            assert!(result.status.success(),"JVM: {}",String::from_utf8_lossy(&result.stderr));result.stdout
        };
        assert_eq!(run(&rustclient,&rustlib),run(&refclient,&reflib));
        let bad=root.join("Bad.java");
        for source in [
            "import lib.Library;class Bad{static<T>void bad(Library<T>.Inner i){i.take(1);}}",
            "import lib.Library;class Bad{void bad(Library<String>.Inner i){Library<Integer>.Inner j=i;}}",
            "import lib.Library;class Bad{void bad(Library<?>.Inner i){String value=i.get();}}",
            r#"import lib.Library;class Bad{void bad(Library.Bounded.Node raw){raw.take("bad");}}"#,
        ] {
            fs::write(&bad,source).unwrap();let reference=javac(&bad,&root.join("refbad"),Some(&reflib),version);
            assert!(!reference.status.success(),"reference accepted: {source}");
            assert!(rust(&bad,&root.join("rustbad"),Some(&rustlib),version).is_err(),"binary input accepted invalid source: {source}");
        }
        fs::remove_dir_all(root).unwrap();
    }
}
