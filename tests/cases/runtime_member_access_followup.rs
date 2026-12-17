use rusty_javac::{CompilerConfig, compile};
use std::{fs, path::{Path, PathBuf}, process::Command, sync::atomic::{AtomicU64, Ordering}};
static NEXT: AtomicU64 = AtomicU64::new(0);

fn directory() -> PathBuf {
    let path=std::env::temp_dir().join(format!("rust-member-access-{}-{}",std::process::id(),NEXT.fetch_add(1,Ordering::Relaxed)));
    fs::create_dir_all(&path).unwrap();path
}

fn rust(files:&[PathBuf],output:&Path,version:u32)->Result<(),Vec<String>> {
    fs::create_dir_all(output).unwrap();
    let mut config=CompilerConfig::new();config.java_version=version;
    config.source_files=files.iter().map(|file|file.to_string_lossy().into_owned()).collect();
    config.output_dir=output.to_string_lossy().into_owned();config.classpath=vec![config.output_dir.clone()];compile(config)
}

fn home(version:u32)->Option<PathBuf> {
    if version==8 {std::env::var_os("JAVA8_HOME").or_else(||std::env::var_os("JAVA_HOME")).map(PathBuf::from)}
    else{std::env::var_os("JAVA_HOME").map(PathBuf::from)}
}

fn javac(home:&Path,files:&[PathBuf],output:&Path,version:u32)->bool {
    fs::create_dir_all(output).unwrap();let mut command=Command::new(home.join("bin/javac.exe"));
    command.args(["-encoding","UTF-8","-proc:none"]);
    if version==8 && std::env::var_os("JAVA8_HOME").is_some(){command.args(["-source","8","-target","8"]);}
    else{command.args(["--release",&version.to_string()]);}
    command.arg("-cp").arg(output).arg("-d").arg(output).args(files).output().unwrap().status.success()
}

fn run(home:&Path,output:&Path,class:&str)->Vec<u8> {
    let result=Command::new(home.join("bin/java.exe")).args(["-Xverify:all","-cp"]).arg(output).arg(class).output().unwrap();
    assert!(result.status.success(),"{}",String::from_utf8_lossy(&result.stderr));result.stdout
}

#[test]
fn protected_member_types_link_across_packages_and_keep_source_access() {
    for version in [8,21] {
        let dir=directory();let library=dir.join("ProtectedOwner.java");let client=dir.join("ProtectedClient.java");
        fs::write(&library,r#"package pack; public class ProtectedOwner {
            protected class Member {public Member(){}public int number(){return 7;}}
            protected static class StaticMember {public int number(){return 9;}}
            protected interface Face {int number();}
        }"#).unwrap();
        fs::write(&client,r#"public class ProtectedClient extends pack.ProtectedOwner {
            class InnerSubclass extends Member{}
            static class StaticSubclass extends StaticMember{}
            interface Extension extends Face{}
            static class Implementation implements Extension{public int number(){return 11;}}
            public static void main(String[] args)throws Exception{
                System.out.println(new ProtectedClient().new InnerSubclass().number()+":"+new StaticSubclass().number()+":"+new Implementation().number());
                for(String name:new String[]{"Member","StaticMember","Face"})
                    System.out.println(java.lang.reflect.Modifier.isProtected(Class.forName("pack.ProtectedOwner$"+name).getModifiers()));
            }
        }"#).unwrap();
        let output=dir.join("rust");rust(&[library.clone(),client.clone()],&output,version).unwrap();
        let jdk=home(version);let reference=dir.join("javac");
        if let Some(home)=&jdk {assert!(javac(home,&[library,client],&reference,version));assert_eq!(run(home,&output,"ProtectedClient"),run(home,&reference,"ProtectedClient"));}
        let outsider=dir.join("Outside.java");fs::write(&outsider,"class Outside{Object make(){return new pack.ProtectedOwner().new Member();}}").unwrap();
        assert!(rust(&[outsider.clone()],&output,version).is_err());
        if let Some(home)=jdk {assert!(!javac(&home,&[outsider],&reference,version));}
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn inaccessible_abstract_methods_require_an_actual_override_in_the_declaring_package() {
    for version in [8,21] {
        for (accepted, middle_package, middle_body, child_package, child_body) in [
            (false,"two","public void method(){}","three",""),
            (false,"two","","three","public void method(){}"),
            (true,"two","public void method(){}","one","public void method(){System.out.println(7);}"),
            (true,"one","public void method(){System.out.println(7);}","two",""),
            (true,"one","public abstract void method();","two","public void method(){System.out.println(7);}"),
        ] {
            let dir=directory();let parent=dir.join("Parent.java");let middle=dir.join("Middle.java");let child=dir.join("Child.java");
            fs::write(&parent,"package one;public abstract class Parent{abstract void method();public void trigger(){method();}}").unwrap();
            fs::write(&middle,format!("package {middle_package};public abstract class Middle extends one.Parent{{{middle_body}}}")).unwrap();
            fs::write(&child,format!("package {child_package};public class Child extends {middle_package}.Middle{{{child_body}public static void main(String[] args){{new Child().trigger();}}}}")).unwrap();
            let files=[parent,middle,child];let output=dir.join("rust");
            assert_eq!(rust(&files,&output,version).is_ok(),accepted,"{middle_package} -> {child_package}: {middle_body} / {child_body}");
            if let Some(home)=home(version){
                let reference=dir.join("javac");assert_eq!(javac(&home,&files,&reference,version),accepted);
                if accepted{let class=format!("{child_package}.Child");assert_eq!(run(&home,&output,&class),run(&home,&reference,&class));}
            }
            fs::remove_dir_all(dir).unwrap();
        }
    }
}

#[test]
fn hidden_generic_abstract_methods_distinguish_overrides_from_unrelated_declarations() {
    for version in [8,21] {for same_package in [false,true] {
        for generic_method in [false,true] {
            let dir=directory();let parent=dir.join("Parent.java");let bridge=dir.join("Bridge.java");let child=dir.join("Child.java");
            let (parent_header,required,trigger,extends,implementation)=if generic_method {
                ("Parent","abstract <T>T method(T value);","public <T>T trigger(T value){return method(value);}","one.Parent","public <U>U method(U value){return value;}")
            } else {
                ("Parent<T>","abstract T method(T value);","public T trigger(T value){return method(value);}","one.Parent<String>","public String method(String value){return value;}")
            };
            let package=if same_package{"one"}else{"two"};
            fs::write(&parent,format!("package one;public abstract class {parent_header}{{{required}{trigger}}}")).unwrap();
            fs::write(&bridge,format!("package {package};public abstract class Bridge extends {extends}{{{implementation}}}")).unwrap();
            fs::write(&child,format!("package three;public class Child extends {package}.Bridge{{public static void main(String[] args){{System.out.println(new Child().trigger(\"ok\"));}}}}")).unwrap();
            let files=[parent,bridge,child];let output=dir.join("rust");assert_eq!(rust(&files,&output,version).is_ok(),same_package,"{package}: {required}");
            if let Some(home)=home(version){let reference=dir.join("javac");assert_eq!(javac(&home,&files,&reference,version),same_package);if same_package{assert_eq!(run(&home,&output,"three.Child"),run(&home,&reference,"three.Child"));}}
            fs::remove_dir_all(dir).unwrap();
        }
    }}
}

#[test]
fn explicit_field_types_check_member_access_qualifiers_and_type_arguments() {
    for version in [8,21] {
        for (field,header,accepted) in [
            ("pack.AccessOwner.Secret","",false),
            ("pack.AccessOwner.Guarded","",false),
            ("pack.Hidden","",false),
            ("java.util.List<pack.Hidden>","",false),
            ("java.util.List<? extends pack.Hidden[]>","",false),
            ("pack.Hidden.Inherited","",false),
            ("AccessOwner.Inherited","",true),
            ("pack.AccessOwner.Open","",true),
            ("Guarded"," extends pack.AccessOwner",true),
            ("T","<T extends pack.AccessOwner>",true),
        ] {
            let dir=directory();let library=dir.join("AccessOwner.java");let client=dir.join("Outside.java");
            fs::write(&library,r#"package pack;
                class Hidden {public static class Inherited {}}
                public class AccessOwner extends Hidden {
                    private static class Secret{}protected static class Guarded{}public static class Open{}
                    Secret ownField;class Inner{Secret nestedField;}
                    Object anonymous(){return new Object(){Secret field;};}
                    void local(){class Local{Secret field;}new Local();}
                }"#).unwrap();
            fs::write(&client,format!("import pack.AccessOwner;public class Outside{header}{{{field} field;public static void main(String[] args){{System.out.println(\"ok\");}}}}")).unwrap();
            let output=dir.join("rust");rust(&[library.clone()],&output,version).unwrap();
            let result=rust(&[client.clone()],&output,version);assert_eq!(result.is_ok(),accepted,"{field} / {header}: {result:?}");
            if let Some(home)=home(version){
                let reference=dir.join("javac");assert!(javac(&home,&[library],&reference,version));assert_eq!(javac(&home,&[client],&reference,version),accepted);
                if accepted{assert_eq!(run(&home,&output,"Outside"),run(&home,&reference,"Outside"));}
            }
            fs::remove_dir_all(dir).unwrap();
        }
    }
}

#[test]
fn package_methods_only_constrain_overrides_that_can_access_the_declaration() {
    for version in [8,21] {for same_package in [false,true] {
        for (parent_method,child_method,private_parent) in [
            ("final void method(){}","int method(){return 7;}",false),
            ("static void method(){}","int method(){return 7;}",false),
            ("void method(){}","static int method(){return 7;}",false),
            ("void method()throws java.io.IOException{}","String method()throws Exception{return \"ok\";}",false),
            ("void method()throws java.io.IOException{}","int method()throws Exception{return 7;}",false),
            ("private final void method(){}","int method(){return 7;}",true),
        ] {
            let dir=directory();let parent=dir.join("Parent.java");let middle=dir.join("Middle.java");let child=dir.join("Child.java");
            fs::write(&parent,format!("package one;public class Parent{{{parent_method}}}")).unwrap();
            fs::write(&middle,"package two;public class Middle extends one.Parent{}").unwrap();
            let package=if same_package{"one"}else{"three"};
            let call=if child_method.starts_with("static"){"Child.method()"}else{"new Child().method()"};
            fs::write(&child,format!("package {package};public class Child extends two.Middle{{{child_method}public static void main(String[] args)throws Exception{{System.out.println({call});}}}}")).unwrap();
            let accepted=private_parent || !same_package;let files=[parent,middle,child];let output=dir.join("rust");
            let result=rust(&files,&output,version);assert_eq!(result.is_ok(),accepted,"{package}: {parent_method} / {child_method}: {result:?}");
            if let Some(home)=home(version){let reference=dir.join("javac");assert_eq!(javac(&home,&files,&reference,version),accepted);if accepted{let class=format!("{package}.Child");assert_eq!(run(&home,&output,&class),run(&home,&reference,&class));}}
            fs::remove_dir_all(dir).unwrap();
        }
    }}
}

#[test]
fn type_variable_member_types_merge_all_bounds_and_preserve_declaration_identity() {
    for version in [8,21] {
        for (source,accepted) in [
            ("class Base{static class Inner{}}interface I{class Inner{}}class Use<T extends Base&I>{T.Inner field;}",false),
            ("interface A{class Inner{}}interface B{class Inner{}}class Use<T extends A&B>{T.Inner field;}",false),
            ("class Base{static class Inner{}}interface I{class Inner{}}class Use<X extends Base&I,T extends X>{T.Inner field;}",false),
            ("interface A{class Inner{}}interface B{class Inner{}}interface Bound extends A,B{}interface Other{class Inner{}}class Use<T extends Bound&Other>{T.Inner field;}",false),
            ("interface I{class Inner{}}class Base implements I{static class Inner{}}class Use<T extends Base&I>{T.Inner field;}",false),
            ("class Base{private static class Inner{}class Use<T extends Base>{T.Inner field;}}",false),
            ("class Root{public static class Inner{}}class Base extends Root{private static class Inner{}}class Use<T extends Base>{T.Inner field;}",false),
            ("class Base{static class Inner{}}class Use<T extends Base>{T.Inner field;}",true),
            ("class Base{class Inner{}}class Use<T extends Base>{T.Inner field;}",true),
            ("interface Root{class Inner{}}interface A extends Root{}interface B extends Root{}class Use<T extends A&B>{T.Inner field;}",true),
            ("class Base{private static class Inner{}}interface I{class Inner{}}class Use<T extends Base&I>{T.Inner field;}",true),
            ("class Base{static class Inner{static class Leaf{}}}class Use<T extends Base>{T.Inner.Leaf field;}",true),
        ] {
            let dir=directory();let file=dir.join("MemberBounds.java");
            fs::write(&file,format!("{source}public class MemberBounds{{public static void main(String[] args)throws Exception{{System.out.println(Class.forName(\"Use\").getDeclaredFields()[0].getType().getName());}}}}")).unwrap();
            let output=dir.join("rust");let result=rust(&[file.clone()],&output,version);assert_eq!(result.is_ok(),accepted,"{version}: {source}: {result:?}");
            if let Some(home)=home(version){let reference=dir.join("javac");assert_eq!(javac(&home,&[file],&reference,version),accepted,"{source}");if accepted{assert_eq!(run(&home,&output,"MemberBounds"),run(&home,&reference,"MemberBounds"));}}
            fs::remove_dir_all(dir).unwrap();
        }
    }
}

#[test]
fn type_variable_member_types_respect_package_and_protected_access_across_compilations() {
    for version in [8,21] {
        for (field,header,extra,accepted) in [
            ("T.Hidden","","",false),
            ("T.Visible","","",true),
            ("T.Hidden","","interface I{class Hidden{}}",true),
            ("T.Shadow","","",false),
            ("T.Protected","","",false),
            ("T.Protected"," extends pack.Base","",true),
        ] {
            let dir=directory();let library=dir.join("Base.java");let client=dir.join("MemberAccess.java");
            fs::write(&library,r#"package pack;class Grand{public static class Shadow{}}
                public class Base extends Grand{static class Hidden{}public static class Visible{}
                    private static class Shadow{}protected static class Protected{}}
            "#).unwrap();
            let bound=if extra.is_empty(){"pack.Base"}else{"pack.Base&I"};
            fs::write(&client,format!("package other;{extra}class Use<T extends {bound}>{header}{{{field} field;}}public class MemberAccess{{public static void main(String[] args)throws Exception{{System.out.println(Class.forName(\"other.Use\").getDeclaredFields()[0].getType().getName());}}}}")).unwrap();
            let output=dir.join("rust");rust(&[library.clone()],&output,version).unwrap();
            let result=rust(&[client.clone()],&output,version);assert_eq!(result.is_ok(),accepted,"{version} {field} {header} {extra}: {result:?}");
            if let Some(home)=home(version){let reference=dir.join("javac");assert!(javac(&home,&[library],&reference,version));assert_eq!(javac(&home,&[client],&reference,version),accepted);if accepted{assert_eq!(run(&home,&output,"other.MemberAccess"),run(&home,&reference,"other.MemberAccess"));}}
            fs::remove_dir_all(dir).unwrap();
        }
    }
}
