use crate::ast::{JavaSyntaxKind, JavaSyntaxNode, JavaSyntaxToken};
use crate::hir::lowering::syntax::source_line;
use crate::hir::lowering::types::{TypeResolver, lower_type};
use crate::hir::lowering::{LowerError, LowerResult};
use crate::ty::{Ty, TypeParam};
use std::collections::HashSet;
use ustr::Ustr;

pub(super) fn lower_type_params(
    owner: &JavaSyntaxNode,
    resolver: &TypeResolver,
) -> LowerResult<Vec<TypeParam>> {
    let header_resolver;
    let resolver = if matches!(owner.kind(), JavaSyntaxKind::ClassDecl | JavaSyntaxKind::InterfaceDecl
        | JavaSyntaxKind::EnumDecl | JavaSyntaxKind::RecordDecl | JavaSyntaxKind::AnnotationDecl) {
        header_resolver = resolver.class_header_scope();
        &header_resolver
    } else { resolver };
    let Some(list) = owner
        .children()
        .find(|child| child.kind() == JavaSyntaxKind::TypeParamList)
    else {
        return Ok(Vec::new());
    };

    let params = list
        .children()
        .filter(|child| child.kind() == JavaSyntaxKind::TypeParam)
        .collect::<Vec<_>>();
    let mut placeholders = params
        .iter()
        .filter_map(|param| {
            param
                .children_with_tokens()
                .filter_map(|element| element.into_token())
                .find(|token| token.kind() == JavaSyntaxKind::Ident)
                .map(|token| TypeParam {
                    name: Ustr::from(token.text()),
                    id: crate::ty::TypeVariableId::unscoped(Ustr::from(token.text())),
                    bounds: Vec::new(),
                })
        })
        .collect::<Vec<_>>();
    if !matches!(owner.kind(), JavaSyntaxKind::MethodDecl | JavaSyntaxKind::ConstructorDecl) {
        for (index, parameter) in placeholders.iter_mut().enumerate() {
            parameter.id = resolver.class_type_variable_id(index as u16, parameter.name);
        }
    }
    let mut scoped_resolver = if matches!(owner.kind(), JavaSyntaxKind::MethodDecl | JavaSyntaxKind::ConstructorDecl) {
        resolver.with_method_type_parameters(&placeholders)
    } else { resolver.with_type_parameters(&placeholders) };
    let mut seen_names = HashSet::new();
    for placeholder in &placeholders {
        if !seen_names.insert(placeholder.name) {
            return Err(LowerError::Semantic {
                message: format!("type variable {} is already defined", placeholder.name),
                line: source_line(owner),
                range: Some(list.text_range()),
            });
        }
    }
    let mut parameters = Vec::new();
    for node in params {
        let parameter = lower_type_param(node, &scoped_resolver)?;
        // Later parameter bounds can select members through a parameter whose
        // bound has already been attributed; forward bounds are still unknown.
        scoped_resolver = scoped_resolver.with_type_parameters(std::slice::from_ref(&parameter));
        parameters.push(parameter);
    }
    Ok(parameters)
}

pub(super) fn class_signature(
    class: &JavaSyntaxNode,
    type_params: &[TypeParam],
    resolver: &TypeResolver,
) -> LowerResult<Option<String>> {
    let header_resolver = resolver.class_base_scope();
    let resolver = &header_resolver;
    if type_params.is_empty()
        && !class
            .children()
            .filter(|node| {
                matches!(
                    node.kind(),
                    JavaSyntaxKind::ExtendsClause | JavaSyntaxKind::ImplementsClause
                )
            })
            .any(|node| has_generic_type(&node) || has_lexical_enclosing(&node, resolver))
    {
        return Ok(None);
    }

    let vars = type_var_names(type_params);
    let mut signature = type_params_signature(type_params, resolver);
    let is_interface = class.kind() == JavaSyntaxKind::InterfaceDecl;
    let super_type = class
        .children()
        .find(|child| !is_interface && child.kind() == JavaSyntaxKind::ExtendsClause)
        .and_then(|extends| type_children(&extends).next())
        .map(|ty| type_signature(&ty, &vars, resolver))
        .transpose()?
        .unwrap_or_else(|| "Ljava/lang/Object;".to_string());
    signature.push_str(&super_type);

    let interfaces = class
        .children()
        .find(|child| {
            child.kind()
                == if is_interface {
                    JavaSyntaxKind::ExtendsClause
                } else {
                    JavaSyntaxKind::ImplementsClause
                }
        })
        .into_iter()
        .flat_map(|implements| type_children(&implements).collect::<Vec<_>>())
        .collect::<Vec<_>>();
    for interface in interfaces {
        signature.push_str(&type_signature(&interface, &vars, resolver)?);
    }

    Ok(Some(signature))
}

pub(super) fn method_signature(
    method: &JavaSyntaxNode,
    class_type_params: &[TypeParam],
    method_type_params: &[TypeParam],
    resolver: &TypeResolver,
) -> LowerResult<Option<String>> {
    let mut all_params = class_type_params.to_vec();
    all_params.extend_from_slice(method_type_params);
    let vars = type_var_names(&all_params);
    let signature_nodes = method
        .children()
        .filter(|node| {
            matches!(
                node.kind(),
                JavaSyntaxKind::Type
                    | JavaSyntaxKind::FormalParamList
                    | JavaSyntaxKind::ThrowsClause
            )
        })
        .collect::<Vec<_>>();
    if method_type_params.is_empty()
        && !signature_nodes
            .iter()
            .any(|node| has_generic_type(node) || has_lexical_enclosing(node, resolver) || uses_type_var(node, &vars)
                || node.descendants_with_tokens().filter_map(|item| item.into_token())
                    .any(|token| token.kind() == JavaSyntaxKind::Ident && resolver.is_type_variable(token.text())))
    {
        return Ok(None);
    }

    let mut signature = type_params_signature(method_type_params, resolver);
    signature.push('(');
    if let Some(params) = method
        .children()
        .find(|child| child.kind() == JavaSyntaxKind::FormalParamList)
    {
        for param in params
            .children()
            .filter(|child| child.kind() == JavaSyntaxKind::FormalParam)
        {
            let ty = param
                .children()
                .find(|child| child.kind() == JavaSyntaxKind::Type)
                .ok_or(LowerError::MissingType)?;
            let mut parameter = type_signature(&ty, &vars, resolver)?;
            for _ in param
                .children_with_tokens()
                .filter_map(|n| n.into_token())
                .filter(|token| {
                    matches!(
                        token.kind(),
                        JavaSyntaxKind::Ellipsis | JavaSyntaxKind::LBrack
                    )
                })
            {
                parameter.insert(0, '[');
            }
            signature.push_str(&parameter);
        }
    }
    signature.push(')');

    let return_type = method
        .children()
        .find(|child| child.kind() == JavaSyntaxKind::Type);
    if let Some(return_type) = return_type {
        let mut ret_sig = type_signature(&return_type, &vars, resolver)?;
        for _ in method
            .children_with_tokens()
            .filter_map(|n| n.into_token())
            .take_while(|t| {
                !matches!(
                    t.kind(),
                    JavaSyntaxKind::DefaultKw | JavaSyntaxKind::ThrowsKw | JavaSyntaxKind::Semi
                )
            })
            .filter(|t| t.kind() == JavaSyntaxKind::LBrack)
        {
            ret_sig.insert(0, '[');
        }
        signature.push_str(&ret_sig);
    } else {
        signature.push('V');
    }
    if let Some(throws) = method
        .children()
        .find(|node| node.kind() == JavaSyntaxKind::ThrowsClause)
    {
        for ty in throws
            .descendants()
            .filter(|node| node.kind() == JavaSyntaxKind::Type)
        {
            let value = type_signature(&ty, &vars, resolver)?;
            if value.starts_with('T') {
                signature.push('^');
                signature.push_str(&value);
            }
        }
    }

    Ok(Some(signature))
}

fn lower_type_param(node: JavaSyntaxNode, resolver: &TypeResolver) -> LowerResult<TypeParam> {
    let name = node
        .children_with_tokens()
        .filter_map(|element| element.into_token())
        .find(|token| token.kind() == JavaSyntaxKind::Ident)
        .ok_or(LowerError::MissingType)?;
    let bound_types = node
        .children()
        .find(|child| child.kind() == JavaSyntaxKind::TypeBound)
        .into_iter()
        .flat_map(|bound| type_children(&bound).collect::<Vec<_>>())
        .collect::<Vec<_>>();
    let bounds = bound_types
        .into_iter()
        .map(|ty| {
            let parameters = vec![TypeParam {
                name: Ustr::from(name.text()),
                    id: resolver.type_variable_id(Ustr::from(name.text())),
                bounds: Vec::new(),
            }];
            lower_type(&ty, &resolver.with_type_parameters(&parameters))
        })
        .collect::<LowerResult<Vec<_>>>()?;

    if bounds.len() > 1 && matches!(bounds.first(), Some(Ty::TypeVar(..))) {
        return Err(LowerError::Semantic {
            message: "a type variable may not be followed by other bounds".to_owned(),
            line: source_line(&node),
            range: Some(node.text_range()),
        });
    }
    let mut seen_bound_interfaces = std::collections::HashSet::new();
    for bound in &bounds {
        if matches!(bound, Ty::Class(_) | Ty::Applied(..))
            && !seen_bound_interfaces.insert(bound.internal_name())
        {
            return Err(LowerError::Semantic {
                message: format!(
                    "repeated interface {}",
                    bound.internal_name().replace('/', ".")
                ),
                line: source_line(&node),
                range: Some(node.text_range()),
            });
        }
    }

    Ok(TypeParam {
        name: Ustr::from(name.text()),
                    id: resolver.type_variable_id(Ustr::from(name.text())),
        bounds,
    })
}

fn has_lexical_enclosing(node: &JavaSyntaxNode, resolver: &TypeResolver) -> bool {
    fn enclosed(ty: &Ty) -> bool {
        match ty { Ty::Enclosed(..) => true, Ty::Array(element) => enclosed(element),
            Ty::Applied(_, arguments) => arguments.iter().any(enclosed), _ => false }
    }
    std::iter::once(node.clone()).chain(node.descendants()).filter(|node| node.kind() == JavaSyntaxKind::Type)
        .any(|node| lower_type(&node, resolver).is_ok_and(|ty| enclosed(&ty)))
}

fn has_generic_type(node: &JavaSyntaxNode) -> bool {
    node.descendants().any(|child| {
        matches!(
            child.kind(),
            JavaSyntaxKind::TypeArgList | JavaSyntaxKind::TypeParamList
        )
    })
}

fn uses_type_var(node: &JavaSyntaxNode, type_vars: &HashSet<String>) -> bool {
    node.descendants_with_tokens()
        .filter_map(|element| element.into_token())
        .any(|token| token.kind() == JavaSyntaxKind::Ident && type_vars.contains(token.text()))
}

fn type_children(node: &JavaSyntaxNode) -> impl Iterator<Item = JavaSyntaxNode> + '_ {
    node.children()
        .filter(|child| child.kind() == JavaSyntaxKind::Type)
}

fn type_var_names(type_params: &[TypeParam]) -> HashSet<String> {
    type_params
        .iter()
        .map(|param| param.name.to_string())
        .collect()
}

fn type_params_signature(type_params: &[TypeParam], resolver: &TypeResolver) -> String {
    if type_params.is_empty() {
        return String::new();
    }

    let mut signature = String::from("<");
    for param in type_params {
        signature.push_str(param.name.as_str());
        if param.bounds.is_empty() {
            signature.push_str(":Ljava/lang/Object;");
        } else {
            for (index, bound) in param.bounds.iter().enumerate() {
                if index == 0 && resolver.is_interface(&bound.internal_name()) {
                    signature.push(':');
                }
                signature.push(':');
                signature.push_str(&ty_signature(bound));
            }
        }
    }
    signature.push('>');
    signature
}

pub(super) fn type_signature(
    node: &JavaSyntaxNode,
    type_vars: &HashSet<String>,
    resolver: &TypeResolver,
) -> LowerResult<String> {
    let tokens = crate::hir::lowering::types::non_annotation_tokens(node)
        .into_iter()
        .filter(is_type_signature_token)
        .collect::<Vec<_>>();
    let mut parser = TypeSignatureParser {
        tokens: &tokens,
        pos: 0,
        type_vars,
        resolver,
        line: source_line(node),
    };
    parser.parse_type()
}

pub(super) fn ty_signature(ty: &Ty) -> String {
    match ty {
        Ty::TypeVar(name, _) => format!("T{};", name.as_str()),
        Ty::Enclosed(outer, member) => {
            let mut signature = ty_signature(outer);
            signature.pop();
            let member_signature = ty_signature(member);
            let prefix = format!("L{}$", outer.internal_name());
            signature.push('.');
            signature.push_str(member_signature.strip_prefix(&prefix).unwrap_or(&member_signature));
            signature
        }
        Ty::Array(element) => format!("[{}", ty_signature(element)),
        Ty::Applied(name, arguments) => format!(
            "L{name}<{}>;",
            arguments.iter().map(ty_signature).collect::<String>()
        ),
        Ty::Wildcard(None) => "*".to_owned(),
        Ty::Wildcard(Some(bound)) => format!("+{}", ty_signature(bound)),
        Ty::WildcardSuper(bound) => format!("-{}", ty_signature(bound)),
        other => other.descriptor(),
    }
}

fn is_type_signature_token(token: &JavaSyntaxToken) -> bool {
    matches!(
        token.kind(),
        JavaSyntaxKind::VoidKw
            | JavaSyntaxKind::BooleanKw
            | JavaSyntaxKind::ByteKw
            | JavaSyntaxKind::CharKw
            | JavaSyntaxKind::ShortKw
            | JavaSyntaxKind::IntKw
            | JavaSyntaxKind::LongKw
            | JavaSyntaxKind::FloatKw
            | JavaSyntaxKind::DoubleKw
            | JavaSyntaxKind::Ident
            | JavaSyntaxKind::Dot
            | JavaSyntaxKind::Lt
            | JavaSyntaxKind::Gt
            | JavaSyntaxKind::Comma
            | JavaSyntaxKind::Question
            | JavaSyntaxKind::ExtendsKw
            | JavaSyntaxKind::SuperKw
            | JavaSyntaxKind::LBrack
            | JavaSyntaxKind::RBrack
    )
}

struct TypeSignatureParser<'a> {
    tokens: &'a [JavaSyntaxToken],
    pos: usize,
    type_vars: &'a HashSet<String>,
    resolver: &'a TypeResolver,
    line: u16,
}

impl TypeSignatureParser<'_> {
    fn parse_type(&mut self) -> LowerResult<String> {
        let mut base = self.parse_base_type()?;
        while self.eat(JavaSyntaxKind::LBrack) {
            self.expect(JavaSyntaxKind::RBrack)?;
            base = format!("[{base}");
        }
        Ok(base)
    }

    fn parse_base_type(&mut self) -> LowerResult<String> {
        let Some(token) = self.peek().cloned() else {
            return Err(LowerError::MissingType);
        };

        match token.kind() {
            JavaSyntaxKind::VoidKw => {
                self.pos += 1;
                Ok("V".to_string())
            }
            JavaSyntaxKind::BooleanKw => self.primitive("Z"),
            JavaSyntaxKind::ByteKw => self.primitive("B"),
            JavaSyntaxKind::CharKw => self.primitive("C"),
            JavaSyntaxKind::ShortKw => self.primitive("S"),
            JavaSyntaxKind::IntKw => self.primitive("I"),
            JavaSyntaxKind::LongKw => self.primitive("J"),
            JavaSyntaxKind::FloatKw => self.primitive("F"),
            JavaSyntaxKind::DoubleKw => self.primitive("D"),
            JavaSyntaxKind::Ident => self.parse_class_or_type_var(),
            _ => Err(LowerError::MissingType),
        }
    }

    fn primitive(&mut self, descriptor: &str) -> LowerResult<String> {
        self.pos += 1;
        Ok(descriptor.to_string())
    }

    fn parse_class_or_type_var(&mut self) -> LowerResult<String> {
        let first = self.expect_ident()?;
        if self.resolver.visible_type_variable(&first, self.type_vars.contains(&first))
            && !self.peek().is_some_and(|token| token.kind() == JavaSyntaxKind::Dot) {
            return Ok(format!("T{first};"));
        }

        let mut source_name = first;
        let mut args = self.parse_type_args()?;
        let mut parts = vec![(source_name.clone(), args.clone())];
        while self.eat(JavaSyntaxKind::Dot) {
            let annotated_segment = self.peek().and_then(|token| token.parent())
                .is_some_and(|segment| segment.children().any(|child| child.kind() == JavaSyntaxKind::Annotation));
            source_name.push('.');
            source_name.push_str(&self.expect_ident()?);
            let seg_args = self.parse_type_args()?;
            if let Some((qualifier_name, qualifier_args)) = parts.last()
                && let Ok(qualifier) = self.resolver.resolve_type_name(qualifier_name, self.line, &HashSet::new()) {
                let member = self.resolver.resolve_type_name(&source_name, self.line, &HashSet::new())?;
                // Check.Validator.visitTypeApply only checks a SELECT clazz.
                // An annotated, applied member has an ANNOTATED_TYPE clazz, so
                // javac accepts its parameterized static qualifier as well.
                let annotated_static_application = annotated_segment && !seg_args.is_empty()
                    && self.resolver.member_type_flags(&member) & crate::classfile::ACC_STATIC != 0;
                self.resolver.check_rare_member_type(&qualifier,
                    !qualifier_args.is_empty() && !annotated_static_application,
                    &member, !seg_args.is_empty(), self.line)?;
            }
            args = seg_args;
            parts.push((source_name.clone(), args.clone()));
        }

        let internal_name = self
            .resolver
            .resolve_type_name(&source_name, self.line, &HashSet::new())?
            .internal_name();
        if parts.len() == 1 {
            let plain = crate::ty::generic::type_signature(&format!("L{internal_name}{args};"))
                .ok_or(LowerError::MissingType)?;
            let completed = self.resolver.with_lexical_enclosing(plain);
            if matches!(completed, Ty::Enclosed(..)) { return Ok(ty_signature(&completed)); }
        }
        let is_static = self
            .resolver
            .catalog
            .inner_class(&internal_name)
            .is_some_and(|info| info.access_flags & crate::classfile::ACC_STATIC != 0);
        if !is_static
            && let Some(first) = parts.iter().position(|(_, args)| !args.is_empty())
            && first + 1 < parts.len()
        {
            let outer = self
                .resolver
                .resolve_type_name(&parts[first].0, self.line, &HashSet::new())?
                .internal_name();
            let mut signature = format!("L{outer}{}", parts[first].1);
            for (name, args) in &parts[first + 1..] {
                signature.push('.');
                signature.push_str(name.rsplit('.').next().unwrap());
                signature.push_str(args);
            }
            signature.push(';');
            return Ok(signature);
        }
        Ok(format!("L{internal_name}{args};"))
    }

    fn parse_type_args(&mut self) -> LowerResult<String> {
        if !self.eat(JavaSyntaxKind::Lt) {
            return Ok(String::new());
        }

        let mut args = String::from("<");
        while !self.eat(JavaSyntaxKind::Gt) {
            if self.eat(JavaSyntaxKind::Question) {
                if self.eat(JavaSyntaxKind::ExtendsKw) {
                    args.push('+');
                    args.push_str(&self.parse_type()?);
                } else if self.eat(JavaSyntaxKind::SuperKw) {
                    args.push('-');
                    args.push_str(&self.parse_type()?);
                } else {
                    args.push('*');
                }
            } else {
                args.push_str(&self.parse_type()?);
            }
            self.eat(JavaSyntaxKind::Comma);
        }
        args.push('>');
        Ok(args)
    }

    fn peek(&self) -> Option<&JavaSyntaxToken> {
        self.tokens.get(self.pos)
    }

    fn eat(&mut self, kind: JavaSyntaxKind) -> bool {
        if self.peek().is_some_and(|token| token.kind() == kind) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn expect(&mut self, kind: JavaSyntaxKind) -> LowerResult<()> {
        if self.eat(kind) {
            Ok(())
        } else {
            Err(LowerError::MissingType)
        }
    }

    fn expect_ident(&mut self) -> LowerResult<String> {
        let Some(token) = self.peek() else {
            return Err(LowerError::MissingType);
        };
        if token.kind() != JavaSyntaxKind::Ident {
            return Err(LowerError::MissingType);
        }
        let text = token.text().to_string();
        self.pos += 1;
        Ok(text)
    }
}
