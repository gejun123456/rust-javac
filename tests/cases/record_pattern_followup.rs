use rusty_javac::{CompilerConfig, compile};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
};

static NEXT: AtomicU64 = AtomicU64::new(0);

#[test]
fn checked_generic_pattern_casts_recover_arguments_from_source_ancestors() {
    Fixture::new("class PatternProbe {<T>boolean check(Object value){return value instanceof T;}}")
        .rejects("unchecked pattern");
    Fixture::new("class PatternProbe {boolean check(java.util.List value){return value instanceof java.util.List<String> bound;}}")
        .rejects("unchecked pattern");
    Fixture::new(r#"
import java.util.Collection;
import java.util.ArrayList;
public class PatternProbe {
    static class Extra<A,B> extends ArrayList<A> {}
    static class Bounded<T extends Number> {}
    static boolean direct(Collection<String> value){return value instanceof ArrayList<String> bound;}
    static int choose(Collection<String> value){return switch(value){case ArrayList<String> list->list.size();default->-1;};}
    static boolean phantom(Collection<String> value){return value instanceof Extra<String,?> extra;}
    static boolean bound(Object value){return value instanceof Bounded<? extends Number> number;}
    public static void main(String[] args){ArrayList<String> value=new ArrayList<>();value.add("entry");System.out.println(direct(value)+":"+choose(value)+":"+phantom(new Extra<String,Integer>())+":"+bound(new Bounded<Integer>()));}
}
"#).run();
    Fixture::new("class PatternProbe {static class Extra<A,B> extends java.util.ArrayList<A>{}boolean check(java.util.Collection<String> value){return value instanceof Extra<String,Integer> bound;}}")
        .rejects("unchecked pattern");
    Fixture::new("class PatternProbe {boolean check(java.util.Collection<?> value){return value instanceof java.util.ArrayList<String> bound;}}")
        .rejects("unchecked pattern");
}

#[test]
fn empty_record_patterns_work_in_instanceof_switches_and_sealed_coverage() {
    Fixture::new(r#"
public class PatternProbe {
    record Empty() {}
    sealed interface Root permits Closed {}
    record Closed() implements Root {}
    static int calls;
    static Object source(Object value){calls++;return value;}
    static boolean matches(Object value){return source(value) instanceof Empty();}
    static boolean binding(Empty value){return value instanceof Empty binding;}
    static int choose(Object value){return switch(source(value)){case Empty()->1;case String text->text.length();default->0;};}
    static int closed(Root value){return switch(value){case Closed()->3;};}
    static int fallback(Empty value){return switch(value){case Empty()->1;default->0;};}
    static int bindingAfterRecord(Empty value){return switch(value){case Empty()->1;case Empty other->2;};}
    public static void main(String[] args){
        System.out.println(matches(new Empty())+":"+matches("text")+":"+matches(null));
        System.out.println(choose(new Empty())+":"+choose("four")+":"+choose(2));
        try{choose(null);throw new AssertionError();}catch(NullPointerException expected){System.out.println("npe");}
        System.out.println(calls+":"+closed(new Closed())+":"+fallback(new Empty())+":"+bindingAfterRecord(new Empty()));
        System.out.println(Empty.class.isRecord()+":"+binding(new Empty())+":"+binding(null));
    }
}
"#).run();
}

#[test]
fn empty_record_patterns_require_record_types_and_matching_component_counts() {
    Fixture::new("class PatternProbe {boolean check(Object value){return value instanceof java.util.List<String> binding;}}")
        .rejects("unchecked pattern");
    Fixture::new("class PatternProbe {record Nonempty(int value){}boolean check(Object value){return value instanceof Nonempty();}}")
        .rejects("wrong number of components");
    Fixture::new("class PatternProbe {static class Ordinary{}boolean check(Object value){return value instanceof Ordinary();}}")
        .rejects("requires a record type");
    Fixture::new("class PatternProbe {record Empty(){}boolean check(Object value){return value instanceof final Empty();}}")
        .rejects("final is not allowed");
    Fixture::new("class PatternProbe {record Empty(){}int check(Empty value){return switch(value){case Empty()->1;case Empty()->2;};}}")
        .rejects("dominated");
}

#[test]
fn nonempty_record_patterns_extract_bindings_and_preserve_null_and_guard_semantics() {
    Fixture::new(r#"
public class PatternProbe {
    record Pair(Object first, String second) {}
    record Primitive(int i, long l, double d, boolean b) {}
    record Nest(Pair pair) {}
    static int calls;
    static Object source(Object value){calls++;return value;}
    static String choose(Object value){return switch(source(value)) {
        case Pair(String first, String second) when first.length()>3 -> first+":"+second;
        case Pair(var first, var second) -> "pair:"+first+":"+second;
        case Nest(Pair(String first, var second)) -> first+":"+second;
        case null -> "null";
        default -> "other";
    };}
    public static void main(String[] args) {
        System.out.println(choose(new Pair("longer", null)));
        System.out.println(choose(new Pair("a", "b")));
        System.out.println(choose(new Pair(null, null)));
        System.out.println(choose(new Nest(new Pair("nested", null))));
        System.out.println(choose(new Nest(null))+":"+choose(null)+":"+calls);
        Object p=new Primitive(2,3,4.5,true);
        if(p instanceof Primitive(int i,long l,double d,boolean b)) System.out.println(i+":"+l+":"+d+":"+b);
        System.out.println(new Nest(null) instanceof Nest(Pair(var x,var y)));
    }
}
"#).run();
}

#[test]
fn record_accessors_wrap_only_accessor_exceptions_and_keep_javac_evaluation_order() {
    Fixture::new(r#"
public class PatternProbe {
    static String trace="";
    record Inner(Object x) {public Object x(){trace+="inner;";return x;}}
    record Outer(Inner inner,Object tail) {
        public Inner inner(){trace+="outer;";return inner;}
        public Object tail(){trace+="tail;";return tail;}
    }
    record Broken(String value) {public String value(){throw new IllegalStateException("broken");}}
    record Generic<T>(T value) {}
    public static void main(String[] args) {
        Object value=new Outer(new Inner("x"),"y");
        if(value instanceof Outer(Inner(String x),String y)) System.out.println(x+":"+y+":"+trace);
        try {System.out.println(new Broken("x") instanceof Broken(var x));}
        catch(MatchException ex){System.out.println(ex.getCause().getClass().getName()+":"+ex.getMessage());}
        Generic<String> polluted=(Generic)new Generic<Integer>(1);
        try {System.out.println(polluted instanceof Generic(String x));}
        catch(ClassCastException ex){System.out.println("cast");}
    }
}
"#).run();
}

#[test]
fn switch_record_accessors_share_only_consecutive_nonnullable_test_prefixes() {
    Fixture::new(r#"
public class PatternProbe {
    static String trace="";
    record R(Object x){public Object x(){trace+="x";return x;}}
    record Pair(Object x,Object y){public Object x(){trace+="a";return x;}public Object y(){trace+="b";return y;}}
    static int choose(Object value){return switch(value){case R(String s)->1;case R(Integer i)->2;case R(var x)->3;default->4;};}
    static int guarded(Object value){return switch(value){case R(String s) when s.isEmpty()->1;case R(String s)->2;default->3;};}
    static int nested(Object value){return switch(value){case R(R(String s))->1;case R(R(Integer i))->2;case R(Pair(String x,Integer y))->3;case R(Pair(String x,String y))->4;default->5;};}
    static int pair(Object value){return switch(value){case Pair(String x,Integer y)->1;case Pair(String x,String y)->2;case Pair(Integer x,String y)->3;default->4;};}
    static int barrier(Object value){return switch(value){case R(String s)->1;case CharSequence s->2;case R(Integer i)->3;default->4;};}
    static int nullable(Object value){return switch(value){case R(var x) when x instanceof String->1;case R(var x)->2;default->3;};}
    public static void main(String[] args){
        System.out.println(choose(new R(1))+":"+trace);trace="";
        System.out.println(choose(new R(true))+":"+trace);trace="";
        System.out.println(guarded(new R("text"))+":"+trace);trace="";
        System.out.println(nested(new R(new R(1)))+":"+trace);trace="";
        System.out.println(nested(new R(new Pair("a","b")))+":"+trace);trace="";
        System.out.println(pair(new Pair("a","b"))+":"+trace);trace="";
        System.out.println(pair(new Pair(1,"b"))+":"+trace);trace="";
        System.out.println(barrier(new R(1))+":"+trace);trace="";
        System.out.println(nullable(new R(1))+":"+trace);trace="";
        System.out.println(nested(new R(null))+":"+trace);
    }
}
"#).run();
}

#[test]
fn record_exhaustiveness_preserves_component_correlations_and_colon_exits() {
    Fixture::new(r#"
public class PatternProbe {
    sealed interface I permits A,B {}
    record A() implements I {}
    record B() implements I {}
    record Pair(I left,I right) {}
    static int grid(Pair p){return switch(p){case Pair(A a,A b)->0;case Pair(A a,B b)->1;case Pair(B a,A b)->2;case Pair(B a,B b)->3;};}
    static int colon(Pair p){switch(p){case Pair(var a,var b) when a instanceof A: return 1;case Pair(var a,var b):}return 2;}
    static boolean annotated(Object p){return p instanceof @Deprecated Pair pair;}
    public static void main(String[] args){System.out.println(grid(new Pair(new A(),new B()))+":"+grid(new Pair(new B(),new A()))+":"+colon(new Pair(new B(),null)));try{grid(new Pair(null,null));}catch(MatchException expected){System.out.println("missing");}}
}
"#).run();
    Fixture::new("class PatternProbe {sealed interface I permits A,B{}record A()implements I{}record B()implements I{}record Pair(I l,I r){}int grid(Pair p){return switch(p){case Pair(A a,A b)->0;case Pair(B a,B b)->1;};}}")
        .rejects("does not cover");
    Fixture::new("class PatternProbe {record Pair(Object value){}int grid(Pair p){return switch(p){case Pair(String s)->0;};}}")
        .rejects("does not cover");
    Fixture::new("class PatternProbe {record Pair(int value){}boolean check(Object p){return p instanceof Pair(long value);}}")
        .rejects("primitive");
}

#[test]
fn record_coverage_drops_unconditional_recursive_components_and_patterns_reject_bad_syntax() {
    Fixture::new(r#"
public class PatternProbe {
    sealed interface I permits A,B{}
    record A()implements I{} record B()implements I{}
    record Node(Node next){} record Pair(Node node,I value){}
    static int choose(Pair p){return switch(p){case Pair(Node n,A a)->1;case Pair(Node n,B b)->2;};}
    public static void main(String[] args){System.out.println(choose(new Pair(null,new A()))+":"+choose(new Pair(new Node(null),new B())));}
}
"#).run();
    Fixture::new("class PatternProbe {record Pair(String value){}boolean check(Object p){return p instanceof Pair(String value,);}}")
        .rejects("trailing comma");
    Fixture::new("class PatternProbe {record Empty(){}record Pair(Empty value){}boolean check(Object p){return p instanceof Pair(var());}}")
        .rejects("expected identifier");
}

struct Fixture(PathBuf);
impl Fixture {
    fn new(source: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "rust-record-pattern-{}-{}",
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

#[test]
fn record_pattern_source_levels_are_checked_even_in_unreachable_code() {
    let fixture = Fixture::new(
        "class PatternProbe {record Empty(){}void check(Object value){if(false){boolean match=value instanceof Empty();}}}",
    );
    assert!(
        fixture
            .compile_version(17)
            .expect_err("record pattern accepted for Java 17")
            .join("\n")
            .contains("Java 21")
    );
    if let Some(reference) = fixture.reference_version(17) {
        assert!(!reference.status.success());
    }
    let binding = Fixture::new(
        "class PatternProbe {boolean check(Object value){return value instanceof String text;}}",
    );
    assert!(
        binding
            .compile_version(8)
            .expect_err("binding pattern accepted for Java 8")
            .join("\n")
            .contains("Java 16")
    );
    if let Some(reference) = binding.reference_version(8) {
        assert!(!reference.status.success());
    }
    let unconditional = Fixture::new(
        "class PatternProbe {boolean check(String value){return value instanceof Object binding;}}",
    );
    assert!(
        unconditional
            .compile_version(17)
            .expect_err("Java 21 unconditional pattern accepted for Java 17")
            .join("\n")
            .contains("Java 21")
    );
    if let Some(reference) = unconditional.reference_version(17) {
        assert!(!reference.status.success());
    }
    let declaration = Fixture::new("class PatternProbe {record Empty(){}}");
    assert!(
        declaration
            .compile_version(8)
            .expect_err("record accepted for Java 8")
            .join("\n")
            .contains("Java 16")
    );
    if let Some(reference) = declaration.reference_version(8) {
        assert!(!reference.status.success());
    }
}

#[test]
fn classpath_record_attributes_distinguish_empty_records_from_ordinary_classes() {
    let fixture = Fixture::new(
        r#"
public class PatternProbe {
    static int choose(Empty value){return switch(value){case Empty()->1;default->0;};}
    public static void main(String[] args){System.out.println((new Empty() instanceof Empty())+":"+choose(new Empty()));}
}
"#,
    );
    let record = fixture.0.join("Empty.java");
    let ordinary = fixture.0.join("Ordinary.java");
    fs::write(&record, "public record Empty() {}").unwrap();
    fs::write(&ordinary, "public final class Ordinary {}").unwrap();
    let rust_library = fixture.0.join("rust-library");
    let mut config = CompilerConfig::new();
    config.source_files = vec![
        record.to_string_lossy().into_owned(),
        ordinary.to_string_lossy().into_owned(),
    ];
    config.output_dir = rust_library.to_string_lossy().into_owned();
    compile(config).unwrap();
    let mut config = CompilerConfig::new();
    config.source_files = vec![
        fixture
            .0
            .join("PatternProbe.java")
            .to_string_lossy()
            .into_owned(),
    ];
    config.output_dir = fixture.0.join("rust").to_string_lossy().into_owned();
    config.classpath = vec![rust_library.to_string_lossy().into_owned()];
    compile(config).unwrap_or_else(|errors| panic!("{}", errors.join("\n")));
    if let Ok(home) = std::env::var("JAVA_HOME") {
        let java_library = fixture.0.join("java-library");
        let javac = Path::new(&home).join("bin/javac.exe");
        let result = Command::new(&javac)
            .args(["--release", "21", "-d"])
            .arg(&java_library)
            .arg(&record)
            .arg(&ordinary)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let result = Command::new(&javac)
            .args(["--release", "21", "-d"])
            .arg(fixture.0.join("javac"))
            .arg("-cp")
            .arg(&java_library)
            .arg(fixture.0.join("PatternProbe.java"))
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let run = |dir: &str, library: &Path| {
            Command::new(Path::new(&home).join("bin/java.exe"))
                .args(["-Xverify:all", "-cp"])
                .arg(std::env::join_paths([fixture.0.join(dir), library.to_path_buf()]).unwrap())
                .arg("PatternProbe")
                .output()
                .unwrap()
        };
        let actual = run("rust", &rust_library);
        let expected = run("javac", &java_library);
        assert!(
            actual.status.success(),
            "{}",
            String::from_utf8_lossy(&actual.stderr)
        );
        assert!(
            expected.status.success(),
            "{}",
            String::from_utf8_lossy(&expected.stderr)
        );
        assert_eq!(actual.stdout, expected.stdout);
    }
    let invalid = fixture.0.join("Invalid.java");
    fs::write(
        &invalid,
        "class Invalid {boolean check(Object value){return value instanceof Ordinary();}}",
    )
    .unwrap();
    let mut config = CompilerConfig::new();
    config.source_files = vec![invalid.to_string_lossy().into_owned()];
    config.output_dir = fixture.0.join("invalid").to_string_lossy().into_owned();
    config.classpath = vec![rust_library.to_string_lossy().into_owned()];
    assert!(
        compile(config)
            .expect_err("ordinary class accepted as a record pattern")
            .join("\n")
            .contains("requires a record type")
    );
    if let Ok(home) = std::env::var("JAVA_HOME") {
        let result = Command::new(Path::new(&home).join("bin/javac.exe"))
            .args(["--release", "21", "-d"])
            .arg(fixture.0.join("java-invalid"))
            .arg("-cp")
            .arg(fixture.0.join("java-library"))
            .arg(&invalid)
            .output()
            .unwrap();
        assert!(!result.status.success());
    }
}
