mod annotation;
mod anonymous;
mod enum_decl;
mod error;
mod expr;
mod literal;
mod member;
mod modifiers;
mod record;
mod signature;
mod stmt;
mod super_annotations;
mod syntax;
mod types;
mod unit;

use crate::ast::JavaSyntaxNode;
use crate::call_resolver::ClassCatalog;
use crate::hir::CompilationUnit;
pub use error::{LowerError, LowerResult};

pub fn lower(node: &JavaSyntaxNode) -> LowerResult<CompilationUnit> {
    let catalog = ClassCatalog::platform();
    lower_with_catalog(node, &catalog)
}

pub(crate) fn finalize_enclosing_captures(unit: &mut CompilationUnit, catalog: &ClassCatalog) {
    let mut resolver = types::TypeResolver::default();
    resolver.catalog = catalog.clone();
    for decl in &mut unit.type_decls {
        record::finalize_component_annotations(decl, catalog);
        unit::refresh_class_captures(decl, &resolver);
    }
}

pub fn lower_with_catalog(
    node: &JavaSyntaxNode,
    catalog: &ClassCatalog,
) -> LowerResult<CompilationUnit> {
    unit::lower_compilation_unit(node, catalog)
}
