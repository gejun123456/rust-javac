use rusty_javac::{CompilerConfig, compile};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
};

static NEXT: AtomicU64 = AtomicU64::new(0);

#[test]
fn pattern_scopes_keep_field_reads_writes_and_escaping_bindings_distinct() {
    Fixture::new(r#"
public class PatternProbe {
    static Object text="field";
    static int count=10;
    static final String fixed="fixed";
    static void fields(Object value){
        if(value instanceof String text)System.out.println(text);else System.out.println(text);
        System.out.println(text);
        if(value instanceof Integer count)System.out.println(++count);else count+=2;
        System.out.println(count);
        if(value instanceof String fixed)System.out.println(fixed);else System.out.println(fixed+"!");
        System.out.println((fixed+"!")=="fixed!");
    }
    static int nested(Object first,Object second){
        if(first instanceof String text){}else return (second instanceof String text)?text.length():-1;
        return text.length();
    }
    static int loop(Object value,Object other){
        while(!(value instanceof String text)){System.out.println(other instanceof String text);value="done";}
        return text.length();
    }
    static int forLoop(Object value,Object other){
        for(;!(value instanceof String text);value="done")System.out.println(other instanceof String text);
        return text.length();
    }
    static class Parent {Object text="inherited";}
    static class Child extends Parent {void fields(Object value){if(value instanceof String text)System.out.println(text);else System.out.println(text);System.out.println(text);}}
    public static void main(String[] args){fields(3);fields("matched");System.out.println(nested("abc","abcdef"));System.out.println(nested(3,"abcdef"));System.out.println(loop(3,"other"));System.out.println(forLoop(3,"other"));new Child().fields(3);}
}
"#).run();
    Fixture::new("class PatternProbe {void check(Object value){stop:if(!(value instanceof String slot))break stop;System.out.println(slot);}}")
        .rejects("not in scope");
}

#[test]
fn colon_switch_groups_share_declarations_and_resolve_labels_before_their_bodies() {
    Fixture::new(r#"
public class PatternProbe {
    static String item="field";
    static final int label=0;
    static void values(int selector){
        switch(selector){
            case 0: System.out.println(item);break;
            case 1: if(true)break;int item=1;
            default:item=2;System.out.println(item+3);
        }
        System.out.println(item);
    }
    static void labels(int selector){
        switch(selector){
            case label:final String label="local";System.out.println(label);break;
            default:System.out.println("default");
        }
    }
    static void vacuous(int selector){switch(selector){case 0:final int next=1;default:if(false)System.out.println(next);}}
    public static void main(String[] args){values(0);values(2);labels(0);labels(1);vacuous(1);}
}
"#).run();
}

#[test]
fn colon_case_entries_do_not_inherit_other_groups_pattern_bindings() {
    Fixture::new(r#"
public class PatternProbe {
    static int check(int selector,Object value){switch(selector){
        case 0:if(!(value instanceof String text))return 0;return text.length();
        default:if(!(value instanceof final String text))return 0;return text.length()+1;
    }}
    public static void main(String[] args){System.out.println(check(0,"abc")+":"+check(1,"abc"));}
}
"#).run();
    Fixture::new("class PatternProbe {void check(int value){switch(value){case 0:final int next=1;case next:break;}}}")
        .rejects("might not have been initialized");
    Fixture::new("class PatternProbe {void check(int value){switch(value){case 0:final int next=1;default:System.out.println(next);}}}")
        .rejects("might not have been initialized");
}

#[test]
fn inferred_lambda_switch_selectors_use_the_final_target_parameter_type() {
    Fixture::new(r#"
import java.util.function.Function;
import java.io.IOException;
public class PatternProbe {
    public static void main(String[] args){
        Function<String,String> operation=value->{
            String result="none";
            try{switch(value){case "io":throw new IOException();case "illegal":throw new IllegalArgumentException();case "run":throw new RuntimeException();}}
            catch(IOException|IllegalArgumentException ex){result="combined";}catch(Exception ex){result="other";}
            return result;
        };
        System.out.println(operation.apply("io")+":"+operation.apply("illegal")+":"+operation.apply("run"));
    }
}
"#).run();
}

#[test]
fn null_switches_dispatch_before_unboxing_and_preserve_exhaustive_enum_flow() {
    Fixture::new(r#"
public class PatternProbe {
    static int calls;
    static Integer value(Integer v){calls++;return v;}
    static int number(Integer v){return switch(value(v)){case 1 -> 11;case null -> -1;default -> 0;};}
    static int text(String v){return switch(v){case "a" -> 1;case null -> -1;default -> 0;};}
    static int combined(String v){return switch(v){case "a" -> 1;case null, default -> 0;};}
    static int enumeration(E v){switch(v){case A:return 1;case B:return 2;case null:return -1;}}
    static int enumExpression(E v){return switch(v){case A -> 1;case B -> 2;};}
    static boolean condition(String v){return switch(v){case null -> false;default -> true;};}
    static int literalNull(){return switch(null){case null -> 1;default -> 0;};}
    public static void main(String[] args){
        System.out.println(number(null)+":"+number(1)+":"+number(2)+":"+calls);
        System.out.println(text(null)+":"+text("a")+":"+combined(null)+":"+combined("b"));
        System.out.println(enumeration(E.A)+":"+enumeration(E.B)+":"+enumeration(null));
        System.out.println(enumExpression(E.A)+enumExpression(E.B));
        if(!condition("a") || condition(null))throw new AssertionError();
        System.out.println(literalNull());
    }
    enum E {A,B}
}
"#).run();
}

#[test]
fn switch_selectors_and_null_labels_obey_java21_constraints() {
    for ty in ["boolean", "long", "float", "double"] {
        Fixture::new(&format!("class PatternProbe {{void check({ty} v){{switch(v){{default:break;}}}}}}"))
            .rejects("invalid switch selector type");
    }
    Fixture::new("class PatternProbe {void check(String v){switch(v){case null:break;case null:break;default:break;}}}")
        .rejects("duplicate null");
    Fixture::new("class PatternProbe {void check(int v){switch(v){case null:break;default:break;}}}")
        .rejects("reference selector");
    Fixture::new("class PatternProbe {void check(Object v){switch(v){case 1:break;default:break;}}}")
        .rejects("not compatible");
    Fixture::new("class PatternProbe {void check(int v,int label){switch(v){case label:break;default:break;}}}")
        .rejects("constant case expression");
    Fixture::new("class PatternProbe {void check(int v){switch(v){case 0 -> {} default:break;}}}")
        .rejects("cannot mix");
    Fixture::new("class PatternProbe {int check(String v){return switch(v){case null -> 1;};}}")
        .rejects("does not cover");
    Fixture::new("class PatternProbe {void check(String v){switch(v){case null:break;}}}")
        .rejects("does not cover");
    Fixture::new("class PatternProbe {void check(Object v){switch(v){}}}")
        .rejects("does not cover");
    Fixture::new("class PatternProbe {<T extends String> int check(T v){return switch(v){case \"a\" -> 1;default -> 0;};}}")
        .rejects("not compatible");
    Fixture::new("class PatternProbe {<T extends Integer> int check(T v){return switch(v){case 1 -> 1;default -> 0;};}}")
        .rejects("not compatible");
    Fixture::new("class PatternProbe {<T extends String> void check(T v){switch(v){}}}")
        .rejects("does not cover");
    Fixture::new("class PatternProbe {enum E{A}enum F{A}int check(E v){return switch(v){case F.A -> 1;default -> 0;};}}")
        .rejects("incompatible types");
    Fixture::new("class PatternProbe {enum E{A;static final E OTHER=A;}int check(E v){return switch(v){case E.OTHER -> 1;default -> 0;};}}")
        .rejects("enum constant");
}

#[test]
fn unreachable_switch_declarations_reserve_slots_at_their_lexical_position() {
    Fixture::new(r#"
public class PatternProbe {
    static int number=99;
    static void check(int selector){
        switch(selector){
            case 0: System.out.println(number);break;
            case 1: if(true)break;int number=1;
            default:number=2;System.out.println(number);
        }
        System.out.println(number);
    }
    public static void main(String[] args){check(0);check(1);check(2);}
}
"#).run();
}

struct Fixture(PathBuf);
impl Fixture {
    fn new(source: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "rust-pattern-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).unwrap();
        fs::write(path.join("PatternProbe.java"), source).unwrap();
        Self(path)
    }
    fn compile(&self) -> Result<(), Vec<String>> {
        let mut config = CompilerConfig::new();
        config.source_files = vec![
            self.0
                .join("PatternProbe.java")
                .to_string_lossy()
                .into_owned(),
        ];
        config.output_dir = self.0.join("rust").to_string_lossy().into_owned();
        compile(config).map(|_| ())
    }
    fn reference(&self) -> Option<std::process::Output> {
        let home = std::env::var("JAVA_HOME").ok()?;
        Some(
            Command::new(Path::new(&home).join("bin/javac.exe"))
                .args(["-encoding", "UTF-8", "-proc:none", "--release", "21", "-d"])
                .arg(self.0.join("javac"))
                .arg(self.0.join("PatternProbe.java"))
                .output()
                .unwrap(),
        )
    }
    fn run(&self) {
        self.compile()
            .unwrap_or_else(|errors| panic!("{}", errors.join("\n")));
        if let Some(reference) = self.reference() {
            assert!(
                reference.status.success(),
                "javac: {}",
                String::from_utf8_lossy(&reference.stderr)
            );
            let home = std::env::var("JAVA_HOME").unwrap();
            let run = |dir: &str| {
                Command::new(Path::new(&home).join("bin/java.exe"))
                    .args(["-Xverify:all", "-cp"])
                    .arg(self.0.join(dir))
                    .arg("PatternProbe")
                    .output()
                    .unwrap()
            };
            let actual = run("rust");
            let expected = run("javac");
            assert!(
                actual.status.success(),
                "java: {}",
                String::from_utf8_lossy(&actual.stderr)
            );
            assert!(
                expected.status.success(),
                "javac runtime: {}",
                String::from_utf8_lossy(&expected.stderr)
            );
            assert_eq!(actual.stdout, expected.stdout);
        }
    }
    fn rejects(&self, message: &str) {
        let errors = self
            .compile()
            .expect_err("invalid source accepted")
            .join("\n");
        assert!(errors.contains(message), "{errors}");
        if let Some(reference) = self.reference() {
            assert!(
                !reference.status.success(),
                "javac accepted invalid fixture"
            );
        }
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn instanceof_binding_evaluates_receiver_once() {
    Fixture::new(
        r#"
public class PatternProbe {
    static int calls;
    static Object value(){calls++;return "hello";}
    public static void main(String[] args){
        if(value() instanceof String text){System.out.println(text.length()+":"+calls);}
        else throw new AssertionError();
    }
}
"#,
    )
    .run();
}

#[test]
fn reassigned_pattern_variables_cannot_be_captured() {
    Fixture::new(r#"
class PatternProbe {void check(Object value){
    if(value instanceof String text){text="changed";Runnable r=new Runnable(){public void run(){System.out.println(text);}};}
}}
"#).rejects("effectively final");
    Fixture::new(
        r#"
class PatternProbe {void check(Object value){
    if(value instanceof String text){text="changed";Runnable r=()->System.out.println(text);}
}}
"#,
    )
    .rejects("effectively final");
}

#[test]
fn pattern_flow_scopes_follow_boolean_conditions_and_abrupt_paths() {
    Fixture::new(r#"
public class PatternProbe {
    static int logical(Object first,Object second){
        if(first instanceof String a && second instanceof String b && a.length()>0){return a.length()+b.length();}
        if(!(first instanceof String a) || a.length()==0){return 0;}else{return a.length();}
    }
    static int escaped(Object value){
        if(!(value instanceof String text)){return 0;}
        return text.length();
    }
    static int exitLoop(Object value){
        while(!(value instanceof String text)){return 0;}
        return text.length();
    }
    static int conditional(Object value){return value instanceof String text ? text.length() : 0;}
    static int conditionalCondition(Object value){if(!(value instanceof String text) ? false : text.length()>0)return 1;return 0;}
    static int loopBody(Object value){int result=0;while(value instanceof String text && text.length()>0){result=text.length();break;}return result;}
    public static void main(String[] args){
        System.out.println(logical("aa","b")+":"+logical("aa",1)+":"+escaped("abc")+":"+exitLoop("x")+":"+conditional("abcd")+":"+loopBody("abcde")+":"+conditionalCondition("x"));
    }
}
"#).run();
}

#[test]
fn explicitly_final_pattern_variables_cannot_be_assigned() {
    Fixture::new(r#"class PatternProbe {void check(Object value){if(value instanceof final String text){text="changed";}}}"#)
        .rejects("final variable");
    Fixture::new(r#"class PatternProbe {void check(Object value){if(!(value instanceof final String text)){return;}text="changed";}}"#)
        .rejects("final variable");
    Fixture::new(r#"class PatternProbe {void check(Object value){if(value instanceof int text){System.out.println(text);}}}"#)
        .rejects("reference types");
}

#[test]
fn distinct_pattern_declarations_have_independent_capture_finality() {
    Fixture::new(r#"
public class PatternProbe {public static void main(String[] args){
    Object value="hello";
    if(value instanceof String text){new Runnable(){public void run(){System.out.println(text);}}.run();}
    if(value instanceof String text){text="changed";System.out.println(text);}
    {int number=1;Runnable r=()->System.out.println(number);r.run();}
    {int number=2;number=3;System.out.println(number);}
}}
"#).run();
    Fixture::new(r#"class PatternProbe {boolean check(Object a,Object b){return a instanceof String text || b instanceof String text;}}"#)
        .rejects("already defined");
    Fixture::new(r#"class PatternProbe {boolean check(boolean b,Object value){return b ? value instanceof String text : value instanceof String text;}}"#)
        .rejects("already defined");
    Fixture::new(r#"class PatternProbe {boolean check(Object text){return text instanceof String text;}}"#)
        .rejects("already defined");
}

#[test]
fn pattern_binding_can_shadow_its_operand_field() {
    Fixture::new(r#"
public class PatternProbe {
    static Object text="field";
    Object value="instance";
    int check(){if(value instanceof String value){return value.length();}return -1;}
    public static void main(String[] args){
        if(text instanceof String text){System.out.println(text+":"+new PatternProbe().check());}
        else throw new AssertionError();
    }
}
"#).run();
}

#[test]
fn opposite_boolean_outcomes_can_use_independent_same_named_patterns() {
    Fixture::new(r#"
public class PatternProbe {
    static int both(Object a,Object b){if(!(a instanceof String text) && b instanceof String text){return text.length();}return 0;}
    static int either(Object a,Object b){if(a instanceof String text || !(b instanceof String text)){return 0;}else{return text.length();}}
    public static void main(String[] args){System.out.println(both(1,"abc")+":"+either(1,"abcd"));}
}
"#).run();
}
