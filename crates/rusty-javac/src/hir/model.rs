use crate::ty::{MethodSig, Ty, TypeParam};
use la_arena::{Arena, Idx};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use text_size::TextRange;
use ustr::Ustr;

pub type ExprId = Idx<Expr>;
pub type StmtId = Idx<Stmt>;

#[derive(Debug, Clone, PartialEq)]
pub struct HirId(pub u32);

#[derive(Debug, Clone)]
pub struct Package {
    pub name: Ustr,
}

#[derive(Debug, Clone)]
pub struct CompilationUnit {
    pub package: Option<Package>,
    pub package_annotations: Vec<AnnotationUse>,
    pub imports: Vec<Import>,
    pub type_decls: Vec<TypeDecl>,
}

#[derive(Debug, Clone)]
pub struct Import {
    pub path: Ustr,
    pub is_static: bool,
    pub is_wildcard: bool,
    pub source_line: Option<u16>,
    pub source_range: Option<TextRange>,
}

#[derive(Debug, Clone)]
pub struct TypeDecl {
    pub id: HirId,
    /// Declaration position used by implicit constructors; synthetic types may lack one.
    pub source_line: Option<u16>,
    pub name: Ustr,
    pub kind: TypeDeclKind,
    pub access_flags: u16,
    pub super_class: Option<Ty>,
    pub interfaces: Vec<Ty>,
    pub type_params: Vec<TypeParam>,
    pub generic_signature: Option<String>,
    pub fields: Vec<FieldDecl>,
    pub initializers: Vec<InitializerDecl>,
    pub methods: Vec<MethodDecl>,
    pub inner_types: Vec<Arc<TypeDecl>>,
    pub anonymous: Option<AnonymousClassInfo>,
    pub record_components: Vec<RecordComponentDecl>,
    /// Some identifies a sealed declaration, including implicitly sealed enums.
    pub permitted_subclasses: Option<Vec<Ty>>,
    pub non_sealed: bool,
    pub annotations: Vec<AnnotationUse>,
    pub scoped_annotation_groups: Vec<ScopedAnnotationGroup>,
}

impl TypeDecl {
    pub(crate) fn declared_ty(&self) -> Ty {
        if self.type_params.is_empty() {
            Ty::Class(self.name)
        } else {
            Ty::Applied(
                self.name,
                self.type_params
                    .iter()
                    .map(|p| p.ty())
                    .collect(),
            )
        }
    }

    pub(crate) fn declared_ty_in(&self, catalog: &crate::call_resolver::ClassCatalog) -> Ty {
        let member = self.declared_ty();
        match catalog.type_enclosing_instance(self.name.as_str()) {
            Some(outer) => Ty::enclosed(outer, member),
            None => member,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnnotationLocation {
    TypeDecl,
    AnnotationDecl,
    Field,
    RecordComponent,
    Method,
    VoidMethod,
    Constructor,
    Parameter,
    LocalVariable,
    Package,
    TypeParameter,
    TypeUse,
}

#[derive(Debug, Clone)]
pub struct SupertypeAnnotationTarget {
    pub target: u8,
    pub index: u16,
    pub path: Vec<(u8, u8)>,
}

#[derive(Debug, Clone)]
pub struct TypeAnnotationEntry {
    pub target: u8,
    pub parameter: u16,
    pub path: Vec<(u8, u8)>,
    pub annotations: Vec<AnnotationUse>,
}

#[derive(Debug, Clone)]
pub struct ScopedAnnotationGroup {
    pub location: AnnotationLocation,
    pub annotations: Vec<AnnotationUse>,
    pub supertype_target: Option<SupertypeAnnotationTarget>,
}

#[derive(Debug, Clone)]
pub struct InitializerDecl {
    /// Execute immediately before this field index, preserving source order.
    pub before_field: usize,
    pub is_static: bool,
    pub body: Body,
    pub block: Block,
}

#[derive(Debug, Clone)]
pub struct AnonymousClassInfo {
    pub uses_diamond: bool,
    pub is_member: bool,
    pub local_name: Option<Ustr>,
    pub enclosing_class: Ustr,
    pub enclosing_method: Option<(String, String)>,
    pub super_constructor: SuperConstructorCall,
    pub outer_this: Option<OuterThisInfo>,
    pub enclosing_static_owner: Option<Ustr>,
    pub outer_fields: Vec<CapturedField>,
    pub captured_locals: Vec<CapturedField>,
}

#[derive(Debug, Clone)]
pub struct SuperConstructorCall {
    pub owner: Ty,
    pub params: Vec<Ty>,
    pub arg_offset: usize,
}

#[derive(Debug, Clone)]
pub struct OuterThisInfo {
    pub field_name: Ustr,
    pub ty: Ty,
}

#[derive(Debug, Clone)]
pub struct CapturedField {
    pub name: Ustr,
    pub source_name: Option<Ustr>,
    pub ty: Ty,
    pub access_flags: u16,
}

#[derive(Debug, Clone)]
pub struct AnonymousObject {
    pub uses_diamond: bool,
    pub enclosing_instance: Option<ExprId>,
    pub super_enclosing_instance: Option<ExprId>,
    pub class_name: Ustr,
    pub constructor_params: Vec<Ty>,
    pub captures_enclosing_this: bool,
    /// Pre-super anonymous classes capture an initialized outer as a free variable.
    /// It follows source parameters instead of occupying the own-outer prefix.
    pub enclosing_this_is_capture: bool,
    pub captured_locals: Vec<CapturedField>,
    pub is_local: bool,
    pub enclosing_this_ty: Option<Ty>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TypeDeclKind {
    Class,
    Interface,
    Enum,
    Record,
    Annotation,
}

#[derive(Debug, Clone, Default)]
pub struct Body {
    /// Invocation signatures solved together with an enclosing constructor.
    /// Parameter types determine reified varargs arrays as well as conversion;
    /// the selected declaration and its erased descriptor remain unchanged.
    pub inferred_invocations: HashMap<ExprId, crate::call_resolver::MethodRef>,
    /// A selected diamond constructor whose subsequent proper target-type
    /// constraints are contradictory. Target failure cannot pick a fallback.
    pub incompatible_diamond_targets: HashSet<ExprId>,
    /// Minimum non-preview source level required by constructs in this body.
    pub minimum_source_version: u32,
    /// Source-level unqualified calls to `yield` are forbidden from Java 14.
    pub unqualified_yield_call: bool,
    /// Expression captures retain their identity when a lowering/codegen pass clones the body.
    pub capture_scope: std::sync::Arc<()>,
    /// Source declarations visible in this body, excluding invocation inference variables.
    pub declared_type_variables: HashSet<crate::ty::TypeVariableId>,
    /// Original variable reads survive literal replacement for DA checks.
    /// Cloned bodies share immutable source-read data; lowering writes via COW.
    pub constant_read_sources: std::sync::Arc<HashMap<ExprId, Ustr>>,
    pub final_pattern_bindings: std::collections::HashSet<ExprId>,
    pub exhaustive_switch_selectors: std::collections::HashSet<ExprId>,
    pub explicit_type_arguments: HashMap<ExprId, Vec<Ty>>,
    /// Ordinary diamond sites survive lowering so target constraints can be checked.
    pub diamond_creations: HashSet<ExprId>,
    pub expr_types: HashMap<ExprId, Ty>,
    /// Method-reference adaptation supplies the descriptor result for a
    /// signature-polymorphic invocation, independently of ordinary inference.
    pub signature_polymorphic_results: HashMap<ExprId, Ty>,
    pub exprs: Arena<Expr>,
    pub stmts: Arena<Stmt>,
    pub stmt_lines: HashMap<StmtId, u16>,
    pub expr_lines: HashMap<ExprId, u16>,
}

/// Diamond has no fixed arguments yet, but is never a raw invocation. Keep
/// this lookup-only view separate from the expression's target-dependent type.
pub(crate) fn constructor_invocation_site(class: &Ty, diamond: bool) -> Ty {
    if diamond && matches!(class.member_type(), Ty::Class(_)) {
        let member = Ty::Applied(Ustr::from(&class.internal_name()), vec![]);
        if let Ty::Enclosed(outer, _) = class { Ty::Enclosed(outer.clone(), Box::new(member)) }
        else { member }
    } else { class.clone() }
}

impl Body {
    pub(crate) fn constructor_invocation_site(&self, expression: ExprId, class: &Ty) -> Ty {
        let diamond = self.diamond_creations.contains(&expression)
            || matches!(&self.exprs[expression], Expr::NewObject { anonymous: Some(info), .. }
                if info.uses_diamond && !info.is_local);
        constructor_invocation_site(class, diamond)
    }
}

#[derive(Debug, Clone)]
pub struct FieldDecl {
    pub annotations: Vec<AnnotationUse>,
    pub id: HirId,
    pub name: Ustr,
    pub ty: Ty,
    pub access_flags: u16,
    pub generic_signature: Option<String>,
    pub body: Body,
    pub initializer: Option<ExprId>,
}

#[derive(Debug, Clone)]
pub struct RecordComponentDecl {
    pub name: Ustr,
    pub ty: Ty,
    pub generic_signature: Option<String>,
    pub annotations: Vec<AnnotationUse>,
    pub implicit_accessor: bool,
    pub implicit_constructor: bool,
}

#[derive(Debug, Clone)]
pub struct AnnotationUse {
    pub descriptor: String,
    pub elements: Vec<AnnotationElement>,
}

#[derive(Debug, Clone)]
pub struct AnnotationElement {
    pub name: Ustr,
    pub value: AnnotationValue,
}

#[derive(Debug, Clone)]
pub enum AnnotationValue {
    Expression { body: Body, expr: ExprId },
    String(Ustr),
    StringUnits(Box<[u16]>),
    Int(i64),
    Boolean(bool),
    Array(Vec<AnnotationValue>),
    Enum { descriptor: String, constant: Ustr },
    Class(Ty),
    Annotation(Box<AnnotationUse>),
}

#[derive(Debug, Clone)]
pub struct MethodDecl {
    pub annotations: Vec<AnnotationUse>,
    pub type_annotations: Vec<TypeAnnotationEntry>,
    pub annotation_default: Option<AnnotationValue>,
    pub id: HirId,
    pub name: Ustr,
    pub params: Vec<ParamDecl>,
    pub signature: MethodSig,
    pub access_flags: u16,
    pub source_line: Option<u16>,
    pub end_line: Option<u16>,
    pub generic_signature: Option<String>,
    pub throws: Vec<Ty>,
    pub body: Body,
    pub root_block: Option<Block>,
    pub constructor_call: Option<SuperConstructorCall>,
}

#[derive(Debug, Clone)]
pub struct ParamDecl {
    /// Classfile metadata for compiler-generated parameters; not a local alias.
    pub metadata_name: Option<Ustr>,
    pub metadata_flags: u16,
    pub is_final: bool,
    pub annotations: Vec<AnnotationUse>,
    pub type_annotations: Vec<(Vec<(u8, u8)>, Vec<AnnotationUse>)>,
    pub name: Ustr,
    pub ty: Ty,
}

#[derive(Debug, Clone)]
pub struct Block {
    pub stmts: Vec<StmtId>,
}

#[derive(Debug, Clone)]
pub enum Stmt {
    LocalClass {
        name: Ustr,
        captures: Vec<CapturedField>,
    },
    Expr(ExprId),
    Empty,
    LocalVar(LocalVarDecl),
    If {
        condition: ExprId,
        then_branch: StmtId,
        else_branch: Option<StmtId>,
    },
    For {
        init: Option<StmtId>,
        condition: Option<ExprId>,
        update: Vec<ExprId>,
        body: StmtId,
    },
    ForEach {
        var_type: Ty,
        var_name: Ustr,
        iterable: ExprId,
        body: StmtId,
    },
    While {
        condition: ExprId,
        body: StmtId,
    },
    Do {
        body: StmtId,
        condition: ExprId,
    },
    Return(Option<ExprId>),
    Throw(ExprId),
    Break(Option<Ustr>),
    Continue(Option<Ustr>),
    Labeled {
        label: Ustr,
        body: StmtId,
    },
    Switch {
        selector: ExprId,
        cases: Vec<SwitchCase>,
    },
    Try(TryStmt),
    Synchronized(ExprId, Block),
    Assert {
        condition: ExprId,
        message: Option<ExprId>,
    },
    Yield(ExprId),
    Block(Block),
}

#[derive(Debug, Clone)]
pub struct LocalVarDecl {
    pub is_final: bool,
    pub ty: Ty,
    pub name: Ustr,
    pub initializer: Option<ExprId>,
}

#[derive(Debug, Clone)]
pub enum SwitchCase {
    Case {
        pattern: ExprId,
        body: Vec<StmtId>,
        is_arrow: bool,
        /// The label is a type/deconstruction pattern, rather than a constant.
        is_pattern: bool,
    },
    Default {
        body: Vec<StmtId>,
        is_arrow: bool,
    },
}

#[derive(Debug, Clone)]
pub struct TryStmt {
    pub resources: Vec<TryResource>,
    pub body: Block,
    pub catches: Vec<CatchClause>,
    pub finally: Option<Block>,
}

#[derive(Debug, Clone)]
pub struct TryResource {
    pub ty: Ty,
    /// The type comes from the initializer (`var` or a Java 9 resource expression).
    pub infer_type: bool,
    pub name: Ustr,
    pub initializer: Option<ExprId>,
}

#[derive(Debug, Clone)]
pub struct CatchClause {
    pub exception_type: Ty,
    pub caught_types: Vec<Ty>,
    pub is_final: bool,
    pub var_name: Ustr,
    pub body: Block,
}

#[derive(Debug, Clone)]
pub enum Expr {
    IntLiteral(i64),
    LongLiteral(i64),
    FloatLiteral(f32),
    DoubleLiteral(f64),
    BoolLiteral(bool),
    CharLiteral(u16),
    StringLiteral(Ustr),
    StringLiteralUnits(Box<[u16]>),
    NullLiteral,
    This,
    Super,
    EnclosingThis(Ty),
    QualifiedThis(Ty),
    QualifiedSuper { owner: Ty, super_ty: Ty },

    Ident(Ustr),
    ClassName(Ustr),
    ClassLiteral(Ty),
    ConstructorCall {
        owner: Ty,
        args: Vec<ExprId>,
        enclosing_instance: Option<ExprId>,
    },

    FieldAccess {
        target: ExprId,
        field: Ustr,
    },

    MethodCall {
        target: Option<ExprId>,
        method: Ustr,
        args: Vec<ExprId>,
    },

    NewObject {
        class: Ty,
        args: Vec<ExprId>,
        anonymous: Option<AnonymousObject>,
    },

    NewArray {
        element_type: Ty,
        dimensions: Vec<Option<ExprId>>,
        initializer: Option<ArrayInit>,
    },

    ArrayAccess {
        array: ExprId,
        index: ExprId,
    },

    Unary {
        op: UnaryOp,
        operand: ExprId,
    },

    Binary {
        op: BinaryOp,
        left: ExprId,
        right: ExprId,
    },

    Ternary {
        condition: ExprId,
        then_expr: ExprId,
        else_expr: ExprId,
    },

    Switch {
        selector: ExprId,
        cases: Vec<SwitchCase>,
        ty: Ty,
    },

    Cast {
        ty: Ty,
        expr: ExprId,
    },

    Instanceof {
        expr: ExprId,
        ty: Ty,
        binding: Option<Ustr>,
        record: Option<Box<RecordPattern>>,
    },

    Assign {
        target: ExprId,
        op: AssignOp,
        value: ExprId,
    },

    PostInc(ExprId),
    PostDec(ExprId),

    Lambda {
        params: Vec<LambdaParam>,
        body: LambdaBody,
        target_ty: Option<Ty>,
        captured_locals: Vec<CapturedField>,
        captures_this: bool,
        reference: Option<LambdaReference>,
    },

    MethodRef {
        target: ExprId,
        method: Ustr,
    },

    Parens(ExprId),
}

#[derive(Debug, Clone)]
pub struct RecordPattern {
    pub components: Vec<RecordComponentPattern>,
    pub inferred: bool,
    /// The real selector for a target-typed switch, whose test operand is synthetic.
    pub source: Option<ExprId>,
}

#[derive(Debug, Clone)]
pub struct RecordComponentPattern {
    pub name: Ustr,
    pub ty: Ty,
    pub descriptor: String,
    pub pattern: ExprId,
    pub allow_null: bool,
}

#[derive(Debug, Clone)]
pub enum LambdaReference {
    TypeMethod {
        owner: Ty,
        method: Ustr,
    },
    BoundMethod {
        receiver: ExprId,
        method: Ustr,
        capture: Option<CapturedField>,
    },
    Constructor(Ty),
    ArrayConstructor(Ty),
}

#[derive(Debug, Clone)]
pub struct ArrayInit {
    pub elements: Vec<ExprId>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum UnaryOp {
    Neg,
    Not,
    BitNot,
    PreInc,
    PreDec,
}

#[derive(Debug, Clone, PartialEq)]
pub enum BinaryOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Shl,
    Shr,
    Ushr,
    And,
    Or,
    Xor,
    AndAnd,
    OrOr,
    Eq,
    Ne,
    Lt,
    Gt,
    Le,
    Ge,
}

#[derive(Debug, Clone, PartialEq)]
pub enum AssignOp {
    Plain,
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Shl,
    Shr,
    Ushr,
    And,
    Or,
    Xor,
}

#[derive(Debug, Clone)]
pub struct LambdaParam {
    pub is_final: bool,
    pub ty: Option<Ty>,
    pub explicit_ty: bool,
    pub name: Ustr,
}

#[derive(Debug, Clone)]
pub enum LambdaBody {
    Expr(ExprId),
    Block(Block),
}
