use rusty_javac::{CompilerConfig, compile};
use std::{fs, path::{Path, PathBuf}, process::Command, sync::atomic::{AtomicU64, Ordering}, time::{SystemTime, UNIX_EPOCH}};
static NEXT: AtomicU64 = AtomicU64::new(0);

fn directory() -> PathBuf {
    let stamp=SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let path=std::env::temp_dir().join(format!("rust-value-{}-{stamp}-{}",std::process::id(),NEXT.fetch_add(1,Ordering::Relaxed)));
    fs::create_dir_all(&path).unwrap();path
}

fn rust(sources:&[PathBuf], output:&Path, version:u32)->Result<(),Vec<String>> {
    fs::create_dir_all(output).unwrap();
    let mut config=CompilerConfig::new();config.java_version=version;
    config.source_files=sources.iter().map(|p|p.to_string_lossy().into_owned()).collect();
    config.output_dir=output.to_string_lossy().into_owned();
    config.classpath=vec![output.to_string_lossy().into_owned()];compile(config)
}

fn javac(home:&Path,sources:&[PathBuf],output:&Path,version:u32)->bool {
    fs::create_dir_all(output).unwrap();
    Command::new(home.join("bin/javac.exe")).args(["-encoding","UTF-8","-proc:none","--release",&version.to_string(),"-cp"])
        .arg(output).arg("-d").arg(output).args(sources).output().unwrap().status.success()
}

fn run(home:&Path,output:&Path,class:&str)->Vec<u8> {
    let result=Command::new(home.join("bin/java.exe")).args(["-Xverify:all","-cp"]).arg(output).arg(class).output().unwrap();
    assert!(result.status.success(),"{}",String::from_utf8_lossy(&result.stderr));result.stdout
}

fn compare(class:&str,source:&str) {
    for version in [8,21] {
        let dir=directory();let file=dir.join(format!("{class}.java"));fs::write(&file,source).unwrap();
        let output=dir.join("rust");rust(&[file.clone()],&output,version).unwrap();
        if let Ok(home)=std::env::var("JAVA_HOME") {
            let home=Path::new(&home);let reference=dir.join("javac");
            assert!(javac(home,&[file],&reference,version));assert_eq!(run(home,&output,class),run(home,&reference,class));
        }
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn string_compound_assignment_accepts_reference_supertypes_and_evaluates_places_once() {
    compare("ReferenceConcat",r#"
public class ReferenceConcat {
    Object field=5;static int calls;
    static ReferenceConcat holder=new ReferenceConcat();
    static ReferenceConcat get(){calls++;return holder;}
    public static void main(String[] args){
        Object value="Hello ";value+="World!";
        CharSequence sequence="a";sequence+="b";
        java.io.Serializable serial="c";serial+="d";
        Comparable<?> comparable="e";comparable+="f";
        Object absent=null;absent+="!";
        Object[] array={7};int index=0;array[index++]+="g";
        Object result=(get().field+="h");
        System.out.println(value+":"+sequence+":"+serial+":"+comparable+":"+absent);
        System.out.println(array[0]+":"+index+":"+result+":"+calls);
    }
}
"#);
}

#[test]
fn explicit_reference_cast_checks_the_final_target_without_an_intermediate_generic_cast() {
    compare("FinalCast",r#"
import java.util.*;
public class FinalCast {
    interface Foo{}
    public static void main(String[] args){
        Date date=new Date(123L);List<Date> dates=new ArrayList<Date>();dates.add(date);
        List<Foo> wrong=(List<Foo>)(List<?>)dates;
        List<Integer> indices=Arrays.asList(0);
        System.out.println(((Date)(wrong.get(indices.get(0)))).getTime());
        System.out.println(((Object)wrong.get(0))==date);
        wrong.get(0);System.out.println("discarded Foo");
        try{Foo x=(Foo)wrong.get(0);throw new Error();}catch(ClassCastException expected){System.out.println("explicit Foo");}
        try{Foo x=wrong.get(0);throw new Error();}catch(ClassCastException expected){System.out.println("implicit Foo");}
        System.out.println((int)indices.get(0));
        System.out.println((Object)Integer.parseInt("12"));
    }
}
"#);
}

#[test]
fn empty_protected_regions_do_not_duplicate_nested_finally_blocks() {
    let mut nested="count++;".to_owned();
    for _ in 0..22 {nested=format!("try{{}}finally{{{nested}}}");}
    compare("EmptyFinally",&format!("public class EmptyFinally{{static int count;public static void main(String[] args){{{nested}System.out.println(count);}}}}"));
}

#[test]
fn static_symbols_retain_qualifying_types_across_separate_compilation() {
    for version in [8,21] {
        let dir=directory();let first=dir.join("T1.java");let third=dir.join("T3.java");let second=dir.join("T2.java");
        fs::write(&first,"class T1 {static String f(){return \"base\";}static String value=\"base\";} class T2 extends T1 {}").unwrap();
        fs::write(&third,r#"public class T3 extends T2 {
            static class Nested {static void show(){System.out.println(f()+":"+value);}}
            void parent(){System.out.println(super.f()+":"+super.value);}
            public static void main(String[] args){
                System.out.println(f()+":"+value+":"+T1.f()+":"+T1.value+":"+T2.f()+":"+T2.value);
                T1 base=new T3();System.out.println(base.f()+":"+base.value);
                new T3().parent();Nested.show();
            }}"#).unwrap();
        let sources=[first,third];let output=dir.join("rust");rust(&sources,&output,version).unwrap();
        fs::write(&second,"class T2 extends T1 {static String f(){return \"new\";}static String value=\"new\";}").unwrap();
        rust(&[second.clone()],&output,version).unwrap();
        if let Ok(home)=std::env::var("JAVA_HOME") {
            let home=Path::new(&home);let reference=dir.join("javac");
            assert!(javac(home,&sources,&reference,version));assert!(javac(home,&[second],&reference,version));
            assert_eq!(run(home,&output,"T3"),run(home,&reference,"T3"));
        }
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn compound_string_casts_and_synchronized_classes_still_reject_invalid_sources() {
    for source in ["synchronized class Invalid {}","class Invalid {void f(){int x=0;x+=\"x\";}}","class Invalid {void f(){StringBuilder x=new StringBuilder();x+=\"x\";}}"] {
        let dir=directory();let file=dir.join("Invalid.java");fs::write(&file,source).unwrap();
        assert!(rust(&[file.clone()],&dir.join("rust"),21).is_err(),"accepted {source}");
        if let Ok(home)=std::env::var("JAVA_HOME") {assert!(!javac(Path::new(&home),&[file],&dir.join("javac"),21));}
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn nested_calls_restore_their_own_line_and_else_uses_its_first_statement() {
    compare("CallLines",r#"public class CallLines {
    static CallLines nest(CallLines...args){
        System.out.println(new Exception().getStackTrace()[1].getLineNumber());return new CallLines();
    }
    static void branch(){System.out.println(new Exception().getStackTrace()[1].getLineNumber());}
    public static void main(String[] args){
        CallLines value=nest();
        nest(nest(),
            nest(),
            nest(nest()));
        if(args.length>0){
            branch();
        }else{
            branch();
        }
        value
            .nest
            (
                nest()
            );
        nest
            (
                nest()
            );
    }
}
"#);
}

#[test]
fn named_array_dimensions_survive_member_predeclaration_and_outer_capture() {
    compare("DeclaratorArrays",r#"public class DeclaratorArrays {
    public int scalar=1, values[]={1}, matrix[][]={{2}};
    private int[] shared={1}, extra[]={ {3} };
    class Inner {
        int check(){
            values[0]+=values[0]+=1;
            shared[0]+=shared[0]+=1;
            matrix[0][0]+=extra[0][0];
            return values[0]*100+shared[0]*10+matrix[0][0]+scalar;
        }
    }
    public static void main(String[] args){
        DeclaratorArrays outer=new DeclaratorArrays();
        System.out.println(outer.new Inner().check());
        System.out.println(outer.values[0]+":"+outer.matrix[0][0]+":"+outer.shared[0]+":"+outer.extra[0][0]);
    }
}
"#);
}

#[test]
fn eliminated_local_types_do_not_leave_class_files_but_are_still_validated() {
    let source=r#"public class DeadTypes {
    static class Member{}
    static Runnable skipped=false?new Runnable(){public void run(){}}:null;
    public static void main(String[] args){
        final boolean never=false;
        if(never){
            class Dead {class Child{}}
            Runnable ignored=new Runnable(){public void run(){}};
        }
        class Live {class Child{}}
        if(true){class Kept{}}
        System.out.println("alive");
    }
}"#;
    for version in [8,21] {
        let dir=directory();let file=dir.join("DeadTypes.java");fs::write(&file,source).unwrap();
        let output=dir.join("rust");rust(&[file.clone()],&output,version).unwrap();
        if let Ok(home)=std::env::var("JAVA_HOME") {
            let home=Path::new(&home);let reference=dir.join("javac");
            assert!(javac(home,&[file.clone()],&reference,version));
            assert_eq!(run(home,&output,"DeadTypes"),run(home,&reference,"DeadTypes"));
            let inventory=|path:&Path| {
                let mut names=fs::read_dir(path).unwrap().map(|entry|entry.unwrap().file_name()).collect::<Vec<_>>();
                names.sort();names
            };
            assert_eq!(inventory(&output),inventory(&reference));
            fs::write(&file,"class DeadTypes {void test(){if(false){class Invalid{void run(){missing();}}}}}").unwrap();
            assert!(rust(&[file.clone()],&dir.join("invalid-rust"),version).is_err());
            assert!(!javac(home,&[file],&dir.join("invalid-javac"),version));
        }
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn enhanced_for_variables_start_after_the_source_and_end_after_the_loop() {
    compare("ForEachScope",r#"public class ForEachScope {
    int[] a={2,3};Iterable<Integer> b=java.util.Arrays.asList(4,5);
    void test(){
        for(int a:a){System.out.println(a);}
        System.out.println(a.length);
        for(Integer b:b){System.out.println(b);}
        System.out.println(b.iterator().next());
        outer:for(int a:a){if(a==2)continue outer;System.out.println(a);}
        System.out.println(a.length);
        outer:for(Integer b:b){if(b==4)continue outer;System.out.println(b);}
        System.out.println(b.iterator().next());
    }
    public static void main(String[] args){new ForEachScope().test();}
}
"#);
}

#[test]
fn constructor_argument_closures_require_available_lexical_instances() {
    let invalid=[
        "class BeforeInstance {static class Base{Base(Object o){}}static class Outer{class Inner{}}static class Bug extends Base{int x;Bug(){super(new Outer().new Inner(){int get(){return x;}});}}}",
        "class BeforeInstance {static class Base{Base(Object o){}}static class Outer{class Inner{}}static class Bug extends Base{int get(){return 1;}Bug(){super(new Outer().new Inner(){int test(){return get();}});}}}",
        "class BeforeInstance {static class Base{Base(Object o){}}static class Bug extends Base{int x;Bug(){super(new Object(){int get(){return Bug.this.x;}});}}}",
        "class BeforeInstance {BeforeInstance(Object o){}class Middle extends BeforeInstance{Middle(int i){super(null);}Middle(){super(new Middle(1));}}}",
        "class BeforeInstance {interface T{int f=1;}interface T1 extends T{}class X implements T1{int i=T1.super.f;}}",
        "class BeforeInstance {int x;static class Nested{int get(){return BeforeInstance.this.x;}}}",
    ];
    for source in invalid {
        for version in [8,21] {
            let dir=directory();let file=dir.join("BeforeInstance.java");fs::write(&file,source).unwrap();
            assert!(rust(&[file.clone()],&dir.join("rust"),version).is_err(),"Rust accepted {source}");
            if let Ok(home)=std::env::var("JAVA_HOME") {assert!(!javac(Path::new(&home),&[file],&dir.join("javac"),version),"javac accepted {source}");}
            fs::remove_dir_all(dir).unwrap();
        }
    }
}

#[test]
fn initialized_outer_instances_and_interface_super_default_calls_remain_usable() {
    compare("AvailableInstances",r#"public class AvailableInstances {
    interface T{int VALUE=9;default int value(){return VALUE;}}
    interface T1 extends T{}
    static class X implements T1 {
        int get(){java.util.function.IntSupplier fn=T1.super::value;return fn.getAsInt()+T1.super.value();}
    }
    static class Outer {
        int value=7;
        class Base{Base(Object ignored){}}
        class Middle extends Base {
            Middle(){super(new Object(){int get(){return Outer.this.value;}});}
        }
    }
    static class Parent {
        Parent(Object o){}
        class Child extends Parent {
            Child(int i){super(null);}
            Child(){super(Parent.this.new Child(1));}
        }
    }
    public static void main(String[] args){
        Outer outer=new Outer();outer.new Middle();
        Parent parent=new Parent(null);parent.new Child();
        System.out.println(new X().get()+":"+T1.VALUE);
    }
}
"#);
}

#[test]
fn method_local_classes_keep_the_instance_of_their_lexical_declaration() {
    compare("LocalOuter",r#"public class LocalOuter {
    boolean correct(){return true;}
    void check(){
        class First {
            First(){if(!correct())throw new Error("constructor receiver");}
            void check(){if(!correct())throw new Error("method receiver");}
        }
        class Second extends LocalOuter {
            boolean correct(){return false;}
            void check(){
                new First().check();
                new First(){void check(){super.check();}}.check();
            }
        }
        new Second().check();
    }
    public static void main(String[] args){new LocalOuter().check();System.out.println("lexical outer");}
}
"#);
}

#[test]
fn private_fields_are_not_inherited_and_do_not_reveal_hidden_ancestor_fields() {
    compare("HiddenPrivate",r#"public class HiddenPrivate {
    static int init;public int i=++init;
    class One extends HiddenPrivate {private Object i;}
    class Two extends One {
        Two(){HiddenPrivate.this.super();}
        int j=i;int k=((HiddenPrivate)this).i;Object l=super.i;
        void bump(){(i)+=4;}
    }
    public static void main(String[] args){
        HiddenPrivate outer=new HiddenPrivate();Two value=outer.new Two();value.bump();
        System.out.println(value.j+":"+value.k+":"+value.l+":"+outer.i);
    }
}
"#);
}

#[test]
fn field_inheritance_obeys_package_boundaries_and_reports_distinct_declarations() {
    for version in [8,21] {
        for visibility in ["", "protected "] {
            let dir=directory();let parent=dir.join("Parent.java");let child=dir.join("Child.java");
            fs::write(&parent,format!("package first;public class Parent{{{visibility}int i=3;}}")).unwrap();
            fs::write(&child,"package second;interface Values{int i=11;}public class Child extends first.Parent implements Values{public static void main(String[] args){System.out.println(new Child().get());}int get(){return i;}}").unwrap();
            let files=[parent,child];let result=rust(&files,&dir.join("rust"),version);
            assert_eq!(result.is_ok(),visibility.is_empty(),"{result:?}");
            if let Ok(home)=std::env::var("JAVA_HOME") {
                let home=Path::new(&home);assert_eq!(javac(home,&files,&dir.join("javac"),version),visibility.is_empty());
                if result.is_ok(){assert_eq!(run(home,&dir.join("rust"),"second.Child"),run(home,&dir.join("javac"),"second.Child"));}
            }
            fs::remove_dir_all(dir).unwrap();
        }
    }
}

#[test]
fn inaccessible_constructors_reject_new_and_constructor_references_after_overload_selection() {
    let expressions=["new Other(1)","Other::new"];
    let constructors=["private Other(int n){}", "private Other(int n){} Other(String s){}", "Other(String s){} private Other(int n){}", "private Other(int[] n){} Other(String s){} private Other(int n){}"];
    for expression in expressions {
        for constructors in constructors {
            let ty=if expression.ends_with("::new"){"Factory"}else{"Other"};
            let source=format!("class ConstructorAccess{{{ty} value={expression};}}interface Factory{{Other make(int n);}}class Other{{{constructors}}}");
            for version in [8,21] {
                let dir=directory();let file=dir.join("ConstructorAccess.java");fs::write(&file,&source).unwrap();
                assert!(rust(&[file.clone()],&dir.join("rust"),version).is_err(),"{source}");
                if let Ok(home)=std::env::var("JAVA_HOME"){assert!(!javac(Path::new(&home),&[file],&dir.join("javac"),version));}
                fs::remove_dir_all(dir).unwrap();
            }
        }
    }
}

#[test]
fn private_constructors_remain_accessible_across_their_own_nest() {
    compare("NestConstructors",r#"public class NestConstructors {
    interface Factory{Item make(int n);}
    static class Item {int n;private Item(int n){this.n=n;}}
    static class Maker {Item make(){return new Item(3);}Factory reference(){return Item::new;}}
    public static void main(String[] args){Maker maker=new Maker();System.out.println(maker.make().n+":"+maker.reference().make(4).n);}
}
"#);
}

#[test]
fn protected_constructors_across_packages_allow_super_and_anonymous_subclasses() {
    for version in [8,21] {
        for expression in ["new first.Parent(3)","first.Parent::new","new first.Parent(3){}"] {
            let dir=directory();let parent=dir.join("Parent.java");let child=dir.join("Access.java");
            fs::write(&parent,"package first;public class Parent{public int n;protected Parent(int n){this.n=n;}}").unwrap();
            let reference=expression.ends_with("::new");
            let ty=if reference{"Factory"}else{"first.Parent"};
            let source=format!("package second;interface Factory{{first.Parent make(int n);}}public class Access extends first.Parent{{Access(){{super(2);}}{ty} make(){{return {expression};}}public static void main(String[] args){{System.out.println(new Access().make().n);}}}}");
            let source=if reference{source.replace("new Access().make().n","new Access().make().make(3).n")}else{source};
            fs::write(&child,source).unwrap();let files=[parent,child];
            let valid=expression.ends_with("{}");let result=rust(&files,&dir.join("rust"),version);
            assert_eq!(result.is_ok(),valid,"{result:?}: {expression}");
            if let Ok(home)=std::env::var("JAVA_HOME") {
                let home=Path::new(&home);assert_eq!(javac(home,&files,&dir.join("javac"),version),valid);
                if valid{assert_eq!(run(home,&dir.join("rust"),"second.Access"),run(home,&dir.join("javac"),"second.Access"));}
            }
            fs::remove_dir_all(dir).unwrap();
        }
    }
}

#[test]
fn private_outer_fields_remain_available_before_subclass_constructor_calls() {
    compare("PrivateBefore",r#"public class PrivateBefore {
    private int value=7;int received;
    PrivateBefore(){}PrivateBefore(int n){received=n;}
    class Sub extends PrivateBefore {Sub(){super(value);}}
    private static int code=9;
    static class Middle extends PrivateBefore {private int code;}
    class Last extends Middle {int result;Last(){this(code);}Last(int n){result=n;}}
    public static void main(String[] args){PrivateBefore outer=new PrivateBefore();System.out.println(outer.new Sub().received+":"+outer.new Last().result);}
}
"#);
}

#[test]
fn inaccessible_receivers_members_and_expanded_varargs_are_rejected() {
    let statements=[
        "new pack.AccessApi().secret().greet();",
        "new pack.AccessApi().secret().toString();",
        "int n=new pack.AccessApi().secret().n;",
        "int n=new pack.AccessApi().secrets().length;",
        "int n=new pack.AccessApi().privateValue;",
        "int n=pack.AccessApi.packageValue;",
        "Runnable fn=new pack.AccessApi()::hidden;",
        "new pack.AccessApi.Factory<>(){};",
        "new pack.AccessApi().varargs();",
    ];
    for statement in statements {
        for version in [8,21] {
            // Anonymous diamond is a Java 9 feature; the other cases cover 8 too.
            if version==8 && statement.contains("<>(){}") {continue;}
            let dir=directory();let api=dir.join("AccessApi.java");let client=dir.join("ReceiverAccess.java");
            fs::write(&api,"package pack;class Secret{public int n;public void greet(){}}public class AccessApi{private int privateValue;static int packageValue;public Secret secret(){return new Secret();}public Secret[] secrets(){return null;}void hidden(){}static class Hidden{}public void varargs(Hidden...args){}public static class Factory<T>{public Factory(Hidden...args){}}}").unwrap();
            fs::write(&client,format!("class ReceiverAccess{{void test(){{{statement}}}}}")).unwrap();let files=[api,client];
            assert!(rust(&files,&dir.join("rust"),version).is_err(),"accepted {statement}");
            if let Ok(home)=std::env::var("JAVA_HOME"){assert!(!javac(Path::new(&home),&files,&dir.join("javac"),version),"javac accepted {statement}");}
            fs::remove_dir_all(dir).unwrap();
        }
    }
}

#[test]
fn public_members_inherited_from_inaccessible_classes_remain_callable() {
    for version in [8,21] {
        let dir=directory();let api=dir.join("Visible.java");let client=dir.join("PublicInherited.java");
        fs::write(&api,"package pack;interface HiddenFace{default int extra(){return 5;}}class Hidden{public int n=3;public int get(){return n;}public void run(){System.out.println(n);}}public class Visible extends Hidden implements HiddenFace{}").unwrap();
        fs::write(&client,"public class PublicInherited{public static void main(String[] args){pack.Visible value=new pack.Visible();System.out.println(value.get());value.n+=4;Runnable fn=value::run;fn.run();System.out.println(value.n);java.util.function.IntSupplier extra=value::extra;System.out.println(value.extra()+extra.getAsInt());}}").unwrap();
        let files=[api,client];rust(&files,&dir.join("rust"),version).unwrap();
        if let Ok(home)=std::env::var("JAVA_HOME"){let home=Path::new(&home);assert!(javac(home,&files,&dir.join("javac"),version));assert_eq!(run(home,&dir.join("rust"),"PublicInherited"),run(home,&dir.join("javac"),"PublicInherited"));}
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn member_reference_adapters_follow_javac_varargs_type_access_rules() {
    for version in [8,21] {
        let dir=directory();let api=dir.join("Api.java");let client=dir.join("ReferenceAccess.java");
        fs::write(&api,"package pack;public class Api{static class Hidden{}public void varargs(Hidden...args){}public static class Factory<T>{public Factory(Hidden...args){}}}").unwrap();
        fs::write(&client,"class ReferenceAccess{Runnable fn=new pack.Api()::varargs;java.util.function.Supplier<pack.Api.Factory<Object>> factory=pack.Api.Factory<Object>::new;}").unwrap();
        let files=[api,client];rust(&files,&dir.join("rust"),version).unwrap();
        if let Ok(home)=std::env::var("JAVA_HOME"){assert!(javac(Path::new(&home),&files,&dir.join("javac"),version));}
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn super_values_and_invalid_qualifying_instances_are_rejected() {
    let invalid=[
        "class QualifierBad{class Base{}class Child extends Base{class Nested{void test(){System.out.println(Child.super);}}}}",
        "class QualifierBad{void test(){System.out.println(super);}}",
        "class QualifierBad{class Inner{}Object field=null.new Inner();}",
        "class QualifierBad{class Inner{}Object test(Inner[] values){return values.new Inner();}}",
        "class QualifierBad{class Inner{}Object test(Object value){return value.new Inner();}}",
        "class QualifierBad{class Inner{}class Child extends Inner{Child(){null.super();}}}",
        "class QualifierBad{static class Nested{}Object test(QualifierBad value){return value.new Nested();}}",
        "class QualifierBad{class Inner{static class Child extends Inner{}}}",
        "class QualifierBad{class Inner{}class Child extends Inner{Child(Object value){value.super();}}}",
    ];
    for source in invalid {
        for version in [8,21] {
            let dir=directory();let file=dir.join("QualifierBad.java");fs::write(&file,source).unwrap();
            assert!(rust(&[file.clone()],&dir.join("rust"),version).is_err(),"accepted {source}");
            if let Ok(home)=std::env::var("JAVA_HOME"){assert!(!javac(Path::new(&home),&[file],&dir.join("javac"),version),"javac accepted {source}");}
            fs::remove_dir_all(dir).unwrap();
        }
    }
}

#[test]
fn initialized_qualifiers_and_local_anonymous_super_arguments_verify_and_run() {
    compare("QualifierGood",r#"public class QualifierGood {
    QualifierGood(){}QualifierGood(Object argument){}
    class Inner{}
    static class Child extends Inner{Child(QualifierGood value){value.super();}}
    class NullChild extends Inner{NullChild(){((QualifierGood)null).super();}}
    void local(){
        class One extends QualifierGood{}
        class Two extends QualifierGood{Two(){super(new One(){{new One();}});}}
        new Two();System.out.println("local anonymous");
    }
    public static void main(String[] args){
        QualifierGood value=new QualifierGood();new Child(value);value.local();
        try{value.new NullChild();throw new Error();}catch(NullPointerException expected){System.out.println("null super");}
        try{((QualifierGood)null).new Inner();throw new Error();}catch(NullPointerException expected){System.out.println("null new");}
    }
}
"#);
}

#[test]
fn protected_field_candidates_are_filtered_for_the_qualifier_before_ambiguity() {
    for version in [8,21] {
        let dir=directory();let parent=dir.join("Visible.java");let child=dir.join("FieldSite.java");
        fs::write(&parent,"package pack;class Base{protected int i=7;}interface Values{int i=11;}public class Visible extends Base implements Values{}").unwrap();
        fs::write(&child,"public class FieldSite extends pack.Visible{int result=pack.Visible.i;public static void main(String[] args){System.out.println(new FieldSite().result);}}").unwrap();
        let files=[parent,child.clone()];rust(&files,&dir.join("rust"),version).unwrap();
        if let Ok(home)=std::env::var("JAVA_HOME") {
            let home=Path::new(&home);assert!(javac(home,&files,&dir.join("javac"),version));assert_eq!(run(home,&dir.join("rust"),"FieldSite"),run(home,&dir.join("javac"),"FieldSite"));
            fs::write(&child,"public class FieldSite extends pack.Visible{int test(){return i;}}").unwrap();
            assert!(rust(&files,&dir.join("bad-rust"),version).is_err());assert!(!javac(home,&files,&dir.join("bad-javac"),version));
            fs::write(&child,"public class FieldSite extends pack.Visible{int test(){return super.i;}}").unwrap();
            assert!(rust(&files,&dir.join("super-rust"),version).is_err());assert!(!javac(home,&files,&dir.join("super-javac"),version));
            fs::write(&child,"public class FieldSite extends pack.Visible{void test(){pack.Visible.i=3;}}").unwrap();
            assert!(rust(&files,&dir.join("final-rust"),version).is_err());assert!(!javac(home,&files,&dir.join("final-javac"),version));
        }
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn static_imports_keep_accessible_qualifiers_of_hidden_declaring_types() {
    for version in [8,21] {
        let dir=directory();let parent=dir.join("Visible.java");let client=dir.join("ImportSite.java");
        fs::write(&parent,"package pack;class Hidden{public static int value=3;public static int get(){return value;}}public class Visible extends Hidden{}").unwrap();
        fs::write(&client,r#"import static pack.Visible.value;import static pack.Visible.get;import static java.util.zip.ZipFile.ENDSIG;public class ImportSite{public static void main(String[] args){value+=4;System.out.println(get()+":"+value+":"+ENDSIG);}}"#).unwrap();
        let files=[parent,client];rust(&files,&dir.join("rust"),version).unwrap();
        if let Ok(home)=std::env::var("JAVA_HOME"){let home=Path::new(&home);assert!(javac(home,&files,&dir.join("javac"),version));assert_eq!(run(home,&dir.join("rust"),"ImportSite"),run(home,&dir.join("javac"),"ImportSite"));}
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn enum_mapping_initialization_precedes_selector_evaluation() {
    compare("EnumInitialization",r#"enum ExternalEnum {
    FIRST,SECOND;static{System.out.print("enum ");}
}
public class EnumInitialization {
    static ExternalEnum select(){System.out.print("selector ");return null;}
    static int test(){switch(select()){case FIRST:return 1;case SECOND:return 2;default:return 0;}}
    public static void main(String[] args){try{test();throw new Error();}catch(NullPointerException expected){System.out.println("null");}}
}
"#);
}

#[test]
fn enum_maps_survive_constant_reordering_and_removal_without_extra_owned_enum_caches() {
    for version in [8,21] {
        let dir=directory();let color=dir.join("Color.java");let caller=dir.join("EnumBinary.java");
        fs::write(&color,"public enum Color{FIRST,SECOND}").unwrap();
        fs::write(&caller,r#"public class EnumBinary {
            static Object marker=new Object(){};
            enum Local{LEFT,RIGHT}
            static class Secret{private Secret(){}}
            static class Maker{Secret make(){return new Secret();}}
            static int external(Color value){switch(value){case FIRST:return 1;case SECOND:return 2;default:return 0;}}
            static int owned(Local value){switch(value){case LEFT:return 9;default:return 8;}}
            public static void main(String[] args){new Maker().make();for(Color value:Color.values())System.out.print(external(value)+" ");System.out.println(owned(Local.LEFT));}
        }"#).unwrap();
        let files=[color.clone(),caller];let output=dir.join("rust");rust(&files,&output,version).unwrap();
        if let Ok(home)=std::env::var("JAVA_HOME") {
            let home=Path::new(&home);let reference=dir.join("javac");assert!(javac(home,&files,&reference,version));
            let inventory=|path:&Path|{let mut files=fs::read_dir(path).unwrap().map(|entry|entry.unwrap().file_name()).collect::<Vec<_>>();files.sort();files};
            assert_eq!(inventory(&output),inventory(&reference));assert_eq!(run(home,&output,"EnumBinary"),run(home,&reference,"EnumBinary"));
            for constants in ["SECOND,FIRST,THIRD", "FIRST"] {
                fs::write(&color,format!("public enum Color{{{constants}}}")).unwrap();
                rust(&[color.clone()],&output,version).unwrap();assert!(javac(home,&[color.clone()],&reference,version));
                assert_eq!(run(home,&output,"EnumBinary"),run(home,&reference,"EnumBinary"));
            }
        }
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn switches_on_owned_enums_work_during_enum_initialization() {
    compare("EnumDuringInitialization",r#"public class EnumDuringInitialization {
        enum Value {
            FIRST(java.math.RoundingMode.CEILING),SECOND(java.math.RoundingMode.FLOOR);
            Value(java.math.RoundingMode mode){switch(mode){case CEILING:case FLOOR:break;default:throw new Error();}}
            int number(){switch(this){case FIRST:return 1;default:return 2;}}
        }
        enum Other {ITEM(Value.FIRST);Other(Value value){switch(value){default:break;}}}
        public static void main(String[] args){Other.values();for(Value value:Value.values())System.out.println(value.number());}
    }
"#);
}

#[test]
fn enum_constant_specific_subclasses_use_their_base_enum_mapping() {
    compare("EnumConstantBody",r#"public class EnumConstantBody {
        enum Value {
            FIRST {int number(){switch((Value)this){case FIRST:return 4;default:return 0;}}},
            SECOND {int number(){return 5;}};
            abstract int number();
        }
        public static void main(String[] args){for(Value value:Value.values())System.out.println(value.number());}
    }
"#);
}

#[test]
fn local_members_are_declared_before_constructor_bodies_and_inherited_type_uses() {
    compare("ScopedMembers",r#"public class ScopedMembers {
        void test(final int value) throws Exception {
            class Local {
                Local() throws Exception { new Inside().check(); }
                class Inside { void check() throws Exception { if(value!=888)throw new Exception(); } }
            }
            class Derived extends Local { Inside field; Derived() throws Exception{} }
            new Derived();
            System.out.println(value);
        }
        public static void main(String[] args)throws Exception {new ScopedMembers().test(888);}
    }
"#);
}

#[test]
fn capture_fields_avoid_user_declared_synthetic_looking_names() {
    compare("CaptureFieldNames",r#"public class CaptureFieldNames {
        interface Result {int first();int second();}
        static Result make(final int first,final int second) {
            class Local implements Result {
                Object val$first=null,val$first$=null,val$second=null;
                public int first(){if(val$first!=null||val$first$!=null)throw new Error();return first;}
                public int second(){if(val$second!=null)throw new Error();return second;}
            }
            return new Local();
        }
        public static void main(String[] args){Result result=make(3,7);System.out.println(result.first()+":"+result.second());}
    }
"#);
}

#[test]
fn anonymous_member_types_are_declared_before_annotation_values() {
    compare("AnonymousAnnotation",r#"public class AnonymousAnnotation {
        @interface Label {String value();}
        void test(){Object value=new Object(){@Label(Nested.ID)class Nested{static final String ID="B";}};}
        public static void main(String[] args){new AnonymousAnnotation().test();System.out.println("annotation");}
    }
"#);
}

#[test]
fn class_members_and_method_locals_shadow_at_their_own_lexical_boundaries() {
    compare("TypeBoundaries",r#"public class TypeBoundaries {
        class Item {int number(){return 1;}}
        void test(){
            class Item {int number(){return 2;}}
            System.out.println(new Item().number());
            new Object(){class Item {int number(){return 3;}}{System.out.println(new Item().number());}};
            new Object(){{System.out.println(new Item().number());}};
        }
        public static void main(String[] args){new TypeBoundaries().test();}
    }
"#);
}

#[test]
fn source_member_signatures_follow_inherited_type_names_before_bodies() {
    compare("SourceMemberTypes",r#"class Ancestor {
        static class Inner {int value=7;}
    }
    class Child extends Ancestor {static class Sub extends Inner {}}
    public class SourceMemberTypes {
        static Child.Inner identity(Child.Inner value){return value;}
        public static void main(String[] args){System.out.println(identity(new Child.Sub()).value);}
    }
"#);
}

#[test]
fn anonymous_constructor_throws_include_escaping_initializers_and_super_calls() {
    compare("InitializerThrows",r#"import java.io.IOException;
    public class InitializerThrows {
        static class Base {Base()throws ClassNotFoundException{}}
        static class Both {
            Both()throws Exception{}Both(int ignored)throws IOException{}
            int value=call();{if(value==0)throw new IOException();}
        }
        static int call() throws IOException {if(false)throw new IOException();return 3;}
        static Base make() throws Exception {
            return new Base(){int value=call();{if(value==0)throw new java.sql.SQLException();}};
        }
        public static void main(String[] args)throws Exception {
            new Both();new Both(0);
            Object value=make();java.lang.reflect.Constructor<?> ctor=value.getClass().getDeclaredConstructors()[0];
            java.util.List<String> names=new java.util.ArrayList<>();
            for(Class<?> type:ctor.getExceptionTypes())names.add(type.getName());
            java.util.Collections.sort(names);System.out.println(names);
            try{new Object(){{if(args.length==0)throw new IOException();}};throw new Error();}
            catch(IOException expected){System.out.println("caught");}
        }
    }
"#);
}

#[test]
fn checked_initializer_throws_are_checked_at_creation_and_named_default_constructors() {
    for source in [
        "class InitializerBad{void test(){new Object(){{if(System.nanoTime()>0)throw new java.io.IOException();}};}}",
        "class InitializerBad{static class Base{Base()throws Exception{}}void test()throws Exception{class Child extends Base{}new Child();}}",
        "class InitializerBad{static class Base{Base()throws Exception{}}static class Child extends Base{}}",
        "class InitializerBad{InitializerBad()throws Exception{}int value=call();static int call()throws java.io.IOException{return 3;}InitializerBad(int x){}}",
    ] {
        for version in [8,21] {
            let dir=directory();let file=dir.join("InitializerBad.java");fs::write(&file,source).unwrap();
            assert!(rust(&[file.clone()],&dir.join("rust"),version).is_err(),"accepted {source}");
            if let Ok(home)=std::env::var("JAVA_HOME"){assert!(!javac(Path::new(&home),&[file],&dir.join("javac"),version));}
            fs::remove_dir_all(dir).unwrap();
        }
    }
}

#[test]
fn unicode_escape_eligibility_tracks_translated_backslashes_once() {
    compare("UnicodeEligibility",r#"public class UnicodeEligibility {
        public static void main(String[] args){
            String[] values={"\\u005C]","\u005C\\\u005C]","\u005C\\u005C\]","\\\u005C\u005C]","\uD83D\uDE00"};
            for(String value:values)System.out.println(value);
        }
    }
"#);
}

#[test]
fn interface_assertion_state_is_frozen_and_shares_its_cache_with_enum_maps() {
    for version in [8,21] {
        let dir=directory();let file=dir.join("InterfaceAssertion.java");
        fs::write(&file,r#"enum Foreign {FIRST,SECOND}
        public interface InterfaceAssertion {
            default int number(Foreign value){assert false:"enabled";switch(value){case FIRST:return 3;default:return 7;}}
            interface Nested {default void check(){assert false:"nested";}}
            public static void main(String[] args){
                boolean initial=false;assert initial=true;
                ClassLoader loader=InterfaceAssertion.class.getClassLoader();
                loader.setClassAssertionStatus(InterfaceAssertion.class.getName(),!initial);
                try{System.out.println(new InterfaceAssertion(){}.number(Foreign.FIRST));}catch(AssertionError expected){System.out.println("enabled");}
                try{new Nested(){}.check();}catch(AssertionError expected){System.out.println("nested");}
                System.out.println("frozen:"+initial);
            }
        }
"#).unwrap();
        let output=dir.join("rust");rust(&[file.clone()],&output,version).unwrap();
        if let Ok(home)=std::env::var("JAVA_HOME") {
            let home=Path::new(&home);let reference=dir.join("javac");assert!(javac(home,&[file],&reference,version));
            let inventory=|path:&Path|{let mut files=fs::read_dir(path).unwrap().map(|entry|entry.unwrap().file_name()).collect::<Vec<_>>();files.sort();files};
            assert_eq!(inventory(&output),inventory(&reference));
            for flag in ["-ea","-da"] {
                let execute=|path:&Path|{
                    let result=Command::new(home.join("bin/java.exe")).args(["-Xverify:all",flag,"-cp"]).arg(path).arg("InterfaceAssertion").output().unwrap();
                    assert!(result.status.success(),"{}",String::from_utf8_lossy(&result.stderr));result.stdout
                };
                assert_eq!(execute(&output),execute(&reference));
            }
        }
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn interface_assertion_cache_remains_separate_when_enum_map_was_created_first() {
    for version in [8,21] {
        let dir=directory();let file=dir.join("EnumBeforeAssert.java");
        fs::write(&file,r#"enum Foreign{FIRST,SECOND}public interface EnumBeforeAssert {
            default int number(Foreign value){int result;switch(value){case FIRST:result=3;break;default:result=7;}assert result>0;return result;}
            public static void main(String[] args){System.out.println(new EnumBeforeAssert(){}.number(Foreign.FIRST));}
        }"#).unwrap();
        let output=dir.join("rust");rust(&[file.clone()],&output,version).unwrap();
        if let Ok(home)=std::env::var("JAVA_HOME") {
            let home=Path::new(&home);let reference=dir.join("javac");assert!(javac(home,&[file],&reference,version));
            let inventory=|path:&Path|{let mut files=fs::read_dir(path).unwrap().map(|entry|entry.unwrap().file_name()).collect::<Vec<_>>();files.sort();files};
            assert_eq!(inventory(&output),inventory(&reference));assert_eq!(run(home,&output,"EnumBeforeAssert"),run(home,&reference,"EnumBeforeAssert"));
        }
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn nested_classes_take_assertion_directives_from_their_top_level_class() {
    compare("NestedAssertion",r#"public class NestedAssertion {
        static class Member {static void check(){assert false:"member";}}
        public static void main(String[] args){
            NestedAssertion.class.getClassLoader().setClassAssertionStatus(Member.class.getName(),true);
            Member.check();System.out.println("disabled");
        }
    }
"#);
}

#[test]
fn public_subclasses_bridge_hidden_declaring_classes_for_reflection_and_implicit_calls() {
    for version in [8,21] {
        let dir=directory();let parent=dir.join("Visible.java");let client=dir.join("ReflectiveAccess.java");
        fs::write(&parent,r#"package pack;interface Sink<T>{void put(T value);}class Hidden<T> implements Sink<T>{public int number(){return 7;}public void put(T value){}public final int fixed(){return 9;}}public class Visible extends Hidden<String>{}"#).unwrap();
        fs::write(&client,r#"public class ReflectiveAccess extends pack.Visible {
            int implicit(){return number()+this.number();}class Inner{int implicit(){return number();}}
            public static void main(String[] args)throws Exception {
                ReflectiveAccess value=new ReflectiveAccess();
                System.out.println(value.implicit()+":"+value.new Inner().implicit());
                System.out.println(pack.Visible.class.getMethod("number").invoke(value));
                pack.Visible.class.getMethod("put",Object.class).invoke(value,new Object[]{null});
                java.util.List<String> methods=new java.util.ArrayList<>();
                for(java.lang.reflect.Method method:pack.Visible.class.getDeclaredMethods())methods.add(method.getName()+":"+method.isBridge()+":"+method.isSynthetic());
                java.util.Collections.sort(methods);System.out.println(methods);
                System.out.println(pack.Visible.class.getMethod("fixed").getDeclaringClass().getName());
            }
        }"#).unwrap();
        let files=[parent,client];let output=dir.join("rust");rust(&files,&output,version).unwrap();
        if let Ok(home)=std::env::var("JAVA_HOME"){let home=Path::new(&home);let reference=dir.join("javac");assert!(javac(home,&files,&reference,version));assert_eq!(run(home,&output,"ReflectiveAccess"),run(home,&reference,"ReflectiveAccess"));}
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn visibility_bridges_preserve_generic_member_views_for_later_compilation() {
    for version in [8,21] {
        let dir=directory();let parent=dir.join("Visible.java");let client=dir.join("LaterClient.java");
        fs::write(&parent,"package pack;class Hidden<T>{public T get(){return null;}}public class Visible extends Hidden<String>{}").unwrap();
        let output=dir.join("rust");rust(&[parent.clone()],&output,version).unwrap();
        fs::write(&client,"public class LaterClient{public static void main(String[] args){String value=new pack.Visible().get();System.out.println(value);}}").unwrap();
        rust(&[client.clone()],&output,version).unwrap();
        if let Ok(home)=std::env::var("JAVA_HOME") {
            let home=Path::new(&home);let reference=dir.join("javac");assert!(javac(home,&[parent],&reference,version));assert!(javac(home,&[client],&reference,version));
            assert_eq!(run(home,&output,"LaterClient"),run(home,&reference,"LaterClient"));
        }
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn implicitly_static_local_types_keep_visible_type_names_in_expression_bodies() {
    let dir=directory();let file=dir.join("ExpressionTypes.java");
    fs::write(&file,r#"public class ExpressionTypes {
        public static void main(String[] args){
            Runnable task=()->{
                class C {int value(){return 3;}}
                record R(C value){static R identity(R value){return value;}}
                interface I{static I identity(I value){return value;}}
                enum E {ITEM;static E identity(E value){return value;}}
                System.out.println(R.identity(new R(new C())).value().value());
                System.out.println(I.identity(null)+":"+E.identity(E.ITEM));
            };
            task.run();
            int selector=1;System.out.println(switch(selector){case 1->{record R(int value){static R identity(R value){return value;}}yield R.identity(new R(7)).value();}default->0;});
        }
    }"#).unwrap();
    let output=dir.join("rust");rust(&[file.clone()],&output,21).unwrap();
    if let Ok(home)=std::env::var("JAVA_HOME"){let home=Path::new(&home);let reference=dir.join("javac");assert!(javac(home,&[file],&reference,21));assert_eq!(run(home,&output,"ExpressionTypes"),run(home,&reference,"ExpressionTypes"));}
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn implicitly_static_local_types_do_not_capture_enclosing_type_parameters() {
    for source in [
        "class StaticTypes<T>{void test(){record R(T value){}}}",
        "class StaticTypes<T>{void test(){interface I{T get();}}}",
        "class StaticTypes<T>{void test(){enum E{ITEM;T value;}}}",
        "interface StaticTypes<T>{class Inner{T get(){return null;}}}",
    ] {
        let dir=directory();let file=dir.join("StaticTypes.java");fs::write(&file,source).unwrap();
        assert!(rust(&[file.clone()],&dir.join("rust"),21).is_err(),"accepted {source}");
        if let Ok(home)=std::env::var("JAVA_HOME"){assert!(!javac(Path::new(&home),&[file],&dir.join("javac"),21));}
        fs::remove_dir_all(dir).unwrap();
    }
}
