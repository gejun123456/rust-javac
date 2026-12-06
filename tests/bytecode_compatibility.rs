use rusty_javac::{CompilerConfig, compile};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static NEXT_TEMP_DIR: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let unique = NEXT_TEMP_DIR.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("{prefix}-{}-{nanos}-{unique}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn compile_and_verify(class_name: &str, source: &str) {
    compile_and_verify_version(class_name, source, 21);
}

#[test]
fn initializer_blocks_run_in_source_order_once_per_constructor_chain() {
    for version in [8, 21] {
        compile_and_verify_version(
            "InitializationOrder",
            r#"
class Recorder {
    static String trace = "";
    static int mark(String name) { trace += name; return trace.length(); }
}
class Ordered {
    static int a = Recorder.mark("A");
    static { int x = Recorder.mark("B"); }
    static int c = Recorder.mark("C");
    int x = Recorder.mark("x");
    { int x = Recorder.mark("y"); }
    int z = Recorder.mark("z");
    Ordered() { this(1); Recorder.mark("E"); }
    Ordered(int x) { Recorder.mark("D"); }
}
enum InitializedEnum {
    A, B;
    static int length = values().length;
    static { if (length != 2) throw new AssertionError("enum static block"); }
}
class AllowedForwardFields {
    int first=this.later;
    int assigned=(later=2);
    int later=3;
    int fromStatic=staticLater;
    static int staticLater=7;
    int fromMethod=read();
    int fromAnonymous=new Object(){int get(){return last;}}.get();
    int last=9;
    int read(){return last;}
}
public class InitializationOrder {
    public static void main(String[] args) {
        Ordered value = new Ordered();
        if (!Recorder.trace.equals("ABCxyzDE")) throw new AssertionError(Recorder.trace);
        if (InitializedEnum.length != 2) throw new AssertionError("enum values array ordering");
        AllowedForwardFields forward=new AllowedForwardFields();
        if(forward.first!=0 || forward.assigned!=2 || forward.later!=3 || forward.fromStatic!=7
            || forward.fromMethod!=0 || forward.fromAnonymous!=0)throw new AssertionError("forward field scopes");
    }
}
"#,
            version,
        );
    }
}

#[test]
fn local_constants_and_numeric_lvalues_preserve_java_semantics() {
    compile_and_verify(
        "NumericPlaces",
        r#"
class NumericHolder { long value = 10L; static byte small = 127; }
public class NumericPlaces {
    static int calls;
    static final int number = 3;
    static NumericHolder holder = new NumericHolder();
    static NumericHolder receiver() { calls++; return holder; }
    public static void main(String[] args) {
        final String prefix = "hello";
        if ((prefix + "world") != "helloworld") throw new AssertionError("local string constant");
        { int number = 9; if (number != 9) throw new AssertionError("shadow"); }
        if (number != 3) throw new AssertionError("constant scope");
        if (receiver().value++ != 10L || calls != 1 || holder.value != 11L) throw new AssertionError("post long field");
        if (++receiver().value != 12L || calls != 2) throw new AssertionError("pre long field");
        NumericHolder.small++;
        if (NumericHolder.small != -128) throw new AssertionError("byte narrowing");
        long local = 5L;
        local++;
        if (local != 6L) throw new AssertionError("local long increment");
        double[] array = { 1.5 };
        int index = 0;
        double old = array[index++]++;
        if (index != 1 || old != 1.5 || array[0] != 2.5) throw new AssertionError("array increment");
        receiver().value += 2.5;
        if (holder.value != 14L || calls != 3) throw new AssertionError("compound numeric promotion");
    }
}
"#,
    );
}

#[test]
fn constant_values_preserve_initialization_and_receiver_effects() {
    compile_and_verify(
        "ConstantSemantics",
        r#"
class Counter { static int calls; }
class ConstantHolder {
    static final int NUMBER = (2147483647 + 1) >>> 30;
    static final long LONG = (-9223372036854775807L - 1L) / -1L;
    static final String TEXT = "prefix" + (char)65 + (byte)255 + true;
    final int INSTANCE = 17;
    static Integer BOXED = Integer.valueOf(9);
    static int initialized = initialize();
    static int initialize() { Counter.calls++; return 1; }
}

public class ConstantSemantics {
    static ConstantHolder receiver() { Counter.calls++; return null; }
    public static void main(String[] args) {
        if (ConstantHolder.NUMBER != 2) throw new AssertionError("int overflow/shift");
        if (ConstantHolder.LONG != Long.MIN_VALUE) throw new AssertionError("long overflow");
        if (ConstantHolder.TEXT != "prefixA-1true") throw new AssertionError("string interning");
        if (Counter.calls != 0) throw new AssertionError("constant initialized its class");
        if (receiver().NUMBER != 2 || Counter.calls != 1) throw new AssertionError("static qualifier");
        boolean npe = false;
        try { int ignored = receiver().INSTANCE; } catch (NullPointerException expected) { npe = true; }
        if (!npe || Counter.calls != 2) throw new AssertionError("instance qualifier");
        if (ConstantHolder.BOXED.intValue() != 9 || Counter.calls != 3) throw new AssertionError("nonconstant initialization");
    }
}
"#,
    );
}

#[test]
fn enum_values_helper_avoids_user_method_collisions() {
    compile_and_verify(
        "EnumSemantics",
        r#"
enum SampleEnum {
    A, B;
    static SampleEnum[] $values() { return null; }
}
public class EnumSemantics {
    public static void main(String[] args) {
        SampleEnum[] first = SampleEnum.values();
        first[0] = null;
        if (SampleEnum.values()[0] != SampleEnum.A) throw new AssertionError("values must clone");
        if (SampleEnum.valueOf("B") != SampleEnum.B) throw new AssertionError("valueOf");
        if (SampleEnum.$values() != null) throw new AssertionError("synthetic helper collision");
    }
}
"#,
    );
}

fn compile_and_verify_version(class_name: &str, source: &str, java_version: u32) {
    let dir = TempDir::new("rusty-javac-compat");
    let src_dir = dir.path().join("src");
    let out_dir = dir.path().join("out");
    fs::create_dir_all(&src_dir).unwrap();
    fs::create_dir_all(&out_dir).unwrap();

    let source_files = if source.starts_with("// SOURCE:") {
        source
            .split("// SOURCE:")
            .skip(1)
            .map(|unit| {
                let (name, contents) = unit.split_once('\n').unwrap();
                let path = src_dir.join(name.trim());
                fs::write(&path, contents).unwrap();
                path
            })
            .collect::<Vec<_>>()
    } else {
        let path = src_dir.join(format!("{class_name}.java"));
        fs::write(&path, source).unwrap();
        vec![path]
    };

    let mut config = CompilerConfig::new();
    config.java_version = java_version;
    config.source_files = source_files
        .iter()
        .map(|path| path.to_string_lossy().into_owned())
        .collect();
    config.output_dir = out_dir.to_string_lossy().into_owned();
    compile(config).unwrap_or_else(|errors| panic!("compile failed:\n{}", errors.join("\n")));

    let class_bytes = fs::read(out_dir.join(format!("{class_name}.class"))).unwrap();
    let major = u16::from_be_bytes([class_bytes[6], class_bytes[7]]);
    assert_eq!(
        major,
        (44 + java_version) as u16,
        "unexpected classfile major version"
    );

    if let Ok(java_home) = std::env::var("JAVA_HOME") {
        let java =
            Path::new(&java_home)
                .join("bin")
                .join(if cfg!(windows) { "java.exe" } else { "java" });
        if java.is_file() {
            let output = Command::new(&java)
                .arg("-Xverify:all")
                .arg("-cp")
                .arg(&out_dir)
                .arg(class_name)
                .output()
                .expect("failed to launch java");
            assert!(
                output.status.success(),
                "java -Xverify:all failed for {class_name}:\nstdout: {}\nstderr: {}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            let reference = dir.path().join("javac");
            fs::create_dir_all(&reference).unwrap();
            let javac = Path::new(&java_home).join("bin").join(if cfg!(windows) {
                "javac.exe"
            } else {
                "javac"
            });
            let compiled = Command::new(javac)
                .args(["-encoding", "UTF-8", "-proc:none", "-g", "--release"])
                .arg(java_version.to_string())
                .arg("-d")
                .arg(&reference)
                .args(&source_files)
                .output()
                .unwrap();
            assert!(
                compiled.status.success(),
                "javac rejected fixture {class_name}: {}",
                String::from_utf8_lossy(&compiled.stderr)
            );
            let expected = Command::new(&java)
                .args(["-Xverify:all", "-cp"])
                .arg(&reference)
                .arg(class_name)
                .output()
                .unwrap();
            assert!(
                expected.status.success(),
                "javac fixture failed: {}",
                String::from_utf8_lossy(&expected.stderr)
            );
            assert_eq!(
                output.stdout, expected.stdout,
                "runtime output differs from javac"
            );
        }
    }
}

#[test]
fn multidimensional_arrays_and_frame_merges_verify_and_run() {
    compile_and_verify(
        "ArraysAndFrames",
        r#"
import java.io.ByteArrayInputStream;
import java.io.InputStream;

public class ArraysAndFrames {
    static String[][] matrix = { { "a", "b" }, { "c" } };
    static char[][] table = new char[4][];

    static int readFirst(boolean flag) throws Exception {
        InputStream in = null;
        try {
            if (flag) {
                in = new ByteArrayInputStream(new byte[] { 42 });
            } else {
                in = new ByteArrayInputStream(new byte[] { 7 });
            }
            return in.read();
        } catch (RuntimeException e) {
            return -1;
        } finally {
            if (in != null) {
                in.close();
            }
        }
    }

    public static void main(String[] args) throws Exception {
        table[0] = new char[] { 'x' };
        if (!"b".equals(matrix[0][1]) || table[0][0] != 'x' || readFirst(true) != 42) {
            throw new AssertionError("unexpected result");
        }
    }
}
"#,
    );
}

#[test]
fn switches_loops_and_try_break_verify_and_run() {
    compile_and_verify(
        "SwitchAndLoop",
        r#"
public class SwitchAndLoop {
    static final String PNG = "image/png";
    static final String JPG = "image/jpg";

    static String ext(String prefix) {
        switch (prefix) {
            case PNG:
                return "png";
            case JPG:
                return "jpg";
            default:
                return "";
        }
    }

    static boolean checkByte(byte b) {
        final byte A = 10;
        final byte B = (byte) 0xAC;
        switch (b) {
            case A:
                return true;
            case B:
                if (b < 0) {
                    return true;
                }
            default:
                return false;
        }
    }

    static int switchInTry(int n) {
        int out = 0;
        try {
            switch (n) {
                case 1:
                    out = 10;
                    break;
                default:
                    return -1;
            }
        } catch (RuntimeException e) {
            return -2;
        }
        return out;
    }

    static int loopAtZero(int count) {
        while (count > 0) {
            count--;
        }
        return count;
    }

    public static void main(String[] args) {
        if (!"png".equals(ext("image/png"))
                || !"".equals(ext("other"))
                || !checkByte((byte) 10)
                || !checkByte((byte) 0xAC)
                || checkByte((byte) 1)
                || switchInTry(1) != 10
                || loopAtZero(3) != 0) {
            throw new AssertionError("unexpected result");
        }
    }
}
"#,
    );
}

#[test]
fn boxing_ternary_and_long_shifts_verify_and_run() {
    compile_and_verify(
        "BoxingAndShifts",
        r#"
public class BoxingAndShifts {
    static Integer boolToInt(Object v) {
        if (v instanceof Boolean) {
            return ((Boolean) v) ? 1 : 0;
        }
        return null;
    }

    static Character toChar(Object v, Character def) {
        String s = v == null ? "" : v.toString();
        return s.isEmpty() ? def : s.charAt(0);
    }

    static boolean eqBoolean(Boolean b) {
        return b != null && b == true;
    }

    static int variantBits(long leastSigBits) {
        long x = leastSigBits;
        x >>>= 1L;
        return (int) ((leastSigBits >>> (64 - (leastSigBits >>> 62))) & (x >> 62));
    }

    public static void main(String[] args) {
        if (boolToInt(Boolean.TRUE) != 1
                || toChar("hi", 'z') != 'h'
                || toChar("", 'z') != 'z'
                || !eqBoolean(Boolean.TRUE)
                || variantBits(0L) != 0) {
            throw new AssertionError("unexpected result");
        }
    }
}
"#,
    );
}

#[test]
fn capturing_lambdas_generic_calls_and_typevar_returns_verify_and_run() {
    compile_and_verify(
        "LambdasAndGenerics",
        r#"
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Comparator;
import java.util.List;
import java.util.stream.Collectors;

public class LambdasAndGenerics {
    interface Callback<T> {
        T call();
    }

    private String prefix = "p:";

    private <T> T invokeCallback(Callback<T> cb) {
        return cb.call();
    }

    public String runTyped() {
        return invokeCallback(new Callback<String>() {
            @Override
            public String call() {
                return prefix + "ok";
            }
        });
    }

    public static void main(String[] args) {
        List<String> keep = Arrays.asList("a", "c");
        List<String> items = new ArrayList<String>(Arrays.asList("a", "b", "c"));
        items.removeIf(item -> !keep.contains(item));

        List<Object[]> rows = new ArrayList<Object[]>();
        rows.add(new Object[] { "two", Integer.valueOf(2) });
        rows.add(new Object[] { "one", Integer.valueOf(1) });
        List<Object[]> sorted = rows.stream()
                .sorted(Comparator.comparing(arr -> (Integer) arr[1]))
                .collect(Collectors.toList());

        LambdasAndGenerics self = new LambdasAndGenerics();
        if (items.size() != 2
                || !((String) sorted.get(0)[0]).equals("one")
                || !"p:ok".equals(self.runTyped())) {
            throw new AssertionError("unexpected result");
        }
    }
}
"#,
    );
}

#[test]
fn java8_private_nest_bridges_verify_and_run() {
    compile_and_verify_version(
        "Java8Bridges",
        r#"
import java.util.function.Supplier;

public class Java8Bridges {
    private static final String STATIC_SECRET = "s:";
    private final String instanceSecret = "i:";

    private static String secretHelper(String x) {
        return STATIC_SECRET + x;
    }

    private String instanceHelper(String x) {
        return instanceSecret + x;
    }

    private static class InnerBox {
        private final int value;

        private InnerBox(int value) {
            this.value = value;
        }

        private int readValue() {
            return value;
        }
    }

    public String run() {
        InnerBox box = new InnerBox(7);
        Supplier<String> supplier = new Supplier<String>() {
            @Override
            public String get() {
                return secretHelper("a") + "/" + instanceHelper("b") + "/" + instanceSecret + box.readValue() + "/" + box.value;
            }
        };
        return supplier.get();
    }

    public static void main(String[] args) {
        String out = new Java8Bridges().run();
        if (!"s:a/i:b/i:7/7".equals(out)) {
            throw new AssertionError("unexpected result: " + out);
        }
    }
}
"#,
        8,
    );
}

#[test]
fn annotations_survive_reflection_with_retention_defaults_and_arrays() {
    for version in [8, 21] {
        compile_and_verify_version(
            "AnnotationSemantics",
            r#"
import java.lang.annotation.Retention;
import java.lang.annotation.RetentionPolicy;
import java.lang.annotation.Target;
import java.lang.annotation.ElementType;
@Retention(RetentionPolicy.RUNTIME)
@Target({ElementType.TYPE, ElementType.FIELD, ElementType.METHOD, ElementType.PARAMETER})
@interface RuntimeMark {
    String name() default "default";
    String[] paths() default {};
    long big() default Long.MIN_VALUE;
    double width() default 2.5;
    char letter() default 'Z';
    byte tiny() default -1;
    Class<?> type() default int[].class;
    ElementType[] kinds() default {ElementType.FIELD, ElementType.FIELD};
}
@Retention(RetentionPolicy.CLASS)
@interface ClassMark {}
@Retention(RetentionPolicy.SOURCE)
@interface SourceMark {}
@Retention(RetentionPolicy.RUNTIME)
@interface EnumMark {ScopeEnum value();}
@Retention(RetentionPolicy.RUNTIME)
@Target({ElementType.METHOD,ElementType.TYPE_USE})
@interface BothMark {}
@EnumMark(ScopeEnum.RED)
enum ScopeEnum {@EnumMark(RED) RED}
@RuntimeMark(name="controller", paths="/system")
@ClassMark @SourceMark
public class AnnotationSemantics {
    @BothMark public <T> void mixedTarget() {}
    @RuntimeMark(name="inject") public String field;
    @RuntimeMark(name="route")
    public void action(@RuntimeMark(name="parameter") String value) {}
    public static void main(String[] args) throws Exception {
        RuntimeMark type = AnnotationSemantics.class.getAnnotation(RuntimeMark.class);
        if (ScopeEnum.class.getAnnotation(EnumMark.class).value() != ScopeEnum.RED
            || ScopeEnum.class.getField("RED").getAnnotation(EnumMark.class).value() != ScopeEnum.RED)
            throw new AssertionError("qualified and lexical enum annotation constants");
        if (type == null || !type.name().equals("controller")) throw new AssertionError("class retention");
        if (type.paths().length != 1 || !type.paths()[0].equals("/system")) throw new AssertionError("array shorthand");
        if (type.big() != Long.MIN_VALUE || type.width() != 2.5 || type.letter() != 'Z' || type.tiny() != -1) throw new AssertionError("numeric defaults");
        if (type.type() != int[].class) throw new AssertionError("class default");
        if (type.kinds().length != 2 || type.kinds()[0] != type.kinds()[1]) throw new AssertionError("ordinary enum arrays may repeat");
        if (AnnotationSemantics.class.getAnnotations().length != 1) throw new AssertionError("retention filtering");
        RuntimeMark field = AnnotationSemantics.class.getField("field").getAnnotation(RuntimeMark.class);
        if (!field.name().equals("inject")) throw new AssertionError("field annotation");
        java.lang.reflect.Method method = AnnotationSemantics.class.getMethod("action", String.class);
        if (!method.getAnnotation(RuntimeMark.class).name().equals("route")) throw new AssertionError("method annotation");
        RuntimeMark parameter = (RuntimeMark) method.getParameterAnnotations()[0][0];
        if (!parameter.name().equals("parameter")) throw new AssertionError("parameter annotation");
        java.lang.reflect.Method mixed = AnnotationSemantics.class.getMethod("mixedTarget");
        if (mixed.getAnnotation(BothMark.class) == null
            || mixed.getAnnotatedReturnType().getAnnotations().length != 0)
            throw new AssertionError("void has a declaration annotation and no annotated return type");
    }
}
"#,
            version,
        );
    }
}

#[test]
fn supertype_type_annotations_keep_paths_in_named_and_anonymous_classes() {
    for version in [8,21] {
        compile_and_verify_version("SuperAnnotations", r#"
import java.lang.annotation.*;
import java.lang.reflect.*;
import java.util.List;
@Target(ElementType.TYPE_USE)@Retention(RetentionPolicy.RUNTIME)@interface Mark {int value();}
@Target(ElementType.TYPE_USE)@Retention(RetentionPolicy.CLASS)@interface Invisible {}
@Target(ElementType.TYPE_USE)@Retention(RetentionPolicy.SOURCE)@interface Source {}
class Parent<T>{}
interface Contract<T>{}
class Named extends @Mark(1) @Invisible @Source Parent<@Mark(2) List<@Mark(3) String @Mark(4)[]>>
    implements @Mark(5) Contract<@Mark(6) List<@Mark(7) String>> {}
class Wild extends Parent<List<@Mark(12) ? extends @Mark(13) Number>> {}
class Holder {static class Nested<T>{}}
class StaticNested extends Holder.@Mark(14) Nested<@Mark(15) String> {}
public class SuperAnnotations {
    static void check(AnnotatedType type,int value){
        Mark annotation=type.getAnnotation(Mark.class);
        if(annotation==null||annotation.value()!=value)throw new AssertionError("type path "+value);
    }
    static AnnotatedType argument(AnnotatedType type){return ((AnnotatedParameterizedType)type).getAnnotatedActualTypeArguments()[0];}
    public static void main(String[]args){
        AnnotatedType type=Named.class.getAnnotatedSuperclass();check(type,1);
        if(type.getAnnotations().length!=1)throw new AssertionError("retention");
        AnnotatedType list=argument(type);check(list,2);
        AnnotatedType array=argument(list);check(array,4);check(((AnnotatedArrayType)array).getAnnotatedGenericComponentType(),3);
        AnnotatedType contract=Named.class.getAnnotatedInterfaces()[0];check(contract,5);check(argument(contract),6);check(argument(argument(contract)),7);
        AnnotatedType anonymous=new @Mark(8) Parent<@Mark(9) String>(){}.getClass().getAnnotatedSuperclass();
        check(anonymous,8);check(argument(anonymous),9);
        AnnotatedType anonymousInterface=new @Mark(10) Contract<@Mark(11) String>(){}.getClass().getAnnotatedInterfaces()[0];
        check(anonymousInterface,10);check(argument(anonymousInterface),11);
        AnnotatedType wildcard=argument(argument(Wild.class.getAnnotatedSuperclass()));check(wildcard,12);
        check(((AnnotatedWildcardType)wildcard).getAnnotatedUpperBounds()[0],13);
        AnnotatedType nested=StaticNested.class.getAnnotatedSuperclass();check(nested,14);check(argument(nested),15);
    }
}
"#,version);
    }
}

#[test]
fn private_member_types_hide_ancestors_without_shadowing_packages_in_subclasses() {
    for version in [8,21] {
        compile_and_verify_version("TypeNamespace", r#"// SOURCE: NamespaceTypes.java
package cyclic;
class A {public class cyclic {}}
class B extends cyclic.A {private class cyclic {}}
class C extends cyclic.B {cyclic.C field;}
public class NamespaceTypes {public static boolean check(){return new C().field==null;}}
// SOURCE: TypeNamespace.java
public class TypeNamespace {public static void main(String[]args){
    if(!cyclic.NamespaceTypes.check())throw new AssertionError();}}
"#,version);
    }
}

#[test]
fn multicatch_generic_interfaces_keep_common_arguments_for_calls_and_assignments() {
    for version in [8,21] {
        compile_and_verify_version("GenericCatch", r#"
public class GenericCatch {
    interface Foo<T>{T value();}
    static class A extends Exception implements Foo<Integer>{public Integer value(){return 1;}}
    static class B extends Exception implements Foo<Integer>{public Integer value(){return 2;}}
    static int check(boolean flag){try{if(flag)throw new A();else throw new B();}
        catch(A|B exception){Foo<Integer> value=exception;return value.value();}}
    public static void main(String[]args){if(check(true)!=1||check(false)!=2)throw new AssertionError();}
}
"#,version);
    }
}

#[test]
fn public_inherited_member_types_keep_the_accessible_source_qualifier() {
    for version in [8,21] {
        compile_and_verify_version("QualifierAccess", r#"// SOURCE: Hidden.java
package p;class Hidden {public static class Inner {public int value(){return 7;}}}
// SOURCE: Visible.java
package p;public class Visible extends Hidden {}
// SOURCE: QualifierAccess.java
public class QualifierAccess extends p.Visible.Inner {
    p.Visible.Inner field;
    public static void main(String[]args){if(new QualifierAccess().value()!=7)throw new AssertionError();}
}
"#, version);
    }
}

#[test]
fn class_headers_preserve_lexical_types_and_imports_keep_java_precedence() {
    for version in [8,21] {
        compile_and_verify_version("HeaderScopes", r#"
import java.util.Date;
import java.sql.*;
import java.util.Map.*;
import static java.util.Map.*;
class OuterScope {
    static class Bound {}
    interface Contract {}
    static class Child<T extends Bound> implements Contract {class Nested {} Nested value;}
}
class ScopeParent {interface Contract {} Contract value;}
class ScopeChild extends ScopeParent implements ScopeParent.Contract {}
class HeaderBase<T> {}
class GenericHeader extends HeaderBase<GenericHeader.N> {static class N{}}
class BoundedHeader<T extends BoundedHeader.N> {static class N{}}
public class HeaderScopes {
    Entry<String,String> entry;
    public static void main(String[] args) {
        Date date = new Date(1L);
        if (date.getTime() != 1L || new OuterScope.Child<OuterScope.Bound>().value != null
            || new ScopeChild().value != null) throw new AssertionError("header scope");
    }
}
"#, version);
    }
}

#[test]
fn source_constants_resolve_across_files_and_anonymous_classes() {
    compile_and_verify(
        "ConstantGraph",
        r#"// SOURCE: ConstantGraph.java
public class ConstantGraph {
    public static void main(String[] args) {
        if (Left.VALUE != 42 || Left.TEXT != "answer:42") throw new AssertionError("constant graph");
        if (GraphInit.calls != 0) throw new AssertionError("constant class initialized");
        final String local = "captured";
        java.util.concurrent.Callable<String> task = new java.util.concurrent.Callable<String>() {
            public String call() { return local + "Constant"; }
        };
        try { if (task.call() != "capturedConstant") throw new AssertionError("captured constant"); }
        catch (Exception e) { throw new AssertionError(e); }
    }
}
// SOURCE: Right.java
class Right { static final int BASE = 21; }
class GraphInit { static int calls; static int touch() { calls++; return 0; } }
// SOURCE: Left.java
class Left {
    static final int VALUE = Right.BASE * 2;
    static final String TEXT = "answer:" + VALUE;
    static int touch = GraphInit.touch();
}
"#,
    );
}

#[test]
fn private_nested_writes_and_inner_class_reflection_match_javac() {
    for version in [8, 21] {
        compile_and_verify_version(
            "NestedMetadata",
            r#"
public class NestedMetadata {
    private static long count;
    private static class Inner {
        private int value;
        static void update() { count++; }
    }
    static Object create() { return new Object() {}; }
    public static void main(String[] args) throws Exception {
        Inner inner = new Inner();
        inner.value = 3;
        inner.value += 2;
        Inner.update();
        if (inner.value != 5 || count != 1L) throw new AssertionError("private write");
        if (Inner.class.getDeclaringClass() != NestedMetadata.class) throw new AssertionError("declaring class");
        if (!Inner.class.getSimpleName().equals("Inner")) throw new AssertionError("inner name");
        if (!java.lang.reflect.Modifier.isPrivate(Inner.class.getModifiers())) throw new AssertionError("inner access");
        Class<?> anonymous = create().getClass();
        if (!anonymous.isAnonymousClass()) throw new AssertionError("anonymous flag");
        if (!anonymous.getEnclosingMethod().getName().equals("create")) throw new AssertionError("enclosing method");
    }
}
"#,
            version,
        );
    }
}

#[test]
fn floating_constants_and_nan_comparisons_match_javac() {
    let mut source = String::from(
        "public class FloatConstants { static boolean greater(double a, double b) { return a > b; } public static void main(String[] args) { if (greater(Double.NaN, 0.0)) throw new AssertionError(); if (1.0 / -0.0 != Double.NEGATIVE_INFINITY) throw new AssertionError();",
    );
    let mut state = 0x6a09e667f3bcc909u64;
    for value in [
        f64::MIN_POSITIVE,
        f64::from_bits(1),
        f64::MAX,
        1e23,
        -0.0,
        1e7,
        1e-3,
        1e-4,
    ] {
        source.push_str(&format!("System.out.println(\"d:\" + {value:e}d);"));
    }
    for _ in 0..128 {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        let double = f64::from_bits(state);
        if double.is_finite() {
            source.push_str(&format!("System.out.println(\"d:\" + {double:e}d);"));
        }
        let single = f32::from_bits(state as u32);
        if single.is_finite() {
            source.push_str(&format!("System.out.println(\"f:\" + {single:e}f);"));
        }
    }
    source.push_str("} }");
    compile_and_verify("FloatConstants", &source);
}

#[test]
fn escaped_literals_and_octal_and_unsigned_hex_match_javac() {
    compile_and_verify(
        "LiteralSemantics",
        r#"
public class LiteralSemantics {
    public static void main(String[] args) {
        System.out.println("\\n\\t\\r\\\\\"\n\t\r\b\f\141\377\0");
        System.out.println((int)'\141');
        System.out.println((int)'\u0041');
        System.out.println(0777);
        System.out.println(-2147483648);
        System.out.println((-2147483648));
        System.out.println(0xffff_ffff);
        System.out.println(037777777777);
        System.out.println(0b11111111111111111111111111111111);
        System.out.println(0xffffffffffffffffL);
        System.out.println(-9223372036854775808L);
        System.out.println(0x8000000000000000L);
        System.out.println(new Literal$Name().value());
    }
}
class Literal$Name {int value(){return 1;}}
"#,
    );
}

#[test]
fn generic_field_constructor_and_interface_signatures_match_javac() {
    compile_and_verify(
        "GenericMetadata",
        r#"
import java.util.List;
interface ParentInterface<T> {}
class GenericHolder<E extends Enum<E>> {
    List<? extends Number> field;
    GenericHolder(List<String> values) {}
}
public class GenericMetadata {
    public static void main(String[] args) throws Exception {
        System.out.println(GenericHolder.class.getDeclaredField("field").getGenericType());
        System.out.println(GenericHolder.class.getDeclaredConstructor(List.class).getGenericParameterTypes()[0]);
        System.out.println(GenericHolder.class.getTypeParameters()[0].getBounds()[0]);
        System.out.println(ParentInterface.class.getTypeParameters()[0].getName());
        ParentInterface<String> value = new ParentInterface<String>() {};
        System.out.println(value.getClass().getGenericInterfaces()[0]);
    }
}
"#,
    );
}

#[test]
fn type_use_annotations_preserve_targets_and_array_paths() {
    compile_and_verify(
        "TypeMetadata",
        r#"
import java.lang.annotation.*;
import java.lang.reflect.*;
@Retention(RetentionPolicy.RUNTIME)
@Target({ElementType.TYPE_USE, ElementType.FIELD, ElementType.METHOD, ElementType.PARAMETER})
@interface TypeMark {}
public class TypeMetadata {
    @TypeMark public String[] field;
    @TypeMark public String route(@TypeMark String first, @TypeMark String second) { return first; }
    public static void main(String[] args) throws Exception {
        Field field = TypeMetadata.class.getField("field");
        System.out.println(field.getAnnotations().length);
        AnnotatedArrayType array = (AnnotatedArrayType) field.getAnnotatedType();
        System.out.println(array.getAnnotations().length);
        System.out.println(array.getAnnotatedGenericComponentType().getAnnotations().length);
        Method method = TypeMetadata.class.getMethod("route", String.class, String.class);
        System.out.println(method.getAnnotatedReturnType().getAnnotations().length);
        System.out.println(method.getAnnotatedParameterTypes()[0].getAnnotations().length);
        System.out.println(method.getAnnotatedParameterTypes()[1].getAnnotations().length);
    }
}


"#,
    );
}

#[test]
fn volatile_and_transient_fields_preserve_visibility_and_serialization_contracts() {
    for version in [8, 21] {
        compile_and_verify_version(
            "FieldModifiers",
            r#"
import java.io.*;
import java.lang.reflect.Modifier;
class SessionState implements Serializable {
    private static final long serialVersionUID = 1L;
    volatile boolean enabled;
    transient String secret = "must not be serialized";
    int persisted = 42;
}
public class FieldModifiers {
    public static void main(String[] args) throws Exception {
        if (!Modifier.isVolatile(SessionState.class.getDeclaredField("enabled").getModifiers()))
            throw new AssertionError("volatile modifier lost");
        if (!Modifier.isTransient(SessionState.class.getDeclaredField("secret").getModifiers()))
            throw new AssertionError("transient modifier lost");
        ByteArrayOutputStream bytes = new ByteArrayOutputStream();
        ObjectOutputStream output = new ObjectOutputStream(bytes);
        output.writeObject(new SessionState());
        output.close();
        ObjectInputStream input = new ObjectInputStream(new ByteArrayInputStream(bytes.toByteArray()));
        SessionState restored = (SessionState) input.readObject();
        if (restored.secret != null || restored.persisted != 42)
            throw new AssertionError("serialization contract changed");
    }
}
"#,
            version,
        );
    }
}

#[test]
fn static_imported_annotation_enums_fields_and_constant_shadowing_match_javac() {
    for version in [8, 21] {
        compile_and_verify_version(
            "ScopeRegression",
            r#"
import java.lang.annotation.*;
import static java.lang.annotation.RetentionPolicy.RUNTIME;
import static java.lang.annotation.ElementType.TYPE;
class Payload { int number = 11; }
@Retention(RUNTIME)
@Target(TYPE)
@interface Marker {
    Payload VALUE = new Payload();
    String value() default "ok";
}
@Marker
public class ScopeRegression {
    static final int NUMBER = 1;
    static class Shadow {
        static int NUMBER = initialize();
        static int initialize() { return 7; }
        static int read() { return NUMBER; }
    }
    static class InScope { static int read() { return NUMBER; } }
    public static void main(String[] args) {
        if (Shadow.read() != 7) throw new AssertionError("outer constant replaced a shadowing field");
        if (InScope.read() != 1) throw new AssertionError("outer constant lookup");
        final int NUMBER = 4;
        final int copy = NUMBER;
        if (copy != 4) throw new AssertionError("local constant scope");
        Marker annotation = ScopeRegression.class.getAnnotation(Marker.class);
        if (annotation == null || !annotation.value().equals("ok")) throw new AssertionError("static imported retention");
        if (Marker.VALUE.number != 11) throw new AssertionError("annotation constant field initialization");
    }
}
"#,
            version,
        );
    }
}

#[test]
fn long_constant_expression_chains_do_not_overflow_the_compiler_stack() {
    let expression = vec!["\"x\""; 32001].join("+");
    let source = format!(
        "public class DeepConstants {{ static final String VALUE = {expression}; public static void main(String[] args) {{ if (VALUE.length() != 32001) throw new AssertionError(); }} }}"
    );
    compile_and_verify("DeepConstants", &source);
}

#[test]
fn lambda_blocks_preserve_statements_captures_and_return_values() {
    for version in [8, 21] {
        compile_and_verify_version(
            "LambdaBlocks",
            r#"
import java.util.function.IntUnaryOperator;
import java.util.function.Supplier;
public class LambdaBlocks {
    int count;
    void exercise() {
        int base = 7;
        IntUnaryOperator add = value -> {
            int total = base;
            for (int i = 0; i < value; i++) { total += 2; }
            if (value < 0) return -1;
            return total;
        };
        Runnable action = () -> { count++; count += base; };
        action.run();
        Supplier<String> nested = () -> {
            Supplier<String> inner = () -> { return "kept"; };
            return inner.get();
        };
        if (add.applyAsInt(3) != 13 || add.applyAsInt(-1) != -1 || count != 8
            || !nested.get().equals("kept")) throw new AssertionError("lambda block lost");
        Supplier<Runnable> factory = () -> { return () -> { count++; }; };
        factory.get().run();
        if (count != 9) throw new AssertionError("nested lambda return context");
        Runnable throwing = () -> { throw new IllegalStateException("kept"); };
        boolean caught = false;
        try { throwing.run(); } catch (IllegalStateException expected) { caught = true; }
        if (!caught) throw new AssertionError("lambda throw lost");
    }
    public static void main(String[] args) { new LambdaBlocks().exercise(); }
}
"#,
            version,
        );
    }
}

#[test]
fn nested_annotation_defaults_are_values_not_type_use_locations() {
    compile_and_verify(
        "NestedAnnotationDefaults",
        r#"
import java.lang.annotation.*;
@Target(ElementType.METHOD) @Retention(RetentionPolicy.RUNTIME)
@interface MethodOnly { String value(); }
@Retention(RetentionPolicy.RUNTIME)
@interface Container { MethodOnly[] value() default { @MethodOnly("default"), }; }
@Container public class NestedAnnotationDefaults {
    public static void main(String[] args) {
        Container value = NestedAnnotationDefaults.class.getAnnotation(Container.class);
        if (value.value().length != 1 || !value.value()[0].value().equals("default"))
            throw new AssertionError("nested annotation default");
    }
}
"#,
    );
}

#[test]
fn lambdas_in_initializers_and_constructor_arguments_keep_their_contexts() {
    for version in [8, 21] {
        compile_and_verify_version(
            "LambdaInitialization",
            r#"
import java.util.function.*;
class ParentWithPredicate {
    ParentWithPredicate(Predicate<String> p) { if (!p.test("ok")) throw new AssertionError("super lambda"); }
}
public class LambdaInitialization extends ParentWithPredicate {
    static int trace;
    static IntSupplier first = () -> 11;
    static IntSupplier second = () -> 22;
    static { IntSupplier block = () -> 33; trace = block.getAsInt(); }
    int value = 4;
    IntSupplier field = () -> value;
    { IntSupplier block = () -> value + 3; value = block.getAsInt(); }
    LambdaInitialization() { this(s -> s.equals("ok")); }
    LambdaInitialization(Predicate<String> p) { super(s -> s.equals("ok")); if (!p.test("ok")) throw new AssertionError("this lambda"); }
    public static void main(String[] args) {
        LambdaInitialization a = new LambdaInitialization();
        LambdaInitialization b = new LambdaInitialization(s -> s.length() == 2);
        if (first.getAsInt() != 11 || second.getAsInt() != 22 || trace != 33
            || a.field.getAsInt() != 7 || b.field.getAsInt() != 7)
            throw new AssertionError("initializer lambda context");
        IntSupplier nested = new IntSupplier() { IntSupplier own = () -> 44; public int getAsInt() { return own.getAsInt(); } };
        if (nested.getAsInt() != 44) throw new AssertionError("anonymous initializer");
    }
}
"#,
            version,
        );
    }
}

#[test]
fn intersection_lambda_interfaces_and_serialization_round_trips_match_javac() {
    for version in [8, 21] {
        compile_and_verify_version(
            "IntersectionLambdas",
            r#"
import java.io.*;
public class IntersectionLambdas implements Serializable {
    interface Tag {}
    interface Text extends Serializable { String get(); }
    interface Wide { Object get(); }
    interface Narrow { String get(); }
    int base = 4;
    Text instance() { return () -> "base=" + base; }
    static Object copy(Object value) throws Exception {
        ByteArrayOutputStream bytes = new ByteArrayOutputStream();
        ObjectOutputStream out = new ObjectOutputStream(bytes);
        out.writeObject(value); out.close();
        ObjectInputStream in = new ObjectInputStream(new ByteArrayInputStream(bytes.toByteArray()));
        Object result = in.readObject(); in.close(); return result;
    }
    public static void main(String[] args) throws Exception {
        String text = new String("capture");
        int number = Integer.parseInt("7");
        Text value = (Tag & Text) () -> text + number;
        if (!(value instanceof Tag) || !value.get().equals("capture7")) throw new AssertionError("marker interface");
        Object restored = copy(value);
        if (!(restored instanceof Tag) || !((Text)restored).get().equals("capture7")) throw new AssertionError("captured serialization");
        Text instance = (Text)copy(new IntersectionLambdas().instance());
        if (!instance.get().equals("base=4")) throw new AssertionError("serialized this");
        Object both = (Wide & Narrow) () -> "covariant";
        if (!((Wide)both).get().equals("covariant") || !((Narrow)both).get().equals("covariant")) throw new AssertionError("bridge interfaces");
    }
}
"#,
            version,
        );
    }
}

#[test]
fn method_references_adapt_arguments_and_capture_receivers_once() {
    for version in [8, 21] {
        compile_and_verify_version(
            "MethodReferenceContexts",
            r#"
import java.util.function.*;
class RefParent {
    int sum(Object... values) { return values.length; }
}
public class MethodReferenceContexts extends RefParent {
    static int calls;
    int base;
    MethodReferenceContexts(int value) { base = value; }
    static MethodReferenceContexts receiver() { calls++; return new MethodReferenceContexts(10); }
    int plus(int x) { return base + x; }
    int sum(Object... values) { throw new AssertionError("virtual super reference"); }
    void exercise() {
        BiFunction<Integer,Integer,Integer> ref = super::sum;
        if (ref.apply(1,2) != 2) throw new AssertionError("super varargs");
    }
    public static void main(String[] args) {
        IntUnaryOperator bound = receiver()::plus;
        if (calls != 1 || bound.applyAsInt(2) != 12 || bound.applyAsInt(3) != 13 || calls != 1)
            throw new AssertionError("bound receiver must be evaluated once");
        MethodReferenceContexts mutable = new MethodReferenceContexts(4);
        IntUnaryOperator retained = mutable::plus;
        mutable = null;
        if (retained.applyAsInt(2) != 6) throw new AssertionError("receiver value capture");
        boolean npe = false;
        try { IntUnaryOperator neverCalled = mutable::plus; } catch (NullPointerException expected) { npe = true; }
        if (!npe) throw new AssertionError("method reference null check at creation");
        BiFunction<String,Integer,String> unbound = String::substring;
        if (!unbound.apply("abc",1).equals("bc")) throw new AssertionError("unbound parameters");
        IntFunction<MethodReferenceContexts> constructor = MethodReferenceContexts::new;
        constructor.apply(8).exercise();
    }
}
"#,
            version,
        );
    }
}

#[test]
fn exact_method_references_select_the_more_specific_function_result() {
    compile_and_verify(
        "ReferenceOverloads",
        r#"
public class ReferenceOverloads {
    interface Broad { <T> Object apply(T value); }
    interface Narrow { <U> String apply(U value); }
    static void use(Broad f) { throw new AssertionError("less specific overload"); }
    static void use(Narrow f) { if (!f.apply(1).equals("ok")) throw new AssertionError("result"); }
    static String format(Object x) { return "ok"; }
    static int arraySize(java.util.function.IntFunction<int[]> f) { return f.apply(3).length; }
    public static void main(String[] args) {
        use(ReferenceOverloads::format);
        if (arraySize(int[]::new) != 3) throw new AssertionError("constructor reference arity");
    }
}
"#,
    );
}

#[test]
fn try_resources_close_on_return_initialization_failure_and_suppress_exceptions() {
    for version in [8, 21] {
        compile_and_verify_version(
            "ResourceCleanup",
            r#"
class CloseResource implements AutoCloseable {
    static String trace = "";
    String name; boolean fail;
    CloseResource(String name, boolean fail) {
        this.name=name; this.fail=fail; trace += name;
        if (name.equals("bad")) throw new IllegalStateException("init");
    }
    public void close() { trace += name; if (fail) throw new IllegalStateException(name); }
}
public class ResourceCleanup {
    static int returning() throws Exception {
        try (CloseResource a = new CloseResource("a",false); CloseResource b = new CloseResource("b",false)) { return 7; }
    }
    static int closeFails() throws Exception {
        try (CloseResource a = new CloseResource("a",true); CloseResource b = new CloseResource("b",true)) { return 7; }
    }
    public static void main(String[] args) throws Exception {
        if (returning()!=7 || !CloseResource.trace.equals("abba")) throw new AssertionError("return cleanup");
        CloseResource.trace="";
        try { closeFails(); throw new AssertionError("close exception lost"); }
        catch (IllegalStateException e) {
            if (!e.getMessage().equals("b") || e.getSuppressed().length!=1
                || !e.getSuppressed()[0].getMessage().equals("a") || !CloseResource.trace.equals("abba"))
                throw new AssertionError("return close suppression");
        }
        CloseResource.trace="";
        try (CloseResource a = new CloseResource("a",true); CloseResource b = new CloseResource("b",true)) {
            throw new IllegalArgumentException("body");
        } catch (IllegalArgumentException e) {
            if (e.getSuppressed().length!=2 || !e.getSuppressed()[0].getMessage().equals("b")
                || !e.getSuppressed()[1].getMessage().equals("a")) throw new AssertionError("primary suppression");
        } finally { CloseResource.trace += "z"; }
        if (!CloseResource.trace.equals("abbaz")) throw new AssertionError("finally cleanup");
        CloseResource.trace="";
        try (CloseResource a = new CloseResource("a",false); CloseResource b = new CloseResource("bad",false)) {
            throw new AssertionError("unreachable");
        } catch (IllegalStateException e) { if (!CloseResource.trace.equals("abada")) throw new AssertionError("initialization cleanup"); }
        try (CloseResource missing = null) { }
        CloseResource.trace="";
        try (AutoCloseable resource = new CloseResource("c",false)) { }
        if (!CloseResource.trace.equals("cc")) throw new AssertionError("interface close");
    }
}
"#,
            version,
        );
    }
}

#[test]
fn generic_sam_bounds_and_cast_only_lambdas_keep_their_descriptors() {
    compile_and_verify(
        "BoundedReferences",
        r#"
import java.util.*;
public class BoundedReferences {
    interface Broad { <T extends Number> Object apply(T value); }
    interface Narrow { <U extends Number> String apply(U value); }
    static void use(Broad f) { throw new AssertionError("less specific"); }
    static void use(Narrow f) { if (!f.apply(1).equals("ok")) throw new AssertionError(); }
    static String format(Object value) { return "ok"; }
    static int count;
    public static void main(String[] args) {
        use(BoundedReferences::format);
        ((Runnable) () -> { count++; }).run();
        List<String> values = Arrays.asList("b","a");
        Collections.sort(values, String::compareTo);
        if (count!=1 || !values.get(0).equals("a")) throw new AssertionError("cast or ground target");
    }
}
"#,
    );
}

#[test]
fn contextual_keywords_remain_legal_member_and_variable_names() {
    compile_and_verify(
        "ContextualNames",
        r#"
import java.util.function.IntUnaryOperator;
public class ContextualNames {
    int var = 1;
    int yield = 2;
    int record = 3;
    int sealed = 4;
    int permits = 5;
    static int count;
    static void yield() { count++; }
    public static void main(String[] args) {
        ContextualNames c = new ContextualNames();
        c.var += 2;
        c.yield += 3;
        int yield = 1; yield++; yield += 3;
        IntUnaryOperator f = var -> var + 1;
        Runnable method = ContextualNames::yield;
        method.run();
        if (c.var!=3 || c.yield!=5 || c.record+c.sealed+c.permits!=12 || yield!=5 || f.applyAsInt(2)!=3 || count!=1)
            throw new AssertionError("contextual identifier");
    }
}
"#,
    );
}

#[test]
fn qualified_interface_super_method_references_dispatch_to_the_default() {
    for version in [8, 21] {
        compile_and_verify_version(
            "InterfaceSuperReference",
            r#"
import java.util.function.IntSupplier;
interface RefBase { default int answer() { return 42; } }
interface RefMid extends RefBase { }
interface RefChild extends RefMid { default IntSupplier supplier() { return RefMid.super::answer; } }
public class InterfaceSuperReference implements RefChild {
    public static void main(String[] args) {
        if (new InterfaceSuperReference().supplier().getAsInt()!=42) throw new AssertionError("qualified interface super");
    }
}
"#,
            version,
        );
    }
}

#[test]
fn lambda_results_generic_fields_and_constant_branches_verify_and_run() {
    for version in [8, 21] {
        compile_and_verify_version(
            "LambdaResultFrames",
            r#"
import java.util.function.*;
class ResultBox<T> { T value; ResultBox(T value) { this.value=value; } }
public class LambdaResultFrames {
    static final boolean YES=true;
    static int count;
    static void early() {
        if (YES) return;
        Runnable never = () -> { throw new AssertionError("unreachable"); };
        never.run();
    }
    static Supplier<Runnable> select(boolean first) {
        return () -> first ? new Runnable() { public void run() { count+=1; } } : () -> { count+=2; };
    }
    public static void main(String[] args) {
        Supplier<Integer> boxed = () -> (new ResultBox<Integer>(77).value);
        if (boxed.get()!=77) throw new AssertionError("generic field cast");
        Runnable chosen = true ? () -> { count+=3; } : () -> { throw new AssertionError("false branch"); };
        early(); chosen.run(); select(true).get().run(); select(false).get().run();
        if (count!=6) throw new AssertionError("lambda return type");
    }
}
"#,
            version,
        );
    }
}

#[test]
fn inherited_generic_function_methods_merge_and_generate_bridges() {
    for version in [8, 21] {
        compile_and_verify_version(
            "SamBridges",
            r#"
public class SamBridges {
    interface Generic<T> { void accept(T value); }
    interface Text { void accept(String value); }
    interface Combined extends Generic<String>, Text { }
    interface Broad { Object get(); }
    interface Narrow extends Broad { String get(); }
    static int count;
    public static void main(String[] args) {
        Combined combined = value -> { count += value.length(); };
        ((Generic<String>)combined).accept("a");
        ((Text)combined).accept("bc");
        if (count!=3 || combined.getClass().getDeclaredMethods().length!=2) throw new AssertionError("generic parameter bridge");
        Narrow value = () -> "value";
        if (!((Broad)value).get().equals("value") || !value.get().equals("value")) throw new AssertionError("covariant return bridge");
        if (Narrow.class.getDeclaredMethods().length!=2 || value.getClass().getDeclaredMethods().length!=1)
            throw new AssertionError("covariant bridge belongs to the interface");
    }
}
"#,
            version,
        );
    }
}

#[test]
fn lambda_void_value_compatibility_selects_matching_overloads() {
    compile_and_verify(
        "VoidResultOverloads",
        r#"
public class VoidResultOverloads {
    interface Action { void run(); }
    interface Value<T> { T get(); }
    static void choose(Action action) { action.run(); System.out.print("V"); }
    static void choose(Value<?> value) { value.get(); System.out.print("R"); }
    public static void main(String[] args) {
        choose(() -> String.valueOf(1));
        choose(() -> { String.valueOf(1); });
        choose(() -> { return String.valueOf(1); });
        choose(() -> System.out.print(""));
        choose(() -> { System.out.print(""); });
        choose(Thread::yield);
        choose(Thread::getAllStackTraces);
        choose(Thread::interrupted);
    }
}

"#,
    );
}

#[test]
fn local_classes_pass_captures_through_constructors_and_lambdas() {
    for version in [8, 21] {
        compile_and_verify_version(
            "LocalClassCaptures",
            r#"
import java.util.function.*;
public class LocalClassCaptures {
    int base=10;
    IntSupplier make(int n, long wide, String text) {
        class Local implements IntSupplier {
            final int own;
            Local() { this(3); }
            Local(int n) { own=n; }
            public int getAsInt() { return base+n+(int)wide+text.length()+own; }
            IntSupplier nested() { return () -> getAsInt()+n; }
        }
        Supplier<Local> factory = () -> new Local();
        return factory.get().nested();
    }
    static IntSupplier stat(int n) {
        int unused=1; unused++;
        class Value { int get() { return n; } }
        return () -> new Value().get();
    }
    public static void main(String[] args) {
        if (new LocalClassCaptures().make(4,5L,"ab").getAsInt()!=28 || stat(7).getAsInt()!=7)
            throw new AssertionError("local capture");
    }
}
"#,
            version,
        );
    }
}

#[test]
fn local_subclasses_and_anonymous_subclasses_forward_super_captures() {
    for version in [8, 21] {
        compile_and_verify_version(
            "LocalSuperCaptures",
            r#"
import java.util.function.*;
public class LocalSuperCaptures {
    static Supplier<Object> repeat;
    static int count;
    static int make(int n, String text) {
        class Base { int value; Base() { value=n+text.length(); } }
        class Sub extends Base { }
        Supplier<Sub> factory=()->new Sub();
        Supplier<Base> anonymous=()->new Base() {};
        class Again { Again() { count+=n; repeat=()->new Again(); } }
        new Again(); repeat.get();
        return factory.get().value+anonymous.get().value;
    }
    public static void main(String[] args) {
        if (make(5,"ab")!=14 || count!=10) throw new AssertionError("super captures");
    }
}
"#,
            version,
        );
    }
}

#[test]
fn infinite_lambda_loops_have_no_unreachable_returns() {
    compile_and_verify(
        "InfiniteLambdaLoops",
        r#"
public class InfiniteLambdaLoops {
    interface Value { int get(); }
    public static void main(String[] args) {
        Runnable first=()-> { while(true) if(false) break; else continue; };
        Value second=()-> { for(;;) { while(true) { break; } } };
        Runnable finite=()-> { while(true) { break; } };
        finite.run();
        if (first==null || second==null) throw new AssertionError();
    }
}
"#,
    );
}

#[test]
fn local_class_captures_used_only_inside_nested_lambdas_are_retained() {
    for version in [8, 21] {
        compile_and_verify_version(
            "IndirectLocalCaptures",
            r#"
import java.util.function.*;
public class IndirectLocalCaptures {
    static int run(Integer n) {
        class Local {
            int run() {
                Supplier<Supplier<Integer>> outer=()->()->n;
                return outer.get().get();
            }
        }
        return new Local().run();
    }
    public static void main(String[] args) {
        if (run(17)!=17) throw new AssertionError("indirect capture");
    }
}
"#,
            version,
        );
    }
}

#[test]
fn anonymous_classes_forward_indirect_captures_and_ground_constructor_arguments() {
    for version in [8, 21] {
        compile_and_verify_version(
            "AnonymousLocalCaptures",
            r#"
import java.util.function.*;
public class AnonymousLocalCaptures {
    public static void main(String[] args) {
        Integer a=3;
        class Local {
            int n;
            Local(int n) { this.n=n; }
            int get() { return a+n; }
        }
        IntUnaryOperator value=v->new Local(v) {}.get();
        Object unused=new Object() {
            int check() { Supplier<Local> factory=()->new Local(2); return factory.get().get(); }
        };
        if (value.applyAsInt(7)!=10 || unused==null) throw new AssertionError("anonymous super capture");
    }
}
"#,
            version,
        );
    }
}

#[test]
fn intersection_bounds_and_array_clone_references_keep_their_types() {
    for version in [8, 21] {
        compile_and_verify_version(
            "IntersectionArrayReferences",
            r#"
import java.util.function.*;
public class IntersectionArrayReferences {
    interface Marker { }
    interface Answer { int get(); }
    static class Value implements Marker,Answer { public int get() { return 42; } }
    static <T extends Marker & Answer> int run(T value) {
        IntSupplier result=value::get;
        Function<T,Integer> unbound=T::get;
        return result.getAsInt()+unbound.apply(value);
    }
    static int check(Supplier<int[]> factory,int[] input) { return factory.get()[0]; }
    static int check(Function<int[],int[]> factory,int[] input) { return factory.apply(input)[0]; }
    public static void main(String[] args) {
        int[] array={7,8};
        int[] cloned=array.clone(); cloned[0]=9;
        if (run(new Value())!=84 || check(int[]::clone,array)!=7 || check(array::clone,array)!=7 || array[0]!=7)
            throw new AssertionError("intersection or clone");
    }
}
"#,
            version,
        );
    }
}

#[test]
fn varargs_lambdas_and_parenthesized_bitwise_expressions_keep_their_context() {
    compile_and_verify(
        "VarargsLambdaContexts",
        r#"
import java.util.*;
import java.util.function.*;
public class VarargsLambdaContexts {
    static int count;
    static void run(Runnable... tasks) { for(Runnable task:tasks) task.run(); }
    static <T> Supplier<T> wrap(Supplier<T> value) { return value; }
    public static void main(String[] args) {
        run(()->{count++;},()->{count+=2;});
        List<Supplier<String>> list=Arrays.asList(wrap(()->"a"),wrap(()->"b"));
        int mod=3;
        if ((mod & 2)!=2 || (mod | 4)!=7 || count!=3 || !list.get(1).get().equals("b"))
            throw new AssertionError("varargs contexts");
    }
}
"#,
    );
}

#[test]
fn deferred_lambda_constraints_and_wildcard_ground_types_propagate() {
    compile_and_verify(
        "DeferredLambdaConstraints",
        r#"
import java.util.*;
import java.util.function.*;
import java.util.stream.*;
public class DeferredLambdaConstraints {
    interface Marker { }
    static <A,B,C> C chain(A value,Function<A,B> first,Function<B,C> second) { return second.apply(first.apply(value)); }
    public static void main(String[] args) {
        String result=chain(3,n->String.valueOf(n),s->s.concat("!"));
        Function<? extends Number,Integer> grounded=(Integer n)->n+1;
        Function<? extends Number,Integer> intersection=(Function<? extends Number,Integer> & Marker)(Integer n)->n+2;
        List<Integer> values=Arrays.asList("bb","a").stream().map(String::length).sorted().collect(Collectors.toList());
        if (!result.equals("3!") || grounded==null || intersection==null || values.get(0)!=1 || values.get(1)!=2)
            throw new AssertionError("deferred inference");
    }
}
"#,
    );
}

#[test]
fn member_inner_classes_forward_outer_instances_before_constructor_chaining() {
    for version in [8, 21] {
        compile_and_verify_version(
            "MemberInnerCaptures",
            r#"
import java.util.function.*;
public class MemberInnerCaptures {
    static int evaluations;
    int value=1;
    static Object make(Function<String,Object> f) { return f.apply("feed"); }
    static MemberInnerCaptures next() { evaluations++; return new MemberInnerCaptures(); }
    class Parent { Parent(Object ignored) { value+=2; } }
    class Sibling { Sibling(String s) { value=s.length(); } }
    class Child extends Parent { Child() { super(make(s->new Sibling(s))); } }
    class Inner {
        Inner(Runnable action) { action.run(); }
        Inner(int n) { this(()-> { value=n; MemberInnerCaptures.this.value++; }); }
    }
    class Middle {
        int value=3;
        class Deep { IntSupplier result() { return ()->MemberInnerCaptures.this.value+Middle.this.value; } }
    }
    public static void main(String[] args) {
        MemberInnerCaptures outer=new MemberInnerCaptures();
        outer.new Child();
        if (outer.value!=6) throw new AssertionError("super outer capture");
        outer.new Inner(10);
        if (outer.value!=11 || outer.new Middle().new Deep().result().getAsInt()!=14) throw new AssertionError("nested outer capture");
        next().new Inner(1);
        MemberInnerCaptures absent=null;
        try { absent.new Inner(++evaluations); throw new AssertionError("null enclosing instance"); }
        catch(NullPointerException expected) { }
        if (evaluations!=1) throw new AssertionError("enclosing instance evaluation");
    }
}
"#,
            version,
        );
    }
}

#[test]
fn lambda_array_initializers_and_interface_bridges_preserve_java_behavior() {
    for version in [8, 21] {
        compile_and_verify_version(
            "LambdaArrayBridges",
            r#"
import java.util.function.*;
public class LambdaArrayBridges {
    static class Parent { Object echo(Object value) { return "parent"; } }
    static class Child extends Parent { String echo(String value) { return "child"; } }
    static class Container {
        Container(Function<Function<Consumer<Void>,Void>,Void> factory) { factory.apply(g->{g.accept(null);return null;}); }
    }
    static int calls;
    public static void main(String[] args) {
        IntUnaryOperator[][] array=new IntUnaryOperator[][] {{x->x+1,x->x+2},{x->x*2}};
        Parent parent=new Child();
        if (array[0][1].applyAsInt(3)!=5 || array[1][0].applyAsInt(3)!=6 || !parent.echo(new Object()).equals("parent"))
            throw new AssertionError("lambda array or overload bridge");
        new Container(f->{f.apply(v->{calls++;});return null;});
        if (calls!=1) throw new AssertionError("nested callback context");
    }
}
"#,
            version,
        );
    }
}

#[test]
fn nested_anonymous_constructors_and_reordered_intersection_bounds_verify() {
    for version in [8, 21] {
        compile_and_verify_version(
            "NestedConstructorBounds",
            r#"
import java.util.function.*;
public class NestedConstructorBounds {
    interface A { }
    interface B { }
    static class Both implements A,B { }
    static class Box { <H extends A & B> Box(H value) { } }
    static <H extends B & A> Box box(H value) { Function<H,Box> factory=Box::new; return factory.apply(value); }
    static <H extends B & A> Box streamed(java.util.List<H> values) {
        java.util.Comparator<B> order=(left,right)->0;
        return values.stream().sorted(order).map(Box::new).findFirst().get();
    }
    int n=17;
    class Inner { int get() {return n;} }
    class Member<T> { Supplier<Inner> make(T value) { return ()->new Inner() { T captured=value; }; } }
    public static void main(String[] args) {
        NestedConstructorBounds outer=new NestedConstructorBounds();
        if (outer.new Member<String>().make("x").get().get()!=17 || box(new Both())==null
                || streamed(java.util.Arrays.asList(new Both()))==null)
            throw new AssertionError("constructor bounds");
    }
}
"#,
            version,
        );
    }
}

#[test]
fn local_capture_in_nested_supplier_keeps_its_declared_type() {
    compile_and_verify(
        "CaptureInSupplier",
        r#"
import java.util.function.*;
public class CaptureInSupplier {
    static Supplier<Integer> supplier=()-> {
        int n=6; String text="hello";
        class Local { int result=text.length()+n; }
        return ((Supplier<Integer>)()->((Supplier<Integer>)()->new Local().result).get()).get();
    };
    public static void main(String[] args) {
        if (supplier.get()!=11) throw new AssertionError("capture type");
    }
}
"#,
    );
}

#[test]
fn generic_varargs_infer_a_shared_class_and_interfaces() {
    for version in [8, 21] {
        compile_and_verify_version(
            "VarargsBounds",
            r#"
import java.util.function.*;
import java.util.stream.*;
public class VarargsBounds {
    interface Named { int value(); }
    static abstract class Base { }
    static class A extends Base implements Named { public int value() { return 3; } }
    static class B extends Base implements Named { public int value() { return 7; } }
    static int read(Named value) { return value.value(); }
    static <T> void each(Consumer<T> consumer, T... values) {
        for(T value:values) consumer.accept(value);
    }
    static int total;
    public static void main(String[] args) {
        each(Named::value, new A(), new B());
        Stream.of(new A(), new B()).map(VarargsBounds::read).forEach(n -> total+=n);
        if(total!=10) throw new AssertionError(total);
    }
}
"#,
            version,
        );
    }
}

#[test]
fn inherited_implementations_and_reordered_bounds_get_bridges() {
    for version in [8, 21] {
        compile_and_verify_version(
            "InheritedBridges",
            r#"
import java.io.Serializable;
public class InheritedBridges {
    interface Text { String get(); void set(String value); }
    static class Base<T> { public final T get(){return null;} public final void set(T value){} }
    static class Child extends Base<String> implements Text {}
    static class Parent { public <T extends Appendable & Serializable> String name(T value){return "parent";} }
    static class Reordered extends Parent { public <T extends Serializable & Appendable> String name(T value){return "child";} }
    public static void main(String[] args) {
        Text text=new Child(); text.set("ok");
        if(text.get()!=null) throw new AssertionError();
        Parent parent=new Reordered();
        if(!parent.name(new StringBuilder()).equals("child")) throw new AssertionError();
    }
}
"#,
            version,
        );
    }
}

#[test]
fn method_inference_keeps_bounds_of_a_same_named_enclosing_variable() {
    compile_and_verify(
        "SameNamedTypeVariables",
        r#"
import java.util.*;
import java.util.function.*;
public class SameNamedTypeVariables {
    static <T> int compare(List<T> values,Comparator<T> order) {return order.compare(values.get(0),values.get(1));}
    static <T extends Comparable<T>> int bounded(List<T> values) {return compare(values,T::compareTo);}
    interface Named {int value();}
    static <T> int read(T value,ToIntFunction<T> getter){return getter.applyAsInt(value);}
    static <T extends Runnable & Named> int bounded(T value){return read(value,T::value);}
    static class Item implements Runnable,Named {public void run(){} public int value(){return 17;}}
    public static void main(String[] args) {
        if(bounded(Arrays.asList("a","b"))>=0 || bounded(new Item())!=17) throw new AssertionError();
    }
}
"#,
    );
}

#[test]
fn qualified_constructor_receivers_and_inference_constraints_are_preserved() {
    for version in [8, 21] {
        compile_and_verify_version(
            "ConstructorReceiver",
            r#"
import java.util.*;
public class ConstructorReceiver<T> {
    int id;
    ConstructorReceiver(int id){this.id=id;}
    class Inner extends ConstructorReceiver<T> {
        Inner(ConstructorReceiver<T> ConstructorReceiver.this){super(5);}
        Inner(int ignored){this();}
        int outer(){return ConstructorReceiver.this.id;}
    }
    class Child extends Inner {Child(ConstructorReceiver<T> receiver){receiver.super();}}
    int explicit(ConstructorReceiver<T> ConstructorReceiver.this){return id;}
    int local(){class Local {Local(ConstructorReceiver<T> ConstructorReceiver.this){} int get(Local this){return id;}}return new Local().get();}
    interface A<T>{}
    static <T> T glb(A<? super T> a,A<? super T> b){return null;}
    static Exception[] glbArrays(A<? super Exception[]> a,A<? super Throwable[]> b){return glb(a,b);}
    static void glbStrings(A<? super String> a,A<? super CharSequence> b){glb(a,b).substring(1);}
    static <T> T raw(Class<T> type,Collection<? super T> values){return null;}
    static abstract class Parent<X>{public abstract void run(X x); public void run(String s){}}
    static class Concrete extends Parent<String>{}
    public static void main(String[] args) {
        ConstructorReceiver<String> first=new ConstructorReceiver<String>(17);
        ConstructorReceiver<String> second=new ConstructorReceiver<String>(23);
        if(first.new Inner(0).outer()!=17 || first.new Child(second).outer()!=23) throw new AssertionError();
        if(first.explicit()!=17 || second.local()!=23)throw new AssertionError("explicit receivers");
        String value=raw(String.class,new ArrayList());
        if(value!=null) throw new AssertionError();
        new Concrete().run("ok");
    }
}
"#,
            version,
        );
    }
}

#[test]
fn enum_constant_bodies_empty_switches_and_synthetic_names_are_correct() {
    for version in [8, 21] {
        compile_and_verify_version(
            "EnumBodies",
            r#"
import java.lang.reflect.Modifier;
public class EnumBodies {
    static int checked;
    static void check(boolean ok){if(!ok) throw new AssertionError();checked++;}
    interface Scope {class Nested {static void run(){check(Choice.values().length==2);}}}
    interface Named {String text();}
    enum Choice implements Named {
        A(3){public String text(){return "a"+n;}},
        B(7){public String text(){return "b"+n;}};
        final long n;
        Choice(long n){this.n=n;}
        Choice[] $VALUES=null;
        static Choice valueOf(int ignored){return A;}
    }
    enum Empty {}
    static int empty(Empty value){switch(value){default:return 1;}}
    public static void main(String[] args) {
        Scope.Nested.run();
        for(java.lang.reflect.Method method:Choice.class.getDeclaredMethods())
            if(method.getName().equals("compareTo")) throw new AssertionError("redundant inherited bridge");
        if(checked!=1 || !Choice.A.text().equals("a3") || !Choice.B.text().equals("b7")) throw new AssertionError();
        if(Choice.valueOf(1)!=Choice.A || Choice.valueOf("B")!=Choice.B || Choice.values().length!=2) throw new AssertionError();
        if(!Modifier.isAbstract(Choice.class.getModifiers()) || Modifier.isFinal(Choice.class.getModifiers())) throw new AssertionError();
        try {empty(null);throw new AssertionError();} catch(NullPointerException expected){}
    }
}
"#,
            version,
        );
    }
}

#[test]
fn dependent_captured_bounds_retain_methods_and_fields() {
    compile_and_verify(
        "DependentBounds",
        r#"
public class DependentBounds {
    static class Base {public int n=3; int value(){return n;}}
    interface Named {int named();}
    static class Item extends Base implements Named {public int named(){return 7;}}
    static class Box<W extends Base & Named,T extends W> {
        T item; Box(T item){this.item=item;}
    }
    static int read(Box<?,?> box){return box.item.n+box.item.value()+box.item.named();}
    public static void main(String[] args) {
        if(read(new Box<Item,Item>(new Item()))!=13) throw new AssertionError();
    }
}
"#,
    );
}

#[test]
fn wildcard_variance_and_null_varargs_preserve_java_behavior() {
    compile_and_verify(
        "WildcardDirections",
        r#"
import java.util.*;
public class WildcardDirections {
    static Collection<Integer> rawCollection(Class<String> type){return null;}
    static Object add(List<? super Integer> sink){sink.add(3);return sink.get(0);}
    static <T> void putBack(List<T> values){values.set(0,values.get(0));}
    static <T> T identity(T value){return value;}
    static List<? super Integer> lower(List<Number> values){return values;}
    static List<? extends Number> upper(List<Integer> values){return values;}
    static int count(Object... values){return values==null?-1:values.length;}
    public static void main(String[] args) {
        List<Number> destination=new ArrayList<Number>();
        Collection<String> unchecked=rawCollection((Class)null);
        Class<Integer> primitive=int.class;
        Class<? extends List> runtime=destination.getClass();
        if(unchecked!=null || primitive!=Integer.TYPE || runtime!=ArrayList.class) throw new AssertionError();
        if(!add(lower(destination)).equals(3) || upper(Arrays.asList(7)).get(0).intValue()!=7) throw new AssertionError();
        if(count(null)!=-1 || count((Object)null)!=1 || count(new String[]{"a","b"})!=2) throw new AssertionError();
        List<? extends Number> projected=Arrays.asList(5);
        putBack(projected);
        Object read=identity(lower(destination).get(0));
        if(!read.equals(3)) throw new AssertionError();
        Collections.copy(destination,Arrays.asList(9));
        if(destination.get(0).intValue()!=9) throw new AssertionError();
    }
}
"#,
    );
}

#[test]
fn private_interface_methods_keep_private_flags_and_dispatch_correctly() {
    compile_and_verify(
        "PrivateInterfaceMethods",
        r#"
public class PrivateInterfaceMethods {
    interface Operation {
        private static int twice(int n){return n*2;}
        private int next(int n){return n+1;}
        default int apply(int n){return next(twice(n));}
        default int nested(int n){return new Object(){int run(){return next(n);}}.run();}
    }
    public static void main(String[] args) {
        Operation operation=new Operation(){};
        if(operation.apply(3)!=7 || operation.next(4)!=5 || operation.nested(8)!=9) throw new AssertionError();
    }
}
"#,
    );
}

#[test]
fn private_parameter_types_remain_usable_without_varargs_expansion() {
    compile_and_verify(
        "PrivateParameterCalls",
        r#"
class PrivateParameterOwner {
    private static class Hidden {}
    static Hidden one(){return null;}
    static Hidden[] array(){return null;}
    static void normal(Hidden x){System.out.println("normal");}
    static void variable(Hidden... x){System.out.println(x==null?"null":"array");}
}
interface StaticMethodOwner {static int value(){return 17;}}
class StaticClassParent {static int inherited(){return 23;}}
public class PrivateParameterCalls extends StaticClassParent {
    public static void main(String[] args){
        PrivateParameterOwner.normal(PrivateParameterOwner.one());
        PrivateParameterOwner.variable(PrivateParameterOwner.array());
        PrivateParameterOwner.variable(null);
        System.out.println(StaticMethodOwner.value()+inherited());
    }
}
"#,
    );
}

#[test]
fn wide_local_slots_and_large_increments_verify_and_keep_values() {
    let declarations = (0..300)
        .map(|i| format!("int v{i}={i};"))
        .collect::<String>();
    let sum = (0..300).map(|i| format!("+v{i}")).collect::<String>();
    let source = format!(
        "public class WideLocals {{ public static void main(String[] args){{ {declarations} v0+=1000; v299-=1000; long x=1234567890123L; double y=1.25; if(args.length==0){{v298++;}} System.out.println(0{sum}); System.out.println(x); System.out.println(y); }} }}"
    );
    for version in [8, 21] {
        compile_and_verify_version("WideLocals", &source, version);
    }
}

#[test]
fn repeatable_annotations_keep_container_metadata_and_reflection() {
    compile_and_verify(
        "RepeatableContract",
        r#"
import java.lang.annotation.*;
@Documented @Inherited @Retention(RetentionPolicy.RUNTIME) @Target(ElementType.TYPE)
@Repeatable(Marks.class) @interface Mark {int value();}
@Documented @Inherited @Retention(RetentionPolicy.RUNTIME) @Target(ElementType.TYPE)
@interface Marks {Mark[] value(); String text() default "ok";}
@Mark(3) @Mark(7) class MarkedParent {}
class MarkedChild extends MarkedParent {}
public class RepeatableContract {
    public static void main(String[] args){
        for(Mark m:MarkedChild.class.getAnnotationsByType(Mark.class)) System.out.println(m.value());
        System.out.println(MarkedParent.class.getAnnotation(Marks.class).text());
    }
}
"#,
    );
}

#[test]
fn overlapping_generic_casts_remain_legal_and_preserve_runtime_checks() {
    compile_and_verify(
        "GenericCastOverlap",
        r#"
import java.util.*;
public class GenericCastOverlap {
    static class Box<T> {}
    static <U,V> Box<V> cast(Box<U> b){return (Box<V>)b;}
    static <T extends Comparable<? super T>> Integer narrow(T value){return (Integer)value;}
    static <T extends Comparable<? extends T>> Integer narrow2(T value){return (Integer)value;}
    public static void main(String[] args){
        List<?> unknown=Arrays.asList(7);
        List<Integer> a=(List<Integer>)unknown;
        List<? extends Number> numbers=a;
        List<Integer> b=(List<Integer>)numbers;
        Object x=(List<String>)(Object)b;
        System.out.println(b.get(0));
        System.out.println(cast(new Box<String>())!=null);
        System.out.println(x==b);
        System.out.println(narrow(7)+narrow2(8));
    }
}
"#,
    );
}

#[test]
fn switch_expressions_preserve_nested_values_fallthrough_and_finally() {
    compile_and_verify(
        "SwitchExpressions",
        r#"
public class SwitchExpressions {
    static String trace="";
    static int nested(int i){return 2+switch(i){default -> (switch(i){default -> 3;})+1;};}
    static String fall(Integer i){String s="";return switch(i){case 0:s+="0"; case 1:s+="1";yield s; default:yield "other";};}
    static int cleanup(int i){return switch(i){default -> {try{yield 7;} finally{trace+="F";}}};}
    public static void main(String[] args){
        int i=switch(1){case 1 -> {int k=switch(2){default -> 5;};yield k+1;} default -> throw new AssertionError();};
        System.out.println(i+":"+nested(0));
        System.out.println(fall(0)+":"+fall(1)+":"+fall(3));
        System.out.println(cleanup(0)+":"+trace);
        int value;
        switch(i){case 5,6 -> value=42; default -> throw new AssertionError();}
        System.out.println(value);
        System.out.println(switch(i){case 5,6 -> 9;default -> -1;});
    }
}
"#,
    );
}

#[test]
fn switch_handlers_preserve_surrounding_operands_receivers_and_arguments() {
    compile_and_verify(
        "SwitchStackSpills",
        r#"
public class SwitchStackSpills {
    static String trace="";
    static SwitchStackSpills receiver(){trace+="R";return new SwitchStackSpills();}
    static int arg(){trace+="A";return 2;}
    static int failure(){throw new RuntimeException();}
    int id(int x){return x;}
    int sum(int a,int b){return a+b;}
    static int variable(int first,int... values){return first+values[0];}
    int field=1+this.id(switch(0){default -> {try{yield failure();}catch(RuntimeException e){yield 3;}}});
    public static void main(String[] args){
        System.out.println(1+receiver().sum(arg(),switch(0){default -> {try{yield failure();}catch(RuntimeException e){trace+="C";yield 7;}}}));
        System.out.println(trace);
        System.out.println(new SwitchStackSpills().field);
        System.out.println(variable(2,switch(0){default -> {try{yield failure();}catch(RuntimeException e){yield 3;}}}));
        System.out.println((switch(0){default -> {try{yield failure();}catch(RuntimeException e){yield 3;}}})+" suffix");
    }
}
"#,
    );
}

#[test]
fn raw_subclasses_inherit_bridges_from_generic_source_parents() {
    compile_and_verify(
        "RawInheritedBridge",
        r#"
interface RecursiveComparable<T extends RecursiveComparable<T>> {int compareTo(T other);}
abstract class RecursiveBase<E extends RecursiveBase<E>> implements RecursiveComparable<E> {
    public int compareTo(E other){return 17;}
}
class RawConcrete extends RecursiveBase {}
public class RawInheritedBridge {
    public static void main(String[] args){
        RecursiveComparable raw=new RawConcrete();
        System.out.println(raw.compareTo(new RawConcrete()));
    }
}
"#,
    );
}

#[test]
fn bounded_wildcards_raw_types_and_shadowing_method_variables_remain_legal() {
    compile_and_verify(
        "WellFormedTypes",
        r#"
import java.util.*;
public class WellFormedTypes<T> {
    static class Box<U extends Number>{}
    Box<?> unknown;
    Box<? super Integer> lower;
    Box<? extends Integer> upper;
    Box<? extends Runnable> interfaceUpper;
    static <T extends Comparable<T>> T identity(T value){return value;}
    public static void main(String[] args){
        List<?>[] values=new List<?>[1];
        values[0]=Arrays.asList(identity(7));
        System.out.println(values[0].get(0));
        System.out.println(List[].class.getName());
    }
}
"#,
    );
}

#[test]
fn explicit_type_arguments_accept_valid_and_redundant_invocations() {
    compile_and_verify(
        "ExplicitArguments",
        r#"
public class ExplicitArguments<T> {
    static String overload(Number n){return "number";}
    static String overload(Integer n){return "integer";}
    <U> ExplicitArguments(U value){System.out.println(value);}
    ExplicitArguments(){<Integer>this(7);}
    <U> U identity(U value){return value;}
    void ordinary(){System.out.println("ordinary");}
    <E extends Exception> void checked() throws E {}
    class Inner<V> {<U> Inner(U value){System.out.println(value);}}
    public static void main(String[] args) throws java.io.IOException {
        ExplicitArguments<String> obj=new <String>ExplicitArguments<String>("new");
        obj.<Object>ordinary();
        System.out.println(obj.<Number>identity(7));
        Number number=obj.<Number>identity(7);
        System.out.println(number.intValue());
        System.out.println(overload(obj.<Number>identity(7)));
        obj.<java.io.IOException>checked();
        obj.new <String>Inner<Integer>("inner");
        new ExplicitArguments();
    }
}
"#,
    );
}

#[test]
fn inner_and_local_constructors_preserve_explicit_type_arguments() {
    compile_and_verify(
        "InnerConstructorArguments",
        r#"
public class InnerConstructorArguments<X> {
    <A> InnerConstructorArguments(A value){System.out.println(value);}
    class Inner<Y> extends InnerConstructorArguments<X> {
        <B> Inner(B value){<B>super(value);}
        Inner(){<Integer>this(7);}
    }
    class Child<Z> extends Inner<Z> {
        Child(InnerConstructorArguments<X> outer){outer.<String>super("qualified");}
    }
    void local(){
        class Local {
            <B> Local(B value){System.out.println(value);}
            Local(){<Integer>this(9);}
        }
        new Local();
    }
    public static void main(String[] args){
        InnerConstructorArguments<String> outer=new <String>InnerConstructorArguments<String>("outer");
        outer.new Inner<Integer>();
        outer.new Child<Integer>(outer);
        outer.local();
    }
}
"#,
    );
}

#[test]
fn conditional_receivers_keep_common_interfaces_and_runtime_types() {
    compile_and_verify(
        "ConditionalInterfaces",
        r#"
public class ConditionalInterfaces {
    static String endlessDo() {
        do {try {Class.forName("");}catch(ClassNotFoundException ex){}} while(true);
    }
    static void switchLoops(int p) {
        switch(p) {
            case 1: while(true){if(false)break;} break;
            case 2: outer: while(true){while(true){if(p!=16)return; break outer;}} break;
            default: while(true){if(false)break;} break;
        }
    }
    static String numeric(double value){return "double:"+value;}
    static String numeric(int value){return "int:"+value;}
    interface I {String f();}
    interface J {String g();}
    static class A implements I,J {public String f(){return "Af";} public String g(){return "Ag";}}
    static class B implements J,I {public String f(){return "Bf";} public String g(){return "Bg";}}
    static void run(boolean condition){
        Comparable<?> boxed=condition?true:3;
        Class<? extends Comparable<?>> type=condition?Integer.class:Float.class;
        System.out.println(boxed+":"+type.getSimpleName());
        A a=new A(); B b=new B();
        System.out.println((condition?a:b).f()+":"+(condition?a:b).g());
        I i=condition?a:b;
        System.out.println(i.f());
        Object value=condition?a:b;
        System.out.println(value.getClass().getSimpleName());
    }
    public static void main(String[] args){
        run(true);run(false);
        int value=5;
        System.out.println(numeric(true?9:9.9));
        System.out.println(numeric(true?9:9.9+value));
        System.out.println("value is "+(true?9:9.9));
        System.out.println(true?0:false);
        System.out.println((true?false:0)==(true?false:0));
    }
}

"#,
    );
}

#[test]
fn primitive_method_results_keep_their_types_inside_enhanced_for_casts() {
    compile_and_verify("PrimitiveResultCasts",r#"
        public class PrimitiveResultCasts {
            static byte byteValue(){return -1;}static short shortValue(){return 32767;}
            public static void main(String[] args) {
                for(String word:new String[]{"a","12"}) {
                    for(int index=0;index<word.length();index++) {
                        System.out.println((int)word.charAt(index));
                        System.out.println((double)word.charAt(index));
                    }
                }
                String text="x";System.out.println((int)text.charAt(0));
                System.out.println((int)"y".charAt(0));
                System.out.println((int)byteValue());System.out.println((int)shortValue());
            }
        }
    "#);
}

#[test]
fn inherited_covariant_implementations_resolve_multiple_interface_returns() {
    compile_and_verify(
        "InheritedReturnResolution",
        r#"
interface Left {Number value();}
interface Right {Integer value();}
interface Lists<E> {java.util.List<E> values();}
interface Queues<E> {java.util.Queue<E> values();}
interface Linked<E> {java.util.LinkedList<E> values();}
interface Combined<E> extends Lists<E>,Queues<E>,Linked<E> {}
interface Reordered<E> extends Queues<E>,Linked<E>,Lists<E> {}
abstract class GenericThrowsParent {abstract <E extends Exception> String checked() throws E;}
class GenericThrowsChild extends GenericThrowsParent {<F extends Exception> String checked() throws F{return "checked";}}
abstract class GenericListParent<T>{abstract java.util.List<T> values();}
class GenericListChild extends GenericListParent<String>{java.util.List<String> values(){return java.util.Arrays.asList("generic");}}
interface GenericLeft{<T> java.util.List<T> copy();}
interface GenericRight{<U> java.util.List<U> copy();}
interface GenericCombined extends GenericLeft,GenericRight{}
class RawTreeSet extends java.util.TreeSet{}
interface RawListParent extends java.util.List{}
interface RawListChild extends RawListParent,java.util.List{}
class Parent implements Left,Right {public Integer value(){return 7;}}
class Child extends Parent {}
public class InheritedReturnResolution {
    enum Key {ONE,TWO}
    static <T> String choose(java.util.function.Supplier<T> action){return "supplier:"+action.get();}
    static <T> String choose(T value){return "body";}
    static String choose(Runnable action){return "runnable";}
    static <T> T apply(java.util.function.Function<Integer,T> function){return function.apply(1);}
    public static void main(String[] args) throws java.io.IOException {
        System.out.println(new GenericThrowsChild().<java.io.IOException>checked());
        System.out.println(new GenericListChild().values().get(0));
        System.out.println(InheritedReturnResolution.<String>apply(value->"function"));
        System.out.println(new RawTreeSet().size());
        java.util.EnumMap map=new java.util.EnumMap(Key.class);
        Object key=Key.ONE; Object text="raw";map.put(key,text);
        System.out.println(map.get(key));
        System.out.println(choose(()->"lambda")+":"+choose("value"));
        System.out.println(new Child().value());
        java.util.LinkedList<String> values=new java.util.LinkedList<String>();
        values.add("a");values.add("b");
        System.out.println(values.reversed().getFirst());
    }
}
"#,
    );
}

#[test]
fn single_static_imports_take_precedence_over_on_demand_imports() {
    compile_and_verify(
        "StaticImportPrecedence",
        r#"
import static java.lang.Long.*;
import static java.lang.Integer.MAX_VALUE;
import static java.util.Map.Entry;
import java.util.Map.Entry;
public class StaticImportPrecedence {
    Entry<String,Integer> entry;
    public static void main(String[] args){
        System.out.println(MAX_VALUE);
        System.out.println(Integer.<String>valueOf("7"));
    }
}
"#,
    );
}

#[test]
fn synthetic_outer_fields_do_not_hide_inherited_source_fields() {
    compile_and_verify(
        "SyntheticFieldNames",
        r#"
public class SyntheticFieldNames {
    static int first=second=1;
    static final int second;
    int third=fourth=2;
    final int fourth;
    static class Parent{String this$0;}
    class Child extends Parent{void update(){this$0="source";} String value(){return this$0;}}
    static int parameter(final int value){return value;}
    static int labeledFinal(int x){
        final int value;
        label:{
            if(x==0)break label;
            try{value=3;break label;}finally{return 7;}
        }
        value=2;
        return value;
    }
    public static void main(String[] args){
        SyntheticFieldNames outer=new SyntheticFieldNames();
        Child child=outer.new Child();child.update();
        System.out.println(child.value());
        java.util.function.IntUnaryOperator op=(final int value)->value+1;
        System.out.println(parameter(op.applyAsInt(6)));
        System.out.println(first+":"+second+":"+outer.third+":"+outer.fourth);
        System.out.println(labeledFinal(0)+":"+labeledFinal(1));
    }
}
"#,
    );
}

#[test]
fn records_generate_object_methods_for_components_and_local_records() {
    compile_and_verify(
        "RecordObjects",
        r#"
record Point(int x,String label) {}
record Empty() {}
record Floating(float f,double d) {}
record Custom(int x) {public String toString(){return "custom";}}
public class RecordObjects {
    public static void main(String[] args){
        Point p=new Point(7,"x");
        System.out.println(p);
        System.out.println(p.equals(new Point(7,"x"))+":"+p.equals(new Point(8,"x"))+":"+p.equals(null));
        System.out.println(p.hashCode()+":"+new Empty().hashCode()+":"+new Empty());
        Floating a=new Floating(Float.NaN,Double.NaN);
        System.out.println(a.equals(new Floating(Float.NaN,Double.NaN)));
        System.out.println(new Floating(0.0f,0.0).equals(new Floating(-0.0f,-0.0)));
        System.out.println(new Custom(3));
        record Local<T>(T value) {}
        Local<String> local=new Local<String>("local");
        System.out.println(local+":"+local.getClass().isRecord()+":"+local.getClass().getSimpleName());
    }
}
"#,
    );
}

#[test]
fn constructor_varargs_pack_arrays_and_preserve_generic_runtime_components() {
    compile_and_verify(
        "ConstructorVarargs",
        r#"
public class ConstructorVarargs {
    static class Box<T>{T[] values;Box(T... values){this.values=values;}}
    static class Child extends Box<String>{Child(){super("super","call");} Child(int i){this();}}
    static class Generic {<U> Generic(U... values){System.out.println(values.getClass().getComponentType().getName());}}
    public static void main(String[] args){
        Box<String> empty=new Box<String>();
        Box<String> expanded=new Box<String>("a","b");
        String[] values={"array"};
        Box<String> fixed=new Box<String>(values);
        Box<String> absent=new Box<String>((String[])null);
        Box<String> anon=new Box<String>("anon","value"){};
        System.out.println(empty.values.length+":"+expanded.values.length+":"+(fixed.values==values)+":"+(absent.values==null));
        System.out.println(expanded.values.getClass().getComponentType().getName());
        System.out.println(anon.values[0]+":"+new Child(1).values[1]);
        new <String>Generic("explicit");
    }
}
"#,
    );
}

#[test]
fn definite_assignment_joins_normal_and_abrupt_control_flow() {
    compile_and_verify("DefiniteLocals", r#"
public class DefiniteLocals {
    static int branches(boolean b){final int x;if(b)x=11;else x=12;return x;}
    static int guard(boolean b){int x;if(b)return 3;else x=4;return x;}
    static int once(){final int x;while(true){x=5;break;}return x;}
    static int onceDo(){final int x;do{x=6;}while(false);return x;}
    static int cleanup(){int x;try{System.out.print("");}finally{x=7;}return x;}
    static int caught(boolean b){int x;try{if(b)throw new Exception();x=8;}catch(Exception e){x=9;}return x;}
    static int shorted(boolean b){int x;if(b && (x=10)>0)return x;return 0;}
    static int yielded(int n){int x;if(switch(n){case 0: x=13;yield true;default:yield false;})return x;return 0;}
    static int nestedYield(int n){int x;if(!(switch(n){case 0:try{x=15;yield false;}finally{System.out.print("");}default:yield true;}))return x;return 0;}
    static int ternary(boolean b){int x;if(b ? (x=16)>0 : false)return x;return 0;}
    static int asserted(boolean b){final int x;assert b : x=1;x=2;return x;}
    static void nestedDo(){int n=0;do{do{return;}while(n++<1);}while(n++<2);}
    interface Numbers {<X extends Integer>void accept(X x);}
    static <Z extends Number>void number(Z z){System.out.println(z);}
    static int labeled(){int x;out:{try{x=14;break out;}finally{System.out.print("");}}return x;}
    public static void main(String[] args){
        System.out.println(branches(true)+branches(false)+guard(true)+guard(false)+once()+onceDo()+cleanup()+caught(true)+caught(false)+shorted(true)+yielded(0)+labeled());
        System.out.println(nestedYield(0)+ternary(true));Numbers numbers=DefiniteLocals::number;numbers.accept(17);
        System.out.println(asserted(true));nestedDo();
    }
}
"#);
}

#[test]
fn final_fields_follow_initializer_order_and_constructor_delegation() {
    compile_and_verify("FinalFieldFlow", r#"
public class FinalFieldFlow {
    static final int SELF_STATIC=FinalFieldFlow.SELF_STATIC;
    final int self=this.self, qualifiedSelf=FinalFieldFlow.this.qualifiedSelf;
    static final int STATIC;static{STATIC=17;}
    final int first;{first=18;} final int second=first;
    final int last;
    FinalFieldFlow(){this(true);}
    FinalFieldFlow(boolean b){if(b)last=19;else last=20;new Object(){int value=last;};}
    final Runnable later=()->System.out.print(first);
    static class Later {final int x;Later(){int before=Later.this.x;new Object(){int read(){return x;} int before=Later.this.x;};x=21;}}
    static class PatternField {
        final String value;
        PatternField(Object object){if(object instanceof String value){value="local";}
            if(!(object instanceof String text))throw new IllegalArgumentException();this.value=text;}
    }
    static class LoopPatternField {
        final String text;
        LoopPatternField(Object object){while(!(object instanceof String text)){object="loop";}this.text=text;}
    }
    static class Throws {final int unassigned;Throws(){throw new RuntimeException();}}
    public static void main(String[] args){
        FinalFieldFlow x=new FinalFieldFlow();
        new Later();
        System.out.println(STATIC+x.first+x.second+x.last);
        System.out.println(SELF_STATIC+x.self+x.qualifiedSelf);
        System.out.println(new PatternField("field").value+":"+new LoopPatternField(1).text);
        try{new Throws();}catch(RuntimeException e){System.out.println("thrown");}
    }
}
"#);
}

#[test]
fn imported_methods_choose_accessible_overloads_across_declarations() {
    compile_and_verify("ImportCalls", r#"// SOURCE: A.java
package imports;
import imports.A;
public class A {
    public static String choose(Number n){return "number";}
    public static String choose(java.util.function.IntSupplier value){return "primitive";}
    public static String hidden(Object n){return "object";}
    private static String hidden(String n){return "private";}
    public static int value=17;
}
// SOURCE: B.java
package imports;
public class B {public static String choose(Integer n){return "integer";}public static String choose(java.util.function.Supplier<Integer> value){return "boxed";}public static int hidden=8;}
// SOURCE: Nest.java
package imports;
import static imports.Nest.Generic.Inherited;
public class Nest {
    static class Parent { public static class Inherited { public String toString(){return "nested";} } }
    public static class Child extends Parent {}
    public static class Generic<X extends Inherited> extends Parent {}
}
// SOURCE: Nothing.java
import java.util.Date;
import static imports.A.value;
// SOURCE: ImportCalls.java
import static imports.A.choose;
import static imports.B.choose;
import static imports.A.*;
import static imports.B.hidden;
import static imports.A.value;
import static java.lang.Math.abs;
import static java.lang.Math.min;
import static imports.Nest.Child.Inherited;
class HiddenBase {private static int min(int a,int b){return 99;}}
public class ImportCalls extends HiddenBase {
static int abs(int n){return 17;}
public static void main(String[] args){
    System.out.println(choose(1)+":"+choose(1.0)+":"+hidden("x")+":"+value);
    System.out.println(abs(-1)+":"+min(3,7));
    System.out.println(new Inherited());
    System.out.println(choose(()->1)+":"+choose(()->Integer.valueOf(1)));
}}
"#);
}

#[test]
fn primitive_array_compound_assignment_avoids_temp_spills_and_preserves_evaluation_order() {
    for version in [8, 21] {
        compile_and_verify_version("ArrayCompoundAssign", r#"
public class ArrayCompoundAssign {
    static int rhsCalls;
    static int rhs(int x) { rhsCalls++; return x; }
    static int sideEffect(int[] a, int i) { a[i] += 5; return a[i]; }
    static long longValue(long[] a, int i) { return a[i] += 3L; }
    static byte byteNarrow(byte[] a, int i) { return a[i] += 200; }
    static int shiftRight(int[] a, int i) { return a[i] >>>= 2L; }
    public static void main(String[] args) {
        int[] ints = {10, 20};
        if (sideEffect(ints, 0) != 15 || ints[0] != 15) throw new AssertionError();
        long[] longs = {100L};
        if (longValue(longs, 0) != 103L || longs[0] != 103L) throw new AssertionError();
        byte[] bytes = {100};
        if (byteNarrow(bytes, 0) != (byte) 300 || bytes[0] != (byte) 300) throw new AssertionError();
        int[] shift = {-1};
        if (shiftRight(shift, 0) != (-1 >>> 2) || shift[0] != (-1 >>> 2)) throw new AssertionError();
        try { int[] nil = null; nil[0] += rhs(1); throw new AssertionError("expected NPE"); } catch (NullPointerException expected) {}
        try { ints[99] += rhs(1); throw new AssertionError("expected AIOOBE"); } catch (ArrayIndexOutOfBoundsException expected) {}
        if (rhsCalls != 0) throw new AssertionError("rhs evaluated before array/bounds check: " + rhsCalls);
        int idxCalls = 0;
        int[] single = {7};
        int res = (single[idxCalls++]) += 4;
        if (idxCalls != 1 || res != 11 || single[0] != 11) throw new AssertionError();
        System.out.println("array-compound-ok");
    }
}
"#, version);
    }
}
