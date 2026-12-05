use rusty_javac::{CompilerConfig, compile};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
};

static NEXT: AtomicU64 = AtomicU64::new(0);

#[test]
fn qualified_expression_names_prefer_fields_while_class_literals_and_constructors_use_types() {
    Fixture::new(r#"
import java.util.function.Supplier;
public class PatternProbe {
    static final String Clash="B";
    static class Clash {public String toString(){return "type";}}
    static class Base {static final String Value="base";}
    static class Child extends Base {static class Value {}}
    static String choose(String value){return switch(value){case PatternProbe.Clash->"hit";default->"miss";};}
    public static void main(String[] args){
        System.out.println(choose("B")+":"+PatternProbe.Clash.length()+":"+Child.Value);
        Supplier<PatternProbe.Clash> constructor=PatternProbe.Clash::new;
        Supplier<Integer> length=PatternProbe.Clash::length;
        System.out.println(constructor.get()+":"+length.get()+":"+PatternProbe.Clash.class.getSimpleName());
    }
}
"#).run();
}

#[test]
fn null_conditional_arms_box_primitive_values_for_reference_switch_selectors() {
    Fixture::new(r#"
public class PatternProbe {
    static int choose(boolean test){return switch(test?1:(null)){case Integer i->i;case null->-1;};}
    public static void main(String[] args){
        boolean test=args.length==0;
        var integer=test?2:null;var reverse=test?null:3;var bool=test?true:null;
        var l=test?4L:null;var f=test?5.5f:null;var d=test?6.5:null;var c=test?'x':null;
        System.out.println(integer.getClass().getName()+":"+reverse+":"+bool+":"+l+":"+f+":"+d+":"+c);
        System.out.println(choose(true)+":"+choose(false));
    }
}
"#).run();
}

#[test]
fn nested_switch_statements_can_yield_values_to_the_outer_switch_expression() {
    Fixture::new(r#"
public class PatternProbe {
    static String choose(Object a,Object b){return switch(a){case String x->{switch(b){case String y->{yield x+y;}default->{yield x+"other";}}}default->{switch(b){case String y:yield "other"+y;default:yield "others";}}};}
    public static void main(String[] args){System.out.println(choose("a","b")+":"+choose("a",1)+":"+choose(1,"b")+":"+choose(1,1));}
}
"#).run();
    for source in [
        "class PatternProbe {int choose(Object p){return switch(p){default->{switch(p){default->{break;}}}};}}",
        "class PatternProbe {int choose(Object p){return switch(p){default->{switch(p){case String s->{yield 1;}default->{}}}};}}",
    ] {
        let fixture = Fixture::new(source);
        let errors = fixture.compile().expect_err("normally completing nested switch accepted");
        assert!(errors.iter().any(|error| error.contains("without providing a value")), "{}", errors.join("\n"));
        if let Some(reference) = fixture.reference() { assert!(!reference.status.success(), "javac accepted invalid nested switch"); }
    }
}

#[test]
fn trailing_empty_pattern_labels_are_legal_but_cannot_fall_into_a_statement_group() {
    Fixture::new(r#"
public class PatternProbe {
    record Empty() {}
    static void empty(Object value){switch(value){case Integer i:case String s:case Object all:}}
    static void noBinding(Object value){switch(value){case Empty():default:System.out.println("done");}}
    public static void main(String[] args){empty(1);empty("x");noBinding(new Empty());noBinding("x");}
}
"#).run();
    for source in [
        "class PatternProbe {void check(Object value){switch(value){case Integer i:default:System.out.println(1);}}}",
        "class PatternProbe {void check(Object value){switch(value){case Integer i:;case String s:break;default:break;}}}",
    ] {
        let fixture=Fixture::new(source);
        assert!(fixture.compile().is_err(), "illegal pattern fall-through accepted");
        if let Some(reference)=fixture.reference(){assert!(!reference.status.success());}
    }
}

struct Fixture(PathBuf);
impl Fixture {
    fn new(source: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "rust-pattern-namespace-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).unwrap();
        fs::write(path.join("PatternProbe.java"), source).unwrap();
        Self(path)
    }
    fn compile(&self) -> Result<(), Vec<String>> {
        self.compile_version(21)
    }
    fn compile_version(&self, version: u32) -> Result<(), Vec<String>> {
        let mut config = CompilerConfig::new();
        config.java_version = version;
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
        self.reference_version(21)
    }
    fn reference_version(&self, version: u32) -> Option<std::process::Output> {
        let home = std::env::var("JAVA_HOME").ok()?;
        Some(
            Command::new(Path::new(&home).join("bin/javac.exe"))
                .args([
                    "-encoding",
                    "UTF-8",
                    "-proc:none",
                    "--release",
                    &version.to_string(),
                    "-d",
                ])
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

}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

