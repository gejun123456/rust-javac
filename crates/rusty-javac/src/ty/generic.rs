//! JVM generic signatures, kept separately from erased method descriptors.
use crate::ty::{Ty, TypeParam};
use std::collections::HashMap;
use ustr::Ustr;

pub fn map_variable_ids(ty: &Ty, map: &mut impl FnMut(crate::ty::TypeVariableId) -> crate::ty::TypeVariableId) -> Ty {
    match ty {
        // A nested invocation owns its variables and constraints. Recursive
        // calls still need a separate invocation-freshening phase; replacing
        // this carrier's internals with an outer declaration map is unsound.
        Ty::DeferredInvocation(_) => ty.clone(),
        Ty::TypeVar(id, bounds) => Ty::TypeVar(map(*id), bounds.iter().map(|bound| map_variable_ids(bound, map)).collect()),
        Ty::Applied(owner, arguments) => Ty::Applied(*owner, arguments.iter().map(|argument| map_variable_ids(argument, map)).collect()),
        Ty::Enclosed(outer, member) => Ty::enclosed(map_variable_ids(outer, map), map_variable_ids(member, map)),
        Ty::Conditional(standalone, branches) => Ty::Conditional(Box::new(map_variable_ids(standalone, map)),
            branches.iter().map(|branch| map_variable_ids(branch, map)).collect()),
        Ty::Functional(shape) => {
            let mut shape = shape.clone();
            shape.result_types = shape.result_types.as_ref().map(|results|
                results.iter().map(|result| map_variable_ids(result, map)).collect());
            Ty::Functional(shape)
        }
        Ty::Array(element) => Ty::Array(Box::new(map_variable_ids(element, map))),
        Ty::Wildcard(Some(bound)) => Ty::Wildcard(Some(Box::new(map_variable_ids(bound, map)))),
        Ty::WildcardSuper(bound) => Ty::WildcardSuper(Box::new(map_variable_ids(bound, map))),
        Ty::Intersection(bounds) => Ty::Intersection(bounds.iter().map(|bound| map_variable_ids(bound, map)).collect()),
        _ => ty.clone(),
    }
}

pub fn with_variable_scope(ty: &Ty, scope: &HashMap<Ustr, crate::ty::TypeVariableId>) -> Ty {
    map_variable_ids(ty, &mut |id| if id.is_unscoped() {
        scope.get(&id.source_name()).copied().unwrap_or(id)
    } else { id })
}

pub fn canonical_method_signature(owner: &str, signature: &mut crate::ty::MethodSig) -> HashMap<crate::ty::TypeVariableId, crate::ty::TypeVariableId> {
    let descriptor = signature.descriptor();
    let aliases = signature.type_params.iter().enumerate().map(|(index, parameter)| {
        let id = match parameter.id.key() {
            crate::ty::TypeVariableKey::Method { owner: declaring_owner, name, .. }
                if declaring_owner.as_str() == owner && name == signature.name => parameter.id,
            _ => crate::ty::TypeVariableId::method(owner, signature.name.as_str(), &descriptor, index as u16, parameter.name),
        };
        (parameter.id, id)
    }).collect::<HashMap<_, _>>();
    let rename = &mut |id| aliases.get(&id).copied().unwrap_or(id);
    signature.params = signature.params.iter().map(|ty| map_variable_ids(ty, rename)).collect();
    signature.return_type = map_variable_ids(&signature.return_type, rename);
    for parameter in &mut signature.type_params {
        parameter.id = aliases[&parameter.id];
        parameter.bounds = parameter.bounds.iter().map(|bound| map_variable_ids(bound, rename)).collect();
    }
    aliases
}

pub fn type_signature(text: &str) -> Option<Ty> {
    let mut parser = Signature {
        text: text.as_bytes(),
        pos: 0,
        bounds: HashMap::new(),
    };
    let ty = parser.ty()?;
    (parser.pos == parser.text.len()).then_some(ty)
}

pub fn method_signature(text: &str) -> Option<(Vec<Ty>, Ty)> {
    let mut parser = Signature {
        text: text.as_bytes(),
        pos: 0,
        bounds: HashMap::new(),
    };
    parser.formals()?;
    parser.expect(b'(')?;
    let mut params = Vec::new();
    while parser.peek()? != b')' {
        params.push(parser.ty()?);
    }
    parser.pos += 1;
    Some((params, parser.ty()?))
}

pub fn method_throws(text: &str) -> Option<Vec<Ty>> {
    let mut parser = Signature {
        text: text.as_bytes(),
        pos: 0,
        bounds: HashMap::new(),
    };
    let params = parser.formals()?;
    for p in params {
        parser.bounds.insert(p.name, p.bounds);
    }
    parser.expect(b'(')?;
    while parser.peek()? != b')' {
        let _ = parser.ty()?;
    }
    parser.pos += 1;
    let _ = parser.ty()?;
    let mut throws = Vec::new();
    while parser.peek() == Some(b'^') {
        parser.pos += 1;
        throws.push(parser.ty()?);
    }
    (!throws.is_empty()).then_some(throws)
}

pub fn type_parameters(text: &str) -> Option<Vec<Ustr>> {
    Signature {
        text: text.as_bytes(),
        pos: 0,
        bounds: HashMap::new(),
    }
    .formals()
    .map(|params| params.into_iter().map(|p| p.name).collect())
}

pub fn substitute(ty: &Ty, bindings: &HashMap<crate::ty::TypeVariableId, Ty>) -> Ty {
    match ty {
        // This view owns an independent invocation's declaration variables.
        Ty::DeferredInvocation(_) => ty.clone(),
        Ty::TypeVar(name, bounds) => match bindings.get(name) {
            Some(Ty::WildcardSuper(lower)) if bounds.iter().any(|bound| *bound != Ty::object()) => {
                let mut parts = bounds
                    .iter()
                    .map(|bound| substitute(bound, bindings))
                    .filter(|bound| *bound != Ty::object())
                    .collect::<Vec<_>>();
                parts.push(Ty::WildcardSuper(lower.clone()));
                Ty::Intersection(parts)
            }
            Some(Ty::Wildcard(None)) if !bounds.is_empty() => {
                let bounds = bounds
                    .iter()
                    .map(|b| substitute(b, bindings))
                    .collect::<Vec<_>>();
                if bounds.len() == 1 {
                    Ty::Wildcard(Some(Box::new(bounds[0].clone())))
                } else {
                    Ty::Wildcard(Some(Box::new(Ty::Intersection(bounds))))
                }
            }
            Some(Ty::Wildcard(Some(bound))) if !bounds.is_empty() => {
                let mut combined = vec![(**bound).clone()];
                for b in bounds {
                    let b = substitute(b, bindings);
                    if b != Ty::object() && !combined.contains(&b) {
                        combined.push(b);
                    }
                }
                if combined.len() == 1 {
                    Ty::Wildcard(Some(Box::new(combined.into_iter().next().unwrap())))
                } else {
                    Ty::Wildcard(Some(Box::new(Ty::Intersection(combined))))
                }
            }
            Some(bound) => bound.clone(),
            None => ty.clone(),
        },
        Ty::Applied(name, args) => Ty::Applied(
            *name,
            args.iter().map(|t| substitute(t, bindings)).collect(),
        ),
        Ty::Enclosed(outer, member) => Ty::enclosed(substitute(outer, bindings), substitute(member, bindings)),
        Ty::Conditional(standalone, branches) => Ty::Conditional(Box::new(substitute(standalone, bindings)),
            branches.iter().map(|branch| substitute(branch, bindings)).collect()),
        Ty::Array(element) => Ty::Array(Box::new(substitute(element, bindings))),
        Ty::Wildcard(Some(bound)) => match substitute(bound, bindings) {
            Ty::Wildcard(None) | Ty::WildcardSuper(_) => Ty::Wildcard(None),
            Ty::Wildcard(Some(bound)) => Ty::Wildcard(Some(bound)),
            other => Ty::Wildcard(Some(Box::new(other))),
        },
        Ty::WildcardSuper(bound) => Ty::WildcardSuper(Box::new(substitute(bound, bindings))),
        Ty::Intersection(parts) => {
            Ty::Intersection(parts.iter().map(|t| substitute(t, bindings)).collect())
        }
        _ => ty.clone(),
    }
}

pub fn bind(expected: &Ty, actual: &Ty, bindings: &mut HashMap<crate::ty::TypeVariableId, Ty>) {
    if let Ty::Conditional(standalone, _) = actual {
        bind(expected, standalone, bindings);
        return;
    }
    match (expected, actual) {
        (Ty::Enclosed(expected_outer, expected_member), Ty::Enclosed(actual_outer, actual_member)) => {
            bind(expected_outer, actual_outer, bindings);bind(expected_member, actual_member, bindings);
        }
        (Ty::Enclosed(_, expected), actual) => bind(expected, actual, bindings),
        (expected, Ty::Enclosed(_, actual)) if matches!(expected, Ty::Class(_) | Ty::Applied(..)) => bind(expected, actual, bindings),
        (Ty::TypeVar(name, _), actual) => {
            if actual == expected || actual.is_same_variable(expected)
                || matches!(
                    actual,
                    Ty::Functional(_) | Ty::MethodReference(..) | Ty::Null | Ty::Wildcard(None)
                )
            {
                return;
            }
            let unwrapped = match actual {
                Ty::Wildcard(Some(bound)) | Ty::WildcardSuper(bound) => bound.as_ref(),
                other => other,
            };
            let value =
                crate::ty::check::boxing_type(unwrapped).unwrap_or_else(|| unwrapped.clone());
            bindings.entry(*name).or_insert(value);
        }
        (Ty::Applied(_, expected), Ty::Applied(_, actual)) => {
            for (expected, actual) in expected.iter().zip(actual) {
                bind(expected, actual, bindings);
            }
        }
        (Ty::Array(expected), Ty::Array(actual)) => bind(expected, actual, bindings),
        (Ty::Wildcard(Some(expected)), Ty::Wildcard(Some(actual))) => {
            bind(expected, actual, bindings)
        }
        (Ty::WildcardSuper(expected), Ty::WildcardSuper(actual)) => {
            bind(expected, actual, bindings)
        }
        (Ty::Wildcard(Some(expected)), actual) => bind(expected, actual, bindings),
        (Ty::WildcardSuper(expected), actual) => bind(expected, actual, bindings),
        (Ty::Intersection(expected), actual) => {
            for expected in expected {
                bind(expected, actual, bindings);
            }
        }
        _ => {}
    }
}

struct Signature<'a> {
    text: &'a [u8],
    pos: usize,
    bounds: HashMap<Ustr, Vec<Ty>>,
}

impl Signature<'_> {
    fn peek(&self) -> Option<u8> {
        self.text.get(self.pos).copied()
    }
    fn expect(&mut self, byte: u8) -> Option<()> {
        if self.peek()? != byte {
            return None;
        }
        self.pos += 1;
        Some(())
    }
    fn name_until(&mut self, delimiters: &[u8]) -> Option<String> {
        let start = self.pos;
        while self.peek().is_some_and(|c| !delimiters.contains(&c)) {
            self.pos += 1;
        }
        if self.pos == start {
            return None;
        }
        String::from_utf8(self.text[start..self.pos].to_vec()).ok()
    }
    fn formals(&mut self) -> Option<Vec<TypeParam>> {
        let mut params = Vec::new();
        if self.peek() != Some(b'<') {
            return Some(params);
        }
        self.pos += 1;
        while self.peek()? != b'>' {
            let name = Ustr::from(&self.name_until(b":")?);
            self.expect(b':')?;
            let mut bounds = Vec::new();
            if self.peek()? != b':' {
                bounds.push(self.ty()?);
            }
            while self.peek() == Some(b':') {
                self.pos += 1;
                bounds.push(self.ty()?);
            }
            self.bounds.insert(name, bounds.clone());
            params.push(TypeParam::new(name, bounds));
        }
        self.pos += 1;
        Some(params)
    }
    // A member class has its own arguments and may also be qualified by an
    // applied enclosing type. Keep those applications separate from its arity.
    fn class_type(&mut self) -> Option<(Ty, Vec<Ty>)> {
        let mut name = self.name_until(b";<.")?;
        let mut args = Vec::new();
        let mut enclosing = Vec::new();
        loop {
            match self.peek()? {
                b'<' => {
                    self.pos += 1;
                    while self.peek()? != b'>' {
                        args.push(self.ty()?);
                    }
                    self.pos += 1;
                }
                b'.' => {
                    self.pos += 1;
                    enclosing.push(if args.is_empty() {
                        Ty::class(&name)
                    } else {
                        Ty::Applied(Ustr::from(&name), std::mem::take(&mut args))
                    });
                    name.push('$');
                    name.push_str(&self.name_until(b";<.")?);
                }
                b';' => {
                    self.pos += 1;
                    break;
                }
                _ => return None,
            }
        }
        let ty = if args.is_empty() {
            Ty::class(name)
        } else {
            Ty::Applied(Ustr::from(&name), args)
        };
        let ty = enclosing.iter().cloned().fold(None, |outer: Option<Ty>, member| Some(match outer {
            Some(outer) => Ty::enclosed(outer, member), None => member,
        })).map_or(ty.clone(), |outer| Ty::enclosed(outer, ty));
        Some((ty, enclosing))
    }

    fn ty(&mut self) -> Option<Ty> {
        let tag = self.peek()?;
        self.pos += 1;
        Some(match tag {
            b'V' => Ty::Void,
            b'Z' => Ty::Boolean,
            b'B' => Ty::Byte,
            b'C' => Ty::Char,
            b'S' => Ty::Short,
            b'I' => Ty::Int,
            b'J' => Ty::Long,
            b'F' => Ty::Float,
            b'D' => Ty::Double,
            b'[' => Ty::Array(Box::new(self.ty()?)),
            b'T' => {
                let name = self.name_until(b";")?;
                self.expect(b';')?;
                Ty::TypeVar(
                    Ustr::from(&name).into(),
                    self.bounds
                        .get(&Ustr::from(&name))
                        .cloned()
                        .unwrap_or_default(),
                )
            }
            b'*' => Ty::Wildcard(None),
            b'+' => Ty::Wildcard(Some(Box::new(self.ty()?))),
            b'-' => Ty::WildcardSuper(Box::new(self.ty()?)),
            b'L' => self.class_type()?.0,
            _ => return None,
        })
    }
}

pub fn method_type_parameters(text: &str) -> Option<Vec<TypeParam>> {
    Signature {
        text: text.as_bytes(),
        pos: 0,
        bounds: HashMap::new(),
    }
    .formals()
}

pub fn class_signature(text: &str) -> Option<(Vec<TypeParam>, Vec<Ty>)> {
    let mut parser = Signature {
        text: text.as_bytes(),
        pos: 0,
        bounds: HashMap::new(),
    };
    let params = parser.formals()?;
    let mut parents = Vec::new();
    while parser.pos < parser.text.len() {
        parents.push(parser.ty()?);
    }
    Some((params, parents))
}

/// Applied enclosing types on superclass/interface edges, from outermost in.
pub fn class_parent_enclosing_types(text: &str) -> Option<Vec<(String, Vec<Ty>)>> {
    let mut parser = Signature {
        text: text.as_bytes(),
        pos: 0,
        bounds: HashMap::new(),
    };
    parser.formals()?;
    let mut parents = Vec::new();
    while parser.pos < parser.text.len() {
        parser.expect(b'L')?;
        let (parent, enclosing) = parser.class_type()?;
        if !enclosing.is_empty() {
            parents.push((parent.internal_name(), enclosing));
        }
    }
    Some(parents)
}

pub fn hydrate(ty: &Ty, bounds: &HashMap<crate::ty::TypeVariableId, Vec<Ty>>) -> Ty {
    fn visit(
        ty: &Ty,
        bounds: &HashMap<crate::ty::TypeVariableId, Vec<Ty>>,
        active: &mut std::collections::HashSet<crate::ty::TypeVariableId>,
    ) -> Ty {
        match ty {
            Ty::TypeVar(name, old) => {
                if !active.insert(*name) {
                    return ty.clone();
                }
                let source = if old.is_empty() {
                    bounds.get(name).map(Vec::as_slice).unwrap_or(&[])
                } else {
                    old
                };
                let hydrated = source.iter().map(|t| visit(t, bounds, active)).collect();
                active.remove(name);
                Ty::TypeVar(*name, hydrated)
            }
            Ty::Applied(name, args) => Ty::Applied(
                *name,
                args.iter().map(|t| visit(t, bounds, active)).collect(),
            ),
            Ty::Enclosed(outer, member) => Ty::enclosed(visit(outer, bounds, active), visit(member, bounds, active)),
            Ty::Array(t) => Ty::Array(Box::new(visit(t, bounds, active))),
            Ty::Wildcard(Some(t)) => Ty::Wildcard(Some(Box::new(visit(t, bounds, active)))),
            Ty::WildcardSuper(t) => Ty::WildcardSuper(Box::new(visit(t, bounds, active))),
            Ty::Intersection(parts) => {
                Ty::Intersection(parts.iter().map(|t| visit(t, bounds, active)).collect())
            }
            _ => ty.clone(),
        }
    }
    visit(ty, bounds, &mut std::collections::HashSet::new())
}
