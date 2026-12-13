//! Command-line adapter for the local Rusty-JavaC compatibility fork.
use rusty_javac::{CompilerConfig, compile, parser::Parser};
use std::{env, fs, process};

fn parse_java_version(raw: &str) -> Result<u32, String> {
    let trimmed = raw.trim().strip_prefix("1.").unwrap_or(raw.trim());
    let version = trimmed
        .parse::<u32>()
        .map_err(|_| format!("invalid java version: {raw}"))?;
    if !(5..=25).contains(&version) {
        return Err(format!("unsupported java version: {raw}"));
    }
    Ok(version)
}

fn value(args: &[String], flag: &str) -> Result<String, String> {
    let position = args
        .iter()
        .position(|a| a == flag)
        .ok_or_else(|| format!("missing {flag}"))?;
    args.get(position + 1)
        .cloned()
        .ok_or_else(|| format!("missing value for {flag}"))
}

fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().skip(1).collect();
    let manifest = value(&args, "--sources")?;
    let source_files: Vec<String> = fs::read_to_string(manifest)
        .map_err(|e| e.to_string())?
        .lines()
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect();
    if source_files.is_empty() {
        return Err("empty source manifest".into());
    }
    if args.iter().any(|a| a == "--parse") {
        let mut accepted = 0;
        let mut errors = 0;
        for path in &source_files {
            println!("PARSE_FILE\t{path}");
            let source = fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
            let parsed = Parser::parse(&source);
            if parsed.errors.is_empty() && parsed.integer_overflows.is_empty() && parsed.literal_errors.is_empty() {
                accepted += 1;
            } else {
                errors += parsed.errors.len() + parsed.integer_overflows.len() + parsed.literal_errors.len();
                for error in parsed.errors.iter().take(3) {
                    println!("PARSE_ERROR\t{path}\t{}\t{}", error.offset, error.message);
                }
                for error in parsed.integer_overflows.iter().take(3) {
                    println!("PARSE_ERROR\t{path}\t{}\tinteger number too large: {}", error.offset, error.argument);
                }
                for error in parsed.literal_errors.iter().take(3) {
                    println!("PARSE_ERROR\t{path}\t{}\t{}", error.offset, error.key);
                }
            }
        }
        println!(
            "PARSE_SUMMARY\tfiles={}\taccepted={}\trejected={}\terrors={}",
            source_files.len(),
            accepted,
            source_files.len() - accepted,
            errors
        );
        return if errors == 0 {
            Ok(())
        } else {
            Err(format!(
                "parsing failed in {} source files",
                source_files.len() - accepted
            ))
        };
    }
    let mut config = CompilerConfig::new();
    // Reviewed upstream classfile-reader tests need the host JDK's internal
    // reader APIs, matching javac -source/-target with --add-exports. Ordinary
    // --release invocations retain the release-specific platform catalogue.
    config.use_host_platform = args.iter().any(|arg| arg == "--host-platform");
    config.debug_locals = args.iter().any(|arg| arg == "--debug-locals");
    config.emit_parameter_names = args.iter().any(|arg| matches!(arg.as_str(), "--parameters" | "-parameters"));
    config.source_files = source_files;
    config.output_dir = value(&args, "--output-dir")?;
    if args.iter().any(|a| a == "--release") {
        config.java_version = parse_java_version(&value(&args, "--release")?)?;
    } else if args.iter().any(|a| a == "--target") {
        config.java_version = parse_java_version(&value(&args, "--target")?)?;
    }
    if args.iter().any(|a| a == "--classpath-file") {
        let classpath =
            fs::read_to_string(value(&args, "--classpath-file")?).map_err(|e| e.to_string())?;
        config.classpath = vec![classpath.trim().to_owned()];
    }
    if args.iter().any(|a| a == "--source-packages-file") {
        config.source_packages = fs::read_to_string(value(&args, "--source-packages-file")?)
            .map_err(|e| e.to_string())?
            .lines().map(str::trim).filter(|name| !name.is_empty())
            .map(str::to_owned).collect();
    }
    let draw = args.iter().any(|arg| arg == "--draw-diagnostics");
    let diagnostic_file = args.iter().any(|arg| arg == "--diagnostics-file")
        .then(|| value(&args, "--diagnostics-file")).transpose()?;
    let mut report = if draw || diagnostic_file.is_some() {
        let sources = config.source_files.iter().map(|path| fs::read_to_string(path)
            .map(|source| (path.clone(), source)).map_err(|error| error.to_string()))
            .collect::<Result<Vec<_>, _>>()?;
        let module = (config.java_version == 21).then(||
            rusty_javac::diagnostics::javac::DrawDiagnosticReport::output_module_sources(&sources, &config.output_dir)).flatten();
        let certified_module = module.is_some();
        let member = (module.is_none() && config.java_version == 21).then(||
            rusty_javac::diagnostics::javac::DrawDiagnosticReport::bad_member_sources(&sources, &config.classpath, &config.output_dir).or_else(||
                rusty_javac::diagnostics::javac::DrawDiagnosticReport::missing_interface_sources(&sources, &config.classpath, &config.output_dir)).or_else(||
                rusty_javac::diagnostics::javac::DrawDiagnosticReport::array_limit_sources(&sources, &config.classpath, &config.output_dir)).or_else(||
                rusty_javac::diagnostics::javac::DrawDiagnosticReport::ambiguous_return_sources(&sources, &config.classpath, &config.output_dir)).or_else(||
                rusty_javac::diagnostics::javac::DrawDiagnosticReport::reference_overload_sources(&sources, &config.classpath, &config.output_dir)).or_else(||
                rusty_javac::diagnostics::javac::DrawDiagnosticReport::known_conversion_sources(&sources, &config.classpath, &config.output_dir)).or_else(||
                rusty_javac::diagnostics::javac::DrawDiagnosticReport::fixed_call_sources(&sources, &config.classpath, &config.output_dir))).flatten();
        let mut report = module.or(member).unwrap_or_else(|| rusty_javac::diagnostics::javac::DrawDiagnosticReport::integer_sources(&sources));
        // Archive I/O can fail before parsing/module initialization. The
        // module certificate currently covers directory classpaths only.
        let directory_classpath = config.classpath.iter().flat_map(|entry| std::env::split_paths(entry))
            .all(|entry| entry.is_dir());
        report.complete &= config.java_version == 21 && (certified_module && directory_classpath
            || !std::path::Path::new(&config.output_dir).join("module-info.class").is_file());
        Some(report)
    } else { None };
    let result = compile(config).map_err(|errors| errors.join("\n"));
    if let Some(report) = &mut report {
        match &result {
            Err(error) if draw && report.complete && *error == report.output.trim_end_matches('\n') => {},
            Err(error) => { report.complete = false; report.output = format!("{error}\n"); },
            Ok(()) => { report.complete = false; report.output.clear(); },
        }
        if let Some(path) = diagnostic_file { fs::write(path, report.to_json()).map_err(|error| error.to_string())?; }
    }
    result
}

fn main() {
    if let Err(error) = run() {
        eprintln!("{error}");
        process::exit(1);
    }
}
