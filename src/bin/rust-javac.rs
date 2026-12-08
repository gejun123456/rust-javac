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

const VERSION: &str = "0.1.0";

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
           -p, --module-path <path>    Additional module/JAR classpath entries\n\
           -sourcepath <path>          Specify where to find input source files\n\
           --release <8|11|17|21>      Compile for a specific Java LTS release (default: 21)\n\
           -source <release>           Provide source compatibility with specified release\n\
           -target <release>           Generate class files suitable for specified release\n\
           -parameters                 Generate metadata for reflection on method parameters\n\
           -g[:lines,vars,source|none] Generate debugging information\n\
           -encoding <charset>         Character encoding used by source files (UTF-8)\n\
           -proc:none                  Disable annotation processing (accepted)\n\
           -implicit:<none|class>      Specify whether to generate class files for implicitly referenced files\n\
           -Xlint[:...], -nowarn       Lint/warning flags (accepted)\n\
           -J<flag>                    JVM flags passed by build tools (ignored; no JVM needed)\n\
           @<filename>                 Read options and source filenames from file\n\
           -version, --version         Print compiler version\n\
           -help, --help               Print this help message\n\
         \n\
         Environment:\n\
           JAVA_HOME                   JDK installation used for standard library platform APIs\n\
                                       (auto-detected from `javac` on PATH if unset)\n"
    );
}

fn ensure_java_home() {
    if env::var_os("JAVA_HOME").is_some_and(|v| !v.is_empty()) {
        return;
    }
    let Some(path_var) = env::var_os("PATH") else {
        return;
    };
    let exe_name = if cfg!(windows) { "javac.exe" } else { "javac" };
    for dir in env::split_paths(&path_var) {
        let candidate = dir.join(exe_name);
        if candidate.is_file() {
            let resolved = fs::canonicalize(&candidate).unwrap_or(candidate);
            if let Some(home) = resolved.parent().and_then(Path::parent) {
                // SAFETY: called at startup on the main thread before any worker threads exist.
                unsafe {
                    env::set_var("JAVA_HOME", home);
                }
                return;
            }
        }
    }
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
    if !(5..=21).contains(&version) {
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
    let mut i = 0;

    while i < args.len() {
        let arg = &args[i];
        match arg.as_str() {
            "-version" | "--version" | "-fullversion" => {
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
            "-cp" | "-classpath" | "--class-path" | "-p" | "--module-path" | "-sourcepath"
            | "--source-path" => {
                let val = take_value(&args, &mut i, arg)?;
                push_classpath_entries(&mut config.classpath, &val);
            }
            "--classpath-file" => {
                let path = take_value(&args, &mut i, arg)?;
                let content = fs::read_to_string(&path)
                    .map_err(|e| format!("failed to read classpath file '{path}': {e}"))?;
                push_classpath_entries(&mut config.classpath, content.trim());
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
                config.debug_locals = false;
            }
            "-proc:none" | "-nowarn" | "-verbose" | "-deprecation" | "-Werror" | "-Xprefer:source"
            | "-Xprefer:newer" | "--enable-preview" => {}
            "-proc:only" => {
                return Err(
                    "annotation processing (-proc:only) is not supported by rust-javac yet"
                        .to_owned(),
                );
            }
            "-encoding"
            | "-s"
            | "-h"
            | "-bootclasspath"
            | "-extdirs"
            | "-endorseddirs"
            | "-processorpath"
            | "--processor-path"
            | "--processor-module-path"
            | "-processor"
            | "-Xmaxerrs"
            | "-Xmaxwarns"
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
                let _ignored = take_value(&args, &mut i, arg)?;
            }
            s if s.starts_with("-g:") => {
                let kinds = &s[3..];
                config.debug_locals = kinds.split(',').any(|k| k == "vars");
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
                push_classpath_entries(&mut config.classpath, &s["--class-path=".len()..]);
            }
            s if s.starts_with("--module-path=") => {
                push_classpath_entries(&mut config.classpath, &s["--module-path=".len()..]);
            }
            s if s.starts_with("--source-path=") => {
                push_classpath_entries(&mut config.classpath, &s["--source-path=".len()..]);
            }
            s if s.starts_with("-Xlint")
                || s.starts_with("-Xdoclint")
                || s.starts_with("-Xpkginfo")
                || s.starts_with("-Xplugin")
                || s.starts_with("-implicit:")
                || s.starts_with("-A")
                || s.starts_with("-J")
                || s.starts_with("-proc:")
                || s.starts_with("--add-exports=")
                || s.starts_with("--add-opens=")
                || s.starts_with("--add-reads=")
                || s.starts_with("--add-modules=")
                || s.starts_with("--limit-modules=")
                || s.starts_with("--patch-module=") => {}
            s if s.starts_with('-') => {
                return Err(format!("unrecognized option: {s} (use --help for usage)"));
            }
            _ => {
                config.source_files.push(arg.clone());
            }
        }
        i += 1;
    }

    if config.source_files.is_empty() {
        return Err("no source files specified (use --help for usage)".to_owned());
    }

    config.java_version = release_ver.or(target_ver).or(source_ver).unwrap_or(21);
    if !saw_output_dir {
        config.output_dir = ".".to_owned();
    } else {
        fs::create_dir_all(PathBuf::from(&config.output_dir))
            .map_err(|e| format!("failed to create output directory '{}': {e}", config.output_dir))?;
    }

    Ok(CliAction::Compile(config))
}

fn main() {
    ensure_java_home();
    let raw_args: Vec<String> = env::args().skip(1).collect();
    match parse_cli(&raw_args) {
        Ok(CliAction::ExitOk) => {}
        Ok(CliAction::Compile(config)) => {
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
