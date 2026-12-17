use rusty_javac::{CompilerConfig, compile};
use std::{collections::BTreeSet, fs, path::{Path, PathBuf}, process::Command,
    sync::atomic::{AtomicU64, Ordering}, time::{SystemTime, UNIX_EPOCH}};

static NEXT: AtomicU64 = AtomicU64::new(0);

fn directory() -> PathBuf {
    let root = std::env::temp_dir().join(format!("rust-field-owner-{}-{}-{}", std::process::id(),
        SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos(), NEXT.fetch_add(1, Ordering::Relaxed)));
    fs::create_dir_all(&root).unwrap();
    root
}
fn tool(home: &Path, name: &str) -> PathBuf {
    home.join("bin").join(if cfg!(windows) { format!("{name}.exe") } else { name.into() })
}
fn java_home(version: u32) -> PathBuf {
    PathBuf::from(std::env::var_os(if version == 8 { "JAVA8_HOME" } else { "JAVA_HOME" }).expect("JDK 8 and 21 are required"))
}

const BASE: &str = r#"package p;
class Hidden<T> {
    protected int inherited=1;
    public int visible=2;
    protected static int shared=3;
    public T generic;
    protected int touch(){return inherited;}
}
public class Base extends Hidden<String> { public Base(){generic="generic";} }
"#;
const MID: &str = "package q; public class Mid extends p.Base {}";
const TARGET: &str = r#"package q;
public class FieldOwners extends Mid {
    int inherited=100;
    static int receiverCalls;
    static Mid receiver(){receiverCalls++;return null;}
    static<T extends Mid>String generic(T value){return value.generic;}
    void exercise(){
        if(super.toString()==null)throw new AssertionError();
        super.inherited=5;
        super.inherited+=2;
        System.out.println(super.inherited++);
        System.out.println(++super.inherited);
        new Runnable(){public void run(){
            if(FieldOwners.super.toString()==null)throw new AssertionError();
            FieldOwners.super.inherited+=10;
            FieldOwners.this.inherited++;
            visible++;
            System.out.println(FieldOwners.super.touch());
            System.out.println(touch());
        }}.run();
        receiver().shared++;
        System.out.println(receiverCalls);
        System.out.println(super.inherited);
        System.out.println(this.inherited);
        System.out.println(visible+this.visible+super.visible+((Mid)this).visible);
        System.out.println(generic(this));
        System.out.println(Mid.shared);
    }
    public static void main(String[]args){new FieldOwners().exercise();}
}
"#;

fn sources(root: &Path, target: &str) -> Vec<PathBuf> {
    [ ("p/Base.java", BASE), ("q/Mid.java", MID), ("q/FieldOwners.java", target) ]
        .into_iter().map(|(path, text)| {
            let path=root.join(path);fs::create_dir_all(path.parent().unwrap()).unwrap();fs::write(&path,text).unwrap();path
        }).collect()
}

fn native(home: &Path, files: &[PathBuf], output: &Path, version: u32) -> std::process::Output {
    fs::create_dir_all(output).unwrap();
    let mut command=Command::new(tool(home,"javac"));
    if version==8 && home==java_home(8) {command.args(["-source","8","-target","8"]);}
    else{command.args(["--release",&version.to_string()]);}
    command.args(["-encoding","UTF-8","-proc:none","-d"]).arg(output).args(files).output().unwrap()
}
fn rust(files: &[PathBuf], output: &Path, version: u32) -> Result<(),Vec<String>> {
    let mut config=CompilerConfig::new();config.java_version=version;
    config.source_files=files.iter().map(|p|p.to_string_lossy().into_owned()).collect();
    config.output_dir=output.to_string_lossy().into_owned();compile(config)
}
fn run(home: &Path, output: &Path) -> Vec<u8> {
    let result=Command::new(tool(home,"java")).args(["-Xverify:all","-cp"]).arg(output).arg("q.FieldOwners").output().unwrap();
    assert!(result.status.success(),"{}",String::from_utf8_lossy(&result.stderr));result.stdout
}
fn fields(home: &Path, output: &Path, class: &str) -> BTreeSet<String> {
    let result=Command::new(tool(home,"javap")).args(["-v","-p","-cp"]).arg(output).arg(class).output().unwrap();
    assert!(result.status.success(),"{}",String::from_utf8_lossy(&result.stderr));
    String::from_utf8_lossy(&result.stdout).lines().filter(|s|s.contains("= Fieldref"))
        .filter_map(|s|s.split_once("//").map(|(_,s)|s.trim().to_owned()))
        .filter(|s|[".inherited:",".visible:",".shared:",".generic:"].iter().any(|name|s.contains(name))).collect()
}

#[test]
fn direct_super_and_enclosing_field_owners_match_javac_and_run_on_java8_and_21() {
    for version in [8,21] {
        let root=directory();let files=sources(&root,TARGET);let native_dir=root.join("javac");let rust_dir=root.join("rust");let home=java_home(version);
        // Current javac supplies the native baseline for both release modes;
        // the release-8 classfiles are executed and disassembled by JDK 8.
        let result=native(&java_home(21),&files,&native_dir,version);assert!(result.status.success(),"{}",String::from_utf8_lossy(&result.stderr));
        rust(&files,&rust_dir,version).unwrap_or_else(|errors|panic!("{}",errors.join("\n")));
        assert_eq!(run(&home,&rust_dir),run(&home,&native_dir));
        for class in ["p.Base","q.Mid","q.FieldOwners","q.FieldOwners$1"] {
            assert_eq!(fields(&home,&rust_dir,class),fields(&home,&native_dir,class),"field owner/declared descriptor mismatch for {class}, release {version}");
        }
        let refs=fields(&home,&rust_dir,"q.FieldOwners");
        assert!(refs.contains("q/Mid.inherited:I"));
        assert!(refs.contains("q/FieldOwners.inherited:I"));
        assert!(refs.contains("q/Mid.generic:Ljava/lang/Object;"));
        assert!(refs.iter().all(|field|!field.starts_with("p/Hidden.")));
        let disassembly=Command::new(tool(&home,"javap")).args(["-v","-p","-cp"]).arg(&rust_dir).arg("q.FieldOwners").output().unwrap();
        assert!(disassembly.status.success());
        for line in String::from_utf8_lossy(&disassembly.stdout).lines().filter(|line|line.contains("= Methodref")&&line.contains(".toString:")) {
            assert!(line.contains("java/lang/Object.toString:"),"Object declaration special case was lost: {line}");
        }
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn symbolic_owner_selection_does_not_relax_protected_or_declaring_type_access() {
    for version in [8,21] {
        for source in [
            "package q; public class FieldOwners extends Mid { int bad(p.Base value){return value.inherited;} }",
            "package q; public class FieldOwners { int bad(p.Base value){return value.inherited;} }",
            "package q; public class FieldOwners { int bad(p.Hidden<?> value){return value.visible;} }",
        ] {
            let root=directory();let files=sources(&root,source);let home=java_home(version);
            let result=native(&home,&files,&root.join("javac"),version);assert!(!result.status.success(),"native accepted invalid access");
            assert!(rust(&files,&root.join("rust"),version).is_err(),"Rust accepted invalid access: {source}");
            fs::remove_dir_all(root).unwrap();
        }
    }
}

#[test]
fn protected_capture_receivers_obey_the_accessing_subclass_constraint() {
    // The wildcard's explicit Base bound is wider than the formal Box<T>
    // bound. Its capture still denotes a FieldOwners subtype, so all these
    // protected accesses are legal, including from the lexical inner class.
    const SOURCE: &str = r#"package q;
public class FieldOwners extends p.Base {
    static class Box<T extends FieldOwners> {
        T value;
        Box(T value) { this.value=value; }
    }
    int read(Box<? extends p.Base> box) { return box.value.field; }
    void write(Box<? extends p.Base> box, int value) { box.value.field=value; }
    int compound(Box<? extends p.Base> box) { return box.value.field+=3; }
    int increment(Box<? extends p.Base> box) { return box.value.field++; }
    int call(Box<? extends p.Base> box) { return box.value.method(); }
    class Inner {
        int read(Box<? extends p.Base> box) { return box.value.field; }
        void write(Box<? extends p.Base> box, int value) { box.value.field=value; }
        int compound(Box<? extends p.Base> box) { return box.value.field+=5; }
        int increment(Box<? extends p.Base> box) { return box.value.field++; }
        int call(Box<? extends p.Base> box) { return box.value.method(); }
    }
    public static void main(String[] args) {
        FieldOwners owner=new FieldOwners();
        Box<FieldOwners> box=new Box<FieldOwners>(owner);
        System.out.println(owner.read(box));
        owner.write(box,11);
        System.out.println(owner.compound(box));
        System.out.println(owner.increment(box));
        System.out.println(owner.call(box));
        Inner inner=owner.new Inner();
        System.out.println(inner.read(box));
        inner.write(box,21);
        System.out.println(inner.compound(box));
        System.out.println(inner.increment(box));
        System.out.println(inner.call(box));
    }
}
"#;
    for version in [8,21] {
        let root=directory();
        let files=[("p/Base.java", "package p; public class Base { protected int field=7; protected int method(){return field;} }"),
            ("q/FieldOwners.java", SOURCE)].into_iter().map(|(name,source)| {
                let file=root.join(name);fs::create_dir_all(file.parent().unwrap()).unwrap();fs::write(&file,source).unwrap();file
            }).collect::<Vec<_>>();
        let native_dir=root.join("javac");let rust_dir=root.join("rust");
        let result=native(&java_home(21),&files,&native_dir,version);
        assert!(result.status.success(),"{}",String::from_utf8_lossy(&result.stderr));
        rust(&files,&rust_dir,version).unwrap_or_else(|errors|panic!("{}",errors.join("\n")));
        let home=java_home(version);
        assert_eq!(run(&home,&rust_dir),run(&home,&native_dir),"protected capture, release {version}");
        let protected_refs = |output: &Path| {
            let result=Command::new(tool(&home,"javap")).args(["-v","-p","-cp"]).arg(output).arg("q.FieldOwners").output().unwrap();
            assert!(result.status.success(),"{}",String::from_utf8_lossy(&result.stderr));
            String::from_utf8_lossy(&result.stdout).lines()
                .filter(|line|line.contains("= Fieldref")||line.contains("= Methodref"))
                .filter_map(|line|line.split_once("//").map(|(_,value)|value.trim().to_owned()))
                .filter(|value|value.ends_with(".field:I")||value.ends_with(".method:()I"))
                .collect::<BTreeSet<_>>()
        };
        assert_eq!(protected_refs(&rust_dir),protected_refs(&native_dir),"protected capture owner/descriptor, release {version}");
        let bytes=fs::read(rust_dir.join("q/FieldOwners.class")).unwrap();
        assert_eq!(u16::from_be_bytes([bytes[6],bytes[7]]),44+version as u16);
        fs::remove_dir_all(root).unwrap();
    }
}
