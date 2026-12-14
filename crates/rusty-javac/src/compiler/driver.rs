use crate::ast::JavaSyntaxNode;
use crate::call_resolver::ClassCatalog;
use crate::compiler::classpath::build_class_catalog;
use crate::compiler::config::CompilerConfig;
use crate::compiler::diagnostic::{render_bytecode_error, render_lower_error};
use crate::compiler::incremental::IncrementalBuild;
use crate::diagnostics::{SourceFile, render_diagnostics};
use crate::hir::CompilationUnit;
use crate::parser::Parse;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

type CompileResult<T> = Result<T, Vec<String>>;

pub struct Compiler {
    config: CompilerConfig,
    cache: Option<std::sync::Arc<super::classpath::cache::ArchiveCache>>,
}

struct ClassArtifact {
    internal_name: String,
    bytes: Vec<u8>,
}

struct ClassPlan {
    unit: CompilationUnit,
    internal_name: String,
    source_file: String,
}

// Keep the catalog barriers between phases, but split independent units within
// each phase. Avoid the cost of starting more threads for small edit requests.
fn finalize_units(
    plans: &mut [(String, String, ClassPlan)],
    catalog: &ClassCatalog,
    workers: usize,
    finalize: fn(&mut CompilationUnit, &ClassCatalog),
) {
    let batch = plans.len().div_ceil(workers).max(16);
    let run = |chunk: &mut [(String, String, ClassPlan)]| {
        for (_, _, plan) in chunk {
            finalize(&mut plan.unit, catalog);
        }
    };
    if plans.len() <= batch {
        return run(plans);
    }
    std::thread::scope(|scope| {
        let mut chunks = plans.chunks_mut(batch);
        let first = chunks.next().unwrap();
        for chunk in chunks {
            scope.spawn(move || run(chunk));
        }
        run(first);
    });
}

impl Compiler {
    pub fn new(config: CompilerConfig) -> Self {
        Self { config, cache: None }
    }

    pub(crate) fn with_cache(config: CompilerConfig, cache: std::sync::Arc<super::classpath::cache::ArchiveCache>) -> Self {
        Self { config, cache: Some(cache) }
    }

    pub fn compile(mut self) -> CompileResult<()> {
        let profile = std::env::var_os("RUSTY_JAVAC_PROFILE").is_some();
        let profile_start = std::time::Instant::now();
        let mut profile_stage = profile_start;
        let trace = std::env::var_os("RUSTY_JAVAC_TRACE").is_some();
        if trace {
            eprintln!("TRACE building class catalog");
        }
        let mut descriptor = super::module_descriptor::ModuleSource::take(&mut self.config)?;
        let module_error = (self.config.java_version >= 9 && descriptor.is_none())
            .then(|| crate::compiler::classpath::output_module_error(&self.config.output_dir)).flatten();
        if let Some(module_error) = module_error {
            let module_error = crate::compiler::classpath::output_module_draw_error(&self.config.output_dir)
                .unwrap_or(module_error);
            let mut errors = Vec::new();
            let mut unmodeled = Vec::new();
            for filename in &self.config.source_files {
                let source = std::fs::read_to_string(filename).map_err(|error| vec![format!("failed to read {filename}: {error}")])?;
                let parse = crate::parser::Parser::parse(&source);
                errors.extend(crate::diagnostics::javac::render_integer_errors(filename, &source, &parse));
                unmodeled.extend(render_diagnostics(SourceFile::new(filename, &source), &parse.errors.iter()
                    .filter(|error| error.draw.is_none()).map(|error| error.diagnostic()).collect::<Vec<_>>()));
            }
            errors.push(module_error);
            let mut result = vec![crate::diagnostics::javac::render_error_list(&errors).trim_end_matches('\n').to_owned()];
            result.extend(unmodeled);
            return Err(result);
        }
        if descriptor.is_none() && self.config.java_version == 21 && self.config.source_files.len() == 1 {
            if let Ok(source) = std::fs::read_to_string(&self.config.source_files[0]) {
                let sources = vec![(self.config.source_files[0].clone(), source)];
                let report = crate::diagnostics::javac::DrawDiagnosticReport::semantic_sources(
                    &sources, &self.config.classpath, &self.config.output_dir);
                if let Some(report) = report { return Err(vec![report.output.trim_end_matches('\n').to_owned()]); }
            }
        }
        let (mut catalog, parsed_sources) = build_class_catalog(
            &self.config.classpath, &self.config.source_files, self.config.java_version,
            self.config.use_host_platform, self.cache.as_deref(), descriptor.as_mut(),
        )?;
        catalog.retain_binary_parameter_metadata(self.config.emit_parameter_names);
        let diagnostic_sources = parsed_sources.iter().filter_map(|source| source.as_ref().ok())
            .map(|source| (source.label.as_str(), source.source.as_str(), &source.parse)).collect::<Vec<_>>();
        let (integer_errors, diagnostic_complete) = crate::diagnostics::javac::render_source_errors(&diagnostic_sources);
        if !integer_errors.is_empty() {
            // Parsing errors suppress enter. The empty-declaration envelope
            // can also prove a complete set of public-type filename errors.
            let mut errors = vec![crate::diagnostics::javac::render_error_list(&integer_errors).trim_end_matches('\n').to_owned()];
            let complete = diagnostic_complete && parsed_sources.iter().all(|source| source.is_ok());
            for source in &parsed_sources {
                match source {
                    Ok(source) if !complete => errors.extend(render_diagnostics(SourceFile::new(&source.label, &source.source),
                        &source.parse.errors.iter().map(|error| error.diagnostic()).collect::<Vec<_>>())),
                    Ok(_) => {},
                    Err(error) => errors.push(error.clone()),
                }
            }
            return Err(errors);
        }
        if self.config.java_version < 15 {
            for source in parsed_sources.iter().filter_map(|source| source.as_ref().ok()) {
                if source.requires_java15 {
                    return Err(vec![format!("{}: source feature requires Java 15 or later", source.label)]);
                }
            }
        }
        if descriptor.is_none() {
            for package in &self.config.source_packages {
                catalog.insert_package(package);
            }
        }
        if profile {
            eprintln!(
                "PROFILE\tcatalog_parse\t{:.3}",
                profile_stage.elapsed().as_secs_f64() * 1000.0
            );
            profile_stage = std::time::Instant::now();
        }
        if trace {
            eprintln!("TRACE class catalog ready");
        }
        let incremental = IncrementalBuild::from_config(&self.config)?;

        let worker_count = std::thread::available_parallelism()
            .map(usize::from)
            .unwrap_or(4)
            .min(16)
            .max(1)
            .min(parsed_sources.len().max(1));

        let lower_slots: Vec<Mutex<Option<CompileResult<(String, String, ClassPlan)>>>> = (0
            ..parsed_sources.len())
            .map(|_| Mutex::new(None))
            .collect();

        let mut lower_order: Vec<usize> = (0..parsed_sources.len()).collect();
        lower_order.sort_by_key(|&idx| {
            std::cmp::Reverse(
                parsed_sources[idx]
                    .as_ref()
                    .map(|src| src.source.len())
                    .unwrap_or(0),
            )
        });
        let lower_timings: Mutex<Vec<(f64, String)>> = Mutex::new(Vec::new());
        let next_idx = AtomicUsize::new(0);
        std::thread::scope(|scope| {
            for _ in 0..worker_count {
                let next_idx = &next_idx;
                let parsed_sources = &parsed_sources;
                let lower_order = &lower_order;
                let lower_slots = &lower_slots;
                let lower_timings = &lower_timings;
                let catalog = &catalog;
                scope.spawn(move || {
                    loop {
                        let pos = next_idx.fetch_add(1, Ordering::Relaxed);
                        if pos >= lower_order.len() {
                            break;
                        }
                        let idx = lower_order[pos];
                        let t0 = profile.then(std::time::Instant::now);
                        let res = match &parsed_sources[idx] {
                            Ok(src) => {
                                if trace {
                                    eprintln!("TRACE lowering {}", src.label);
                                }
                                let r = plan_parsed_source(&src.label, &src.source, &src.parse, catalog)
                                    .map(|plan| (src.label.clone(), src.source.clone(), plan));
                                if let Some(t0) = t0 {
                                    lower_timings.lock().unwrap().push((t0.elapsed().as_secs_f64() * 1000.0, src.label.clone()));
                                }
                                r
                            }
                            Err(err) => Err(vec![err.clone()]),
                        };
                        *lower_slots[idx].lock().unwrap() = Some(res);
                    }
                });
            }
        });
        drop(parsed_sources);
        if profile {
            let mut times = lower_timings.into_inner().unwrap();
            let cpu_ms: f64 = times.iter().map(|(ms, _)| *ms).sum();
            times.sort_by(|a, b| b.0.total_cmp(&a.0));
            eprintln!(
                "PROFILE\tlower\t{:.3}\tcpu_sum={:.1}\ttop3={:?}",
                profile_stage.elapsed().as_secs_f64() * 1000.0,
                cpu_ms,
                times.iter().take(3).map(|(ms, f)| format!("{:.1}ms:{}", ms, Path::new(f).file_name().and_then(|n| n.to_str()).unwrap_or(f))).collect::<Vec<_>>()
            );
            profile_stage = std::time::Instant::now();
        }

        let mut errors = Vec::new();
        let mut plans = Vec::with_capacity(lower_slots.len());
        for slot in lower_slots {
            match slot.into_inner().unwrap().unwrap() {
                Ok(plan) => plans.push(plan),
                Err(diagnostics) => {
                    if trace {
                        for error in &diagnostics {
                            eprintln!("{error}");
                        }
                    }
                    errors.extend(diagnostics);
                }
            }
        }

        let mut annotated_packages = std::collections::HashSet::new();
        let mut duplicate_package = false;
        for (filename, source, plan) in &plans {
            if !plan.unit.package_annotations.is_empty()
                && let Some(package) = &plan.unit.package
                && !annotated_packages.insert(package.name) {
                duplicate_package = true;
                errors.extend(render_bytecode_error(filename, source,
                    &crate::bytecode::error::BytecodeError::new(format!("package {} has already been annotated", package.name))));
            }
        }
        if duplicate_package { return Err(errors); }

        let mut binary_names = std::collections::HashSet::new();
        let mut duplicate_type = false;
        for (filename, source, plan) in &plans {
            let mut declarations = plan.unit.type_decls.iter().collect::<Vec<_>>();
            while let Some(declaration) = declarations.pop() {
                if !binary_names.insert(declaration.name) {
                    duplicate_type = true;
                    errors.extend(render_bytecode_error(filename, source,
                        &crate::bytecode::error::BytecodeError::new(format!("duplicate class: {}", declaration.name))));
                }
                declarations.extend(declaration.inner_types.iter().map(|inner| inner.as_ref()));
            }
        }
        if duplicate_type { return Err(errors); }

        for (_, _, plan) in &plans {
            for decl in &plan.unit.type_decls {
                register_generated_type(&mut catalog, decl);
            }
        }

        // Resolve services only after all source types, including nested providers,
        // have been entered. Delay writing the descriptor until codegen succeeds.
        let module_bytes = if errors.is_empty() {
            descriptor.map(|module| module.compile(&catalog, &binary_names, self.config.java_version)).transpose()?
        } else {
            None
        };

        let captures_start = std::time::Instant::now();
        finalize_units(&mut plans, &catalog, worker_count, crate::hir::lowering::finalize_enclosing_captures);
        let constants_start = std::time::Instant::now();
        // DFS across source files shares cycle detection and publishes values
        // that switch guards can immediately consume in the next phase.
        crate::hir::constant::register_constants(
            &catalog,
            plans
                .iter()
                .flat_map(|(_, _, plan)| plan.unit.type_decls.iter()),
        );

        let switches_start = std::time::Instant::now();
        finalize_units(&mut plans, &catalog, worker_count, crate::hir::pattern::finalize_switches);

        if profile {
            let end = std::time::Instant::now();
            eprintln!(
                "PROFILE\tregister_finalize_constants\t{:.3}\tregister={:.3}\tcaptures={:.3}\tconstants={:.3}\tswitches={:.3}",
                (end - profile_stage).as_secs_f64() * 1000.0,
                (captures_start - profile_stage).as_secs_f64() * 1000.0,
                (constants_start - captures_start).as_secs_f64() * 1000.0,
                (switches_start - constants_start).as_secs_f64() * 1000.0,
                (end - switches_start).as_secs_f64() * 1000.0,
            );
            profile_stage = std::time::Instant::now();
        }
        let compile_jobs: Vec<(String, String, ClassPlan)> = plans
            .into_iter()
            .filter(|(_, _, plan)| {
                !incremental.as_ref().is_some_and(|state| {
                    state.class_is_fresh(&class_file_path(&self.config.output_dir, &plan.internal_name))
                })
            })
            .collect();

        let compile_slots: Vec<Mutex<Option<CompileResult<()>>>> =
            (0..compile_jobs.len()).map(|_| Mutex::new(None)).collect();
        let compile_threads = worker_count.min(compile_jobs.len().max(1));
        let java_version = self.config.java_version;
        let debug_locals = self.config.debug_locals;
        let emit_parameter_names = self.config.emit_parameter_names;

        let mut compile_order: Vec<usize> = (0..compile_jobs.len()).collect();
        compile_order.sort_by_key(|&idx| std::cmp::Reverse(compile_jobs[idx].1.len()));
        // Each slot has one consumer. Reclaim its HIR on that worker instead
        // of serially dropping the entire module before returning the result.
        let compile_jobs: Vec<_> = compile_jobs.into_iter().map(|job| Mutex::new(Some(job))).collect();
        let compile_timings: Mutex<Vec<(f64, String)>> = Mutex::new(Vec::new());
        let next_compile_idx = AtomicUsize::new(0);
        std::thread::scope(|scope| {
            for _ in 0..compile_threads {
                let next_idx = &next_compile_idx;
                let compile_jobs = &compile_jobs;
                let compile_order = &compile_order;
                let compile_slots = &compile_slots;
                let compile_timings = &compile_timings;
                let catalog = &catalog;
                let output_dir = &self.config.output_dir;
                scope.spawn(move || {
                    loop {
                        let pos = next_idx.fetch_add(1, Ordering::Relaxed);
                        if pos >= compile_order.len() {
                            break;
                        }
                        let idx = compile_order[pos];
                        let mut job = compile_jobs[idx].lock().unwrap();
                        let (filename, source, plan) = job.as_ref().unwrap();
                        if trace {
                            eprintln!("TRACE compiling {filename}");
                        }
                        let t0 = profile.then(std::time::Instant::now);
                        let res = compile_plan(filename, source, catalog, plan, java_version, debug_locals, emit_parameter_names)
                            .and_then(|artifacts| write_classes(output_dir, &artifacts));
                        if let Some(t0) = t0 {
                            compile_timings.lock().unwrap().push((t0.elapsed().as_secs_f64() * 1000.0, filename.clone()));
                        }
                        *job = None;
                        *compile_slots[idx].lock().unwrap() = Some(res);
                    }
                });
            }
        });

        if profile {
            let mut times = compile_timings.into_inner().unwrap();
            let cpu_ms: f64 = times.iter().map(|(ms, _)| *ms).sum();
            times.sort_by(|a, b| b.0.total_cmp(&a.0));
            eprintln!(
                "PROFILE\tvalidate_codegen_write\t{:.3}\tcpu_sum={:.1}\ttop3={:?}",
                profile_stage.elapsed().as_secs_f64() * 1000.0,
                cpu_ms,
                times.iter().take(3).map(|(ms, f)| format!("{:.1}ms:{}", ms, Path::new(f).file_name().and_then(|n| n.to_str()).unwrap_or(f))).collect::<Vec<_>>()
            );
            eprintln!(
                "PROFILE\ttotal\t{:.3}",
                profile_start.elapsed().as_secs_f64() * 1000.0
            );
        }
        for slot in compile_slots {
            if let Err(diagnostics) = slot.into_inner().unwrap().unwrap() {
                if trace {
                    for error in &diagnostics {
                        eprintln!("{error}");
                    }
                }
                errors.extend(diagnostics);
            }
        }

        errors.extend(catalog.class_loading_errors());
        if errors.is_empty() {
            if let Some(bytes) = module_bytes {
                write_class_file(&self.config.output_dir, &ClassArtifact {
                    internal_name: "module-info".to_owned(), bytes,
                })?;
            }
            Ok(())
        } else {
            Err(errors)
        }
    }
}

fn register_generated_type(catalog: &mut ClassCatalog, decl: &crate::hir::TypeDecl) {
    register_generated_type_with_outer(catalog, decl, None);
}

fn register_generated_type_with_outer(
    catalog: &mut ClassCatalog,
    decl: &crate::hir::TypeDecl,
    outer: Option<&crate::hir::TypeDecl>,
) {
    let owner = decl.name.as_str();
    catalog.insert_internal_class(owner);
    catalog.clear_declared_members(owner);
    catalog.set_class_access_flags(owner, decl.access_flags);
    catalog.set_record_components(owner, (decl.kind == crate::hir::TypeDeclKind::Record).then(|| decl.record_components.iter().map(|component| crate::call_resolver::RecordComponentMetadata {
        name: component.name.to_string(), ty: component.ty.clone(), descriptor: component.ty.erasure().descriptor(),
    }).collect()));
    catalog.set_permitted_subclasses(owner, decl.permitted_subclasses.as_ref().map(|types| types.iter().map(crate::ty::Ty::internal_name).collect()));
    if let Some(outer) = outer {
        use crate::classfile::*;
        use crate::hir::TypeDeclKind::*;
        let mut flags = decl.access_flags & !ACC_SUPER;
        flags |= match decl.kind {
            Enum => ACC_ENUM | ACC_STATIC,
            Interface => ACC_INTERFACE | ACC_ABSTRACT | ACC_STATIC,
            Annotation => ACC_INTERFACE | ACC_ABSTRACT | ACC_ANNOTATION | ACC_STATIC,
            Record => ACC_STATIC,
            Class => 0,
        };
        if matches!(outer.kind, Interface | Annotation) {
            flags |= ACC_PUBLIC | ACC_STATIC;
        }
        catalog.insert_inner_class(crate::call_resolver::InnerClassMetadata {
            name: owner.to_owned(),
            outer_name: decl
                .anonymous
                .as_ref()
                .is_none_or(|info| info.is_member)
                .then(|| outer.name.to_string()),
            inner_name: decl
                .anonymous
                .as_ref()
                .map(|info| info.local_name.map(|n| n.to_string()))
                .unwrap_or_else(|| Some(owner.rsplit('$').next().unwrap().to_owned())),
            access_flags: flags,
        });
    }
    fn enum_member(value: &crate::hir::AnnotationValue) -> Option<ustr::Ustr> {
        use crate::hir::{AnnotationValue, Body, Expr, ExprId};
        fn expr(body: &Body, id: ExprId) -> Option<ustr::Ustr> {
            match &body.exprs[id] {
                Expr::Ident(name) | Expr::FieldAccess { field: name, .. } => Some(*name),
                Expr::Parens(inner) => expr(body, *inner),
                _ => None,
            }
        }
        match value {
            AnnotationValue::Enum { constant, .. } => Some(*constant),
            AnnotationValue::Expression { body, expr: id } => expr(body, *id),
            _ => None,
        }
    }
    if matches!(decl.kind, crate::hir::TypeDeclKind::Annotation) {
        catalog.set_declaration_annotations(
            owner,
            decl.annotations
                .iter()
                .map(|a| a.descriptor.clone())
                .collect(),
        );
        let retention = decl
            .annotations
            .iter()
            .find(|annotation| annotation.descriptor == "Ljava/lang/annotation/Retention;")
            .and_then(|annotation| annotation.elements.first())
            .and_then(|element| enum_member(&element.value))
            .map(|member| member.to_string())
            .unwrap_or_else(|| "CLASS".to_owned());
        catalog.set_annotation_retention(owner, &retention);
        if let Some(target) = decl
            .annotations
            .iter()
            .find(|annotation| annotation.descriptor == "Ljava/lang/annotation/Target;")
            .and_then(|annotation| annotation.elements.first())
        {
            fn target_names(value: &crate::hir::AnnotationValue) -> Vec<String> {
                match value {
                    crate::hir::AnnotationValue::Enum { constant, .. } => {
                        vec![constant.to_string()]
                    }
                    crate::hir::AnnotationValue::Array(values) => {
                        values.iter().flat_map(target_names).collect()
                    }
                    other => enum_member(other)
                        .map(|member| vec![member.to_string()])
                        .unwrap_or_default(),
                }
            }
            catalog.set_annotation_targets(owner, target_names(&target.value));
        }
        if let Some(repeatable) = decl
            .annotations
            .iter()
            .find(|annotation| annotation.descriptor == "Ljava/lang/annotation/Repeatable;")
            .and_then(|annotation| annotation.elements.first())
        {
            let container = match &repeatable.value {
                crate::hir::AnnotationValue::Class(ty) => Some(ty.internal_name()),
                crate::hir::AnnotationValue::Expression { body, expr } => {
                    if let crate::hir::Expr::ClassLiteral(ty) = &body.exprs[*expr] {
                        Some(ty.internal_name())
                    } else {
                        None
                    }
                }
                _ => None,
            };
            if let Some(container) = container {
                catalog.set_repeatable_container(owner, &container);
            }
        }
    }
    catalog.insert_type_parameters(owner, decl.type_params.iter().map(|p| p.name).collect());
    catalog.insert_class_type_parameters(owner, decl.type_params.clone());
    if matches!(
        decl.kind,
        crate::hir::TypeDeclKind::Interface | crate::hir::TypeDeclKind::Annotation
    ) {
        catalog.mark_interface(owner);
    }
    catalog.replace_parent_enclosing_types(owner, decl.generic_signature.as_deref());
    catalog.replace_parent_types(
        owner,
        decl.super_class
            .iter()
            .chain(&decl.interfaces)
            .cloned()
            .collect(),
    );
    for field in &decl.fields {
        catalog.insert_field(
            owner,
            field.name.as_str(),
            field.ty.descriptor(),
            field.ty.clone(),
            field.access_flags,
        );
    }
    for method in &decl.methods {
        if method.annotation_default.is_some() {
            catalog.mark_annotation_default(owner, method.name.as_str());
        }
        catalog.insert_method(
            owner,
            method.signature.clone(),
            method.access_flags,
            matches!(
                decl.kind,
                crate::hir::TypeDeclKind::Interface | crate::hir::TypeDeclKind::Annotation
            ),
        );
        catalog.insert_method_throws(
            owner,
            method.name.as_str(),
            &method.signature.descriptor(),
            method.throws.clone(),
        );
    }
    catalog.mark_class_loaded(owner);
    for inner in &decl.inner_types {
        register_generated_type_with_outer(catalog, inner, Some(decl));
    }
}

fn plan_parsed_source(
    filename: &str,
    source: &str,
    parse: &Parse,
    catalog: &ClassCatalog,
) -> CompileResult<ClassPlan> {
    let unit = lower_parsed(filename, source, parse, catalog)?;
    for declaration in &unit.type_decls {
        if declaration.access_flags & crate::classfile::ACC_PUBLIC == 0 { continue; }
        let name = declaration.name.as_str().rsplit('/').next().unwrap_or(declaration.name.as_str());
        let expected = Path::new(filename).with_file_name(format!("{name}.java"));
        let same_file = expected == Path::new(filename)
            || (std::fs::canonicalize(&expected).ok().zip(std::fs::canonicalize(filename).ok())
                .is_some_and(|(expected, actual)| expected == actual));
        if !same_file {
            return Err(render_bytecode_error(filename, source,
                &crate::bytecode::error::BytecodeError::new(format!("public type {name} must be declared in {name}.java"))));
        }
    }
    let internal_name = if Path::new(filename).file_name().and_then(|name| name.to_str()) == Some("package-info.java")
        && !unit.package_annotations.is_empty() {
        unit.package.as_ref().map(|package| format!("{}/package-info", package.name.as_str().replace('.', "/"))).unwrap_or_default()
    } else if unit.type_decls.is_empty() {
        String::new()
    } else {
        top_level_class_name(filename, &unit)?
    };
    let source_file = source_file_attribute_name(filename);

    Ok(ClassPlan {
        unit,
        internal_name,
        source_file,
    })
}

fn compile_plan(
    filename: &str,
    source: &str,
    catalog: &ClassCatalog,
    plan: &ClassPlan,
    java_version: u32,
    debug_locals: bool,
    emit_parameter_names: bool,
) -> CompileResult<Vec<ClassArtifact>> {
    if !plan.unit.package_annotations.is_empty() {
        crate::bytecode::validation::annotations::validate_package_annotations(
            &plan.unit.package_annotations,
            catalog,
        )
        .map_err(|e| render_bytecode_error(filename, source, &e))?;
    }
    let mut artifacts = Vec::new();
    if plan.source_file == "package-info.java"
        && let Some(class) = crate::bytecode::class_gen::gen_package_info(
            &plan.unit, catalog, &plan.source_file, java_version,
        ).map_err(|e| render_bytecode_error(filename, source, &e))? {
        artifacts.push(ClassArtifact {internal_name: class.internal_name, bytes: class.bytes});
    }
    if plan.unit.type_decls.is_empty() {
        return Ok(artifacts);
    }
    let classes = crate::bytecode::class_gen::gen_classes_with_source_file_options(
        &plan.unit,
        catalog,
        Some(&plan.source_file),
        java_version,
        debug_locals,
        emit_parameter_names,
    )
    .map_err(|e| render_bytecode_error(filename, source, &e))?;

    artifacts.extend(classes
        .into_iter()
        .map(|class| ClassArtifact {
            internal_name: class.internal_name,
            bytes: class.bytes,
        })
        .collect::<Vec<_>>());
    Ok(artifacts)
}

fn source_file_attribute_name(filename: &str) -> String {
    Path::new(filename)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(filename)
        .to_string()
}

fn lower_parsed(
    filename: &str,
    source: &str,
    parse: &Parse,
    catalog: &ClassCatalog,
) -> CompileResult<CompilationUnit> {
    if !parse.errors.is_empty() {
        let diagnostics = parse
            .errors
            .iter()
            .map(|error| error.diagnostic())
            .collect::<Vec<_>>();
        return Err(render_diagnostics(
            SourceFile::new(filename, source),
            &diagnostics,
        ));
    }

    let root = JavaSyntaxNode::new_root(parse.green_node.clone());
    let unit = crate::hir::lowering::lower_with_catalog(&root, catalog)
        .map_err(|e| render_lower_error(filename, source, &e))?;
    if !unit.package_annotations.is_empty()
        && std::path::Path::new(filename)
            .file_name()
            .and_then(|name| name.to_str())
            != Some("package-info.java")
    {
        return Err(render_lower_error(
            filename,
            source,
            &crate::hir::lowering::LowerError::Semantic {
                message: "package annotations should be in file package-info.java".to_owned(),
                line: 1,
                range: None,
            },
        ));
    }
    Ok(unit)
}

fn top_level_class_name(filename: &str, unit: &CompilationUnit) -> CompileResult<String> {
    unit.type_decls
        .first()
        .map(|decl| decl.name.to_string())
        .ok_or_else(|| vec![format!("{}: no class declaration found", filename)])
}

fn write_classes(output_dir: &str, artifacts: &[ClassArtifact]) -> CompileResult<()> {
    let write = |chunk: &[ClassArtifact]| {
        chunk.iter().try_for_each(|artifact| write_class_file(output_dir, artifact))
    };
    if artifacts.len() < 16 {
        return write(artifacts);
    }
    // Preserve sequential writes for names which could alias on a
    // case-insensitive file system. The complete nest has already passed
    // validation, bridge generation and frame computation at this point.
    let mut names = std::collections::HashSet::new();
    if artifacts.iter().any(|a| !a.internal_name.is_ascii()
        || !names.insert(a.internal_name.to_ascii_lowercase())) {
        return write(artifacts);
    }
    super::parallel::try_chunks(artifacts, 8, write).map(|_| ())
}

fn write_class_file(output_dir: &str, artifact: &ClassArtifact) -> CompileResult<()> {
    let class_path = class_file_path(output_dir, &artifact.internal_name);
    if let Some(parent) = class_path.parent() {
        fs_create_dir_all(parent)
            .map_err(|e| vec![format!("failed to create {}: {}", parent.display(), e)])?;
    }
    std::fs::write(&class_path, &artifact.bytes)
        .map_err(|e| vec![format!("failed to write {}: {}", class_path.display(), e)])
}

fn fs_create_dir_all(path: &Path) -> std::io::Result<()> {
    match std::fs::create_dir_all(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(e) => Err(e),
    }
}

fn class_file_path(output_dir: &str, class_name: &str) -> PathBuf {
    let mut path = Path::new(output_dir).to_path_buf();
    for segment in class_name.split('/') {
        path.push(segment);
    }
    path.set_extension("class");
    path
}
