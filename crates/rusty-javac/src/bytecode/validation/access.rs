use super::{BytecodeError, ClassCatalog, ValidateResult};
use crate::call_resolver::{FieldRef, MethodRef};
use crate::classfile::{ACC_PRIVATE, ACC_PROTECTED, ACC_PUBLIC, ACC_STATIC};
use crate::ty::Ty;


pub(super) fn constructor(
    catalog: &ClassCatalog, from: &str, ctor: &MethodRef,
    subclass_construction: bool, line: Option<u16>,
) -> ValidateResult<()> {
    reject_preview_member(catalog, &ctor.owner, "<init>", &ctor.descriptor, line)?;
    if !catalog.type_accessible_from(&Ty::class(&ctor.owner), from) {
        return Err(BytecodeError::at_line(format!("constructor owner {} is not accessible", ctor.owner), line).with_code("B0106"));
    }
    let flags = ctor.access_flags;
    if flags & ACC_PUBLIC != 0 { return Ok(()); }
    let same_package = from.rsplit_once('/').map(|(package, _)| package)
        == ctor.owner.rsplit_once('/').map(|(package, _)| package);
    let allowed = if flags & ACC_PRIVATE != 0 {
        catalog.type_nest_host(from) == catalog.type_nest_host(&ctor.owner)
    } else {
        same_package || (flags & ACC_PROTECTED != 0 && subclass_construction)
    };
    if allowed { return Ok(()); }
    let visibility = if flags & ACC_PRIVATE != 0 { "private" }
        else if flags & ACC_PROTECTED != 0 { "protected" } else { "package" };
    Err(BytecodeError::at_line(
        format!("constructor {}{} has {visibility} access", ctor.owner, ctor.descriptor), line,
    ).with_code("B0106"))
}

fn member_accessible(catalog: &ClassCatalog, from: &str, owner: &str, flags: u16) -> bool {
    let same_package = from.rsplit_once('/').map(|(package, _)| package)
        == owner.rsplit_once('/').map(|(package, _)| package);
    if flags & ACC_PUBLIC != 0 { true }
        else if flags & ACC_PRIVATE != 0 { catalog.type_nest_host(from) == catalog.type_nest_host(&owner) }
        else if same_package { true }
        else if flags & ACC_PROTECTED != 0 {
            let mut host = from;
            loop {
                if catalog.is_subtype(host, &owner) { break true; }
                let Some((outer, _)) = host.rsplit_once('$') else { break false; };
                host = outer;
            }
        } else { false }
}

pub(super) fn method(catalog: &ClassCatalog, from: &str, receiver: &Ty, qualified_receiver: bool, method: &MethodRef, line: Option<u16>) -> ValidateResult<()> {
    reject_preview_member(catalog, &method.owner, &method.name, &method.descriptor, line)?;
    if !catalog.type_accessible_from(receiver, from) {
        return Err(BytecodeError::at_line(format!("method {} is defined in an inaccessible receiver type {receiver}", method.name), line).with_code("B0106"));
    }
    let mut allowed = member_accessible(catalog, from, &method.owner, method.access_flags);
    let same_package = from.rsplit_once('/').map(|(package, _)| package)
        == method.owner.rsplit_once('/').map(|(package, _)| package);
    if allowed && qualified_receiver && !same_package
        && method.access_flags & (ACC_PUBLIC | ACC_PRIVATE | ACC_STATIC) == 0
        && method.access_flags & ACC_PROTECTED != 0
    {
        // JLS 6.6.2.1: a cross-package protected instance access must be
        // qualified by the accessing subclass (or one of its subtypes).
        // Inspect the full receiver, including all type-variable bounds;
        // erasing an intersection to Object would lose this restriction.
        let mut host = from;
        allowed = loop {
            if catalog.is_subtype(host, &method.owner)
                && catalog.is_reference_assignable(receiver, &Ty::class(host))
            { break true; }
            let Some((outer, _)) = host.rsplit_once('$') else { break false; };
            host = outer;
        };
    }
    if allowed { Ok(()) } else {
        Err(BytecodeError::at_line(format!("method {}.{} is not accessible", method.owner, method.name), line).with_code("B0106"))
    }
}

pub(super) fn varargs(catalog: &ClassCatalog, from: &str, method: &MethodRef, args: &[Ty], line: Option<u16>) -> ValidateResult<()> {
    if method.expands_varargs(catalog, args)
        && let Some(Ty::Array(element)) = method.params.last()
        && !catalog.type_accessible_from(&element.erasure(), from)
    {
        return Err(BytecodeError::at_line(format!("inaccessible varargs element type: {element}"), line).with_code("B0106"));
    }
    Ok(())
}

pub(super) fn field(catalog: &ClassCatalog, from: &str, receiver: &Ty, field: &FieldRef, line: Option<u16>) -> ValidateResult<()> {
    reject_preview_member(catalog, &field.owner, &field.name, &field.descriptor, line)?;
    if !catalog.type_accessible_from(receiver, from)
        || !member_accessible(catalog, from, &field.owner, field.access_flags)
    {
        return Err(BytecodeError::at_line(format!("field {}.{} is not accessible", field.owner, field.name), line).with_code("B0106"));
    }
    let same_package = from.rsplit_once('/').map(|(package, _)| package)
        == field.owner.rsplit_once('/').map(|(package, _)| package);
    if !same_package && field.access_flags & ACC_PROTECTED != 0
        && field.access_flags & ACC_STATIC == 0
    {
        let mut host = from;
        loop {
            if catalog.is_subtype(host, &field.owner)
                && catalog.is_reference_assignable(receiver, &Ty::class(host))
            { break; }
            let Some((outer, _)) = host.rsplit_once('$') else {
                return Err(BytecodeError::at_line(format!("protected field {}.{} requires a subclass receiver", field.owner, field.name), line).with_code("B0106"));
            };
            host = outer;
        }
    }
    Ok(())
}

fn reject_preview_member(catalog: &ClassCatalog, owner: &str, name: &str, descriptor: &str, line: Option<u16>) -> ValidateResult<()> {
    if catalog.is_preview_member(owner, name, descriptor) {
        return Err(BytecodeError::at_line(format!("preview API {}.{name} is not supported without --enable-preview", owner.replace('/', ".")), line).with_code("B0106"));
    }
    Ok(())
}

pub(super) fn enclosing_type(catalog: &ClassCatalog, class: &Ty) -> Option<Ty> {
    let owner = class.internal_name();
    if catalog.class_access_flags(&owner) & (crate::classfile::ACC_STATIC | crate::classfile::ACC_INTERFACE) != 0
        || catalog.inner_class(&owner).is_some_and(|info| info.access_flags & crate::classfile::ACC_STATIC != 0)
    { return None; }
    catalog.enclosing_instance(&owner).or_else(|| catalog.inner_class(&owner)?.outer_name.map(Ty::class))
}

pub(super) fn qualifier(catalog: &ClassCatalog, class: &Ty, receiver: &Ty, line: Option<u16>) -> ValidateResult<()> {
    if matches!(receiver, Ty::Null) || !matches!(receiver.erasure(), Ty::Class(_)) {
        return Err(BytecodeError::at_line("qualifying expression must have a class type", line).with_code("B0106"));
    }
    let Some(outer) = enclosing_type(catalog, class) else {
        return Err(BytecodeError::at_line("qualified construction requires a non-static inner class", line).with_code("B0106"));
    };
    if !catalog.is_reference_assignable(receiver, &outer) {
        return Err(BytecodeError::at_line(format!("qualifier {receiver} is not an enclosing instance of {class}"), line).with_code("B0106"));
    }
    Ok(())
}

fn has_outer(catalog: &ClassCatalog, mut receiver: Option<Ty>, needed: &Ty) -> bool {
    let mut seen = std::collections::HashSet::new();
    while let Some(current) = receiver {
        let name = current.internal_name();
        if !seen.insert(name.clone()) { break; }
        if catalog.is_reference_assignable(&current, needed) { return true; }
        receiver = catalog.enclosing_instance(&name);
    }
    false
}

pub(super) fn anonymous_outer(catalog: &ClassCatalog, class: &Ty, info: &crate::hir::AnonymousObject, line: Option<u16>) -> ValidateResult<()> {
    if !info.is_local && info.super_enclosing_instance.is_none()
        && let Some(outer) = enclosing_type(catalog, class)
        && !has_outer(catalog, info.enclosing_this_ty.clone(), &outer)
    {
        return Err(BytecodeError::at_line(format!("no enclosing instance of {outer} is available"), line).with_code("B0106"));
    }
    Ok(())
}

pub(super) fn implicit_outer(decl: &crate::hir::TypeDecl, catalog: &ClassCatalog) -> ValidateResult<()> {
    use crate::hir::{Expr, Stmt};
    if decl.anonymous.as_ref().is_some_and(|info| !info.is_member && info.local_name.is_none()) { return Ok(()); }
    let Some(parent) = &decl.super_class else { return Ok(()); };
    let Some(outer) = enclosing_type(catalog, parent) else { return Ok(()); };
    if has_outer(catalog, catalog.enclosing_instance(decl.name.as_str()), &outer) { return Ok(()); }
    let constructors = decl.methods.iter().filter(|method| method.name == "<init>").collect::<Vec<_>>();
    for method in &constructors {
        if method.root_block.as_ref().and_then(|block| block.stmts.first()).is_some_and(|stmt| {
            matches!(&method.body.stmts[*stmt], Stmt::Expr(id) if
                matches!(&method.body.exprs[*id], Expr::ConstructorCall { owner, enclosing_instance, .. }
                    if owner.internal_name() == decl.name.as_str() || enclosing_instance.is_some()))
        }) { continue; }
        return Err(BytecodeError::at_line(format!("no enclosing instance of {outer} is available for the super constructor"), method.source_line).with_code("B0106"));
    }
    if constructors.is_empty() {
        return Err(BytecodeError::new(format!("no enclosing instance of {outer} is available for the implicit super constructor")).with_code("B0106"));
    }
    Ok(())
}
