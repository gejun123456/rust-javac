use rusty_javac::{CompilerConfig, compile};
use std::{fs, path::{Path, PathBuf}, process::Command, sync::atomic::{AtomicU64, Ordering}, time::{SystemTime, UNIX_EPOCH}};
static NEXT: AtomicU64 = AtomicU64::new(0);

fn directory() -> PathBuf {
    let stamp=SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let path=std::env::temp_dir().join(format!("rust-capture-{}-{stamp}-{}",std::process::id(),NEXT.fetch_add(1,Ordering::Relaxed)));
    fs::create_dir_all(&path).unwrap();path
}

fn rust(file:&Path, output:&Path, version:u32)->Result<(),Vec<String>> {
    fs::create_dir_all(output).unwrap();
    let mut config=CompilerConfig::new();config.java_version=version;
    config.source_files=vec![file.to_string_lossy().into_owned()];
    config.output_dir=output.to_string_lossy().into_owned();
    config.classpath=vec![output.to_string_lossy().into_owned()];
    compile(config)
}

fn javac(home:&Path,file:&Path,output:&Path,version:u32)->bool {
    fs::create_dir_all(output).unwrap();
    let mut command=Command::new(home.join("bin/javac.exe"));
    command.args(["-encoding","UTF-8","-proc:none"]);
    if version==8 && std::env::var_os("JAVA8_HOME").is_some(){command.args(["-source","8","-target","8"]);}
    else{command.args(["--release",&version.to_string()]);}
    command.arg("-cp").arg(output).arg("-d").arg(output).arg(file).output().unwrap().status.success()
}

#[test]
fn binary_member_constructors_keep_hidden_outer_parameters_across_compilations() {
    for version in [8,21] { for javac_library in [false,true] {
        let dir=directory();let library=dir.join("MemberOwner.java");let client=dir.join("MemberClient.java");
        fs::write(&library,r#"package pack;
            public class MemberOwner {
                public String text="";
                public static class Sup{Sup(Runnable action){action.run();}}
                public class Inner extends Sup {
                    public Inner(){super(()->{text+="A";});}
                    public <T> Inner(T value){super(()->{text+=value;});}
                    public Inner(int... values){super(()->{text+=values.length;});}
                }
                public static class StaticInner {public StaticInner(){}}
            }"#).unwrap();
        fs::write(&client,r#"public class MemberClient extends pack.MemberOwner {
            void test(){new Inner("D");}
            public static void main(String[] args){
                pack.MemberOwner owner=new pack.MemberOwner();
                owner.new Inner();owner.new Inner("B");owner.new Inner(1,2);
                owner.new Inner("C"){};new pack.MemberOwner.StaticInner();
                MemberClient client=new MemberClient();client.test();
                System.out.println(owner.text+":"+client.text);
            }
        }"#).unwrap();
        let output=dir.join("rust");
        let jdk=home(version);
        if javac_library {
            let Some(home)=&jdk else {fs::remove_dir_all(dir).unwrap();continue;};
            assert!(javac(home,&library,&output,version));
        } else {rust(&library,&output,version).unwrap();}
        rust(&client,&output,version).unwrap();
        if let Some(home)=jdk{
            let reference=dir.join("javac");assert!(javac(&home,&library,&reference,version));assert!(javac(&home,&client,&reference,version));
            assert_eq!(run(&home,&output,"MemberClient"),run(&home,&reference,"MemberClient"));
        }
        fs::remove_dir_all(dir).unwrap();
    }}
}

fn home(version:u32)->Option<PathBuf> {
    if version==8 {std::env::var_os("JAVA8_HOME").or_else(||std::env::var_os("JAVA_HOME")).map(PathBuf::from)}
    else{std::env::var_os("JAVA_HOME").map(PathBuf::from)}
}

fn run(home:&Path,output:&Path,class:&str)->Vec<u8> {
    let result=Command::new(home.join("bin/java.exe")).args(["-Xverify:all","-cp"]).arg(output).arg(class).output().unwrap();
    assert!(result.status.success(),"{}",String::from_utf8_lossy(&result.stderr));result.stdout
}

#[test]
fn capture_names_conflict_only_with_user_fields_of_the_same_descriptor() {
    for version in [8,21] { for field in ["int", "Object"] {
        let dir=directory();let file=dir.join("CaptureCollision.java");
        fs::write(&file,format!("public class CaptureCollision{{interface Read{{int get();}}static Read make(final int value){{class Local implements Read{{{field} val$value;public int get(){{return value;}}}}return new Local();}}public static void main(String[] args){{System.out.println(make(7).get());}}}}")).unwrap();
        let accepted=rust(&file,&dir.join("rust"),version).is_ok();assert_eq!(accepted,field=="Object");
        if let Some(home)=home(version){
            let reference=dir.join("javac");assert_eq!(javac(&home,&file,&reference,version),accepted);
            if accepted{assert_eq!(run(&home,&dir.join("rust"),"CaptureCollision"),run(&home,&reference,"CaptureCollision"));}
        }
        fs::remove_dir_all(dir).unwrap();
    }}
}

#[test]
fn local_constructor_source_signatures_are_replaced_before_anonymous_subclass_creation() {
    for version in [8,21] {
        let dir=directory();let file=dir.join("LocalConstructors.java");
        let source=r#"public class LocalConstructors<U>{
            void test(){
                class Local<V>{V value;Local(V value){this.value=value;}<Z>Local(V value,Z ignored){this.value=value;}int number(){return ((Number)value).intValue();}}
                Local<Integer> ordinary=new Local<Integer>(1);
                Local<Integer> first=new Local<Integer>(2){};
                Local<? extends Integer> second=new Local<Integer>(3,""){};
                System.out.println(ordinary.number()+first.number()+second.number());
            }
            public static void main(String[] args){new LocalConstructors<String>().test();}
        }"#;
        let source=if version>=9{source.replace("new Local<Integer>","new Local<>")}else{source.to_owned()};
        fs::write(&file,source).unwrap();let output=dir.join("rust");rust(&file,&output,version).unwrap();
        if let Some(home)=home(version) {
            let reference=dir.join("javac");assert!(javac(&home,&file,&reference,version));
            assert_eq!(run(&home,&output,"LocalConstructors"),run(&home,&reference,"LocalConstructors"));
        }
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn qualified_anonymous_classes_require_denotable_enclosing_arguments() {
    for version in [8,21] {
        for (name,member,call,accepted) in [
            ("wildcard","void test(QualifiedOwner<?> outer){System.out.println(outer.new Inner(){}.value());}","",false),
            ("extends","void test(QualifiedOwner<? extends Number> outer){outer.new Inner(){};}","",false),
            ("super","void test(QualifiedOwner<? super String> outer){outer.new Inner(){};}","",false),
            ("intersection","void test(){make().new Inner(){};}","",false),
            ("shadowed_inference","<Z extends A&B>void test(){make().new Inner(){};}","",false),
            ("ordinary_wildcard","void test(QualifiedOwner<?> outer){System.out.println(outer.new Inner().value());}","new QualifiedOwner<Object>().test(new QualifiedOwner<String>());",true),
            ("raw","void test(QualifiedOwner outer){System.out.println(outer.new Inner(){}.value());}","new QualifiedOwner<Object>().test(new QualifiedOwner());",true),
            ("nested_wildcard","void test(QualifiedOwner<java.util.List<?>> outer){System.out.println(outer.new Inner(){}.value());}","new QualifiedOwner<Object>().test(new QualifiedOwner<java.util.List<?>>());",true),
            ("named_intersection","<Z extends A&B>void test(QualifiedOwner<Z> outer){System.out.println(outer.new Inner(){}.value());}","new QualifiedOwner<Object>().test(new QualifiedOwner<Both>());",true),
            ("explicit_named","<Z extends A&B>void test(){System.out.println(this.<Z>make().new Inner(){}.value());}","new QualifiedOwner<Object>().<Both>test();",true),
            ("inferred_named","<Z extends A&B>void test(Z value){System.out.println(identity(value).new Inner(){}.value());}","new QualifiedOwner<Object>().test(new Both());",true),
            ("single_bound","void test(){System.out.println(one().new Inner(){}.value());}","new QualifiedOwner<Object>().test();",true),
            ("exact_super_object","void test(QualifiedOwner<? super Object> outer){System.out.println(outer.new Inner(){}.value());}","new QualifiedOwner<Object>().test(new QualifiedOwner<Object>());",true),
            ("fixed_superclass","static class Sub<T> extends QualifiedOwner<String>{}void test(Sub<?> outer){System.out.println(outer.new Inner(){}.value());}","new QualifiedOwner<Object>().test(new Sub<Integer>());",true),
            ("raw_superclass","static class Sub<T> extends QualifiedOwner{}void test(Sub<?> outer){System.out.println(outer.new Inner(){}.value());}","new QualifiedOwner<Object>().test(new Sub<Integer>());",true),
        ] {
            let dir=directory();let file=dir.join("QualifiedOwner.java");
            fs::write(&file,format!(r#"public class QualifiedOwner<X>{{
                interface A{{}}interface B{{}}static class Both implements A,B{{}}
                class Inner{{int value(){{return 7;}}}}
                <Z extends A&B>QualifiedOwner<Z> make(){{return new QualifiedOwner<Z>();}}
                <Z extends A>QualifiedOwner<Z> one(){{return new QualifiedOwner<Z>();}}
                <Z extends A&B>QualifiedOwner<Z> identity(Z value){{return new QualifiedOwner<Z>();}}
                {member}
                public static void main(String[] args){{{call}}}
            }}"#)).unwrap();
            let output=dir.join("rust");let result=rust(&file,&output,version);
            assert_eq!(result.is_ok(),accepted,"{version} {name}: {result:?}");
            // JDK8 still accepts the old capture-signature bug and crashes on
            // inferred intersection owners. JDK21 --release 8 supplies the
            // fixed source-level oracle; valid output also runs on JDK8.
            if let Ok(modern)=std::env::var("JAVA_HOME") {
                let reference=dir.join("modern");fs::create_dir_all(&reference).unwrap();
                let reference_result=Command::new(Path::new(&modern).join("bin/javac.exe"))
                    .args(["-proc:none","--release",&version.to_string(),"-d"]).arg(&reference).arg(&file).output().unwrap();
                assert_eq!(reference_result.status.success(),accepted,"{version} {name}: {}",String::from_utf8_lossy(&reference_result.stderr));
                if accepted{assert_eq!(run(Path::new(&modern),&output,"QualifiedOwner"),run(Path::new(&modern),&reference,"QualifiedOwner"));}
            }
            if accepted && let Some(home)=home(version){
                let reference=dir.join("javac");assert!(javac(&home,&file,&reference,version));assert_eq!(run(&home,&output,"QualifiedOwner"),run(&home,&reference,"QualifiedOwner"));
            }
            fs::remove_dir_all(dir).unwrap();
        }
    }
}
