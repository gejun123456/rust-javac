//! Single-module compilation. A descriptor is a modular compilation unit,
//! with its own grammar and no class declarations or executable code.
use super::CompilerConfig;
use super::classpath::{PlatformModules, is_module_source};
use crate::ast::JavaSyntaxKind;
use crate::call_resolver::ClassCatalog;
use crate::lexer::{LexedToken, Lexer};
use crate::parser::Parser;
use rust_asm::class_writer::ClassWriter;
use rust_asm::constants::*;
use rust_asm::nodes::{
    ModuleExportNode, ModuleNode, ModuleOpenNode, ModuleProvideNode, ModuleRequireNode,
};
use std::collections::{HashMap, HashSet};
use ustr::Ustr;

pub(super) struct ModuleSource {
    label: String,
    imports: Vec<String>,
    suppress_warnings: Option<String>,
    visible: HashSet<String>,
    // Service and provider names are source names until resolution.
    module: ModuleNode,
}

impl ModuleSource {
    pub(super) fn take(config: &mut CompilerConfig) -> Result<Option<Self>, Vec<String>> {
        let Some(index) = config
            .source_files
            .iter()
            .position(|path| is_module_source(path))
        else {
            return Ok(None);
        };
        let label = config.source_files.remove(index);
        if config.java_version < 9 {
            return Err(vec![format!("{label}: modules require Java 9 or later")]);
        }
        if config
            .source_files
            .iter()
            .any(|path| is_module_source(path))
        {
            return Err(vec![format!(
                "{label}: multiple module declarations in a single compilation"
            )]);
        }
        let source = std::fs::read_to_string(&label)
            .map_err(|error| vec![format!("failed to read {label}: {error}")])?;
        let translated = crate::lexer::unicode_esc::translate_unicode(&source);
        let tokens: Vec<_> = Lexer::new(&translated.text).collect();
        let mut parser = DescriptorParser {
            tokens: &tokens,
            version: config.java_version,
        };
        parser.parse(&label).map(Some).map_err(|message| {
            let range = parser.tokens.first().map_or_else(
                || text_size::TextRange::empty((source.len() as u32).into()),
                |token| {
                    let raw = |offset: text_size::TextSize| {
                        text_size::TextSize::from(
                            translated.raw_offsets[usize::from(offset)] as u32,
                        )
                    };
                    text_size::TextRange::new(raw(token.range.start()), raw(token.range.end()))
                },
            );
            crate::diagnostics::render_diagnostics(
                crate::diagnostics::SourceFile::new(&label, &source),
                &[crate::diagnostics::Diagnostic::error(message, range)],
            )
        })
    }

    pub(super) fn bind_platform(
        &mut self,
        platform: &PlatformModules,
    ) -> Result<&HashSet<String>, Vec<String>> {
        self.visible = visible_packages(&mut self.module, platform)
            .map_err(|message| vec![format!("{}: {message}", self.label)])?;
        Ok(&self.visible)
    }

    pub(super) fn compile(
        mut self,
        catalog: &ClassCatalog,
        types: &HashSet<Ustr>,
        version: u32,
    ) -> Result<Vec<u8>, Vec<String>> {
        self.resolve(catalog, types)
            .and_then(|()| Self::emit(self.module, catalog, version))
            .map_err(|message| vec![format!("{}: {message}", self.label)])
    }

    fn resolve(&mut self, catalog: &ClassCatalog, types: &HashSet<Ustr>) -> Result<(), String> {
        let module = &mut self.module;
        let mut packages = HashSet::new();
        for name in types {
            let Some((package, _)) = name.as_str().rsplit_once('/') else {
                return Err(format!(
                    "unnamed package is not allowed in named module {}",
                    module.name
                ));
            };
            if self.visible.contains(package) {
                return Err(format!(
                    "package exists in another module: {}",
                    package.replace('/', ".")
                ));
            }
            packages.insert(package);
        }
        for export in &module.exports {
            if !packages.contains(export.package.as_str()) {
                return Err(format!(
                    "package is empty or does not exist: {}",
                    export.package.replace('/', ".")
                ));
            }
        }
        let mut scope = Scope {
            catalog,
            types,
            singles: HashMap::new(),
            stars: vec!["java.lang".to_owned()],
        };
        for import in &self.imports {
            if let Some(package) = import.strip_suffix(".*") {
                let internal = package.replace('.', "/");
                if !packages.contains(internal.as_str())
                    && !self.visible.contains(&internal)
                    && scope.qualified(package).is_err()
                {
                    return Err(format!(
                        "package or type does not exist or is not visible: {package}"
                    ));
                }
                scope.stars.push(package.to_owned());
            } else {
                let resolved = scope.qualified(import)?;
                let simple = import.rsplit('.').next().unwrap();
                if let Some(previous) = scope.singles.insert(simple.to_owned(), resolved.clone())
                    && previous != resolved
                {
                    return Err(format!("conflicting imports for {simple}"));
                }
            }
        }
        if let Some(name) = &self.suppress_warnings
            && scope.resolve(name)? != "java/lang/SuppressWarnings"
        {
            return Err(format!("unsupported module annotation: @{name}"));
        }

        let mut seen = HashSet::new();
        for service in &mut module.uses {
            *service = scope.service(service)?;
            if !seen.insert(service.clone()) {
                return Err(format!("duplicate uses: {service}"));
            }
        }
        seen.clear();
        for provide in &mut module.provides {
            provide.service = scope.service(&provide.service)?;
            if !seen.insert(provide.service.clone()) {
                return Err(format!("duplicate provides: {}", provide.service));
            }
            let mut providers = HashSet::new();
            for provider in &mut provide.providers {
                *provider = scope.resolve(provider)?;
                if !providers.insert(provider.clone()) {
                    return Err(format!("duplicate provider: {provider}"));
                }
                scope.check_provider(&provide.service, provider)?;
            }
        }

        Ok(())
    }

    fn emit(module: ModuleNode, catalog: &ClassCatalog, version: u32) -> Result<Vec<u8>, String> {
        let mut writer = ClassWriter::new(0);
        writer.visit(
            (44 + version.min(25)) as u16,
            0,
            ACC_MODULE,
            "module-info",
            None,
            &[],
        );
        writer.visit_source_file("module-info.java");
        let mut inner_names = HashSet::new();
        for ty in module.uses.iter().chain(
            module
                .provides
                .iter()
                .flat_map(|p| std::iter::once(&p.service).chain(&p.providers)),
        ) {
            let mut inner = catalog.inner_class(ty);
            while let Some(info) = inner {
                if !inner_names.insert(info.name.clone()) {
                    break;
                }
                writer.visit_inner_class(
                    &info.name,
                    info.outer_name.as_deref(),
                    info.inner_name.as_deref(),
                    info.access_flags,
                );
                inner = info.outer_name.and_then(|name| catalog.inner_class(&name));
            }
        }
        let mut class = writer.to_class_node()?;
        class.module = Some(module);
        ClassWriter::write_class_node(&class, 0).map_err(|e| e.to_string())
    }
}

// Qualified exports/opens may target a module that is compiled later. Requires,
// unlike those targets, must be present at compile time even when static.
fn visible_packages(
    module: &mut ModuleNode,
    platform: &PlatformModules,
) -> Result<HashSet<String>, String> {
    let mut accessible = HashSet::new();
    let mut read = HashSet::new();
    let mut pending: Vec<String> = module.requires.iter().map(|r| r.module.clone()).collect();
    while let Some(name) = pending.pop() {
        if !read.insert(name.clone()) {
            continue;
        }
        let dependency = platform.load(&name)?;
        if let Some(require) = module.requires.iter_mut().find(|r| r.module == name) {
            require.version = dependency.version;
        }
        for export in dependency.exports {
            if export.modules.is_empty() || export.modules.contains(&module.name) {
                accessible.insert(export.package);
            }
        }
        pending.extend(
            dependency
                .requires
                .into_iter()
                .filter(|r| r.access_flags & ACC_TRANSITIVE != 0)
                .map(|r| r.module),
        );
    }
    Ok(accessible)
}

struct Scope<'a> {
    catalog: &'a ClassCatalog,
    types: &'a HashSet<Ustr>,
    singles: HashMap<String, String>,
    stars: Vec<String>,
}

impl Scope<'_> {
    fn qualified(&self, name: &str) -> Result<String, String> {
        let ty = self
            .catalog
            .resolve_qualified_name(name)
            .ok_or_else(|| format!("type not found or not visible: {name}"))?;
        let mut current = Some(ty.to_owned());
        let mut seen = HashSet::new();
        while let Some(owner) = current {
            let inner = self.catalog.inner_class(&owner);
            let flags = inner.as_ref().map_or_else(
                || self.catalog.class_access_flags(&owner),
                |i| i.access_flags,
            );
            if flags & ACC_PUBLIC == 0 || !seen.insert(owner) {
                return Err(format!("type is not accessible: {name}"));
            }
            current = inner.and_then(|i| i.outer_name);
        }
        Ok(ty.to_owned())
    }

    fn resolve(&self, name: &str) -> Result<String, String> {
        let first = name.split('.').next().unwrap();
        if let Some(imported) = self.singles.get(first) {
            return self.qualified(&format!(
                "{}{}",
                imported.replace('/', "."),
                &name[first.len()..]
            ));
        }
        if name.contains('.') && self.catalog.resolve_qualified_name(name).is_some() {
            return self.qualified(name);
        }
        let mut candidate = None;
        for package in &self.stars {
            if let Ok(ty) = self.qualified(&format!("{package}.{name}")) {
                if candidate.as_ref().is_some_and(|other| other != &ty) {
                    return Err(format!("ambiguous type: {name}"));
                }
                candidate = Some(ty);
            }
        }
        candidate.ok_or_else(|| format!("type not found or not visible: {name}"))
    }

    fn service(&self, name: &str) -> Result<String, String> {
        let ty = self.resolve(name)?;
        if self.catalog.class_access_flags(&ty) & ACC_ENUM != 0 {
            return Err(format!("service cannot be an enum: {name}"));
        }
        Ok(ty)
    }

    fn check_provider(&self, service: &str, provider: &str) -> Result<(), String> {
        if !self.types.contains(&Ustr::from(provider)) {
            return Err(format!("provider is not in this module: {provider}"));
        }
        if self
            .catalog
            .inner_class(provider)
            .is_some_and(|inner| inner.access_flags & ACC_STATIC == 0)
        {
            return Err(format!(
                "provider must not be a non-static inner class: {provider}"
            ));
        }
        let methods = self.catalog.declared_methods_arc(provider);
        if let Some(factory) = methods.iter().find(|m| {
            m.name == "provider"
                && m.params.is_empty()
                && m.access_flags & (ACC_PUBLIC | ACC_STATIC) == (ACC_PUBLIC | ACC_STATIC)
        }) {
            if let crate::ty::Ty::Class(name) = factory.return_ty.erasure()
                && self.catalog.is_subtype(name.as_str(), service)
            {
                return Ok(());
            }
            return Err(format!(
                "{provider}.provider() must return a subtype of {service}"
            ));
        }
        if !self.catalog.is_subtype(provider, service) {
            return Err(format!("{provider} is not a subtype of {service}"));
        }
        if self.catalog.class_access_flags(provider) & (ACC_ABSTRACT | ACC_ENUM) != 0
            || self.catalog.is_interface(provider)
        {
            return Err(format!("provider must be a concrete class: {provider}"));
        }
        // A public class with no declared constructors gets a public default constructor.
        if methods.iter().any(|m| m.name == "<init>")
            && !methods.iter().any(|m| {
                m.name == "<init>" && m.params.is_empty() && m.access_flags & ACC_PUBLIC != 0
            })
        {
            return Err(format!(
                "provider has no public no-argument constructor: {provider}"
            ));
        }
        Ok(())
    }
}

struct DescriptorParser<'a> {
    tokens: &'a [LexedToken],
    version: u32,
}

impl DescriptorParser<'_> {
    fn parse(&mut self, label: &str) -> Result<ModuleSource, String> {
        let mut imports = Vec::new();
        while self.eat("import") {
            if self.at("static") {
                return Err("static imports in module descriptors are not supported".to_owned());
            }
            let mut name = self.name()?;
            if self.eat(".") {
                self.expect("*")?;
                name.push_str(".*");
            }
            if !name.contains('.') {
                return Err("expected qualified import".to_owned());
            }
            self.expect(";")?;
            imports.push(name);
        }
        let suppress_warnings = if self.eat("@") {
            let annotation = self.name()?;
            if !matches!(
                annotation.as_str(),
                "SuppressWarnings" | "java.lang.SuppressWarnings"
            ) {
                return Err(format!("unsupported module annotation: @{annotation}"));
            }
            self.suppress_warnings()?;
            Some(annotation)
        } else {
            None
        };
        let open = self.eat("open");
        self.expect("module")?;
        let name = self.name()?;
        self.expect("{")?;
        let mut module = ModuleNode {
            name,
            access_flags: if open { ACC_OPEN } else { 0 },
            version: None,
            requires: vec![],
            exports: vec![],
            opens: vec![],
            uses: vec![],
            provides: vec![],
            packages: vec![],
            main_class: None,
        };
        let mut required = HashSet::new();
        let mut packages = HashSet::new();
        while !self.eat("}") {
            if self.eat("requires") {
                let mut flags = 0;
                loop {
                    let flag = if self.eat("static") {
                        ACC_STATIC_PHASE
                    } else if self.at("transitive")
                        && !matches!(self.tokens.get(1).map(|t| t.text.as_str()), Some("." | ";"))
                    {
                        self.expect("transitive")?;
                        ACC_TRANSITIVE
                    } else {
                        break;
                    };
                    if flags & flag != 0 {
                        return Err("repeated requires modifier".to_owned());
                    }
                    flags |= flag;
                }
                let name = self.name()?;
                if name == module.name {
                    return Err(format!("cyclic dependence involving {name}"));
                }
                if name == "java.base" && flags != 0 && self.version >= 10 {
                    return Err("requires java.base cannot have modifiers".to_owned());
                }
                if !required.insert(name.clone()) {
                    return Err(format!("duplicate requires: {name}"));
                }
                module.requires.push(ModuleRequireNode {
                    module: name,
                    access_flags: flags,
                    version: None,
                });
            } else if self.at("exports") || self.at("opens") {
                let export = self.eat("exports");
                if !export {
                    self.expect("opens")?;
                    if open {
                        return Err("opens is not allowed in an open module".to_owned());
                    }
                }
                let package = self.name()?.replace('.', "/");
                if !packages.insert((export, package.clone())) {
                    return Err(format!("duplicate package directive: {package}"));
                }
                let modules = if self.eat("to") {
                    self.names()?
                } else {
                    vec![]
                };
                if export {
                    module.exports.push(ModuleExportNode {
                        package,
                        access_flags: 0,
                        modules,
                    });
                } else {
                    module.opens.push(ModuleOpenNode {
                        package,
                        access_flags: 0,
                        modules,
                    });
                }
            } else if self.eat("uses") {
                module.uses.push(self.name()?);
            } else if self.eat("provides") {
                let service = self.name()?;
                self.expect("with")?;
                module.provides.push(ModuleProvideNode {
                    service,
                    providers: self.names()?,
                });
            } else {
                return Err("expected module directive or '}'".to_owned());
            }
            self.expect(";")?;
        }
        if !self.tokens.is_empty() {
            return Err("unexpected declaration after module".to_owned());
        }
        if module.name != "java.base" && !required.contains("java.base") {
            module.requires.insert(
                0,
                ModuleRequireNode {
                    module: "java.base".to_owned(),
                    access_flags: ACC_MANDATED,
                    version: None,
                },
            );
        }
        Ok(ModuleSource {
            label: label.to_owned(),
            imports,
            suppress_warnings,
            visible: HashSet::new(),
            module,
        })
    }

    // java.lang.SuppressWarnings has SOURCE retention. Check its value before
    // omitting it from the class file, including escaped and array arguments.
    fn suppress_warnings(&mut self) -> Result<(), String> {
        self.expect("(")?;
        if self.eat("value") {
            self.expect("=")?;
        }
        let array = self.eat("{");
        if !array || !self.at("}") {
            loop {
                let Some(token) = self
                    .tokens
                    .first()
                    .filter(|t| t.kind == JavaSyntaxKind::StringLiteral)
                else {
                    return Err("expected string literal in @SuppressWarnings".to_owned());
                };
                if !crate::diagnostics::javac::literal_diagnostics(&token.text, token.kind, 0)
                    .is_empty()
                    || crate::diagnostics::javac::has_string_template(&token.text)
                {
                    return Err("invalid string literal in @SuppressWarnings".to_owned());
                }
                if self.version < 15 {
                    let mut chars = token.text.chars();
                    while let Some(ch) = chars.next() {
                        if ch == '\\' && chars.next() == Some('s') {
                            return Err("source feature requires Java 15 or later".to_owned());
                        }
                    }
                }
                self.tokens = &self.tokens[1..];
                if !array || !self.eat(",") || self.at("}") {
                    break;
                }
            }
        }
        if array {
            self.expect("}")?;
        }
        self.expect(")")
    }

    fn names(&mut self) -> Result<Vec<String>, String> {
        let mut result = vec![self.name()?];
        while self.eat(",") {
            let name = self.name()?;
            if result.contains(&name) {
                return Err(format!("duplicate name: {name}"));
            }
            result.push(name);
        }
        Ok(result)
    }

    fn name(&mut self) -> Result<String, String> {
        let mut result = String::new();
        loop {
            let Some(token) = self
                .tokens
                .first()
                .filter(|token| Parser::is_identifier(token.kind))
            else {
                return Err("expected identifier".to_owned());
            };
            result.push_str(&token.text);
            self.tokens = &self.tokens[1..];
            if !self.at(".") || self.tokens.get(1).is_some_and(|t| t.text == "*") {
                break;
            }
            self.tokens = &self.tokens[1..];
            result.push('.');
        }
        Ok(result)
    }

    fn at(&self, text: &str) -> bool {
        self.tokens.first().is_some_and(|t| t.text == text)
    }

    fn eat(&mut self, text: &str) -> bool {
        if !self.at(text) {
            return false;
        }
        self.tokens = &self.tokens[1..];
        true
    }

    fn expect(&mut self, text: &str) -> Result<(), String> {
        if self.eat(text) {
            Ok(())
        } else {
            Err(format!("expected '{text}'"))
        }
    }
}
