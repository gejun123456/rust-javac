use rusty_javac::{CompilerConfig, compile};
use std::{fs, path::PathBuf, process::Command, sync::atomic::{AtomicU64, Ordering}, time::{SystemTime, UNIX_EPOCH}};
static NEXT: AtomicU64 = AtomicU64::new(0);
fn check(source: &str, reject: bool, version: u32) {
    let root=std::env::temp_dir().join(format!("rusty-javac-record-annotation-{}-{}-{}",std::process::id(),SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos(),NEXT.fetch_add(1,Ordering::Relaxed)));
    fs::create_dir_all(&root).unwrap();
    let source_file=root.join("RecordAnnotationProbe.java");fs::write(&source_file,source).unwrap();
    let home=PathBuf::from(std::env::var_os("JAVA_HOME").expect("JAVA_HOME required"));
    let native=Command::new(home.join("bin/javac.exe")).args(["-encoding","UTF-8","-proc:none","--release",&version.to_string(),"-d"]).arg(root.join("native")).arg(&source_file).output().unwrap();
    assert_eq!(!native.status.success(),reject,"javac: {}",String::from_utf8_lossy(&native.stderr));
    let mut config=CompilerConfig::new();config.java_version=version;config.source_files=vec![source_file.to_string_lossy().into_owned()];config.output_dir=root.join("rust").to_string_lossy().into_owned();
    let rust=compile(config);
    if reject { assert!(rust.is_err(),"invalid Java accepted: {source}"); }
    else {
        rust.unwrap_or_else(|errors|panic!("{}",errors.join("\n")));
        let runtime=if version==17 {std::env::var_os("JAVA17_HOME").map(PathBuf::from).unwrap_or(home)}else{home};
        let run=|directory:&str|{
            let out=Command::new(runtime.join("bin/java.exe")).args(["-Xverify:all","-cp"]).arg(root.join(directory)).arg("RecordAnnotationProbe").output().unwrap();
            assert!(out.status.success(),"{directory} JVM: {}",String::from_utf8_lossy(&out.stderr));out.stdout
        };
        assert_eq!(run("native"),run("rust"));
        if source.contains("@interface Hidden") {
            for directory in ["native", "rust"] {
                let output=Command::new(PathBuf::from(std::env::var_os("JAVA_HOME").unwrap()).join("bin/javap.exe"))
                    .args(["-J-Duser.language=en","-J-Duser.country=US","-J-Dfile.encoding=UTF-8","-v","-p","-classpath"]).arg(root.join(directory))
                    .arg("RecordAnnotationProbe$Data").output().unwrap();
                assert!(output.status.success());
                let output=String::from_utf8(output.stdout).unwrap();
                let record=output.split("\nRecord:").nth(1).expect("Record attribute");
                assert!(record.contains("RuntimeInvisibleAnnotations:") && record.contains("RecordAnnotationProbe$Hidden"),
                    "{directory} lost CLASS-retained component annotation: {record}");
            }
        }
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn parameter_only_annotations_reach_implicit_and_compact_canonical_constructors() {
    for version in [17, 21] {
        check(r#"import java.lang.annotation.*;public class RecordAnnotationProbe{
            @Retention(RetentionPolicy.RUNTIME) @Target(ElementType.PARAMETER) @interface Default {String[] value();}
            record Implicit(@Default("true") boolean include){}
            record Compact(@Default({"one","two"}) String value){Compact{}}
            public static void main(String[]args)throws Exception{
                System.out.println(java.util.Arrays.toString(Implicit.class.getDeclaredConstructor(boolean.class).getParameters()[0].getAnnotation(Default.class).value()));
                System.out.println(java.util.Arrays.toString(Compact.class.getDeclaredConstructor(String.class).getParameters()[0].getAnnotation(Default.class).value()));
                System.out.println(Implicit.class.getDeclaredField("include").getAnnotations().length);
                System.out.println(Implicit.class.getRecordComponents()[0].getAnnotations().length);
            }}"#,false,version);
    }
}

#[test]
fn component_annotations_follow_their_individual_targets_and_retention() {
    for version in [17, 21] {
        check(r#"import java.lang.annotation.*;public class RecordAnnotationProbe{
            @Retention(RetentionPolicy.RUNTIME) @Target(ElementType.FIELD) @interface F{}
            @Retention(RetentionPolicy.RUNTIME) @Target(ElementType.METHOD) @interface M{}
            @Retention(RetentionPolicy.RUNTIME) @Target(ElementType.PARAMETER) @interface P{}
            @Retention(RetentionPolicy.RUNTIME) @Target(ElementType.RECORD_COMPONENT) @interface R{}
            @Retention(RetentionPolicy.RUNTIME) @Target(ElementType.TYPE_USE) @interface T{}
            @Retention(RetentionPolicy.RUNTIME) @interface All{}
            @Retention(RetentionPolicy.CLASS) @Target(ElementType.RECORD_COMPONENT) @interface Hidden{}
            record Data(@F @M @P @R @T @All @Hidden String value){}
            public static void main(String[]args)throws Exception{
                System.out.println(Data.class.getDeclaredField("value").isAnnotationPresent(F.class));
                System.out.println(Data.class.getDeclaredMethod("value").isAnnotationPresent(M.class));
                System.out.println(Data.class.getDeclaredConstructor(String.class).getParameters()[0].isAnnotationPresent(P.class));
                System.out.println(Data.class.getRecordComponents()[0].isAnnotationPresent(R.class));
                System.out.println(Data.class.getDeclaredField("value").getAnnotatedType().isAnnotationPresent(T.class));
                System.out.println(Data.class.getDeclaredMethod("value").getAnnotatedReturnType().isAnnotationPresent(T.class));
                System.out.println(Data.class.getDeclaredConstructor(String.class).getParameters()[0].getAnnotatedType().isAnnotationPresent(T.class));
                System.out.println(Data.class.getRecordComponents()[0].getAnnotatedType().isAnnotationPresent(T.class));
                System.out.println(Data.class.getDeclaredField("value").isAnnotationPresent(All.class));
                System.out.println(Data.class.getRecordComponents()[0].isAnnotationPresent(All.class));
                System.out.println(Data.class.getRecordComponents()[0].isAnnotationPresent(Hidden.class));
                System.out.println(Data.class.getDeclaredField("value").isAnnotationPresent(R.class));
                System.out.println(Data.class.getDeclaredMethod("value").isAnnotationPresent(P.class));
            }}"#,false,version);
    }
}

#[test]
fn explicit_record_members_keep_their_own_annotations() {
    for version in [17, 21] {
        check(r#"import java.lang.annotation.*;public class RecordAnnotationProbe{
            @Retention(RetentionPolicy.RUNTIME) @Target({ElementType.PARAMETER,ElementType.METHOD}) @interface A{}
            record Data(@A String value){Data(String value){this.value=value;} public String value(){return value;}}
            public static void main(String[]args)throws Exception{
                System.out.println(Data.class.getDeclaredConstructor(String.class).getParameters()[0].isAnnotationPresent(A.class));
                System.out.println(Data.class.getDeclaredMethod("value").isAnnotationPresent(A.class));
            }}"#,false,version);
    }
}

#[test]
fn component_targets_do_not_allow_invalid_annotations_on_other_declarations() {
    for version in [17, 21] {
        for source in [
            "import java.lang.annotation.*;class RecordAnnotationProbe{@Target(ElementType.RECORD_COMPONENT)@interface A{} @A String field;}",
            "import java.lang.annotation.*;class RecordAnnotationProbe{@Target(ElementType.TYPE)@interface A{} record R(@A String value){}}",
            "import java.lang.annotation.*;class RecordAnnotationProbe{@Target(ElementType.PARAMETER)@interface A{int value();} record R(@A(\"bad\") String value){}}",
            "import java.lang.annotation.*;class RecordAnnotationProbe{@Target(ElementType.PARAMETER)@interface A{} record R(@A @A String value){}}",
            "import java.lang.annotation.*;class RecordAnnotationProbe{@Target(ElementType.PARAMETER)@interface A{} record R(String @A [] value){}}",
            "import java.lang.annotation.*;class RecordAnnotationProbe{@Target(ElementType.PARAMETER)@interface A{} record R(java.util.List<@A String> value){}}",
            "import java.lang.annotation.*;class RecordAnnotationProbe{@Target(ElementType.METHOD)@interface A{} record R(@A String value){R(@A String value){this.value=value;}}}",
        ] {check(source,true,version);}
    }
}

#[test]
fn repeated_component_annotations_keep_their_container_and_do_not_depend_on_declaration_order() {
    for version in [17,21] {
        check(r#"import java.lang.annotation.*;public class RecordAnnotationProbe{
            record Data(@Tag(1) @Tag(2) String value){}
            @Retention(RetentionPolicy.RUNTIME) @Target({ElementType.RECORD_COMPONENT,ElementType.PARAMETER}) @Repeatable(Tags.class) @interface Tag{int value();}
            @Retention(RetentionPolicy.RUNTIME) @Target({ElementType.RECORD_COMPONENT,ElementType.PARAMETER}) @interface Tags{Tag[] value();}
            public static void main(String[]args)throws Exception{
                for(Tag tag:Data.class.getRecordComponents()[0].getAnnotationsByType(Tag.class))System.out.println(tag.value());
                for(Tag tag:Data.class.getDeclaredConstructor(String.class).getParameters()[0].getAnnotationsByType(Tag.class))System.out.println(tag.value());
                System.out.println(Data.class.getDeclaredField("value").getAnnotations().length);
                System.out.println(Data.class.getDeclaredMethod("value").getAnnotations().length);
            }}"#,false,version);
    }
}

