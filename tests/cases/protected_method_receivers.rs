use rusty_javac::{CompilerConfig, compile};
use std::{fs, path::PathBuf, process::Command, sync::atomic::{AtomicU64, Ordering}};

static NEXT: AtomicU64 = AtomicU64::new(0);

fn check(sources: &[(&str, &str)], accepted: bool, version: u32) {
    let root = std::env::temp_dir().join(format!("rust-protected-method-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    fs::create_dir_all(root.join("javac")).unwrap();
    let files = sources.iter().map(|(name, source)| {
        let file = root.join(name);
        fs::write(&file, source).unwrap();
        file
    }).collect::<Vec<_>>();
    let home = PathBuf::from(std::env::var_os(if version == 8 { "JAVA8_HOME" } else { "JAVA_HOME" }).unwrap());
    let mut javac = Command::new(home.join("bin/javac.exe"));
    javac.args(["-encoding", "UTF-8", "-proc:none"]);
    if version == 8 { javac.args(["-source", "8", "-target", "8"]); }
    else { javac.args(["--release", "21"]); }
    let reference = javac.arg("-d").arg(root.join("javac")).args(&files).output().unwrap();
    assert_eq!(reference.status.success(), accepted, "javac {version}: {sources:?}\n{}", String::from_utf8_lossy(&reference.stderr));
    let mut config = CompilerConfig::new();
    config.java_version = version;
    config.source_files = files.iter().map(|file| file.to_string_lossy().into_owned()).collect();
    config.output_dir = root.join("rust").to_string_lossy().into_owned();
    let result = compile(config);
    assert_eq!(result.is_ok(), accepted, "Rust {version}: {sources:?}\n{result:?}");
    if accepted {
        let run = |directory: &str| {
            let output = Command::new(home.join("bin/java.exe"))
                .args(["-Xverify:all", "-cp"]).arg(root.join(directory)).arg("Probe").output().unwrap();
            assert!(output.status.success(), "{directory} JVM: {}", String::from_utf8_lossy(&output.stderr));
            output.stdout
        };
        assert_eq!(run("rust"), run("javac"));
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn object_clone_checks_all_intersection_bounds_and_keeps_array_clone_public() {
    let positive = r#"public class Probe implements Cloneable {
        interface I {} static class Child extends Probe implements I {}
        <T extends Probe & I> Object copy(T value) throws Exception { return value.clone(); }
        Object own() throws Exception { return this.clone(); }
        Object parent() throws Exception { return super.clone(); }
        public static void main(String[] args) throws Exception {
            Probe p = new Probe();
            int[] a = new int[]{7}; Object[] b = new Object[]{"ok"}; int[][] c = new int[][]{a};
            java.util.function.Function<int[],int[]> clone = int[]::clone;
            System.out.println(a.clone()[0]+":"+b.clone()[0]+":"+c.clone()[0][0]+":"+clone.apply(a)[0]);
            System.out.println(p.own().getClass()==Probe.class && p.parent().getClass()==Probe.class && p.copy(new Child()).getClass()==Child.class);
        }
    }"#;
    for version in [8,21] {
        check(&[("Probe.java", positive)], true, version);
        for body in [
            "<T extends Object & I> Object copy(T value)throws Exception{return value.clone();}",
            "Object copy(Object value)throws Exception{return value.clone();}",
            "Object copy(Probe value)throws Exception{return ((Object & I)value).clone();}",
        ] {
            check(&[("Probe.java", &format!("class Probe{{interface I{{}}{body}}}"))], false, version);
        }
    }
}

#[test]
fn protected_methods_use_the_accessing_subclass_and_lexical_super_receivers() {
    let base = "package base; public class Base { protected int number(){return 7;} protected static int staticNumber(){return 9;} }";
    let positive = r#"public class Probe extends base.Base {
        interface I {} static class Child extends Probe implements I {}
        <T extends Probe & I> int generic(T peer){return peer.number();}
        class Inner { int read(){return Probe.this.number()+Probe.super.number()+number();} }
        int read(Probe peer){return number()+this.number()+super.number()+peer.number()+base.Base.staticNumber();}
        public static void main(String[] args){Probe p=new Probe();System.out.println(p.read(p)+p.new Inner().read()+p.generic(new Child()));}
    }"#;
    for version in [8,21] {
        check(&[("Base.java", base), ("Probe.java", positive)], true, version);
        for body in [
            "int read(base.Base value){return value.number();}",
            "static class Other extends base.Base {} int read(Other value){return value.number();}",
            "interface I {} <T extends base.Base & I> int read(T value){return value.number();}",
        ] {
            check(&[("Base.java", base), ("Probe.java", &format!("class Probe extends base.Base{{{body}}}"))], false, version);
        }
    }
}

#[test]
fn same_package_and_public_overrides_do_not_inherit_the_protected_receiver_restriction() {
    for version in [8,21] {
        check(&[
            ("Base.java", "package base; public class Base { protected int number(){return 7;} }"),
            ("Peer.java", "package base; public class Peer {public static int read(Base value){return value.number();}}"),
            ("Probe.java", "public class Probe{public static void main(String[]args){System.out.println(base.Peer.read(new base.Base()));}}"),
        ], true, version);
        check(&[("Probe.java", "class PublicClone implements Cloneable{public Object clone()throws CloneNotSupportedException{return super.clone();}}public class Probe{public static void main(String[]args)throws Exception{System.out.println(new PublicClone().clone().getClass()==PublicClone.class);}}")], true, version);
        // JDK 8 rejects this Object method reference; JDK 21 accepts it.
        // Direct super.clone() is checked against both releases above.
        if version == 21 {
            check(&[("Probe.java", "public class Probe implements Cloneable{java.util.concurrent.Callable<Object> copier(){return super::clone;}public static void main(String[]args)throws Exception{System.out.println(new Probe().copier().call().getClass()==Probe.class);}}")], true, version);
        }
    }
}
