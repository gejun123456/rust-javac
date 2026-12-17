use rusty_javac::{CompilerConfig, compile};
use std::{fs, path::PathBuf, process::Command};

#[test]
fn inaccessible_inferred_results_use_the_accessible_context_for_runtime_casts() {
    for version in [8,21] {
        let dir=std::env::temp_dir().join(format!("javac-result-context-{}-{version}-{}",std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        fs::create_dir_all(&dir).unwrap();
        let provider=dir.join("Provider.java");let client=dir.join("ResultContext.java");
        fs::write(&provider,r#"package pack;
            public class Provider {
                public interface View{String text();}
                public static class Base{public String text(){return "hidden";}}
                private static class Hidden extends Base implements View,AutoCloseable{public void close(){}}
                public java.util.List<Hidden> items=java.util.Arrays.asList(new Hidden());
                public Hidden value=items.get(0);
                public Hidden direct(){return value;}
            }"#).unwrap();
        fs::write(&client,r#"import pack.Provider;import java.util.function.Supplier;
            public class ResultContext {
                static Provider provider=new Provider();
                static Object field=provider.items.get(0);
                static Object take(Provider p){return p.items.get(0);}
                static Provider.View view(Provider p){return p.items.get(0);}
                static void accept(Object value){if(value==null)throw new AssertionError();}
                static void many(Object...values){if(values.length!=1||values[0]==null)throw new AssertionError();}
                static class Holder{Holder(Object value){accept(value);}}
                static void run(boolean flag)throws Exception {
                    Provider p=provider;
                    Object local=p.items.get(0);Object assigned=null;assigned=p.items.get(0);
                    Object parens=(p.items.get(0));Provider.Base base=p.items.get(0);Provider.View face=p.items.get(0);
                    Object[] array={p.items.get(0)};
                    Object branch=flag?p.items.get(0):p.items.get(0);
                    Supplier<Object> supplier=()->p.items.get(0);
                    Runnable effect=()->p.items.get(0);effect.run();
                    accept(p.items.get(0));many(p.items.get(0));new Holder(p.items.get(0));
                    try(AutoCloseable resource=p.items.get(0)){accept(resource);}
                    p.value=p.direct();p.value=p.value;
                    if(local!=field||assigned!=field||parens!=field||branch!=field||array[0]!=field
                        ||supplier.get()!=field||take(p)!=field||!view(p).text().equals("hidden")
                        ||!base.text().equals("hidden")||!face.text().equals("hidden"))throw new AssertionError();
                    System.out.println(local.getClass().getSimpleName());
                }
                public static void main(String[]args)throws Exception{run(true);run(false);}
            }"#).unwrap();
        let modern=PathBuf::from(std::env::var_os("JAVA_HOME").expect("JAVA_HOME required"));
        let reference=dir.join("javac");fs::create_dir_all(&reference).unwrap();
        let javac=Command::new(modern.join("bin/javac.exe"))
            .args(["-proc:none","--release",&version.to_string(),"-d"]).arg(&reference)
            .args([&provider,&client]).output().unwrap();
        assert!(javac.status.success(),"{}",String::from_utf8_lossy(&javac.stderr));
        let output=dir.join("rust");let mut config=CompilerConfig::new();
        config.java_version=version;config.source_files=vec![provider.to_string_lossy().into_owned(),client.to_string_lossy().into_owned()];
        config.output_dir=output.to_string_lossy().into_owned();compile(config).unwrap();
        let home=if version==8{std::env::var_os("JAVA8_HOME").map(PathBuf::from).unwrap_or_else(||modern.clone())}else{modern};
        let mut logs=Vec::new();
        for classes in [&reference,&output] {
            let run=Command::new(home.join("bin/java.exe")).args(["-Xverify:all","-cp"])
                .arg(classes).arg("ResultContext").output().unwrap();
            assert!(run.status.success(),"{classes:?}: {}",String::from_utf8_lossy(&run.stderr));logs.push(run.stdout);
        }
        assert_eq!(logs[0],logs[1]);assert_eq!(String::from_utf8_lossy(&logs[1]).replace("\r\n","\n"),"Hidden\nHidden\n");
        fs::remove_dir_all(dir).unwrap();
    }
}
