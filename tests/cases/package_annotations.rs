use rusty_javac::{CompilerConfig, compile};
use std::{fs, path::{Path, PathBuf}, process::Command, time::{SystemTime, UNIX_EPOCH}};

fn directory() -> PathBuf {
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let root = std::env::temp_dir().join(format!("rusty-javac-package-info-{}-{stamp}",std::process::id()));
    fs::create_dir_all(&root).unwrap();root
}

fn class_names(root: &Path) -> Vec<String> {
    fn visit(root: &Path, directory: &Path, names: &mut Vec<String>) {
        for file in fs::read_dir(directory).unwrap() {
            let path = file.unwrap().path();
            if path.is_dir() {visit(root, &path, names);}
            else if path.extension().is_some_and(|suffix| suffix == "class") {
                names.push(path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/"));
            }
        }
    }
    let mut names=Vec::new();visit(root,root,&mut names);names.sort();names
}

#[test]
fn package_info_preserves_flags_retention_and_default_emission_policy() {
    let java=PathBuf::from(std::env::var_os("JAVA_HOME").expect("JAVA_HOME is required")).join("bin");
    for version in [8,21] {
        let root=directory();let mut sources=Vec::new();
        for (name,source) in [
            ("p.java","class p {}"),
            ("p/Mark.java","package p; @java.lang.annotation.Retention(java.lang.annotation.RetentionPolicy.RUNTIME) @java.lang.annotation.Target(java.lang.annotation.ElementType.PACKAGE) public @interface Mark {String value();}"),
            ("p/package-info.java","@p.Mark(\"package\") package p;"),
            ("q/package-info.java","package q;"),
            ("s/Source.java","package s; @java.lang.annotation.Retention(java.lang.annotation.RetentionPolicy.SOURCE) @java.lang.annotation.Target(java.lang.annotation.ElementType.PACKAGE) public @interface Source {}"),
            ("s/package-info.java","@s.Source package s;"),
            ("p/Check.java",r#"package p;public class Check {public static void main(String[]args)throws Exception {
                Class<?> info=Class.forName("p.package-info");
                if(!info.isInterface()||!java.lang.reflect.Modifier.isAbstract(info.getModifiers())||!info.isSynthetic())throw new AssertionError("flags");
                if(info.getDeclaredConstructors().length!=0)throw new AssertionError("constructors");
                if(!info.getPackage().getAnnotation(Mark.class).value().equals("package"))throw new AssertionError("annotation");
                if(Class.forName("s.package-info").getAnnotations().length!=0)throw new AssertionError("source retention");
                System.out.println("package metadata");
            }}"#),
        ] {
            let path=root.join("src").join(name);fs::create_dir_all(path.parent().unwrap()).unwrap();fs::write(&path,source).unwrap();sources.push(path);
        }
        let mut config=CompilerConfig::new();config.java_version=version;config.output_dir=root.join("rust").to_string_lossy().into_owned();
        config.source_files=sources.iter().map(|path|path.to_string_lossy().into_owned()).collect();
        compile(config).unwrap_or_else(|errors|panic!("{}",errors.join("\n")));
        let reference=Command::new(java.join("javac.exe")).args(["-encoding","UTF-8","-proc:none","--release",&version.to_string(),"-d"])
            .arg(root.join("javac")).args(&sources).output().unwrap();
        assert!(reference.status.success(),"{}",String::from_utf8_lossy(&reference.stderr));
        let names=class_names(&root.join("rust"));assert_eq!(names,class_names(&root.join("javac")));
        assert!(names.contains(&"s/package-info.class".to_owned()));assert!(!names.contains(&"q/package-info.class".to_owned()));
        let run=|name:&str|{let output=Command::new(java.join("java.exe")).args(["-Xverify:all","-cp"]).arg(root.join(name)).arg("p.Check").output().unwrap();
            assert!(output.status.success(),"{}",String::from_utf8_lossy(&output.stderr));output.stdout};
        assert_eq!(run("rust"),run("javac"));fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn separate_files_cannot_annotate_the_same_package_twice() {
    let root=directory();let mut sources=Vec::new();
    for name in ["first/package-info.java","second/package-info.java"] {
        let path=root.join(name);fs::create_dir_all(path.parent().unwrap()).unwrap();fs::write(&path,"@Deprecated package p;").unwrap();sources.push(path);
    }
    let mut config=CompilerConfig::new();config.output_dir=root.join("rust").to_string_lossy().into_owned();
    config.source_files=sources.iter().map(|path|path.to_string_lossy().into_owned()).collect();
    assert!(compile(config).unwrap_err().join("\n").contains("already been annotated"));
    let java=PathBuf::from(std::env::var_os("JAVA_HOME").expect("JAVA_HOME is required")).join("bin");
    let reference=Command::new(java.join("javac.exe")).args(["-proc:none","-d"]).arg(root.join("javac")).args(sources).output().unwrap();
    assert!(!reference.status.success());fs::remove_dir_all(root).unwrap();
}
