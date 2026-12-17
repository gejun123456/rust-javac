use rusty_javac::{CompilerConfig, compile};
use std::{fs, path::PathBuf, process::Command, sync::atomic::{AtomicU64, Ordering}, time::{SystemTime, UNIX_EPOCH}};
static NEXT: AtomicU64 = AtomicU64::new(0);
fn check(source: &str, reject: bool, version: u32) {
    let root=std::env::temp_dir().join(format!("rusty-javac-enum-chain-{}-{}-{}",std::process::id(),SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos(),NEXT.fetch_add(1,Ordering::Relaxed)));
    fs::create_dir_all(&root).unwrap();
    let source_file=root.join("EnumProbe.java");fs::write(&source_file,source).unwrap();
    let home=PathBuf::from(std::env::var_os("JAVA_HOME").expect("JAVA_HOME required"));
    let native=Command::new(home.join("bin/javac.exe")).args(["-encoding","UTF-8","-proc:none","--release",&version.to_string(),"-d"]).arg(root.join("native")).arg(&source_file).output().unwrap();
    assert_eq!(!native.status.success(),reject,"javac: {}",String::from_utf8_lossy(&native.stderr));
    let mut config=CompilerConfig::new();config.java_version=version;config.source_files=vec![source_file.to_string_lossy().into_owned()];config.output_dir=root.join("rust").to_string_lossy().into_owned();
    let rust=compile(config);
    if reject { assert!(rust.is_err(),"invalid Java accepted: {source}"); }
    else {
        rust.unwrap_or_else(|errors|panic!("{}",errors.join("\n")));
        let runtime=if version==8 {PathBuf::from(std::env::var_os("JAVA8_HOME").expect("JAVA8_HOME required"))}else{home};
        let run=|directory:&str|{
            let out=Command::new(runtime.join("bin/java.exe")).args(["-Xverify:all","-cp"]).arg(root.join(directory)).arg("EnumProbe").output().unwrap();
            assert!(out.status.success(),"{directory} JVM: {}",String::from_utf8_lossy(&out.stderr));out.stdout
        };
        assert_eq!(run("native"),run("rust"));
    }
    fs::remove_dir_all(root).unwrap();
}
#[test]
fn enum_this_constructor_chains_forward_hidden_name_and_ordinal() {
 for version in [8,21] {
 check(r#"
public class EnumProbe {
 enum E { A("a"),B("b"){String kind(){return "body";}};
  final String value;final long wide;
  E(String s){this(s,7L);} E(String s,long n){this((Object)s,n,true);} E(Object value,long wide,boolean yes){this.value=value.toString();this.wide=wide;}
  String kind(){return "base";}
 }
 enum V { A(),B("one","two");final int count;V(String...xs){this(xs.length);}V(int n){count=n;} }
 enum Names { A("source");final String value;Names(String $name){this($name,1);}Names(String s,int n){value=s;} }
 enum Fields { A;String $name="field";Fields(){this(1);}Fields(int n){if(!$name.equals("field"))throw new AssertionError();} }
 enum Generic { A("generic");final Object value;<T>Generic(T x){this((Object)x,true);}Generic(Object x,boolean yes){value=x;} }
 static void ck(boolean yes){if(!yes)throw new AssertionError();}
 public static void main(String[]args){ck(E.A.name().equals("A")&&E.A.ordinal()==0);ck(E.B.name().equals("B")&&E.B.ordinal()==1);ck(E.A.value.equals("a")&&E.B.wide==7&&E.B.kind().equals("body"));ck(V.A.count==0&&V.B.count==2);ck(Names.A.value.equals("source"));ck(Fields.A.$name.equals("field"));ck(Generic.A.value.equals("generic"));System.out.println("enum-chains-ok");}
}
"#,false,version);
 }
}
#[test]
fn invalid_enum_constructor_invocations_remain_rejected() {
 for version in [8,21] {
  for source in [
   "public class EnumProbe{enum E{A;E(){super();}}}",
   "public class EnumProbe{enum E{A;public E(){}}}",
   "public class EnumProbe{enum E{A;protected E(){}}}",
   "public class EnumProbe{enum E{A;E(){this(1.5);}E(int n){}}}",
   "public class EnumProbe{enum E{A;E(){this(null);}E(String s){} E(Integer i){}}}",
  ]{check(source,true,version);}
 }
}
