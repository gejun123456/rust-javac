use rusty_javac::diagnostics::javac::DrawDiagnosticReport;
use std::{fs, path::{Path, PathBuf}, process::{Command, Output}, sync::atomic::{AtomicU64, Ordering}};

static NEXT: AtomicU64 = AtomicU64::new(0);

#[test]
fn leading_annotation_array_commas_recover_to_the_following_top_level_type() {
    for source in [
        "class Probe { @Foo({,0}) void method() {} } @interface Foo {int[] value();}",
        "class Probe { @Foo({ , 0 }) void method() {} } @interface Foo {int[] value();}",
        "class Probe { @Foo({, /* gap */ 123}) void method() {} } @interface Foo {int[] value();}",
        "class Probe { @Foo({,2147483648}) void method() {} } @interface Foo {int[] value();}",
        "class Probe { int n=2147483648; @Foo({,0}) void method() {} } @interface Foo {int[] value();}",
        "class Probe { @Foo({,0}) void method() {} } class Other {int n=2147483648;} @interface Foo {int[] value();}",
        "class Probe {\r\n @Foo({,\r\n0}) void method() {}\r\n} @interface Foo {int[] value();}",
    ] { check(&[("Probe.java", source)], true); }
    for source in [
        "class Probe { @Foo({,0}) int field; } @interface Foo {int[] value();}",
        "@Foo({,0}) class Probe {} @interface Foo {int[] value();}",
        "class Probe { class Nested { @Foo({,0}) void method() {} } } @interface Foo {int[] value();}",
        "class Probe { @Foo({,0}) void method() {} int after; } @interface Foo {int[] value();}",
        "class Probe { @Foo({,0}) void method() {int n=2147483648;} } @interface Foo {int[] value();}",
        "class Probe { @Foo({,0,1}) void method() {} } @interface Foo {int[] value();}",
    ] { check(&[("Probe.java", source)], false); }
}

#[test]
fn class_literal_diagnostics_remain_complete_in_generic_and_annotation_array_envelopes() {
    for source in [
        "class Probe { Class<Object> value=@A Object.class; }",
        "class Probe { Class<?> value=@A String.class; }",
        "class Probe { Class<? extends @A String> value=@A String.class; }",
        "class Probe { Foo<@A ? super String> value=@A String.class; }",
        "class Probe { Foo<String,java.lang.Integer[]> value=@A String.class; }",
        "class Probe { void m(){Class<Object> value=@A Object.class;} }",
        "class Probe { void m(){if(String.class!=@A String.class) throw new Error();} }",
        "class Probe { void m(){if(@A int.class!=int.class) throw new Error();} }",
        "class Probe { void m(){if(@A int @B(0) [].class!=int[].class) throw new Error();} }",
        "class Probe { Object value=@A({1,2,}) String.class; }",
        "class Probe { Object value=@A(new Object()) String.class; }",
        "@A({1,2}) class Probe { int value=2147483648; }",
        "@A({1,2},) class Probe {} @interface A {int[] value();}",
        r#"import java.lang.annotation.*;
@Target({ElementType.TYPE_USE,ElementType.TYPE_PARAMETER,ElementType.TYPE})
@Retention(RetentionPolicy.RUNTIME) @interface A {}
@interface B {int value();}
class Probe {
    Class<Object> first=@A Object.class;
    Class<?> second=@A String.class;
    Class<? extends @A String> third=@A String.class;
    void m(){Class<Object> local=@A Object.class;
        if (String.class!=@A String.class) throw new Error();
        if (@A int @B(0) [].class!=int[].class) throw new Error();}
    Object dims=@A String @C [] @B(0) [].class;
    Object plain=String[][].class;
}"#,
    ] { check(&[("Probe.java", source)], true); }
    for source in [
        "class Probe { Class<int> value=@A int.class; }",
        "class Probe { Class<? extends> value=@A int.class; }",
        "class Probe { Object value=@A({,0}) int.class; }",
        "class Probe { Object value=@A String.class.toString(); }",
    ] { check(&[("Probe.java", source)], false); }
}

#[test]
fn annotations_on_class_literals_report_after_class_and_preserve_direct_error_order() {
    for source in [
        "class Probe { Object value=@A int.class; }",
        "class Probe { Object value=@A int [] . class; }",
        "class Probe { Object value=int @A [] . class; }",
        "class Probe { Object value=int [] @A [] . class; }",
        "class Probe { Object value=Probe @A [] .class; }",
        "class Probe { Object value=@A Probe @A [] .class; }",
        "class Probe { Object value=@A Probe.class; }",
        "class Probe {int x=2147483648;Class c=T @A [].class;} @interface A{}",
        "class Probe { Object value=@A java.lang.String.class; }",
        "class Probe { Object value=@A @B(value=1) void.class; }",
        "class Probe { Object value=@A(2147483648) int.class; }",
        "class Probe { Object value=int @A(2147483648) [].class; }",
        "class Probe { Object value=@A int.class /* gap */ ; int overflow=2147483648; }",
        "class Probe { Object first=@A int.class,second=int @A[].class; }",
        "class Probe { void m(){ Object value=@A int.class; value=@A Probe.class; } }",
        "class Probe { Object value=(@A int.class); }",
        "class Probe { Object value=@A(1,) int.class; }",
        "class Probe { Object value=@A int.class\r\n; int x=; }",
        "import java.lang.annotation.*; import java.util.List; class Probe {static void main(){Object o=@A int.class; o=int @A [].class;}} @Target(ElementType.TYPE_USE) @interface A {}",
    ] { check(&[("Probe.java", source)], true); }
    for source in [
        "class Probe { Object value=@A int.class.toString(); }",
        "class Probe { Object value=java.lang.@A String.class; }",
        "class Probe { Object value=@A Foo<String>.class; }",
        "class Probe { Object value=int @A [0].class; }",
    ] { check(&[("Probe.java", source)], false); }
}

#[test]
fn disjunctive_type_arguments_preserve_current_separator_and_field_recovery_positions() {
    for source in [
        "class Probe { Foo<? extends A|B> foo=null; }",
        "class Probe { Foo<A|B> foo=null; }",
        "class Probe { Foo<? extends A | B> foo = null; int x=2147483648; }",
        "class Probe { Foo<? extends A|B|C> foo=null; }",
        "class Probe { Foo<? extends A&B> foo=null; }",
        "class Probe { Foo<? super A|B> foo; }",
        "class Probe { Foo<?|B> foo=null; }",
        "class Probe { Foo<? extends a.A|b.B> foo=null; }",
        "class Probe { Foo<A | B & C> foo=null; }",
        "class Probe { Foo<A|B> foo=2147483648; }",
        "class Probe { Foo<A|B> foo=null,other=null; }",
        "class Probe { Foo<A /* comment */ | B> foo =null; }",
        "class Probe {\r\nFoo<A\r\n|B> foo=null;\r\n}",
    ] { check(&[("Probe.java", source)], true); }
    for source in [
        "class Probe { void m(){Foo<? extends A|B> foo=null;} }",
        "class Probe { Foo<A|B> method(){return null;} }",
        "class Probe { Foo<X<A>|B> foo=null; }",
        "class Probe { Foo<int|B> foo=null; }",
    ] { check(&[("Probe.java", source)], false); }
}
struct Fixture(PathBuf);
impl Fixture {
    fn new(sources: &[(&str, &str)]) -> Self {
        let path = std::env::temp_dir().join(format!("rust-integer-diagnostics-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        fs::create_dir_all(&path).unwrap();
        for (name, source) in sources { fs::write(path.join(name), source).unwrap(); }
        fs::write(path.join("sources.txt"), sources.iter().map(|(name, _)| path.join(name).to_string_lossy().into_owned()).collect::<Vec<_>>().join("\n")).unwrap();
        Self(path)
    }
    fn driver(&self) -> Output {
        Command::new(env!("CARGO_BIN_EXE_javac-comparison-driver"))
            .arg("--sources").arg(self.0.join("sources.txt"))
            .args(["--release", "21", "--draw-diagnostics", "--diagnostics-file"])
            .arg(self.0.join("diagnostics.json")).arg("--output-dir").arg(self.0.join("rust"))
            .output().unwrap()
    }
    fn oracle(&self, sources: &[(&str, &str)]) -> Option<Output> {
        let home = std::env::var("JAVA_HOME").ok()?;
        Some(Command::new(Path::new(&home).join("bin/javac.exe"))
            .args(["-J-Dfile.encoding=UTF-8", "-J-Duser.language=en", "-J-Duser.country=US", "-encoding", "UTF-8", "-proc:none", "-XDrawDiagnostics", "--release", "21", "-d"])
            .arg(self.0.join("javac")).args(sources.iter().map(|(name, _)| self.0.join(name)))
            .output().unwrap())
    }
}
impl Drop for Fixture { fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); } }

fn check(sources: &[(&str, &str)], complete: bool) {
    let report = DrawDiagnosticReport::integer_sources(&sources.iter().map(|(name, source)| (name.to_string(), source.to_string())).collect::<Vec<_>>());
    assert_eq!(report.complete, complete, "{sources:?}: {}", report.output);
    let fixture = Fixture::new(sources);
    let actual = fixture.driver();
    assert_eq!(actual.status.code(), Some(1), "{sources:?}: {}", String::from_utf8_lossy(&actual.stderr));
    assert!(actual.stdout.is_empty());
    let sidecar = fs::read_to_string(fixture.0.join("diagnostics.json")).unwrap();
    assert!(sidecar.contains(&format!("\"complete\":{complete}")), "{sidecar}");
    assert!(!fixture.0.join("rust/Probe.class").exists(), "parse errors must stop class generation");
    for (name, _) in sources {
        assert!(!fixture.0.join("rust").join(Path::new(name).with_extension("class")).exists(), "parse errors must stop every compilation unit");
    }
    fn has_classes(path: &Path) -> bool {
        if !path.exists() { return false; }
        fs::read_dir(path).unwrap().any(|entry| {
            let path = entry.unwrap().path();
            if path.is_dir() { has_classes(&path) } else { path.extension().is_some_and(|extension| extension == "class") }
        })
    }
    assert!(!has_classes(&fixture.0.join("rust")), "parse errors emitted a class in a package");
    if complete {
        assert_eq!(String::from_utf8_lossy(&actual.stderr).replace("\r\n", "\n"), report.output);
        if let Some(expected) = fixture.oracle(sources) {
            assert_eq!(expected.status.code(), Some(1));
            assert!(expected.stdout.is_empty());
            assert_eq!(String::from_utf8_lossy(&expected.stderr).replace("\r\n", "\n"), report.output, "{sources:?}");
        }
    }
}

#[test]
fn decimal_int_and_long_overflow_distinguish_unary_binary_and_parentheses() {
    check(&[("Probe.java", "class Probe { int a=2147483648; int b=-2147483648; int c=-2147483649; int d=1-2147483648; int e=-(2147483648); long f=9223372036854775808L; long g=-9223372036854775808L; long h=-9223372036854775809L; int i=+2147483648; int j=- /* gap */ 2_147_483_649; }")], true);
}

#[test]
fn radix_overflow_uses_unsigned_width_and_the_scanners_argument_spelling() {
    check(&[("Probe.java", "class Probe { int a=0x100000000; long b=0x10000000000000000L; int c=040000000000; int d=0b100000000000000000000000000000000; int e=-0x100000000; int f=0xffffffff; long g=0xffffffffffffffffL; int h=0b11111111111111111111111111111111; int i=037777777777; int j=0x00000000000000000000000000000000000000001; }")], true);
}

#[test]
fn missing_radix_digits_are_single_error_tokens_and_recover_to_every_next_field() {
    check(&[("Probe.java", "class Probe { int a=0b; long b=0BL; int c=0X; long d=-0xl; int e=2147483648; int f=0b; }")], true);
    for source in [
        "class Probe { int a=0b2; }",
        "class Probe { int a=0b301; long b=0B9L; int c=0b209; }",
        "class Probe { int a=0xG; }",
    ] { check(&[("Probe.java", source)], true); }
    check(&[("Probe.java", "class Probe { int a=2147483648; int b=0b___; }")], false);
}

#[test]
fn illegal_underscores_recover_all_integer_and_bounded_floating_literals_in_scanner_order() {
    check(&[("Probe.java", r#"
class Probe {
    int zero=0___, decimal=12___, octal=00___, internal=0__7___;
    long suffix=10___L;
    int binary=0b__0___, hex=0x__0___;
    float a=0___.1, b=.1___, c=0.____1____, d=0.1___e___1___, e=0e+__1__;
    double f=0x__0__._1__p+__1__, g=0.___, h=0__e0;
    int overflow=2_147_483_648_, negative=-2_147_483_649_;
    int valid=1__2, validOctal=0_7, validBinary=0b1__0, validHex=0xF__F;
}
"#)], true);
    for source in [
        "class Probe { int a=0x___; }",
        "class Probe { double a=0x0.1p_; }",
        "class Probe { int a=0_; double b=1e999; }",
        "class Probe { int a=0_; double b=1e-999; }",
    ] { check(&[("Probe.java", source)], false); }
}

#[test]
fn field_recovery_reports_semicolons_and_identifiers_at_previous_token_ends() {
    for source in [
        "class Probe {int a=1   int b=2;long ;Missing unknown;}",
        "class Probe {int a=0b012;float b=0b01.01;float c=0b01e01;int d=2147483648;}",
        "class Probe {int a=2147483648 0_;long ;}",
        "class Probe {int a=0b012_ ;}",
        "class Probe {int a=1 2147483648;}",
        "class Probe {int a=foo bar;int b=1,;}",
        "class Probe {int a=1 /*😀*/\t}",
        "class Probe {int a=1 + ;int b=2147483648;}",
    ] { check(&[("Probe.java", source)], true); }
    for source in [
        "class Probe {void ;int a=2147483648;}",
        "class Probe {void m(){int a=1 int b=2147483648;}}",
        "class Probe {int a=(;int b=2147483648;}",
    ] { check(&[("Probe.java", source)], false); }
}

#[test]
fn malformed_decimal_exponents_and_absent_operands_recover_at_statement_delimiters() {
    for source in [
        "class Probe {int first=;float f=0e*;int last=;}",
        "class Probe {double a=0e,b=1e+,c=2e-,d=.3eF,e=4.eD;}",
        "class Probe {int a=2147483648;int b=;int c=+;int d=1+;}",
        "class Probe {void m(){int local=;return 0e+;}long n(){return 1+;}}",
        "class Probe {double a=1ee;int b=;}",
        "class Probe {double a=\\u0030e;int b=;}",
    ] { check(&[("Probe.java", source)], true); }
    for source in [
        "class Probe {double a=0e_;}",
        "class Probe {double a=１e;}",
        "class Probe {int a=0e;double b=0x1.p;}",
        "class Probe {int a=;int b=();}",
        "class Probe {int a=}",
        "class Probe {int a=;int b=,c=1;}",
    ] { check(&[("Probe.java", source)], false); }
}

#[test]
fn missing_block_braces_recover_at_the_next_class_member_modifier() {
    for source in [
        "class Probe {void m(){if(true){private int field;}",
        "class Probe {void m(){while(true){if(true){protected int field;}",
        "class Probe {Probe(){super();public int field;}",
        "class Probe {void a(){if(true){private void b(){} public int field;}",
        "class Probe {void a(){int local=;static int field;}",
        "class Probe {void a(){if(true){volatile int field;}",
        "class Probe {void m(){private class Nested{}}",
    ] { check(&[("Probe.java", source)], true); }
    for source in [
        "class Probe {void m(){private int field;}}",
        "class Probe {void m(){private protected int field;}",
        "class Probe {void m(){private class Nested{}}}",
    ] { check(&[("Probe.java", source)], false); }
}

#[test]
fn invalid_expression_class_literals_recover_after_the_class_keyword() {
    check(&[("Probe.java", r#"
class Probe {
    void test(){
        Class c1=this.class;
        Class c2="".class;
        Class c3=0 .class;
        Class c4=null.class;
        Object x;
        Class c5=x.toString().class;
        Class c6=(x).class;
        Class c7=this. /*😀*/ class;
        Class c8=2147483648 .class;
        Class valid=String.class;
    }
}
"#)], true);
    for source in [
        "class Probe {Class c=this.class;Object x=super;}",
        "class Probe {Class c=this.class;Object x=String.class();}",
        "class Probe {Class c=\"\\q\".class;}",
        "class Probe {Class c=new Object().class;}",
    ] { check(&[("Probe.java", source)], false); }
}

#[test]
fn repeated_modifiers_have_direct_parser_diagnostics_in_nested_type_scopes() {
    for source in [
        "public public class Probe {}",
        "class Probe {private private int field;static static void m(final final int n){final final int local=0;}}",
        "class Probe {interface I {private private void poo(){}}}",
        "class Probe {static class C {public public C(){}}}",
        "abstract abstract interface Probe {}",
        "class Probe {void m(){private private int field;}",
        "public public class Probe {int overflow=2147483648;}",
    ] { check(&[("Probe.java", source)], true); }
    for source in [
        "class Probe {public private private int field;}",
        "class Probe {private private int field;interface I {I(){}}}",
        "class Probe {private private int field;interface I {{}}}",
        "class Probe {private private int field;interface I {int missing;}}",
        "class Probe {private private int field;interface I {int ;}}",
        "class Probe {private private int field;interface I {int x=1,y;}}",
    ] { check(&[("Probe.java", source)], false); }
}

#[test]
fn import_qualification_errors_and_valid_package_import_contexts_are_certified() {
    for source in [
        "import Dummy;class Probe {Dummy x=null;}",
        "import static Dummy;class Probe {}",
        "package p;import Dummy;class Probe {}",
        "package p.q;import missing.Type;class Probe {int x=2147483648;}",
        "package p.q;import java.util.*;import static missing.Type.FIELD;class Probe {int x=;}",
        "import missing.Type;public public class Probe {}",
    ] { check(&[("Probe.java", source)], true); }
    for source in [
        "package p.;class Probe {int x=2147483648;}",
        "import p..A;class Probe {int x=2147483648;}",
        "import p.@A T value;class Probe {int x=2147483648;}",
        "import p.A class Probe {int x=2147483648;}",
    ] { check(&[("Probe.java", source)], false); }
}

#[test]
fn annotation_argument_trailing_commas_report_each_missing_expression() {
    check(&[("Probe.java", r#"
package annComma;
@A(flag=false,type="class",)
class Probe {
    @A(type="class",flag=false,) public void method(){System.out.println("body");}
    @B(1,) int field;
}
@interface A {String type();boolean flag();}
@interface B {int value();}
"#)], true);
    check(&[("Probe.java", "@Unknown class Probe {int x=2147483648;}")], true);
    for source in [
        "@A(type=) class Probe {} @interface A {String type();}",
        "@A(1,) class Probe {} @interface A {int value(int n);}",
        "@A(1,) class Probe {} @interface A {int value() default 1;}",
    ] { check(&[("Probe.java", source)], false); }
}

#[test]
fn annotations_on_identifier_array_access_report_after_the_index_is_parsed() {
    check(&[("Probe.java", r#"
import java.lang.annotation.*;
class Probe {
    int[] var;int a=var @A [1];
    int[] record;int b=record @A @A [2147483648];
    int c=var @A(value=1,) [0];
}
@Target(ElementType.TYPE_USE) @interface A {int value();}
"#)], true);
    for source in [
        "class Probe {int x=2147483648;int a=this.arr @A [1];} @interface A{}",
        "class Probe {int x=2147483648;Class c=record.class;}",
        "class Probe {int x=2147483648;int a=yield();}",
        "class Probe {int x=2147483648;int[] arr;Class c=arr @A[1].class;} @interface A{}",
    ] { check(&[("Probe.java", source)], false); }
}

#[test]
fn annotations_interrupting_package_and_import_names_recover_top_level_declarations() {
    for source in [
        "import java.lang.annotation.*;import java.@A util.List;import @A java.util.Map;import java.util.@A HashMap;class Probe{} @Target(ElementType.TYPE_USE) @interface A{}",
        "package name.@A p1.p2;import java.lang.annotation.*;class Probe{} @Target(ElementType.TYPE_USE) @interface A{}",
        "package @A p1.p2;import java.lang.annotation.*;class Probe{} @Target(ElementType.TYPE_USE) @interface A{}",
        "import p.@A T;class Probe {int x=2147483648;}",
    ] { check(&[("Probe.java", source)], true); }
    for source in [
        "package p.@A open.module;class Probe{} @interface A{}",
        "package p.@A T value;class Probe{} @interface A{}",
        "class Probe{} garbage;",
        "import p..@A T;class Probe{} @interface A{}",
        "import p.@A T;record R(int x){}",
    ] { check(&[("Probe.java", source)], false); }
}

#[test]
fn nonascii_digits_use_raw_unicode_escape_positions_and_numeric_context_only() {
    check(&[("Probe.java", r#"
class Probe {
    int a=\uff11, b=1\uff11, c=\ud835\udfff;
    double d=\uff11.0, e=0.\uff11, f=0x0P\uff11, g=0E\uff11, h=.\uff11, i=\ud835\udfff.0;
    int asciiEscape=\uuuu00322147483648;
    int escapedTab=\u00092147483648;
    int unicodeZero=０9, prefix=０xF;
    int hex=0xＦＦ, overflow=９9999999999999, innerOverflow=1９999999999999;
}
"#)], true);
    for source in [
        "class Probe {int a=2147483648;int b=0b２;}",
        "class Probe {int a=2147483648;int b=1ｆ;}",
        "class Probe {int a=2147483648;/*\\uD800*/}",
        "class Probe {int a=2147483648;/*\\u005c*/}",
        "class Probe {int a=\\u000a2147483648;}",
    ] { check(&[("Probe.java", source)], false); }
}

#[test]
fn all_java21_decimal_digit_blocks_are_checked_against_character_properties() {
    let Ok(home) = std::env::var("JAVA_HOME") else { return; };
    let helper = [("DigitProperties.java", "public class DigitProperties {public static void main(String[] args){for(int cp=128;cp<=Character.MAX_CODE_POINT;cp++){if(Character.digit(cp,10)==0){for(int i=0;i<10;i++)if(Character.digit(cp+i,10)!=i)throw new AssertionError();System.out.println(cp);}}}}")];
    let fixture = Fixture::new(&helper);
    let compiled = fixture.oracle(&helper).unwrap();
    assert!(compiled.status.success(), "{}", String::from_utf8_lossy(&compiled.stderr));
    let values = Command::new(Path::new(&home).join("bin/java.exe")).arg("-cp").arg(fixture.0.join("javac")).arg("DigitProperties").output().unwrap();
    assert!(values.status.success());
    let mut source = "class Probe {\n".to_owned();
    for (index, zero) in String::from_utf8(values.stdout).unwrap().lines().enumerate() {
        let digit = char::from_u32(zero.parse::<u32>().unwrap() + 9).unwrap();
        source.push_str(&format!("int d{index}={digit};\n"));
    }
    source.push('}');
    check(&[("Probe.java", &source)], true);
}

#[test]
fn diagnostic_positions_count_tabs_utf16_and_crlf_in_original_source() {
    check(&[("Probe.java", "class Probe {\r\n\tint a=/*😀中文*/2147483648;\r\n\tint b=-2147483649;\r\n}\r\n")], true);
}

#[test]
fn parsing_all_sources_stops_semantic_checks_and_collects_all_overflows() {
    check(&[("Probe.java", "strictfp abstract final class Probe { int a=2147483648; int a=2147483649; Missing unknown; }"),
        ("Other.java", "class Other { int a=-2147483649; Missing unknown; }")], true);
}

#[test]
fn certified_methods_constructors_locals_and_simple_control_flow_keep_all_parse_errors() {
    check(&[("Probe.java", r#"
public class Probe {
    int field;
    Probe(){super();int local=2147483648;this.field=-2147483649;}
    Probe(int n){this();long local=9223372036854775808L;}
    static int choose(final int n){
        final int a=0b,b=-2147483649;
        if(n>0){int branch=0xL;return 2147483648;}else return -2147483649;
    }
    static void loops(boolean test){
        while(test){int local=0BL;if(test)break;else continue;}
        do {test=false;int local=0X;} while(test);
        throw 2147483648;
    }
    public static void main(String[] args){int x=2147483648;System.out.println(x);}
    abstract int missing();
}
"#)], true);
    for source in [
        "class Probe {int x=2147483648;Wrong(){}}",
        "class Probe {int m(){return 2147483648;} void bad(){if(true)int x=1;}}",
        "class Probe {int m(final volatile int n){return 2147483648;}}",
        "class Probe {public private int m(){return 2147483648;}}",
        "class Probe {int m(){return 2147483648;} void bad(){for(;;){}}}",
    ] { check(&[("Probe.java", source)], false); }
}

#[test]
fn unknown_parse_lexical_and_unicode_diagnostics_never_claim_completeness() {
    for source in [
        "class Probe { int a=2147483648; int b=(; }",
        "public private class Probe { int a=2147483648; }",
        "class Probe { int a=2147483648; int b=0x__; }",
        "class Probe { int a=2147483648; int b=09; }",
        "class Probe { int a=2147483648; double b=1e999; }",
        "class Probe { int a=2147483648; String b=\"\\q\"; }",
        "class Probe { int a=\\u000a2147483648; }",
        "class Probe { int a=2147483648; void method()throws Exception{} }",
        "class Probe { int a=2147483648; int _=0; }",
        "class Probe { int a=2147483648; int const=0; }",
        "class Probe { int a=2147483648; int a½=0; }",
    ] { check(&[("Probe.java", source)], false); }
    let sources = [("Probe.java", "class Probe { int x=2147483648; }")];
    let fixture = Fixture::new(&sources);
    let output = Command::new(env!("CARGO_BIN_EXE_javac-comparison-driver")).arg("--sources")
        .arg(fixture.0.join("sources.txt")).arg("--parse").output().unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stdout).contains("integer number too large: 2147483648"));
}

#[test]
fn legal_integer_boundaries_still_compile_and_run() {
    check_valid("public class Probe { public static void main(String[] args) {System.out.println(-2147483648); System.out.println(-9223372036854775808L); System.out.println(0xffffffff); System.out.println(0xffffffffffffffffL);}}");
}

#[test]
fn numeric_detection_preserves_strings_names_and_mainline_unicode_eligibility() {
    check_valid(r#"public class Probe {
        static int digit١=7;
        public static void main(String[] args){
            String[] values={"١","𝟿","\\u005C]","\u005C\\\u005C]","\u005C\\u005C\]","\\\u005C\u005C]","\uD83D\uDE00"};
            for(String value:values){System.out.println(value.length());System.out.println(value.hashCode());}
            System.out.println(digit١);
        }
    }"#);
}

fn check_valid(source: &str) {
    let sources = [("Probe.java", source)];
    let fixture = Fixture::new(&sources);
    let actual = fixture.driver();
    assert!(actual.status.success(), "{}", String::from_utf8_lossy(&actual.stderr));
    assert!(actual.stdout.is_empty());
    assert!(actual.stderr.is_empty());
    if let Some(reference) = fixture.oracle(&sources) {
        assert!(reference.status.success(), "{}", String::from_utf8_lossy(&reference.stderr));
        let home = std::env::var("JAVA_HOME").unwrap();
        let run = |dir: &str| Command::new(Path::new(&home).join("bin/java.exe")).args(["-Xverify:all", "-cp"]).arg(fixture.0.join(dir)).arg("Probe").output().unwrap();
        let actual = run("rust"); let reference = run("javac");
        assert!(actual.status.success(), "{}", String::from_utf8_lossy(&actual.stderr));
        assert!(reference.status.success(), "{}", String::from_utf8_lossy(&reference.stderr));
        assert_eq!(actual.stdout, reference.stdout); assert_eq!(actual.stderr, reference.stderr);
    }
}

#[test]
fn invalid_statement_expressions_use_expression_root_positions_and_recover() {
    for source in [
        "class Probe {void f(){int i;(i=2);(f());}}",
        "class Probe {void f(){(foo): ; (bar) : ;}}",
        "class Probe {void f(){null;1;1+5;1+5*2;1*5+2;1+2+3;!true;-1;~1;foo.bar;}}",
        "class Probe {void f(){2147483648;1+2147483648; (2147483648);}}",
        "class Probe {interface SAM {Object m();} SAM a=()->{null;}; SAM b=()->{1;}; SAM c=()->{1+5;};}",
    ] { check(&[("Probe.java", source)], true); }
    for source in [
        "class Probe {void f(){int x=2147483648;f()+1;}}",
        "class Probe {void f(){int x=2147483648;(Object)x;}}",
        "class Probe {int x=2147483648; Object y=1+()->{};}",
        "class Probe {int x=2147483648; Object y=!()->{};}",
    ] { check(&[("Probe.java", source)], false); }
}

#[test]
fn legal_statement_expression_forms_still_compile_and_run() {
    check_valid("public class Probe {static void call(){} public static void main(String[] args){int x=0; x=1; x+=2; ++x; --x; x++; x--; (x)=5; (x)++; ++(x); call(); Probe.call(); new Object(); int[] values={1}; values[0]=x; System.out.println(values[0]);}}");
}

#[test]
fn plain_try_and_orphan_statement_keywords_report_after_the_recovered_subtree() {
    for source in [
        "class Probe {void f(){try{;}}}",
        "class Probe {void f(){try{try{2147483648;}} try{int x=2147483649;} }}",
        "class Probe {void f(){catch(Exception e){} else{} finally{} catch(Exception e){catch(Exception e){}} else{else{}} finally{finally{}} }}",
        "class Probe {void f(){catch(Exception e){int x=0_;} else{int x=0b;} finally{1+2;} }}",
        "class Probe {void f(){else if(true){} finally while(false){} catch(final Exception e){} }}",
        "class Probe {void f(){try{int x=2147483648;}catch(Exception e){int x=2147483649;}finally{int x=2147483650;} }}",
    ] { check(&[("Probe.java", source)], true); }
    for source in [
        "class Probe {int x=2147483648; void f(){try(Object r=x){}}}",
        "class Probe {int x=2147483648; void f(){catch(final volatile Exception e){}}}",
        "class Probe {int x=2147483648; void f(){else int y=0;}}",
    ] { check(&[("Probe.java", source)], false); }
    check_valid("public class Probe {public static void main(String[] args){try{System.out.println(1);}catch(RuntimeException e){System.out.println(2);}finally{System.out.println(3);}}}");
}

#[test]
fn malformed_formal_parameters_report_positions_and_recover_next_members() {
    check_valid("public class Probe {static int count(int... values){return values.length;} static int countArray(int values[]){return values.length;} public static void main(String[] args){System.out.println(count(1,2));System.out.println(count());System.out.println(countArray(new int[]{3}));}}");
    for source in [
        "class Probe {void f(int... extra,int next){} void f(byte param...){} void f(char param,){} void f(short param[){} void f(int param=){} }",
        "class Probe {void f(final int... extra,final int next){} void f(int param [ ){} void f(int param , ){} }",
        "class Probe {void f(int param=){int x=2147483648;} void f(byte param...){int x=2147483649;} void f(char param,){int x=2147483650;} void f(short param[){int x=2147483651;} }",
        "class Probe {int x=2147483648; void f(int... a,int... b,int c){} }",
    ] { check(&[("Probe.java", source)], true); }
    for source in [
        "class Probe {int x=2147483648; void f(int param=1){} }",
        "class Probe {int x=2147483648; void f(int param,,int other){} }",
    ] { check(&[("Probe.java", source)], false); }
}

#[test]
fn empty_and_unclosed_character_literals_use_single_character_scanner_recovery() {
    for source in [
        "class Probe {char a='';char b=''';}",
        r"class Probe {char a='\u0027';char b=''';}",
        "class Probe {char a='a;int next=2147483648;}",
        "class Probe {char a=''; int next=2147483648; char b='''; int more=2147483649;}",
    ] { check(&[("Probe.java", source)], true); }
    for source in [
        r"class Probe {int x=2147483648; char c='\q';}",
        "class Probe {int x=2147483648; char c='\n';}",
        r"class Probe {int x=2147483648; char c='\400';}",
        "class Probe {char c='; int x=2147483648;}",
        "class Probe {char c='a+1; int x=2147483648;}",
        "class Probe {char c='ab'; int x=2147483648;}",
        "class Probe {char a='' int next=2147483648;}",
        "class Probe {char a='' ''; int next=2147483648;}",
        "class Probe {char a='' 1; int next=2147483648;}",
        "class Probe {char a=''+1; int next=2147483648;}",

    ] { check(&[("Probe.java", source)], false); }
    check_valid(r#"public class Probe {public static void main(String[] args){char a='a', b='\n', c='\123', d='\'';System.out.println(a);System.out.println(b);System.out.println(c);System.out.println(d);}}"#);
}

#[test]
fn varargs_and_old_array_syntax_reports_the_first_name_dimension_before_other_parameter_errors() {
    for source in [
        "class Probe {void f(Integer... a[]){} void f(Integer[]... a){} void f(Integer[]... a[]){} }",
        "class Probe {void f(Integer... a[][]){} void f(Integer... a[){} void f(Integer... a[],int next){} }",
        "class Probe {int x=2147483648; void f(int... a[]){} }",
        "class Probe {void f(Integer... a[],int... b[][],int c){int x=2147483648;} }",
    ] { check(&[("Probe.java", source)], true); }
}

#[test]
fn premature_eof_uses_accept_previous_end_and_member_current_positions() {
    for source in [
        "class Probe", "class Probe {", "class Probe { /* trailing */",
        "class Probe {int", "class Probe {int x", "class Probe {int x=1",
        "class Probe {void f", "class Probe {void f\n", "class Probe {static void f\n",
        "class Probe {void f()", "class Probe {void f(){", "class Probe {Probe()",
        "class Probe {int x=2147483648", "class Probe {int x=0b",
        "class Probe {void f(){if(true){return;}else while(false){} ",
        "class Probe {class Inner{int x", "interface Probe", "@interface Probe",
        "class Probe {\r\n\tvoid f /* trailing */\r\n",
    ] { check(&[("Probe.java", source)], true); }
    for source in [
        "class Probe {int x=2147483648; int y=",
        "class Probe {int x=2147483648; void f(int",
        "class Probe {int x=2147483648; void f(){return",
        "class Probe {int x=2147483648; public",
    ] { check(&[("Probe.java", source)], false); }
}

#[test]
fn illegal_string_and_text_block_escapes_report_scanner_only_diagnostics() {
    for source in [
        r#"class Probe {String value="\q";}"#,
        r#"class Probe {void f(){f("\q", "\!");}}"#,
        r#"class Probe {String f(){return "\z";}}"#,
        r#"class Probe {String a="\q"; String b="\!";}"#,
        r#"class Probe {String f(){f("\q");g("\!");return "\z";}}"#,
        "class Probe {void f(){EQ(\"\"\"\n  \\!\n  \"\"\", \"\");}}",
        r#"class Probe {String value="\q\!\_";}"#,
    ] { check(&[("Probe.java", source)], true); }
    for source in [
        r#"class Probe {int x=2147483648; String value="\q";}"#,
        r#"class Probe {void f(){1+"\q";}}"#,
        r#"class Probe {void f(){f("\q", "\!"); "\x"; return "\z";}}"#,
        r#"class Probe {String a="\q", b="\!";}"#,
        r#"class Probe {String a=f("\q").method();}"#,
        r#"class Probe {String value="\q".class;}"#,
        r#"class Probe {Object value="\{x}";}"#,
        r#"class Probe {void f(){f("\q",2147483648);}}"#,
    ] { check(&[("Probe.java", source)], false); }
    check_valid(r#"public class Probe {public static void main(String[] args){String x="a\n\t\s\123\400\\\"\'";System.out.println(x);}}"#);
}

#[test]
fn malformed_call_argument_separators_recover_at_previous_argument_end() {
    for source in [
        "class Probe {void f(){g(x...);}}",
        "class Probe {void f(){g(x..., ?);}}",
        "class Probe {void f(){g(1 2);}}",
        "class Probe {void f(){g(h(1 2));}}",
        "class Probe {void f(){g(1 2147483648);}}",
        "class Probe {void f(){g(2147483648 1);}}",
        "class Probe {void f(){g(1 2_);}}",
        "class Probe {void f(){g(1 2_147_483_648);}}",
        "class Probe {void f(){return g(x..., ?);}}",
        "class Probe {void f(){g(1 /* gap */ 2);}}",
        "class Probe {void f(){g(1\r\n    2);}}",
        "class Probe {void f(){g(1 2);int next=2147483648;}}",
    ] { check(&[("Probe.java",source)],true); }
    for source in [
        "class Probe {void f(){g(1 bad());}}",
        "class Probe {void f(){g(1 new Probe());}}",
        "class Probe {void f(){g(1 {int x;});}}",
    ] { check(&[("Probe.java",source)],false); }
}

#[test]
fn public_empty_type_filename_errors_preserve_enter_kinds_and_parse_priority() {
    for source in [
        "public class Other {}",
        "public interface Other {}",
        "public enum Other {}",
        "class PackageType {} public class Other {}",
        "public class Other {;;}",
        "public class Other {} public interface Another {} public enum Third {}",
    ] { check(&[("Probe.java",source)],true); }
    check(&[("A.java","public class Wrong {}"),("B.java","public interface Other {}")],true);
    check(&[("A.java","public class Wrong {}"),("Probe.java","class Probe {int bad=2147483648;}")],true);
    for sources in [
        vec![("Probe.java","public class Other {} class Other {}")],
        vec![("A.java","public class Wrong {}"),("B.java","class Wrong {}")],
        vec![("Probe.java","public class Other {Missing value;}")],
    ] { check(&sources,false); }
    // Other enter scopes are not certified by this empty-declaration proof.
    for source in ["package sample; public class Other {}", "public @interface Other {}", "public record Other() {}"] {
        let report = DrawDiagnosticReport::integer_sources(&[("Probe.java".to_owned(),source.to_owned())]);
        assert!(!report.complete);
    }
}

#[test]
fn type_annotations_missing_array_dimensions_or_cast_types_keep_their_recovery() {
    for source in [
        "class Probe {int @A value;}@interface A{}",
        "class Probe {int @A [] @A value;}@interface A{}",
        "class Probe {int @A [] @A var;}@interface A{}",
        "class Probe {int @A @B value;}@interface A{}@interface B{}",
        "class Probe {int @A value=2147483648;}@interface A{}",
        "class Probe {Object value=(@A) \"\";}@interface A{}",
        "class Probe {Object value=(@A()) \"\";}@interface A{}",
        "class Probe {Object value=(@A) get();Object get(){return null;}}@interface A{}",
        "class Probe {Object value=(@A) 2147483648;}@interface A{}",
        "class Probe {Object value=(@A) !false;}@interface A{}",
        "import java.lang.annotation.*;class Probe {int @A [] @A value;}@Target(ElementType.TYPE_USE)@interface A{}",
    ] { check(&[("Probe.java",source)],true); }
    for source in [
        "class Probe {Object value=(@A);}@interface A{}",
        "class Probe {int @A method(){return 0;}}@interface A{}",
        "class Probe {void method(int @A value){}}@interface A{}",
        "class Probe {void method(){int @A value;}}@interface A{}",
    ] { check(&[("Probe.java",source)],false); }
}
