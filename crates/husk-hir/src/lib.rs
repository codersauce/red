//! Runtime-neutral executable representation for Husk.
//!
//! The parser AST remains available on compiled artifacts for tools and
//! diagnostics. Execution consumes this smaller representation, whose node and
//! local identifiers are stable for a deterministic source traversal.

use std::collections::{BTreeSet, HashMap};

use husk_ast::{self as ast, FormatString, Span, TypeExpr, TypeExprKind};

pub use husk_ast::{AssignOp, BinaryOp, UnaryOp};
pub use husk_stdlib::StdIntrinsic;

/// Stable identity of one executable node within a function.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NodeId(u32);

impl NodeId {
    #[must_use]
    pub const fn index(self) -> u32 {
        self.0
    }
}

/// Stable identity of one local binding within a function.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct LocalId(u32);

impl LocalId {
    #[must_use]
    pub const fn index(self) -> u32 {
        self.0
    }
}

/// Stable identity of one script function in a compiled program.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FunctionId(u64);

impl FunctionId {
    #[must_use]
    pub const fn from_raw(raw: u64) -> Self {
        Self(raw)
    }

    #[must_use]
    pub const fn raw(self) -> u64 {
        self.0
    }
}

/// Stable identity of one registered native or Wasm module function.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ModuleFunctionId(u64);

impl ModuleFunctionId {
    #[must_use]
    pub const fn from_raw(raw: u64) -> Self {
        Self(raw)
    }

    #[must_use]
    pub const fn raw(self) -> u64 {
        self.0
    }
}

/// Resolved target for a function-call expression.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CallTarget {
    /// Filled by the compiled-program finalization pass.
    Unresolved,
    /// A local function value or closure; the callee expression supplies the handle.
    Indirect,
    Script(FunctionId),
    Module(ModuleFunctionId),
    Intrinsic(StdIntrinsic),
    Constructor,
    /// Explicitly retained only for the legacy compatibility profile.
    LegacyDynamic,
}

/// Resolved target for a method-call expression.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MethodTarget {
    /// Filled by the compiled-program finalization pass.
    Unresolved,
    Script(FunctionId),
    Module(ModuleFunctionId),
    Intrinsic(StdIntrinsic),
    /// Explicitly retained only for the legacy compatibility profile.
    LegacyDynamic,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Local {
    pub id: LocalId,
    pub name: String,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Function {
    pub parameters: Vec<Local>,
    pub body: Vec<Stmt>,
    pub node_count: u32,
    pub local_count: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub enum LiteralKind {
    Int(i64),
    Float(f64),
    Bool(bool),
    String(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Expr {
    pub id: NodeId,
    pub kind: ExprKind,
    /// Resolved semantic type when type checking was enabled.
    pub ty: Option<String>,
    /// Resolved enum constructor for imported calls such as `Ok(value)`.
    pub constructor: Option<VariantRef>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VariantRef {
    pub type_name: String,
    pub case: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ExprKind {
    Literal(LiteralKind),
    Ident {
        name: String,
        local: Option<LocalId>,
        function: Option<FunctionId>,
    },
    Path {
        segments: Vec<String>,
        function: Option<FunctionId>,
    },
    Call {
        callee: Box<Expr>,
        target: CallTarget,
        type_args: Vec<String>,
        args: Vec<Expr>,
    },
    Field {
        base: Box<Expr>,
        member: String,
        member_span: Span,
    },
    MethodCall {
        receiver: Box<Expr>,
        method: String,
        method_span: Span,
        target: MethodTarget,
        type_args: Vec<String>,
        args: Vec<Expr>,
    },
    Unary {
        op: UnaryOp,
        expr: Box<Expr>,
    },
    Binary {
        op: BinaryOp,
        left: Box<Expr>,
        right: Box<Expr>,
    },
    If {
        cond: Box<Expr>,
        then_branch: Box<Expr>,
        else_branch: Box<Expr>,
    },
    Match {
        scrutinee: Box<Expr>,
        arms: Vec<MatchArm>,
    },
    Block(Block),
    Struct {
        name: Vec<String>,
        fields: Vec<FieldInit>,
    },
    FormatPrint {
        format: FormatString,
        args: Vec<Expr>,
        newline: bool,
    },
    Format {
        format: FormatString,
        args: Vec<Expr>,
    },
    Closure {
        params: Vec<ClosureParameter>,
        /// Outer locals captured by this closure, ordered by stable local ID.
        captures: Vec<LocalId>,
        ret_type: Option<String>,
        body: Box<Expr>,
    },
    Array {
        elements: Vec<Expr>,
    },
    Index {
        base: Box<Expr>,
        index: Box<Expr>,
    },
    Range {
        start: Option<Box<Expr>>,
        end: Option<Box<Expr>>,
        inclusive: bool,
    },
    Assign {
        target: Box<Expr>,
        op: AssignOp,
        value: Box<Expr>,
    },
    JsLiteral {
        code: String,
    },
    Cast {
        expr: Box<Expr>,
        target_ty: String,
    },
    Tuple {
        elements: Vec<Expr>,
    },
    TupleField {
        base: Box<Expr>,
        index: usize,
    },
    Try {
        expr: Box<Expr>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct FieldInit {
    pub name: String,
    pub span: Span,
    pub value: Expr,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ClosureParameter {
    pub local: Local,
    pub ty: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MatchArm {
    pub pattern: Pattern,
    pub expr: Expr,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Pattern {
    pub id: NodeId,
    pub kind: PatternKind,
    /// Resolved enum case for imported patterns such as `Some(value)`.
    pub variant: Option<VariantRef>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum PatternKind {
    Wildcard,
    Binding(Local),
    EnumUnit {
        path: Vec<String>,
    },
    EnumTuple {
        path: Vec<String>,
        fields: Vec<Pattern>,
    },
    EnumStruct {
        path: Vec<String>,
        fields: Vec<(String, Pattern)>,
    },
    Tuple {
        fields: Vec<Pattern>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Block {
    pub id: NodeId,
    pub statements: Vec<Stmt>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Stmt {
    pub id: NodeId,
    pub kind: StmtKind,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum StmtKind {
    Let {
        mutable: bool,
        pattern: Pattern,
        ty: Option<String>,
        value: Option<Expr>,
        else_block: Option<Block>,
    },
    Assign {
        target: Expr,
        op: AssignOp,
        value: Expr,
    },
    Expr(Expr),
    Semi(Expr),
    Return {
        value: Option<Expr>,
    },
    If {
        cond: Expr,
        then_branch: Block,
        else_branch: Option<Box<Stmt>>,
    },
    While {
        cond: Expr,
        body: Block,
    },
    Loop {
        body: Block,
    },
    ForIn {
        binding: Local,
        iterable: Expr,
        body: Block,
    },
    Break,
    Continue,
    Block(Block),
    IfLet {
        pattern: Pattern,
        scrutinee: Expr,
        then_branch: Block,
        else_branch: Option<Box<Stmt>>,
    },
}

/// Lower one source function into deterministic executable HIR.
///
/// `name_resolution` is the semantic analyzer's alpha-renaming map. Passing an
/// empty map is supported for parse-only compatibility mode.
#[must_use]
pub fn lower_function(
    parameters: &[ast::Param],
    body: &[ast::Stmt],
    name_resolution: &HashMap<(usize, usize), String>,
    type_resolution: &HashMap<(usize, usize), String>,
    variant_calls: &HashMap<(usize, usize), (String, String)>,
    variant_patterns: &HashMap<(usize, usize), (String, String)>,
) -> Function {
    let mut lowerer = Lowerer::new(
        name_resolution,
        type_resolution,
        variant_calls,
        variant_patterns,
    );
    let parameters = parameters
        .iter()
        .map(|parameter| lowerer.parameter(&parameter.name))
        .collect();
    let body = body
        .iter()
        .map(|statement| lowerer.lower_statement(statement))
        .collect();
    Function {
        parameters,
        body,
        node_count: lowerer.next_node,
        local_count: lowerer.next_local,
    }
}

#[derive(Clone, Copy)]
struct Binding {
    id: LocalId,
    closure_depth: usize,
    reserved: bool,
}

struct Lowerer<'resolution> {
    name_resolution: &'resolution HashMap<(usize, usize), String>,
    type_resolution: &'resolution HashMap<(usize, usize), String>,
    variant_calls: &'resolution HashMap<(usize, usize), (String, String)>,
    variant_patterns: &'resolution HashMap<(usize, usize), (String, String)>,
    slots: HashMap<(usize, String), LocalId>,
    scopes: Vec<HashMap<String, Binding>>,
    captures: Vec<BTreeSet<LocalId>>,
    next_node: u32,
    next_local: u32,
}

impl<'resolution> Lowerer<'resolution> {
    fn new(
        name_resolution: &'resolution HashMap<(usize, usize), String>,
        type_resolution: &'resolution HashMap<(usize, usize), String>,
        variant_calls: &'resolution HashMap<(usize, usize), (String, String)>,
        variant_patterns: &'resolution HashMap<(usize, usize), (String, String)>,
    ) -> Self {
        Self {
            name_resolution,
            type_resolution,
            variant_calls,
            variant_patterns,
            slots: HashMap::new(),
            scopes: vec![HashMap::new()],
            captures: Vec::new(),
            next_node: 0,
            next_local: 0,
        }
    }

    fn node(&mut self) -> NodeId {
        let id = NodeId(self.next_node);
        self.next_node = self
            .next_node
            .checked_add(1)
            .expect("a function cannot contain more than u32::MAX HIR nodes");
        id
    }

    fn resolved_name<'a>(&'a self, span: &Span, name: &'a str) -> &'a str {
        self.name_resolution
            .get(&(span.range.start, span.range.end))
            .map_or(name, String::as_str)
    }

    fn initializer(&mut self, pattern: &Pattern, value: &ast::Expr) -> Expr {
        // In parse-only mode the VM reserves a cell for a simple let before
        // running its initializer. Nested closures can capture it recursively.
        if let PatternKind::Binding(local) = &pattern.kind
            && !self
                .name_resolution
                .contains_key(&(local.span.range.start, local.span.range.end))
        {
            return self.scoped(|l| {
                l.declare(local, true);
                l.lower_expression(value)
            });
        }
        self.lower_expression(value)
    }

    fn lower_local(&mut self, ident: &ast::Ident) -> Local {
        // Intern in declaration order for stable IDs and unchanged cell budgets.
        let name = self.resolved_name(&ident.span, &ident.name).to_owned();
        let id = *self
            .slots
            .entry((self.captures.len(), name))
            .or_insert_with(|| {
                let id = LocalId(self.next_local);
                self.next_local = self
                    .next_local
                    .checked_add(1)
                    .expect("a function cannot contain more than u32::MAX locals");
                id
            });
        Local {
            id,
            name: ident.name.clone(),
            span: ident.span.clone(),
        }
    }

    fn parameter(&mut self, ident: &ast::Ident) -> Local {
        let local = self.lower_local(ident);
        self.bind(&local);
        local
    }

    fn bind(&mut self, local: &Local) {
        self.declare(local, false);
    }

    fn declare(&mut self, local: &Local, reserved: bool) {
        let name = self.resolved_name(&local.span, &local.name).to_owned();
        self.scopes.last_mut().expect("function scope").insert(
            name,
            Binding {
                id: local.id,
                closure_depth: self.captures.len(),
                reserved,
            },
        );
    }

    fn bind_pattern(&mut self, pattern: &Pattern) {
        match &pattern.kind {
            PatternKind::Binding(local) => self.bind(local),
            PatternKind::EnumTuple { fields, .. } | PatternKind::Tuple { fields } => {
                for field in fields {
                    self.bind_pattern(field);
                }
            }
            PatternKind::EnumStruct { fields, .. } => {
                for (_, field) in fields {
                    self.bind_pattern(field);
                }
            }
            PatternKind::Wildcard | PatternKind::EnumUnit { .. } => {}
        }
    }

    fn reference(&mut self, ident: &ast::Ident) -> Option<LocalId> {
        let name = self.resolved_name(&ident.span, &ident.name);
        let depth = self.captures.len();
        let binding = *self.scopes.iter().rev().find_map(|scope| {
            scope
                .get(name)
                .filter(|b| !b.reserved || depth > b.closure_depth)
        })?;
        // Every closure between the binding and its use forwards the same cell.
        for captures in &mut self.captures[binding.closure_depth..] {
            captures.insert(binding.id);
        }
        Some(binding.id)
    }

    fn scoped<T>(&mut self, lower: impl FnOnce(&mut Self) -> T) -> T {
        self.scopes.push(HashMap::new());
        let value = lower(self);
        self.scopes.pop();
        value
    }

    fn lower_pattern(&mut self, pattern: &ast::Pattern) -> Pattern {
        let kind = match &pattern.kind {
            ast::PatternKind::Wildcard => PatternKind::Wildcard,
            ast::PatternKind::Binding(ident) => PatternKind::Binding(self.lower_local(ident)),
            ast::PatternKind::EnumUnit { path } => PatternKind::EnumUnit {
                path: path_names(path),
            },
            ast::PatternKind::EnumTuple { path, fields } => PatternKind::EnumTuple {
                path: path_names(path),
                fields: fields
                    .iter()
                    .map(|field| self.lower_pattern(field))
                    .collect(),
            },
            ast::PatternKind::EnumStruct { path, fields } => PatternKind::EnumStruct {
                path: path_names(path),
                fields: fields
                    .iter()
                    .map(|(name, pattern)| (name.name.clone(), self.lower_pattern(pattern)))
                    .collect(),
            },
            ast::PatternKind::Tuple { fields } => PatternKind::Tuple {
                fields: fields
                    .iter()
                    .map(|field| self.lower_pattern(field))
                    .collect(),
            },
        };
        Pattern {
            id: self.node(),
            kind,
            variant: self
                .variant_patterns
                .get(&(pattern.span.range.start, pattern.span.range.end))
                .map(|(type_name, case)| VariantRef {
                    type_name: type_name.clone(),
                    case: case.clone(),
                }),
            span: pattern.span.clone(),
        }
    }

    fn lower_block(&mut self, block: &ast::Block) -> Block {
        self.scoped(|l| l.block_body(block))
    }

    fn block_body(&mut self, block: &ast::Block) -> Block {
        let statements = block
            .stmts
            .iter()
            .map(|statement| self.lower_statement(statement))
            .collect();
        Block {
            id: self.node(),
            statements,
            span: block.span.clone(),
        }
    }

    fn lower_statement(&mut self, statement: &ast::Stmt) -> Stmt {
        let kind = match &statement.kind {
            ast::StmtKind::Let {
                mutable,
                pattern,
                ty,
                value,
                else_block,
            } => {
                // Allocate IDs in source order. Bind the pattern after its
                // initializer and failure branch so they still see outer names.
                let pattern = self.lower_pattern(pattern);
                let value = value.as_ref().map(|v| self.initializer(&pattern, v));
                let else_block = else_block.as_ref().map(|b| self.lower_block(b));
                self.bind_pattern(&pattern);
                StmtKind::Let {
                    mutable: *mutable,
                    pattern,
                    ty: ty.as_ref().map(format_type),
                    value,
                    else_block,
                }
            }
            ast::StmtKind::Assign { target, op, value } => {
                // The older statement form also introduces implicit locals.
                if let ast::ExprKind::Ident(id) = &target.kind
                    && self.reference(id).is_none()
                {
                    let local = self.lower_local(id);
                    self.bind(&local);
                }
                StmtKind::Assign {
                    target: self.lower_expression(target),
                    op: *op,
                    value: self.lower_expression(value),
                }
            }
            ast::StmtKind::Expr(expr) => StmtKind::Expr(self.lower_expression(expr)),
            ast::StmtKind::Semi(expr) => StmtKind::Semi(self.lower_expression(expr)),
            ast::StmtKind::Return { value } => StmtKind::Return {
                value: value.as_ref().map(|value| self.lower_expression(value)),
            },
            ast::StmtKind::If {
                cond,
                then_branch,
                else_branch,
            } => StmtKind::If {
                cond: self.lower_expression(cond),
                then_branch: self.lower_block(then_branch),
                else_branch: else_branch
                    .as_ref()
                    .map(|branch| Box::new(self.lower_statement(branch))),
            },
            ast::StmtKind::While { cond, body } => StmtKind::While {
                cond: self.lower_expression(cond),
                body: self.lower_block(body),
            },
            ast::StmtKind::Loop { body } => StmtKind::Loop {
                body: self.lower_block(body),
            },
            ast::StmtKind::ForIn {
                binding,
                iterable,
                body,
            } => {
                let binding = self.lower_local(binding);
                let iterable = self.lower_expression(iterable);
                let body = self.scoped(|lowerer| {
                    lowerer.bind(&binding);
                    lowerer.block_body(body)
                });
                StmtKind::ForIn {
                    binding,
                    iterable,
                    body,
                }
            }
            ast::StmtKind::Break => StmtKind::Break,
            ast::StmtKind::Continue => StmtKind::Continue,
            ast::StmtKind::Block(block) => StmtKind::Block(self.lower_block(block)),
            ast::StmtKind::IfLet {
                pattern,
                scrutinee,
                then_branch,
                else_branch,
            } => {
                let pattern = self.lower_pattern(pattern);
                let scrutinee = self.lower_expression(scrutinee);
                let then_branch = self.scoped(|lowerer| {
                    lowerer.bind_pattern(&pattern);
                    lowerer.block_body(then_branch)
                });
                StmtKind::IfLet {
                    pattern,
                    scrutinee,
                    then_branch,
                    else_branch: else_branch
                        .as_ref()
                        .map(|s| Box::new(self.lower_statement(s))),
                }
            }
        };
        Stmt {
            id: self.node(),
            kind,
            span: statement.span.clone(),
        }
    }

    fn lower_expression(&mut self, expression: &ast::Expr) -> Expr {
        let kind = match &expression.kind {
            ast::ExprKind::Literal(literal) => ExprKind::Literal(match &literal.kind {
                ast::LiteralKind::Int(value) => LiteralKind::Int(*value),
                ast::LiteralKind::Float(value) => LiteralKind::Float(*value),
                ast::LiteralKind::Bool(value) => LiteralKind::Bool(*value),
                ast::LiteralKind::String(value) => LiteralKind::String(value.clone()),
            }),
            ast::ExprKind::Ident(ident) => {
                let local = self.reference(ident);
                ExprKind::Ident {
                    name: ident.name.clone(),
                    local,
                    function: None,
                }
            }
            ast::ExprKind::Path { segments } => ExprKind::Path {
                segments: path_names(segments),
                function: None,
            },
            ast::ExprKind::Call {
                callee,
                type_args,
                args,
            } => ExprKind::Call {
                callee: Box::new(self.lower_expression(callee)),
                target: CallTarget::Unresolved,
                type_args: type_args.iter().map(format_type).collect(),
                args: args
                    .iter()
                    .map(|argument| self.lower_expression(argument))
                    .collect(),
            },
            ast::ExprKind::Field { base, member } => ExprKind::Field {
                base: Box::new(self.lower_expression(base)),
                member: member.name.clone(),
                member_span: member.span.clone(),
            },
            ast::ExprKind::MethodCall {
                receiver,
                method,
                type_args,
                args,
            } => ExprKind::MethodCall {
                receiver: Box::new(self.lower_expression(receiver)),
                method: method.name.clone(),
                method_span: method.span.clone(),
                target: MethodTarget::Unresolved,
                type_args: type_args.iter().map(format_type).collect(),
                args: args
                    .iter()
                    .map(|argument| self.lower_expression(argument))
                    .collect(),
            },
            ast::ExprKind::Unary { op, expr } => ExprKind::Unary {
                op: *op,
                expr: Box::new(self.lower_expression(expr)),
            },
            ast::ExprKind::Binary { op, left, right } => ExprKind::Binary {
                op: *op,
                left: Box::new(self.lower_expression(left)),
                right: Box::new(self.lower_expression(right)),
            },
            ast::ExprKind::If {
                cond,
                then_branch,
                else_branch,
            } => ExprKind::If {
                cond: Box::new(self.lower_expression(cond)),
                then_branch: Box::new(self.lower_expression(then_branch)),
                else_branch: Box::new(self.lower_expression(else_branch)),
            },
            ast::ExprKind::Match { scrutinee, arms } => ExprKind::Match {
                scrutinee: Box::new(self.lower_expression(scrutinee)),
                arms: arms
                    .iter()
                    .map(|arm| {
                        self.scoped(|lowerer| {
                            let pattern = lowerer.lower_pattern(&arm.pattern);
                            lowerer.bind_pattern(&pattern);
                            let expr = lowerer.lower_expression(&arm.expr);
                            MatchArm { pattern, expr }
                        })
                    })
                    .collect(),
            },
            ast::ExprKind::Block(block) => ExprKind::Block(self.lower_block(block)),
            ast::ExprKind::Struct { name, fields } => ExprKind::Struct {
                name: path_names(name),
                fields: fields
                    .iter()
                    .map(|field| FieldInit {
                        name: field.name.name.clone(),
                        span: field.name.span.clone(),
                        value: self.lower_expression(&field.value),
                    })
                    .collect(),
            },
            ast::ExprKind::FormatPrint {
                format,
                args,
                newline,
            } => ExprKind::FormatPrint {
                format: format.clone(),
                args: args
                    .iter()
                    .map(|argument| self.lower_expression(argument))
                    .collect(),
                newline: *newline,
            },
            ast::ExprKind::Format { format, args } => ExprKind::Format {
                format: format.clone(),
                args: args
                    .iter()
                    .map(|argument| self.lower_expression(argument))
                    .collect(),
            },
            ast::ExprKind::Closure {
                params,
                ret_type,
                body,
            } => {
                self.captures.push(BTreeSet::new());
                let (params, body) = self.scoped(|lowerer| {
                    let params = params
                        .iter()
                        .map(|parameter| ClosureParameter {
                            local: lowerer.parameter(&parameter.name),
                            ty: parameter.ty.as_ref().map(format_type),
                        })
                        .collect::<Vec<_>>();
                    let body = lowerer.lower_expression(body);
                    (params, body)
                });
                let captures = self
                    .captures
                    .pop()
                    .expect("closure captures")
                    .into_iter()
                    .collect();
                ExprKind::Closure {
                    params,
                    captures,
                    ret_type: ret_type.as_ref().map(format_type),
                    body: Box::new(body),
                }
            }
            ast::ExprKind::Array { elements } => ExprKind::Array {
                elements: elements
                    .iter()
                    .map(|element| self.lower_expression(element))
                    .collect(),
            },
            ast::ExprKind::Index { base, index } => ExprKind::Index {
                base: Box::new(self.lower_expression(base)),
                index: Box::new(self.lower_expression(index)),
            },
            ast::ExprKind::Range {
                start,
                end,
                inclusive,
            } => ExprKind::Range {
                start: start
                    .as_ref()
                    .map(|start| Box::new(self.lower_expression(start))),
                end: end.as_ref().map(|end| Box::new(self.lower_expression(end))),
                inclusive: *inclusive,
            },
            ast::ExprKind::Assign { target, op, value } => ExprKind::Assign {
                target: Box::new(self.lower_expression(target)),
                op: *op,
                value: Box::new(self.lower_expression(value)),
            },
            ast::ExprKind::JsLiteral { code } => ExprKind::JsLiteral { code: code.clone() },
            ast::ExprKind::Cast { expr, target_ty } => ExprKind::Cast {
                expr: Box::new(self.lower_expression(expr)),
                target_ty: format_type(target_ty),
            },
            ast::ExprKind::Tuple { elements } => ExprKind::Tuple {
                elements: elements
                    .iter()
                    .map(|element| self.lower_expression(element))
                    .collect(),
            },
            ast::ExprKind::TupleField { base, index } => ExprKind::TupleField {
                base: Box::new(self.lower_expression(base)),
                index: *index,
            },
            ast::ExprKind::Try { expr } => ExprKind::Try {
                expr: Box::new(self.lower_expression(expr)),
            },
        };
        Expr {
            id: self.node(),
            kind,
            ty: self
                .type_resolution
                .get(&(expression.span.range.start, expression.span.range.end))
                .cloned(),
            constructor: self
                .variant_calls
                .get(&(expression.span.range.start, expression.span.range.end))
                .map(|(type_name, case)| VariantRef {
                    type_name: type_name.clone(),
                    case: case.clone(),
                }),
            span: expression.span.clone(),
        }
    }
}

fn path_names(path: &[ast::Ident]) -> Vec<String> {
    path.iter().map(|segment| segment.name.clone()).collect()
}

fn format_type(ty: &TypeExpr) -> String {
    match &ty.kind {
        TypeExprKind::Named(name) => name.name.clone(),
        TypeExprKind::Generic { name, args } => format!(
            "{}<{}>",
            name.name,
            args.iter().map(format_type).collect::<Vec<_>>().join(", ")
        ),
        TypeExprKind::Function { params, ret } => format!(
            "fn({}) -> {}",
            params
                .iter()
                .map(format_type)
                .collect::<Vec<_>>()
                .join(", "),
            format_type(ret)
        ),
        TypeExprKind::Array(element) => format!("[{}]", format_type(element)),
        TypeExprKind::Tuple(elements) => format!(
            "({})",
            elements
                .iter()
                .map(format_type)
                .collect::<Vec<_>>()
                .join(", ")
        ),
        TypeExprKind::ImplTrait { trait_ty } => {
            format!("impl {}", format_type(trait_ty))
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{HashMap, HashSet};

    use super::{ExprKind, LocalId, StmtKind, lower_function};

    #[test]
    fn lowering_assigns_stable_unique_node_and_local_ids() {
        let parsed = husk_ast_file(
            "fn sample(value: i32) -> i32 {\n\
             let doubled = value * 2;\n\
             doubled\n\
             }",
        );
        let husk_ast::ItemKind::Fn { params, body, .. } = &parsed.items[0].kind else {
            panic!("expected function");
        };
        let lowered = lower_function(
            params,
            body,
            &HashMap::new(),
            &HashMap::new(),
            &HashMap::new(),
            &HashMap::new(),
        );
        assert_eq!(lowered.parameters[0].id, LocalId(0));
        assert_eq!(lowered.local_count, 2);

        let ids = lowered
            .body
            .iter()
            .flat_map(statement_node_ids)
            .collect::<Vec<_>>();
        assert_eq!(ids.len(), ids.iter().collect::<HashSet<_>>().len());
        assert_eq!(lowered.node_count as usize, ids.len());
    }

    #[test]
    fn closure_captures_are_precise_and_stably_ordered() {
        let parsed = husk_ast_file(
            "fn sample(outer: i32) -> i32 {\n\
             let offset = 2;\n\
             let factory = |parameter: i32| || outer + offset + parameter;\n\
             factory(3)()\n\
             }",
        );
        let husk_ast::ItemKind::Fn { params, body, .. } = &parsed.items[0].kind else {
            panic!("expected function");
        };
        let lowered = lower_function(
            params,
            body,
            &HashMap::new(),
            &HashMap::new(),
            &HashMap::new(),
            &HashMap::new(),
        );
        let StmtKind::Let {
            value: Some(factory),
            ..
        } = &lowered.body[1].kind
        else {
            panic!("expected closure binding");
        };
        let ExprKind::Closure {
            params,
            captures,
            body,
            ..
        } = &factory.kind
        else {
            panic!("expected outer closure");
        };
        assert_eq!(captures, &[LocalId(0), LocalId(1)]);

        let ExprKind::Closure {
            captures: nested_captures,
            ..
        } = &body.kind
        else {
            panic!("expected nested closure");
        };
        assert_eq!(
            nested_captures,
            &[LocalId(0), LocalId(1), params[0].local.id]
        );
    }

    fn statement_node_ids(statement: &super::Stmt) -> Vec<u32> {
        let mut ids = vec![statement.id.index()];
        match &statement.kind {
            StmtKind::Let { pattern, value, .. } => {
                ids.push(pattern.id.index());
                if let Some(value) = value {
                    expression_node_ids(value, &mut ids);
                }
            }
            StmtKind::Expr(expr) | StmtKind::Semi(expr) => {
                expression_node_ids(expr, &mut ids);
            }
            _ => {}
        }
        ids
    }

    fn expression_node_ids(expression: &super::Expr, ids: &mut Vec<u32>) {
        ids.push(expression.id.index());
        if let ExprKind::Binary { left, right, .. } = &expression.kind {
            expression_node_ids(left, ids);
            expression_node_ids(right, ids);
        }
    }

    fn husk_ast_file(source: &str) -> husk_ast::File {
        let parsed = husk_parser::parse_str(source);
        assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
        parsed.file.unwrap()
    }
}
