//! Standard `javac`-compatible command-line interface for `rusty-javac`.
//!
//! Supports everyday `javac` invocations, `@argfile` expansion (including Maven
//! `maven-compiler-plugin` fork arguments), `-d`, `-cp`/`-classpath`,
//! `--release`, `-source`/`-target`, `-parameters`, `-g`, `-encoding`,
//! `-proc:none`, `-Xlint`, `-J...`, and positional `.java` source files.

use rusty_javac::{CompilerConfig, compile};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process;

#[cfg(all(windows, feature = "fast-allocator"))]
#[global_allocator]
// Avoid contending on the system heap during parallel lowering and codegen.
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

const VERSION: &str = env!("CARGO_PKG_VERSION");

#[path = "rust-javac/worker.rs"]
mod worker;

fn print_help() {
    println!(
        "rust-javac {VERSION} — Pure-Rust Java compiler (Java 8 / 11 / 17 / 21 LTS)\n\
         \n\
         Usage: rust-javac [options] <source files | @argfiles>\n\
         \n\
         Common javac-compatible options:\n\
           -d <directory>              Specify where to place generated class files (default: .)\n\
           -cp, -classpath <path>      Specify where to find user class files and JARs\n\
           --class-path <path>         Same as -classpath\n\
           -sourcepath <path>          Read source metadata (list compilation inputs explicitly)\n\
           --release <8|11|17|21>      Compile for a specific Java LTS release (default: 21)\n\
           -source <release>           Set language level; requires a matching -target\n\
           -target <release>           Set classfile level; requires a matching -source\n\
           -parameters                 Generate metadata for reflection on method parameters\n\
           -g[:lines,vars,source]      Include local variables; source/line tables always enabled\n\
           -encoding <UTF-8>           Source files must use UTF-8\n\
           -proc:none                  Disable annotation processing (accepted)\n\
           -implicit:none             Compile only the explicitly listed source files\n\
           -Xlint[:...], -nowarn       Accepted for build tools; lint checks are not implemented\n\
           -J<flag>                    JVM flags passed by build tools (ignored; no JVM needed)\n\
           @<filename>                 Read options and source filenames from file\n\
           -version, --version         Print compiler version\n\
           -help, --help               Print this help message\n\
         \n\
         Optional persistent worker:\n\
           --worker                   Start a worker; print its local endpoint\n\
           --worker-stop              Stop the worker selected by RUST_JAVAC_WORKER\n\
         \n\
         Environment:\n\
           RUST_JAVAC_WORKER            Route compilation to this worker endpoint (opt-in)\n\
           JAVA_HOME                   JDK installation used for standard library platform APIs\n\
                                       (auto-detected from `javac` on PATH if unset)\n"
    );
}

fn has_platform_metadata(home: &Path) -> bool {
    home.join("jmods/java.base.jmod").is_file() || home.join("jre/lib/rt.jar").is_file()
}

fn ensure_java_home() -> Result<(), String> {
    if let Some(home) = env::var_os("JAVA_HOME").filter(|v| !v.is_empty()) {
        if has_platform_metadata(Path::new(&home)) {
            return Ok(());
        }
        return Err(format!(
            "JAVA_HOME '{}' does not contain JDK platform metadata (jmods/java.base.jmod or jre/lib/rt.jar)",
            Path::new(&home).display()
        ));
    }
    let Some(path_var) = env::var_os("PATH") else {
        return Err("set JAVA_HOME to a JDK installation before compiling Java sources".to_owned());
    };
    let exe_name = if cfg!(windows) { "javac.exe" } else { "javac" };
    for dir in env::split_paths(&path_var) {
        let candidate = dir.join(exe_name);
        if candidate.is_file() {
            let resolved = fs::canonicalize(&candidate).unwrap_or(candidate);
            if let Some(home) = resolved.parent().and_then(Path::parent) {
                if !has_platform_metadata(home) {
                    continue;
                }
                // SAFETY: called at startup on the main thread before any worker threads exist.
                unsafe {
                    env::set_var("JAVA_HOME", home);
                }
                return Ok(());
            }
        }
    }
    Err("could not locate JDK platform metadata; set JAVA_HOME to a JDK installation".to_owned())
}

fn unsupported_option(option: &str) -> String {
    format!(
        "option '{option}' is not supported by rust-javac yet (use --help for supported options)"
    )
}

fn parse_java_version(raw: &str) -> Result<u32, String> {
    let trimmed = raw.trim().strip_prefix("1.").unwrap_or(raw.trim());
    let version = trimmed
        .parse::<u32>()
        .map_err(|_| format!("invalid release/source/target version: {raw}"))?;
    if version > 21 {
        return Err(format!(
            "unsupported Java version '{raw}': rust-javac {VERSION} supports Java 8 / 11 / 17 / 21 LTS (Java 25 LTS is planned for the next milestone)"
        ));
    }
    if !(8..=21).contains(&version) {
        return Err(format!("unsupported Java version: {raw}"));
    }
    Ok(version)
}

/// Parse a `javac`-style `@argfile` according to JDK argfile rules:
/// whitespace-delimited tokens, single or double quotes, backslash escapes
/// inside quotes, and `#` line comments outside quotes.
fn parse_argfile_content(content: &str) -> Result<Vec<String>, String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_token = false;
    let mut quote: Option<char> = None;
    let mut chars = content.chars().peekable();

    while let Some(ch) = chars.next() {
        if let Some(q) = quote {
            if ch == '\\' {
                if let Some(&next) = chars.peek() {
                    match next {
                        'n' => {
                            chars.next();
                            current.push('\n');
                        }
                        'r' => {
                            chars.next();
                            current.push('\r');
                        }
                        't' => {
                            chars.next();
                            current.push('\t');
                        }
                        'f' => {
                            chars.next();
                            current.push('\x0c');
                        }
                        '\\' | '"' | '\'' => {
                            chars.next();
                            current.push(next);
                        }
                        '\r' | '\n' => {
                            // Line continuation inside quotes
                            chars.next();
                            if next == '\r' && chars.peek() == Some(&'\n') {
                                chars.next();
                            }
                            while chars.peek().is_some_and(|c| *c == ' ' || *c == '\t') {
                                chars.next();
                            }
                        }
                        _ => current.push(ch),
                    }
                } else {
                    current.push(ch);
                }
            } else if ch == q {
                quote = None;
            } else {
                current.push(ch);
            }
            continue;
        }

        match ch {
            '#' if !in_token => {
                for c in chars.by_ref() {
                    if c == '\n' {
                        break;
                    }
                }
            }
            c if c.is_whitespace() => {
                if in_token {
                    tokens.push(std::mem::take(&mut current));
                    in_token = false;
                }
            }
            '"' | '\'' => {
                quote = Some(ch);
                in_token = true;
            }
            _ => {
                current.push(ch);
                in_token = true;
            }
        }
    }

    if quote.is_some() {
        return Err("unterminated quote in @argfile".to_owned());
    }
    if in_token {
        tokens.push(current);
    }
    Ok(tokens)
}

fn expand_args(raw_args: &[String], depth: usize) -> Result<Vec<String>, String> {
    if depth > 16 {
        return Err("nested @argfile depth exceeded limit".to_owned());
    }
    let mut expanded = Vec::with_capacity(raw_args.len());
    for arg in raw_args {
        if let Some(path) = arg.strip_prefix('@') {
            if path.is_empty() {
                return Err("empty @argfile path".to_owned());
            }
            let content = fs::read_to_string(path)
                .map_err(|e| format!("failed to read argfile '{path}': {e}"))?;
            let content = content.strip_prefix('\u{feff}').unwrap_or(&content);
            let nested = parse_argfile_content(content)?;
            expanded.extend(expand_args(&nested, depth + 1)?);
        } else {
            expanded.push(arg.clone());
        }
    }
    Ok(expanded)
}

fn push_classpath_entries(target: &mut Vec<String>, raw: &str) {
    for path in env::split_paths(raw) {
        let s = path.to_string_lossy().into_owned();
        if !s.is_empty() && !target.contains(&s) {
            target.push(s);
        }
    }
}

fn take_value(args: &[String], idx: &mut usize, flag: &str) -> Result<String, String> {
    *idx += 1;
    args.get(*idx)
        .cloned()
        .ok_or_else(|| format!("missing argument for {flag}"))
}

enum CliAction {
    ExitOk,
    Compile(CompilerConfig),
}

fn parse_cli(raw_args: &[String]) -> Result<CliAction, String> {
    let args = expand_args(raw_args, 0)?;
    if args.is_empty() {
        print_help();
        return Ok(CliAction::ExitOk);
    }

    let mut config = CompilerConfig::new();
    let mut release_ver: Option<u32> = None;
    let mut source_ver: Option<u32> = None;
    let mut target_ver: Option<u32> = None;
    let mut saw_output_dir = false;
    let mut saw_classpath = false;
    let mut source_paths = Vec::new();
    let mut lint_requested = false;
    let mut processing_disabled = false;
    let mut generated_source_dir_requested = false;
    let mut i = 0;

    while i < args.len() {
        let arg = &args[i];
        match arg.as_str() {
            "-version" => {
                // Build tools probe the Java compatibility level using javac's
                // prefix. Keep our identity visible and package version separate.
                println!("javac 21 (rust-javac {VERSION}; Java 8/11/17/21 LTS, pure Rust)");
                return Ok(CliAction::ExitOk);
            }
            "--version" | "-fullversion" => {
                println!("rust-javac {VERSION} (Java 8/11/17/21 LTS, pure Rust)");
                return Ok(CliAction::ExitOk);
            }
            "-help" | "--help" | "-?" => {
                print_help();
                return Ok(CliAction::ExitOk);
            }
            "-d" | "--output-dir" => {
                config.output_dir = take_value(&args, &mut i, arg)?;
                saw_output_dir = true;
            }
            "-cp" | "-classpath" | "--class-path" => {
                let val = take_value(&args, &mut i, arg)?;
                config.classpath.clear();
                push_classpath_entries(&mut config.classpath, &val);
                saw_classpath = true;
            }
            "-sourcepath" | "--source-path" => {
                let val = take_value(&args, &mut i, arg)?;
                source_paths.clear();
                push_classpath_entries(&mut source_paths, &val);
            }
            "--classpath-file" => {
                let path = take_value(&args, &mut i, arg)?;
                let content = fs::read_to_string(&path)
                    .map_err(|e| format!("failed to read classpath file '{path}': {e}"))?;
                config.classpath.clear();
                push_classpath_entries(&mut config.classpath, content.trim());
                saw_classpath = true;
            }
            "--sources" => {
                let path = take_value(&args, &mut i, arg)?;
                let content = fs::read_to_string(&path)
                    .map_err(|e| format!("failed to read sources file '{path}': {e}"))?;
                for line in content.lines().map(str::trim).filter(|l| !l.is_empty()) {
                    config.source_files.push(line.to_owned());
                }
            }
            "--release" | "-release" => {
                let val = take_value(&args, &mut i, arg)?;
                release_ver = Some(parse_java_version(&val)?);
            }
            "-source" | "--source" => {
                let val = take_value(&args, &mut i, arg)?;
                source_ver = Some(parse_java_version(&val)?);
            }
            "-target" | "--target" => {
                let val = take_value(&args, &mut i, arg)?;
                target_ver = Some(parse_java_version(&val)?);
            }
            "-parameters" | "--parameters" => {
                config.emit_parameter_names = true;
            }
            "-g" | "--debug-locals" => {
                config.debug_locals = true;
            }
            "-g:none" => {
                return Err(unsupported_option(arg));
            }
            "-proc:none" => processing_disabled = true,
            "-s" => {
                let _directory = take_value(&args, &mut i, arg)?;
                generated_source_dir_requested = true;
            }
            "-nowarn" | "-verbose" | "-implicit:none" => {}
            "-deprecation" => lint_requested = true,
            "-encoding" => {
                let encoding = take_value(&args, &mut i, arg)?;
                if !encoding.eq_ignore_ascii_case("UTF-8") && !encoding.eq_ignore_ascii_case("UTF8")
                {
                    return Err(format!(
                        "unsupported source encoding '{encoding}': rust-javac reads UTF-8 source files"
                    ));
                }
            }
            "-Werror"
            | "--enable-preview"
            | "-implicit:class"
            | "-Xprefer:source"
            | "-Xprefer:newer"
            | "-proc:only"
            | "-proc:full"
            | "-h"
            | "-bootclasspath"
            | "-extdirs"
            | "-endorseddirs"
            | "-processorpath"
            | "--processor-path"
            | "--processor-module-path"
            | "-processor"
            | "-p"
            | "--module-path"
            | "--add-exports"
            | "--add-opens"
            | "--add-reads"
            | "--add-modules"
            | "--limit-modules"
            | "--patch-module"
            | "--upgrade-module-path"
            | "--system"
            | "--module-source-path"
            | "--default-module-for-created-files" => {
                return Err(unsupported_option(arg));
            }
            "-Xmaxerrs" | "-Xmaxwarns" => {
                let value = take_value(&args, &mut i, arg)?;
                value
                    .parse::<u32>()
                    .map_err(|_| format!("invalid value for {arg}: {value}"))?;
            }
            s if s.starts_with("-g:") => {
                let kinds = &s[3..];
                let kinds: Vec<_> = kinds.split(',').collect();
                if kinds
                    .iter()
                    .any(|kind| !matches!(*kind, "lines" | "vars" | "source"))
                {
                    return Err(format!("invalid debug option: {s}"));
                }
                if !kinds.contains(&"lines") || !kinds.contains(&"source") {
                    return Err(format!(
                        "{}; SourceFile and LineNumberTable are currently always emitted",
                        unsupported_option(s)
                    ));
                }
                config.debug_locals = kinds.contains(&"vars");
            }
            s if s.starts_with("--release=") => {
                release_ver = Some(parse_java_version(&s["--release=".len()..])?);
            }
            s if s.starts_with("--source=") => {
                source_ver = Some(parse_java_version(&s["--source=".len()..])?);
            }
            s if s.starts_with("--target=") => {
                target_ver = Some(parse_java_version(&s["--target=".len()..])?);
            }
            s if s.starts_with("--class-path=") => {
                config.classpath.clear();
                push_classpath_entries(&mut config.classpath, &s["--class-path=".len()..]);
                saw_classpath = true;
            }
            s if s.starts_with("--module-path=") => {
                return Err(unsupported_option(s));
            }
            s if s.starts_with("--source-path=") => {
                source_paths.clear();
                push_classpath_entries(&mut source_paths, &s["--source-path=".len()..]);
            }
            // Gradle requests javac's unshared symbol table. Rust has no shared
            // javac table, so this implementation-specific memory option is inert.
            "-XDuseUnsharedTable=true" => {}
            "-Xlint" => lint_requested = true,
            s if s.starts_with("-Xlint:") => {
                lint_requested |= &s["-Xlint:".len()..] != "none";
            }
            s if s.starts_with("-Xdoclint")
                || s.starts_with("-Xpkginfo")
                || s.starts_with("-Xplugin")
                || s.starts_with("-implicit:")
                || s.starts_with("-A")
                || s.starts_with("-proc:")
                || s.starts_with("--add-exports=")
                || s.starts_with("--add-opens=")
                || s.starts_with("--add-reads=")
                || s.starts_with("--add-modules=")
                || s.starts_with("--limit-modules=")
                || s.starts_with("--patch-module=") =>
            {
                return Err(unsupported_option(s));
            }
            s if s.starts_with("-J") && s.len() > 2 => {}
            s if s.starts_with('-') => {
                return Err(format!("unrecognized option: {s} (use --help for usage)"));
            }
            _ => {
                config.source_files.push(arg.clone());
            }
        }
        i += 1;
    }

    if generated_source_dir_requested && !processing_disabled {
        return Err("-s is supported only with explicit -proc:none; annotation processing is not implemented".to_owned());
    }
    if config.source_files.is_empty() {
        return Err("no source files specified (use --help for usage)".to_owned());
    }

    if release_ver.is_some() && (source_ver.is_some() || target_ver.is_some()) {
        return Err("--release cannot be combined with -source or -target".to_owned());
    }
    if source_ver.is_some() != target_ver.is_some() {
        return Err("-source and -target must both be specified with matching levels; use --release for a complete release profile".to_owned());
    }
    if let (Some(source), Some(target)) = (source_ver, target_ver) {
        if source != target {
            return Err("different -source and -target levels are not supported; use matching levels or --release".to_owned());
        }
    }
    config.java_version = release_ver.or(target_ver).or(source_ver).unwrap_or(21);
    // javac's -source/-target pair controls language/classfile compatibility,
    // but does not restrict APIs to that release. Only --release does that.
    config.use_host_platform = source_ver.is_some() || target_ver.is_some();
    if !saw_classpath {
        if let Some(classpath) = env::var_os("CLASSPATH") {
            push_classpath_entries(&mut config.classpath, &classpath.to_string_lossy());
        }
    }
    for path in source_paths {
        if !config.classpath.contains(&path) {
            config.classpath.push(path);
        }
    }
    if lint_requested {
        eprintln!(
            "rust-javac: warning: lint diagnostics are not implemented; accepting -Xlint/-deprecation for build-tool compatibility"
        );
    }
    if !saw_output_dir {
        config.output_dir = ".".to_owned();
    } else {
        fs::create_dir_all(PathBuf::from(&config.output_dir)).map_err(|e| {
            format!(
                "failed to create output directory '{}': {e}",
                config.output_dir
            )
        })?;
    }

    Ok(CliAction::Compile(config))
}

fn main() {
    let raw_args: Vec<String> = env::args().skip(1).collect();
    if raw_args == ["--worker"] {
        if let Err(error) = worker::server() { eprintln!("{error}"); process::exit(2); }
        return;
    }
    if raw_args == ["--worker-stop"] {
        match worker::client(None) {
            Ok((code, errors)) => { for error in errors { eprintln!("{error}"); } process::exit(code); }
            Err(error) => { eprintln!("{error}"); process::exit(2); }
        }
    }
    match parse_cli(&raw_args) {
        Ok(CliAction::ExitOk) => {}
        Ok(CliAction::Compile(config)) => {
            if let Err(message) = ensure_java_home() {
                eprintln!("rust-javac: error: {message}");
                process::exit(2);
            }
            if env::var_os("RUST_JAVAC_WORKER").is_some() {
                match worker::client(Some(config)) {
                    Ok((code, errors)) => { for error in errors { eprintln!("{error}"); } process::exit(code); }
                    Err(error) => { eprintln!("{error}"); process::exit(2); }
                }
            }
            if let Err(errors) = compile(config) {
                for err in errors {
                    eprintln!("{err}");
                }
                process::exit(1);
            }
        }
        Err(msg) => {
            eprintln!("rust-javac: error: {msg}");
            process::exit(2);
        }
    }
}
