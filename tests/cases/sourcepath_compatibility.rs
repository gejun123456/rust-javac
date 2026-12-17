use std::{fs, process::Command, time::{SystemTime, UNIX_EPOCH}};

#[test]
fn source_package_metadata_accepts_imports_without_inventing_types_or_outputs() {
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let root = std::env::temp_dir().join(format!("rusty-javac-source-packages-{}-{stamp}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    let source = root.join("One.java");
    let manifest = root.join("sources.txt");
    let packages = root.join("packages.txt");
    let output = root.join("classes");
    fs::write(&source, "import a.*; import b.nested.*; public class One {}\n").unwrap();
    fs::write(&manifest, source.to_string_lossy().as_bytes()).unwrap();
    fs::write(&packages, "a\nb.nested\n").unwrap();
    let compile = |with_packages: bool| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_javac-comparison-driver"));
        command.arg("--sources").arg(&manifest).arg("--output-dir").arg(&output);
        if with_packages { command.arg("--source-packages-file").arg(&packages); }
        command.output().unwrap()
    };
    assert!(!compile(false).status.success(), "a missing package must still be rejected");
    let accepted = compile(true);
    assert!(accepted.status.success(), "{}", String::from_utf8_lossy(&accepted.stderr));
    let files: Vec<_> = fs::read_dir(&output).unwrap().map(|file| file.unwrap().file_name()).collect();
    assert_eq!(files, vec![std::ffi::OsString::from("One.class")]);
    fs::write(&source, "import a.Missing; public class One {}\n").unwrap();
    assert!(!compile(true).status.success(), "package metadata cannot satisfy an explicit type import");
    fs::write(&source, "import a.*; public class One { Missing value; }\n").unwrap();
    assert!(!compile(true).status.success(), "package metadata cannot invent a wildcard-imported type");
    fs::remove_dir_all(root).unwrap();
}
