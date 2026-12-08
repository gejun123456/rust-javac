use std::fmt;
use ustr::Ustr;
use super::TypeVariableId;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct FunctionalShape {
    pub arity: usize,
    pub void_compatible: bool,
    pub value_compatible: bool,
    pub structural: bool,
    pub primitive_result: Option<bool>,
    pub param_types: Option<Box<[Ty]>>,
    pub result_types: Option<Box<[Ty]>>,
    pub result_constant_ints: Option<Box<[Option<i32>]>>,
}

/// A nested invocation constraint, separate from its standalone result.
/// The nested invocation's standalone type remains separate from constraints
/// that are pertinent before an implicitly typed lambda body is attributed.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DeferredInvocation {
    /// Preserve full argument checks after overload selection in assignment context.
    pub assignment_context: bool,
    pub standalone: Box<Ty>,
    pub receiver: Box<Ty>,
    pub owner: Ustr,
    pub name: Ustr,
    pub descriptor: Ustr,
    pub arguments: Vec<Ty>,
    pub pertinent_result: Option<Box<Ty>>,
    pub pertinent_parameters: Vec<Ty>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct MethodReferenceCandidate {
    pub params: Box<[Ty]>,
    pub return_ty: Ty,
    pub is_varargs: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Ty {
    Void,
    Boolean,
    Byte,
    Char,
    Short,
    Int,
    Long,
    Float,
    Double,
    Class(Ustr),
    Applied(Ustr, Vec<Ty>),
    /// Nonstatic member type, with its enclosing application kept separately
    /// from the member's own type argument section (JLS 4.5).
    Enclosed(Box<Ty>, Box<Ty>),
    /// A reference conditional in an invocation argument. The standalone type
    /// is retained for erasure; applicability checks each contextual branch.
    Conditional(Box<Ty>, Vec<Ty>),
    DeferredInvocation(Box<DeferredInvocation>),
    Functional(Box<FunctionalShape>),
    MethodReference(bool, Option<bool>, Option<usize>, Option<bool>, Option<Box<[MethodReferenceCandidate]>>),
    Array(Box<Ty>),
    TypeVar(TypeVariableId, Vec<Ty>),
    Wildcard(Option<Box<Ty>>),
    WildcardSuper(Box<Ty>),
    Null,
    Intersection(Vec<Ty>),
}

impl Ty {
    pub(crate) fn is_same_variable(&self, other: &Ty) -> bool {
        matches!((self, other), (Ty::TypeVar(left, _), Ty::TypeVar(right, _)) if left == right)
    }
    pub(crate) fn enclosed(outer: Ty, member: Ty) -> Ty {
        fn carries_arguments(ty: &Ty) -> bool {
            match ty {
                Ty::Applied(_, arguments) => !arguments.is_empty(),
                Ty::Enclosed(outer, member) => carries_arguments(outer) || carries_arguments(member),
                Ty::TypeVar(..) | Ty::Wildcard(_) | Ty::WildcardSuper(_) | Ty::Intersection(_) => true,
                _ => false,
            }
        }
        // A plain enclosing class contributes no generic type identity. This
        // also canonicalizes a raw enclosing application to its erased member.
        if carries_arguments(&outer) { Ty::Enclosed(Box::new(outer), Box::new(member)) } else { member }
    }

    pub(crate) fn member_type(&self) -> &Ty {
        match self { Ty::Enclosed(_, member) => member.member_type(), _ => self }
    }

    pub(crate) fn is_reifiable(&self) -> bool {
        match self {
            Ty::TypeVar(..) | Ty::Intersection(_) | Ty::DeferredInvocation(_) => false,
            Ty::Enclosed(outer, member) => outer.is_reifiable() && member.is_reifiable(),
            Ty::Array(element) => element.is_reifiable(),
            Ty::Applied(_, arguments) => arguments.iter().all(|argument|
                matches!(argument, Ty::Wildcard(None))
                    || matches!(argument, Ty::Wildcard(Some(upper)) if **upper == Ty::object())),
            _ => true,
        }
    }

    pub(crate) fn is_capture(&self) -> bool {
        matches!(self, Ty::TypeVar(id, _) if id.is_capture())
    }

    /// JLS 4.10.5: inferred local types must not retain fresh capture identities.
    pub(crate) fn upward_projection(&self) -> Ty {
        fn contains(ty: &Ty) -> bool {
            if ty.is_capture() { return true; }
            match ty {
                Ty::Applied(_, args) | Ty::Intersection(args) => args.iter().any(contains),
                Ty::Enclosed(outer, member) => contains(outer) || contains(member),
                Ty::Array(ty) | Ty::Wildcard(Some(ty)) | Ty::WildcardSuper(ty) => contains(ty),
                _ => false,
            }
        }
        fn project(ty: &Ty, active: &mut std::collections::HashSet<TypeVariableId>) -> Ty {
            fn downward(ty: &Ty) -> Option<Ty> {
                if let Ty::TypeVar(_, bounds) = ty && ty.is_capture() {
                    return bounds.iter().find_map(|bound| match bound {
                        Ty::WildcardSuper(lower) => downward(lower), _ => None,
                    });
                }
                (!contains(ty)).then(|| ty.clone())
            }
            match ty {
                Ty::TypeVar(name, bounds) if ty.is_capture() => {
                    if !active.insert(*name) { return Ty::object(); }
                    let mut upper = Vec::new();
                    for bound in bounds.iter().filter(|bound| !matches!(bound, Ty::WildcardSuper(_))) {
                        let bound = project(bound, active);
                        if !upper.contains(&bound) { upper.push(bound); }
                    }
                    active.remove(name);
                    if upper.len() > 1 { upper.retain(|bound| *bound != Ty::object()); }
                    match upper.len() { 0 => Ty::object(), 1 => upper.pop().unwrap(), _ => Ty::Intersection(upper) }
                }
                Ty::Applied(owner, arguments) => Ty::Applied(*owner, arguments.iter().map(|argument| {
                    if let Ty::TypeVar(_, bounds) = argument && argument.is_capture()
                        && let Some(lower) = bounds.iter().find_map(|bound| {
                            if let Ty::WildcardSuper(lower) = bound { Some(lower) } else { None }
                        }) { return downward(lower).map(|lower| Ty::WildcardSuper(Box::new(lower))).unwrap_or(Ty::Wildcard(None)); }
                    if let Ty::Wildcard(Some(upper)) = argument {
                        return Ty::Wildcard(Some(Box::new(project(upper, active))));
                    }
                    if let Ty::WildcardSuper(lower) = argument {
                        return downward(lower).map(|lower| Ty::WildcardSuper(Box::new(lower))).unwrap_or(Ty::Wildcard(None));
                    }
                    if contains(argument) {
                        let upper = project(argument, active);
                        if upper == Ty::object() { Ty::Wildcard(None) } else { Ty::Wildcard(Some(Box::new(upper))) }
                    } else { argument.clone() }
                }).collect()),
                Ty::Enclosed(outer, member) => Ty::enclosed(project(outer, active), project(member, active)),
                Ty::Array(element) => Ty::Array(Box::new(project(element, active))),
                Ty::Intersection(bounds) => Ty::Intersection(bounds.iter().map(|bound| project(bound, active)).collect()),
                Ty::Wildcard(Some(upper)) => Ty::Wildcard(Some(Box::new(project(upper, active)))),
                Ty::WildcardSuper(lower) => Ty::WildcardSuper(Box::new(project(lower, active))),
                other => other.clone(),
            }
        }
        project(self, &mut std::collections::HashSet::new())
    }

    pub(crate) fn contains_deferred_invocation(&self) -> bool {
        match self {
            Ty::DeferredInvocation(_) => true,
            Ty::Conditional(standalone, branches) => standalone.contains_deferred_invocation()
                || branches.iter().any(Ty::contains_deferred_invocation),
            Ty::Enclosed(outer, member) => outer.contains_deferred_invocation() || member.contains_deferred_invocation(),
            Ty::Applied(_, args) | Ty::Intersection(args) | Ty::TypeVar(_, args) => args.iter().any(Ty::contains_deferred_invocation),
            Ty::Array(ty) | Ty::Wildcard(Some(ty)) | Ty::WildcardSuper(ty) => ty.contains_deferred_invocation(),
            _ => false,
        }
    }

    pub(crate) fn standalone_type(&self) -> Ty {
        match self {
            Ty::DeferredInvocation(call) => call.standalone.standalone_type(),
            Ty::Conditional(standalone, _) => standalone.standalone_type(),
            Ty::Enclosed(outer, member) => Ty::enclosed(outer.standalone_type(), member.standalone_type()),
            Ty::Applied(owner, args) => Ty::Applied(*owner, args.iter().map(Ty::standalone_type).collect()),
            Ty::Array(ty) => Ty::Array(Box::new(ty.standalone_type())),
            Ty::TypeVar(name, bounds) => Ty::TypeVar(*name, bounds.iter().map(Ty::standalone_type).collect()),
            Ty::Wildcard(Some(ty)) => Ty::Wildcard(Some(Box::new(ty.standalone_type()))),
            Ty::WildcardSuper(ty) => Ty::WildcardSuper(Box::new(ty.standalone_type())),
            Ty::Intersection(parts) => Ty::Intersection(parts.iter().map(Ty::standalone_type).collect()),
            other => other.clone(),
        }
    }

    pub fn object() -> Self {
        Ty::Class(Ustr::from("java/lang/Object"))
    }

    pub fn string() -> Self {
        Ty::Class(Ustr::from("java/lang/String"))
    }

    pub fn class(internal_name: impl AsRef<str>) -> Self {
        Ty::Class(Ustr::from(internal_name.as_ref()))
    }

    pub fn is_string(&self) -> bool {
        matches!(self.erasure(), Ty::Class(name) if name.as_str() == "java/lang/String")
    }

    pub fn descriptor(&self) -> String {
        match self {
            Ty::Void => "V".to_string(),
            Ty::Boolean => "Z".to_string(),
            Ty::Byte => "B".to_string(),
            Ty::Char => "C".to_string(),
            Ty::Short => "S".to_string(),
            Ty::Int => "I".to_string(),
            Ty::Long => "J".to_string(),
            Ty::Float => "F".to_string(),
            Ty::Double => "D".to_string(),
            Ty::Class(name) => format!("L{};", name.as_str().replace('.', "/")),
            Ty::Applied(name, _) => format!("L{name};"),
            Ty::Enclosed(_, member) => member.descriptor(),
            Ty::Conditional(standalone, _) => standalone.descriptor(),
            Ty::DeferredInvocation(call) => call.standalone.descriptor(),
            Ty::Functional(_) | Ty::MethodReference(..) => "Ljava/lang/Object;".to_string(),
            Ty::Array(elem) => format!("[{}", elem.descriptor()),
            Ty::TypeVar(_, bounds) => bounds
                .first()
                .map(|bound| bound.erasure().descriptor())
                .unwrap_or_else(|| "Ljava/lang/Object;".to_string()),
            Ty::Wildcard(_) | Ty::WildcardSuper(_) | Ty::Null => "Ljava/lang/Object;".to_string(),
            Ty::Intersection(_) => "Ljava/lang/Object;".to_string(),
        }
    }

    pub fn erasure(&self) -> Ty {
        match self {
            Ty::Applied(name, _) => Ty::Class(*name),
            Ty::Array(inner) => Ty::Array(Box::new(inner.erasure())),
            Ty::Enclosed(_, member) => member.erasure(),
            Ty::Conditional(standalone, _) => standalone.erasure(),
            Ty::DeferredInvocation(call) => call.standalone.erasure(),
            Ty::Functional(_) | Ty::MethodReference(..) => Ty::object(),
            Ty::TypeVar(_, bounds) => bounds
                .first()
                .map(|bound| bound.erasure())
                .unwrap_or_else(Ty::object),
            Ty::Wildcard(Some(bound)) => bound.erasure(),
            Ty::Wildcard(None) | Ty::WildcardSuper(_) | Ty::Null => Ty::object(),
            Ty::Intersection(types) => types
                .first()
                .map(|t| t.erasure())
                .unwrap_or_else(Ty::object),
            other => other.clone(),
        }
    }

    pub fn is_primitive(&self) -> bool {
        matches!(
            self,
            Ty::Boolean
                | Ty::Byte
                | Ty::Char
                | Ty::Short
                | Ty::Int
                | Ty::Long
                | Ty::Float
                | Ty::Double
        )
    }

    pub fn is_numeric(&self) -> bool {
        matches!(
            self,
            Ty::Byte | Ty::Short | Ty::Int | Ty::Long | Ty::Float | Ty::Double | Ty::Char
        )
    }

    pub fn is_integral(&self) -> bool {
        matches!(self, Ty::Byte | Ty::Short | Ty::Int | Ty::Long | Ty::Char)
    }

    pub fn is_floating(&self) -> bool {
        matches!(self, Ty::Float | Ty::Double)
    }

    pub fn size(&self) -> usize {
        match self {
            Ty::Long | Ty::Double => 2,
            Ty::Void => 0,
            _ => 1,
        }
    }

    pub fn internal_name(&self) -> String {
        match self {
            Ty::Class(name) => name.as_str().to_string(),
            Ty::Applied(name, _) => name.to_string(),
            Ty::Enclosed(_, member) => member.internal_name(),
            Ty::Conditional(standalone, _) => standalone.internal_name(),
            Ty::DeferredInvocation(call) => call.standalone.internal_name(),
            Ty::Array(_) => self.descriptor(),
            Ty::TypeVar(..)
            | Ty::Wildcard(_)
            | Ty::WildcardSuper(_)
            | Ty::Null
            | Ty::Intersection(_) => self.erasure().internal_name(),
            _ => self.descriptor(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TypeParam {
    pub name: Ustr,
    pub id: TypeVariableId,
    pub bounds: Vec<Ty>,
}

impl TypeParam {
    pub fn new(name: Ustr, bounds: Vec<Ty>) -> Self { Self { name, id: TypeVariableId::unscoped(name), bounds } }
    pub fn ty(&self) -> Ty { Ty::TypeVar(self.id, self.bounds.clone()) }
}

impl fmt::Display for Ty {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Ty::Void => write!(f, "void"),
            Ty::Boolean => write!(f, "boolean"),
            Ty::Byte => write!(f, "byte"),
            Ty::Char => write!(f, "char"),
            Ty::Short => write!(f, "short"),
            Ty::Int => write!(f, "int"),
            Ty::Long => write!(f, "long"),
            Ty::Float => write!(f, "float"),
            Ty::Double => write!(f, "double"),
            Ty::Class(name) => write!(f, "{}", name.as_str().replace('/', ".")),
            Ty::Enclosed(enclosing, member) => {
                let member = member.to_string();
                let prefix = format!("{}$", enclosing.internal_name().replace('/', "."));
                write!(f, "{}.{}", enclosing, member.strip_prefix(&prefix).unwrap_or(&member))
            }
            Ty::Applied(name, args) => write!(
                f,
                "{}<{}>",
                name.as_str().replace('/', "."),
                args.iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Ty::Functional(shape) => write!(f, "function/{}", shape.arity),
            Ty::Conditional(standalone, _) => write!(f, "{standalone}"),
            Ty::DeferredInvocation(call) => write!(f, "{}", call.standalone),
            Ty::MethodReference(..) => write!(f, "method reference"),
            Ty::Array(elem) => write!(f, "{}[]", elem),
            Ty::TypeVar(name, _) if self.is_capture() => {
                let expression = name.as_str().split("Idx::<Expr>(").nth(1)
                    .and_then(|tail| tail.split(')').next()).unwrap_or("0");
                let argument = name.as_str().rsplit(':').next().unwrap_or("0").trim_end_matches('>');
                write!(f, "captured type #{expression}.{argument}")
            }
            Ty::TypeVar(name, _) => write!(f, "{}", name.as_str()),
            Ty::Wildcard(Some(bound)) => write!(f, "? extends {}", bound),
            Ty::Wildcard(None) => write!(f, "?"),
            Ty::WildcardSuper(bound) => write!(f, "? super {bound}"),
            Ty::Null => write!(f, "null"),
            Ty::Intersection(types) => {
                let parts: Vec<String> = types.iter().map(|t| t.to_string()).collect();
                write!(f, "{}", parts.join(" & "))
            }
        }
    }
}
