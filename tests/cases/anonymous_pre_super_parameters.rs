use rusty_javac::{CompilerConfig, compile};
use std::{
    fs,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};
static NEXT: AtomicU64 = AtomicU64::new(0);
fn compare(source: &str, version: u32) {
    let root = std::env::temp_dir().join(format!(
        "rusty-javac-anon-pre-super-order-{}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&root).unwrap();
    let file = root.join("PreSuperOrder.java");
    fs::write(&file, source).unwrap();
    let home = PathBuf::from(std::env::var_os("JAVA_HOME").expect("JAVA_HOME required"));
    let native = Command::new(home.join("bin/javac.exe"))
        .args([
            "-encoding",
            "UTF-8",
            "-proc:none",
            "-parameters",
            "--release",
            &version.to_string(),
            "-d",
        ])
        .arg(root.join("native"))
        .arg(&file)
        .output()
        .unwrap();
    assert!(
        native.status.success(),
        "javac: {}",
        String::from_utf8_lossy(&native.stderr)
    );
    let mut config = CompilerConfig::new();
    config.java_version = version;
    config.emit_parameter_names = true;
    config.source_files = vec![file.to_string_lossy().into_owned()];
    config.output_dir = root.join("rust").to_string_lossy().into_owned();
    compile(config).unwrap_or_else(|errors| panic!("{}", errors.join("\n")));
    let runtime = if version == 8 {
        PathBuf::from(std::env::var_os("JAVA8_HOME").expect("JAVA8_HOME required"))
    } else {
        home
    };
    let run = |dir: &str| {
        let out = Command::new(runtime.join("bin/java.exe"))
            .args(["-Xverify:all", "-cp"])
            .arg(root.join(dir))
            .arg("PreSuperOrder")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{dir} JVM: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        out.stdout
    };
    assert_eq!(run("native"), run("rust"));
    fs::remove_dir_all(root).unwrap();
}
#[test]
fn pre_super_anonymous_constructors_append_captured_outer_after_wide_source_parameters() {
    for version in [8, 21] {
        compare(
            r#"
import java.lang.reflect.*;
public class PreSuperOrder {
 interface Read{String get();} String id="owner";
 static class Base{Read value;Base(Read value){this.value=value;}}
 Read make(final String zebra,final long alpha,boolean delegate){
  class Local implements Read{long wide;double fraction;Local(final long wide,final double fraction){this.wide=wide;this.fraction=fraction;}public String get(){return zebra+":"+alpha+":"+id+":"+wide+":"+fraction;}}
  class Child extends Base{Child(){super(new Local(7000000003L,2.5){});}}
  class Delegating extends Base{Delegating(){this(new Local(7000000004L,3.5){});}Delegating(Read r){super(r);}}
  return delegate?new Delegating().value:new Child().value;
 }
 Read collision(){class Own implements Read{Own(long this$0){}public String get(){return id;}}return new Own(9000000008L);}
 static void ck(boolean b){if(!b)throw new AssertionError();}
 static void shape(Read r){Parameter[]p=r.getClass().getDeclaredConstructors()[0].getParameters();
  ck(p.length==5);ck(p[0].getType()==long.class&&p[1].getType()==double.class&&p[2].getType()==PreSuperOrder.class&&p[3].getType()==long.class&&p[4].getType()==String.class);
  ck(p[0].getName().equals("wide")&&p[1].getName().equals("fraction")&&p[0].getModifiers()==16&&p[1].getModifiers()==16);
  ck(p[2].getName().equals("val$this$0")&&p[3].getName().equals("val$alpha")&&p[4].getName().equals("val$zebra"));
  for(int i=2;i<5;i++)ck(p[i].isSynthetic()&&!p[i].isImplicit()&&p[i].getModifiers()==0x1010);
  System.out.println(r.getClass().getDeclaredConstructors()[0].getParameterCount()+":"+r.get());
 }
 public static void main(String[]args){PreSuperOrder o=new PreSuperOrder();Read a=o.make("z",9000000006L,false),b=o.make("q",9000000007L,true);ck(o.collision().get().equals("owner"));shape(a);shape(b);ck(a.get().equals("z:9000000006:owner:7000000003:2.5"));ck(b.get().equals("q:9000000007:owner:7000000004:3.5"));}
}
"#,
            version,
        );
    }
}
#[test]
fn pre_super_qualified_outer_preserves_prefix_identity_and_null_evaluation_order() {
    for version in [8, 21] {
        compare(
            r#"
import java.lang.reflect.*;
public class PreSuperOrder {
 interface Read{String get();}String id;static int qualifierCalls,argumentCalls;PreSuperOrder(String id){this.id=id;}
 static class Base{Read value;Base(Read value){this.value=value;}}
 class Member implements Read{long wide;double fraction;Member(final long wide,final double fraction){this.wide=wide;this.fraction=fraction;}public String get(){return id+":"+wide+":"+fraction;}}
 static PreSuperOrder qualify(PreSuperOrder value){qualifierCalls++;return value;}
 static long longArg(){argumentCalls++;return 7000000009L;}static double doubleArg(){argumentCalls++;return 4.5;}
 Read make(PreSuperOrder foreign){class Child extends Base{Child(){super(qualify(foreign).new Member(longArg(),doubleArg()){public String get(){return super.get()+":"+PreSuperOrder.this.id;}});}}return new Child().value;}
 static void ck(boolean b){if(!b)throw new AssertionError();}
 static void shape(Read r){Parameter[]p=r.getClass().getDeclaredConstructors()[0].getParameters();ck(p.length==4);
  ck(p[0].getType()==PreSuperOrder.class&&p[1].getType()==long.class&&p[2].getType()==double.class&&p[3].getType()==PreSuperOrder.class);
  ck(p[0].getName().equals("x0")&&p[0].getModifiers()==0);ck(p[1].getName().equals("wide")&&p[2].getName().equals("fraction")&&p[1].getModifiers()==16&&p[2].getModifiers()==16);ck(p[3].getName().equals("val$this$0")&&p[3].getModifiers()==0x1010);
 }
 public static void main(String[]args){PreSuperOrder owner=new PreSuperOrder("owner"),foreign=new PreSuperOrder("foreign");Read a=owner.make(foreign);shape(a);ck(a.get().equals("foreign:7000000009:4.5:owner"));ck(qualifierCalls==1&&argumentCalls==2);Read b=owner.make(owner);shape(b);ck(b.get().equals("owner:7000000009:4.5:owner"));ck(qualifierCalls==2&&argumentCalls==4);try{owner.make(null);throw new AssertionError();}catch(NullPointerException expected){}ck(qualifierCalls==3&&argumentCalls==4);System.out.println("qualified-wide-order-ok");}
}
"#,
            version,
        );
    }
}
