use rusty_javac::{CompilerConfig, compile};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
};

static NEXT: AtomicU64 = AtomicU64::new(0);

#[test]
fn safe_generic_patterns_and_source_versions_preserve_switch_rules() {
    Fixture::new(r#"
import java.util.List;
public class PatternProbe {
    static <T> T copy(T value){return switch(value){case T copy->copy;};}
    static String first(List<String> value){return switch(value){case List<String> list->list.get(0);};}
    public static void main(String[] args){System.out.println(copy("generic")+":"+first(List.of("element")));}
}
"#).run();
    let fixture = Fixture::new(
        "class PatternProbe {void choose(Object value){if(false){switch(value){case String text->{}default->{}}}}}",
    );
    assert!(
        fixture
            .compile_version(8)
            .expect_err("Java 21 pattern switch accepted for Java 8")
            .join("\n")
            .contains("Java 21")
    );
    if let Some(reference) = fixture.reference_version(8) {
        assert!(!reference.status.success());
    }
}

#[test]
fn type_patterns_evaluate_selectors_once_and_retry_after_failed_guards() {
    Fixture::new(r#"
public class PatternProbe {
    static int calls,guards;
    static final boolean YES=true;
    static Object text="field";
    static Object source(Object value){calls++;return value;}
    static boolean guard(String value){guards++;return value.length()>2;}
    static String choose(Object value){return switch(source(value)){
        case null->"null";
        case Integer number when number==0->"zero";
        case Integer number->"integer:"+number;
        case String text when guard(text)->"long:"+text;
        case String text->"short:"+text;
        case Object other->"other:"+other;
    };}
    static int primitiveBox(Integer value){return switch(value){case null->-1;case 1->10;case Integer other->other+20;};}
    static int booleanBox(Boolean value){return switch(value){case Boolean result->result?1:0;};}
    static String field(Object value){return switch(value){case String text->text;default->text.toString();};}
    static int trueGuard(Object value){return switch(value){case Object object when YES->1;};}
    static int conditionalGuard(Object value){return switch(value){case Object object when YES?YES:YES->2;};}
    public static void main(String[] args){
        System.out.println(choose(null));System.out.println(choose(0));System.out.println(choose(2));System.out.println(choose("x"));System.out.println(choose("long"));System.out.println(calls+":"+guards);
        System.out.println(primitiveBox(null)+":"+primitiveBox(1)+":"+primitiveBox(2));
        System.out.println(booleanBox(true)+":"+booleanBox(false));
        try{booleanBox(null);throw new AssertionError();}catch(NullPointerException expected){System.out.println("npe");}
        System.out.println(field("bound")+":"+field(1));
        java.util.function.Function<Object,Integer> operation=value->switch(value){case String text->text.length();case Object other->0;};
        System.out.println(operation.apply("four")+":"+operation.apply(1)+":"+trueGuard(1)+":"+conditionalGuard(1));
    }
}
"#).run();
}

#[test]
fn pattern_case_scopes_keep_independent_captures_and_guard_bindings() {
    Fixture::new(r#"
import java.util.function.Supplier;
import java.util.function.BooleanSupplier;
public class PatternProbe {
    static int count;
    static int scopes(Object value){return switch(value){
        case Integer number->{number++;yield number;}
        case String number when number.length()>0->{Supplier<Integer> result=()->number.length();yield result.get();}
        default->-1;
    };}
    static int guard(Object value,Object other){return switch(value){case String text when other instanceof String bound && (bound="changed").length()>0->bound.length();default->0;};}
    static int array(Object value,int[] array){return switch(value){case String text when array[0]++==0->1;default->0;};}
    static int lambda(Object value){return switch(value){case String text when ((BooleanSupplier)()->{count++;return true;}).getAsBoolean()->1;default->0;};}
    static int conditional(String value){final boolean yes=true;switch(value){case yes?"first":"second":return 1;default:return 0;}}
    sealed interface Root permits First,Second {}
    final static class First implements Root {int number(){return 1;}}
    final static class Second implements Root {int number(){return 2;}}
    static int closed(Root value){switch(value){case First first:return first.number();case Second second:return second.number();}}
    static void lexical(String value){switch(value){case String same when same.isEmpty():break;default:int same=1;System.out.println(same);break;case "last":same=2;System.out.println(same);break;}}
    public static void main(String[] args){System.out.println(scopes(2)+":"+scopes("text"));System.out.println(guard("x","y"));int[] array={0};System.out.println(array("x",array)+":"+array[0]);System.out.println(lambda("x")+":"+count);System.out.println(closed(new First())+":"+closed(new Second()));lexical("");lexical("other");lexical("last");System.out.println(conditional("first")+":"+conditional("second"));}
}
"#).run();
}

#[test]
fn switch_patterns_reject_dominance_guard_mutation_and_scope_errors() {
    for (source, message) in [
        (
            "class PatternProbe {int f(Object value){return switch(value){default->0;case String s->1;};}}",
            "dominated",
        ),
        (
            "class PatternProbe {int f(Object value){return switch(value){case CharSequence s->1;case String s->2;default->0;};}}",
            "dominated",
        ),
        (
            "class PatternProbe {int f(String value){return switch(value){case String s->1;default->0;};}}",
            "unconditional pattern",
        ),
        (
            "class PatternProbe {int f(Object value){return switch(value){case String s when false->1;default->0;};}}",
            "constant expression false",
        ),
        (
            "class PatternProbe {int f(Object value){return switch(value){case String s when (s=\"x\").isEmpty()->1;default->0;};}}",
            "not declared in the guard",
        ),
        (
            "class PatternProbe {int count;int f(Object value){return switch(value){case String s when ++count>0->1;default->0;};}}",
            "not declared in the guard",
        ),
        (
            "class PatternProbe {int f(Object value){int n=1;n++;return switch(value){case String s when n>0->1;default->0;};}}",
            "effectively final",
        ),
        (
            "class PatternProbe {int f(Object value){return switch(value){case String s when s.isEmpty()->{s=\"x\";yield 1;}default->0;};}}",
            "effectively final",
        ),
        (
            "class PatternProbe {void f(Object value){switch(value){case null:System.out.println(value);case String s:System.out.println(s);default:break;}}}",
            "fall-through to a pattern",
        ),
        (
            "class PatternProbe {void f(Object value){switch(value){case String s->{}default->{}}System.out.println(s);}}",
            "not in scope",
        ),
        (
            "class PatternProbe {int f(int value){return switch(value){case Integer i->i;};}}",
            "require reference types",
        ),
        (
            "class PatternProbe {int f(Object value){return switch(value){case final String s->{s=\"x\";yield 1;}default->0;};}}",
            "final variable",
        ),
        (
            "class PatternProbe {int f(Object value){return switch(value){case java.util.List<String> s->1;default->0;};}}",
            "unchecked pattern",
        ),
    ] {
        Fixture::new(source).rejects(message);
    }
}

struct Fixture(PathBuf);
impl Fixture {
    fn new(source: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "rust-type-switch-{}-{}",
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
