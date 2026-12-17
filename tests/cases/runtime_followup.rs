use rusty_javac::{CompilerConfig, compile};
use std::sync::atomic::{AtomicU64, Ordering};
use std::{fs, path::Path, process::Command, time::{SystemTime, UNIX_EPOCH}};
static NEXT_TEMP_DIR: AtomicU64 = AtomicU64::new(0);

fn compare(class: &str, source: &str, version: u32) {
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let dir = std::env::temp_dir().join(format!("rust-javac-runtime-{}-{stamp}-{}", std::process::id(), NEXT_TEMP_DIR.fetch_add(1, Ordering::Relaxed)));
    fs::create_dir_all(&dir).unwrap();
    let source_file = dir.join(format!("{class}.java"));
    fs::write(&source_file, source).unwrap();
    let rust = dir.join("rust");
    let mut config = CompilerConfig::new();
    config.java_version = version;
    config.source_files = vec![source_file.to_string_lossy().into_owned()];
    config.output_dir = rust.to_string_lossy().into_owned();
    compile(config).unwrap_or_else(|e| panic!("{}", e.join("\n")));
    if let Ok(home) = std::env::var("JAVA_HOME") {
        let javac = dir.join("javac");
        fs::create_dir(&javac).unwrap();
        let output = Command::new(Path::new(&home).join("bin/javac.exe"))
            .args(["-encoding", "UTF-8", "-proc:none", "--release", &version.to_string(), "-d"])
            .arg(&javac).arg(&source_file).output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        let run = |path: &Path| {
            let output = Command::new(Path::new(&home).join("bin/java.exe"))
                .args(["-Xverify:all", "-cp"]).arg(path).arg(class).output().unwrap();
            assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
            output.stdout
        };
        assert_eq!(run(&rust), run(&javac));
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn abruptly_completing_initializers_do_not_emit_dead_returns_or_members() {
    for version in [8, 21] {
        compare("AbruptInitializers", r#"
class BadStatic {
    static { if(true)throw new IllegalArgumentException("static"); }
    static int after=3;
    static class Nested { }
}

class BadInstance {
    { if(true)throw new IllegalArgumentException("instance"); }
    int after=4;
    BadInstance(){System.out.println("dead constructor");}
}
class BadDefault {
    { if(true)throw new IllegalArgumentException("default"); }
}
public class AbruptInitializers {
    public static void main(String[] args) throws Exception {
        new BadStatic.Nested();
        Class.forName("BadStatic",false,AbruptInitializers.class.getClassLoader()).getDeclaredConstructors();
        try { Class.forName("BadStatic"); } catch(ExceptionInInitializerError e) {System.out.println(e.getCause().getMessage());}
        try {new BadInstance();}catch(IllegalArgumentException e){System.out.println(e.getMessage());}
        try {new BadDefault();}catch(IllegalArgumentException e){System.out.println(e.getMessage());}
    }
}
"#, version);
    }
}

#[test]
fn conditional_branches_preserve_effects_and_assignment_before_boolean_merges() {
    compare("BooleanBranchEffects", r#"
public class BooleanBranchEffects {
    enum E {A,B,C;}
    static int count;
    static boolean test(boolean b){count++;return b;}
    static void branches(boolean b,boolean c){
        if((b||true)?c:!c);
        if((c&&false)?b:b);
        if((b&&false)?true:false);
        if((b||true)?false:true);
        boolean value=(test(b)||true)?test(c):test(!c);
        System.out.println(value+":"+count);
    }
    static boolean assignment(int n) {
        int x;
        return (switch(n){case 0:x=4;yield true;default:yield false;}) && x>0;
    }
    static int exhaustive(E value){int x;int v=switch(value){case A->x=1;case B->x=2;case C->x=3;};return v+x;}
    public static void main(String[] args){
        try {} catch(Exception e) {} finally {}
        branches(true,false);branches(false,true);
        System.out.println(assignment(0)+":"+assignment(1));
        System.out.println(exhaustive(E.B));
    }
}
"#, 21);
}

#[test]
fn qualified_super_keeps_outer_receivers_and_instantiated_parent_members() {
    for version in [8, 21] {
        compare("OuterSuperMembers", r#"
class GenericParent<T> {
    T value;
    protected Integer count=10;
    protected String text(){return "parent";}
    protected <X>X id(X x){return x;}
}
public class OuterSuperMembers<U> extends GenericParent<String> {
    U value;
    protected String text(){return "child";}
    class Inner extends GenericParent<Integer> {
        Integer value;
        String change(){OuterSuperMembers.super.value="outer";return OuterSuperMembers.super.value;}
        int increment(){return OuterSuperMembers.super.count++;}
        String call(){return OuterSuperMembers.super.text();}
        String generic(){return OuterSuperMembers.super.<String>id("explicit");}
        String reference(){java.util.function.Supplier<String> f=OuterSuperMembers.super::text;return f.get();}
    }
    int own(){return super.count++;}
    void test(){
        Inner in=new Inner();
        System.out.println(in.change()+":"+in.increment()+":"+own()+":"+super.count);
        System.out.println(in.call()+":"+in.generic()+":"+in.reference());
    }
    public static void main(String[] args){new OuterSuperMembers<Object>().test();}
}
"#,version);
    }
}

#[test]
fn constructor_arguments_capture_initialized_outer_instances_and_parameter_locals() {
    for version in [8, 21] {
        compare("ConstructorArgumentCaptures", r#"
class CaptureCallbackBase {
    CaptureCallbackBase(java.util.function.IntSupplier callback){System.out.println(callback.getAsInt());}
}
class QualifiedOuterParent {
    QualifiedOuterParent(Object value){}
    class Member extends QualifiedOuterParent {Member(){super(QualifiedOuterParent.this);}}
}
public class ConstructorArgumentCaptures {
    int n=10;
    static class Foreign {
        class Inner implements java.util.function.IntSupplier {
            int size;Inner(String... names){size=names.length;}
            public int getAsInt(){return size;}
        }
    }
    class ExplicitChild extends CaptureCallbackBase {
        ExplicitChild(Foreign f){super(f.new Inner("a","b"){
            public int getAsInt(){return ConstructorArgumentCaptures.this.n+super.getAsInt();}
        });}
    }
    class Child extends CaptureCallbackBase {
        Child(int v){super(new java.util.function.IntSupplier(){public int getAsInt(){return ConstructorArgumentCaptures.this.n+v;}});}
        Child(){this(new java.util.function.IntSupplier(){public int getAsInt(){return ConstructorArgumentCaptures.this.n;}});}
        Child(java.util.function.IntSupplier callback){super(callback);}
    }
    static void captured(final char x){
        class Sub extends CaptureCallbackBase {
            Sub(final char y){super(new java.util.function.IntSupplier(){public int getAsInt(){return x+y;}});}
        }
        new Sub('K');
    }
    public static void main(String[] args){
        ConstructorArgumentCaptures outer=new ConstructorArgumentCaptures();
        outer.new Child(7);outer.new Child();captured('O');
        outer.new ExplicitChild(new Foreign());
        try{outer.new ExplicitChild(null);}catch(NullPointerException expected){System.out.println("null outer");}
        new QualifiedOuterParent(null).new Member();
    }
}
"#,version);
    }
}

#[test]
fn qualified_new_receivers_participate_in_capture_finality_and_constructor_checks() {
    for (source, message) in [
        ("class Invalid { class Inner{} void f(){Invalid t=this; Object o=(t=this).new Inner(){}; Runnable r=()->System.out.println(t);} }", "final or effectively final"),
        ("class Invalid { class Inner{} void f(){Invalid t=this; Object o=(t=this).new Inner(); Runnable r=()->System.out.println(t);} }", "final or effectively final"),
        ("class Invalid { Invalid(Object o){} Invalid(){this(Invalid.this);} }", "before supertype constructor"),
    ] {
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("rust-javac-receiver-{}-{stamp}-{}", std::process::id(), NEXT_TEMP_DIR.fetch_add(1, Ordering::Relaxed)));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("Invalid.java");fs::write(&file,source).unwrap();
        let mut config = CompilerConfig::new();
        config.source_files = vec![file.to_string_lossy().into_owned()];
        config.output_dir = dir.join("rust").to_string_lossy().into_owned();
        let errors = compile(config).err().expect("invalid Java source was accepted").join("\n");
        assert!(errors.contains(message), "{errors}");
        if let Ok(home) = std::env::var("JAVA_HOME") {
            let output = Command::new(Path::new(&home).join("bin/javac.exe"))
                .args(["-encoding", "UTF-8", "-proc:none", "--release", "21", "-d"])
                .arg(dir.join("javac")).arg(file).output().unwrap();
            assert!(!output.status.success(), "javac accepted invalid Java fixture");
        }
        fs::remove_dir_all(dir).unwrap();
    }
}
