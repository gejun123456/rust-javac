use super::{MethodScope, ValidateResult, Validator, collect_non_effectively_final};
use crate::call_resolver::ClassCatalog;
use crate::classfile::ACC_STATIC;
use crate::hir::{CompilationUnit, TypeDecl};
use crate::ty::Ty;
use std::{cell::RefCell, rc::Rc, sync::Arc};

fn is_anonymous(decl: &TypeDecl) -> bool {
    decl.anonymous
        .as_ref()
        .is_some_and(|info| info.local_name.is_none() && !info.is_member)
}

fn contains_anonymous(decl: &TypeDecl) -> bool {
    is_anonymous(decl)
        || decl
            .inner_types
            .iter()
            .any(|inner| contains_anonymous(inner))
}

pub(crate) fn prepare(
    unit: &CompilationUnit,
    catalog: &ClassCatalog,
) -> ValidateResult<Option<CompilationUnit>> {
    if !unit.type_decls.iter().any(contains_anonymous) {
        return Ok(None);
    }
    let mut unit = unit.clone();
    for decl in &mut unit.type_decls {
        prepare_decl(decl, catalog)?;
    }
    Ok(Some(unit))
}

fn prepare_decl(decl: &mut TypeDecl, catalog: &ClassCatalog) -> ValidateResult<()> {
    for inner in &mut decl.inner_types {
        prepare_decl(Arc::make_mut(inner), catalog)?;
    }
    if !is_anonymous(decl) {
        return Ok(());
    }
    let validator = Validator::new(decl, catalog);
    let recorded = Rc::new(RefCell::new(Vec::new()));
    let scope = || {
        let mut scope = MethodScope::default();
        scope.in_init = true;
        scope.in_anon_ctor = true;
        scope.forbid_enum_static_owner = validator.enum_static_check_owner;
        scope.try_frames.push((
            vec![Ty::class("java/lang/Throwable")],
            recorded.clone(),
            false,
        ));
        scope
    };
    for field in &decl.fields {
        if field.access_flags & ACC_STATIC == 0
            && let Some(expr) = field.initializer
        {
            validator.validate_expr(&field.body, &mut scope(), expr)?;
        }
    }
    for init in &decl.initializers {
        if init.is_static {
            continue;
        }
        let mut scope = scope();
        scope.non_effectively_final = collect_non_effectively_final(&init.body, &[], &init.block);
        validator.validate_block(&init.body, &mut scope, &init.block)?;
    }
    let mut throws = recorded.borrow().clone();
    if let Some(info) = &decl.anonymous {
        let call = &info.super_constructor;
        if let Some(ctor) = catalog.resolve_constructor_for_type(&call.owner, &call.params) {
            throws.extend(catalog.instantiated_method_throws(
                &ctor,
                Some(&call.owner),
                &call.params,
            ));
        }
    }
    let mut distinct = Vec::new();
    for thrown in throws {
        if !distinct.contains(&thrown) {
            distinct.push(thrown);
        }
    }
    for method in decl
        .methods
        .iter_mut()
        .filter(|method| method.name == "<init>")
    {
        method.throws = distinct.clone();
        catalog.insert_method_throws(
            decl.name.as_str(),
            "<init>",
            &method.signature.descriptor(),
            distinct.clone(),
        );
    }
    Ok(())
}
