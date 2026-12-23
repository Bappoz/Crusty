use crate::analyser::symbol_table::{Symbol, SymbolTable};
use crate::common::ast::ast::{Program, QualifierType, Type};
use crate::common::ast::decl::Decl;
use crate::common::ast::expr::{BinOp, Expr, Literal, MemberAccess, UnOp};
use crate::common::ast::stmt::Stmt;
use crate::common::builtins::BuiltinsLibs;
use crate::common::errors::error_data::Span;
use crate::common::errors::report::ToReport;
use crate::common::errors::types::{
    CompilerError, CompilerWarning, Diagnostic, SemanticError, SemanticErrorKind, SemanticWarning,
    SemanticWarningKind,
};
use crate::common::libc::{self, Count, FormatPiece, LibFunction};
use crate::common::utils::char_utils::c_bytes;

#[derive(Default, Debug)]
pub struct SemanticAnalyser {
    pub sym: SymbolTable,
    /// Tipo de retorno da função sendo analisada no momento; `None` fora de funções.
    pub current_fn_ret: Option<QualifierType>,
    pub diagnostics: Vec<CompilerError>,
    pub warnings: Vec<CompilerWarning>,
    /// Profundidade de loops aninhados (for/while/do-while).
    /// Usada para validar `continue` e `break`.
    pub loop_depth: usize,
    /// Profundidade de `switch` aninhados.
    /// Usada para validar `break` (switch aceita break, mas não continue).
    pub switch_depth: usize,
    /// Cabeçalhos padrão incluídos, que liberam as funções da biblioteca.
    pub builtins: BuiltinsLibs,
}

impl SemanticAnalyser {
    pub fn new() -> Self {
        Self {
            sym: SymbolTable::new(),
            current_fn_ret: None,
            diagnostics: Vec::new(),
            warnings: Vec::new(),
            loop_depth: 0,
            switch_depth: 0,
            builtins: BuiltinsLibs::default(),
        }
    }

    pub fn with_builtins(builtins: BuiltinsLibs) -> Self {
        Self {
            builtins,
            ..Self::new()
        }
    }

    pub fn analyse_program(&mut self, prog: &Program) {
        self.sym.enter_scope();
        for decl in &prog.decls {
            self.analyse_decl(decl);
        }
        // Verifica protótipos sem implementação correspondente
        let dangling: Vec<_> = self
            .sym
            .dangling_prototypes()
            .into_iter()
            .map(|s| (s.name.clone(), s.decl_span.clone()))
            .collect();
        for (name, span) in dangling {
            self.diagnostics
                .push(CompilerError::Semantic(SemanticError {
                    span,
                    kind: SemanticErrorKind::PrototypeMissingBody(name),
                }));
        }
        self.exit_scope_checking_unused();
    }

    pub fn analyse_decl(&mut self, decl: &Decl) {
        match decl {
            Decl::GlobalVar(qty, name, init, span) => {
                let resolved_qty = self.resolve_type(qty);
                if let Some(expr) = init {
                    self.analyse_initializer(&resolved_qty, expr);
                }
                let symbol = Symbol {
                    name: name.clone(),
                    ty: resolved_qty.clone(),
                    mutable: !is_read_only(&resolved_qty),
                    params: None,
                    decl_span: span.clone(),
                    prototype_only: false,
                    // Globais não são rastreadas para unused/uninit: podem ser
                    // referenciadas em outra unidade de tradução e são zero-inicializadas.
                    used: true,
                    initialized: true,
                };
                if let Err(e) = self.sym.declare(symbol) {
                    self.diagnostics.push(e);
                }
            }
            Decl::StructDecl(name, fields, _) => {
                self.sym.register_struct(name.clone(), fields.clone());
            }
            Decl::EnumDecl(_, variants, enum_span) => {
                for (variant_name, value) in variants {
                    if let Some(expr) = value {
                        self.analyse_expr(expr);
                    }

                    let symbol = Symbol {
                        name: variant_name.clone(),
                        ty: QualifierType {
                            ty: Type::Int,
                            is_const: true,
                            is_unsigned: false,
                        },
                        mutable: false,
                        params: None,
                        decl_span: value
                            .as_ref()
                            .map(|expr| expr.span())
                            .unwrap_or_else(|| enum_span.clone()),
                        prototype_only: false,
                        used: true,
                        initialized: true,
                    };

                    if let Err(e) = self.sym.declare(symbol) {
                        self.diagnostics.push(e);
                    }
                }
            }
            Decl::Typedef(qty, name, _) => {
                let resolved_qty = self.resolve_type(qty);
                self.sym.register_type_alias(name.clone(), resolved_qty);
            }
            Decl::Function(return_type, name, params, body, span) => {
                let resolved_ret = self.resolve_type(return_type);
                let param_tys: Vec<QualifierType> = params
                    .iter()
                    .map(|(qty, _)| self.resolve_type(qty))
                    .collect();

                // Constrói strings de assinatura para mensagens de erro
                let sig = |ret: &QualifierType, pts: &[QualifierType]| -> String {
                    format!(
                        "{}({})",
                        type_name(&ret.ty),
                        pts.iter()
                            .map(|p| type_name(&p.ty))
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                };

                let function_symbol = Symbol {
                    name: name.clone(),
                    ty: resolved_ret.clone(),
                    mutable: false,
                    params: Some(param_tys.clone()),
                    decl_span: span.clone(),
                    prototype_only: false,
                    used: true,
                    initialized: true,
                };

                // Se já existe um protótipo, verifica compatibilidade; senão declara.
                // O expected_sig é o que o protótipo esperava, found_sig é o que a definição traz.
                // Como a função é quem define, invertemos: expected = protótipo, found = definição.
                let proto_sig = self
                    .sym
                    .lookup(name)
                    .filter(|s| s.prototype_only)
                    .map(|s| sig(&s.ty, s.params.as_deref().unwrap_or(&[])));
                let def_sig = sig(&resolved_ret, &param_tys);
                let expected_sig = proto_sig.unwrap_or_else(|| def_sig.clone());

                if let Err(e) =
                    self.sym
                        .declare_or_upgrade(function_symbol, &expected_sig, &def_sig)
                {
                    self.diagnostics.push(e);
                }

                self.sym.enter_scope();
                let prev_ret = self.current_fn_ret.replace(resolved_ret.clone());

                for (qty, name) in params {
                    let resolved_qty = self.resolve_type(qty);
                    let symbol = Symbol {
                        name: name.clone(),
                        ty: resolved_qty.clone(),
                        mutable: !is_read_only(&resolved_qty),
                        params: None,
                        decl_span: span.clone(),
                        prototype_only: false,
                        // Parâmetros são inicializados pelo chamador e, por padrão,
                        // não geram aviso de unused (espelha o comportamento do GCC).
                        used: true,
                        initialized: true,
                    };
                    if let Err(e) = self.sym.declare(symbol) {
                        self.diagnostics.push(e);
                    }
                }

                for stmt in body {
                    self.analyse_stmt(stmt);
                }

                // Aviso conservador: função não-void cujo corpo não termina com return.
                if resolved_ret.ty != Type::Void && !body_always_returns(body) {
                    self.warnings
                        .push(CompilerWarning::Semantic(SemanticWarning {
                            span: span.clone(),
                            kind: SemanticWarningKind::MissingReturn(name.clone()),
                        }));
                }

                self.current_fn_ret = prev_ret;
                self.exit_scope_checking_unused();
            }
            Decl::Prototype(return_type, name, params, span) => {
                let resolved_ret = self.resolve_type(return_type);
                let param_tys: Vec<QualifierType> = params
                    .iter()
                    .map(|(qty, _)| self.resolve_type(qty))
                    .collect();

                let prototype_symbol = Symbol {
                    name: name.clone(),
                    ty: resolved_ret,
                    mutable: false,
                    params: Some(param_tys),
                    decl_span: span.clone(),
                    prototype_only: true,
                    used: true,
                    initialized: true,
                };

                // Um protótipo duplicado sobre outro protótipo idêntico é ignorado (C permite).
                // Se houver conflito, declare reportará Redeclaration.
                // Usamos declare_or_upgrade: se o protótipo já existe e é idêntico, simplesmente
                // mantém (nenhuma mudança no flag prototype_only). Senão, Redeclaration ou
                // PrototypeMismatch.
                let proto_sig = format!(
                    "{}({})",
                    type_name(&prototype_symbol.ty.ty),
                    prototype_symbol
                        .params
                        .as_deref()
                        .unwrap_or(&[])
                        .iter()
                        .map(|p| type_name(&p.ty))
                        .collect::<Vec<_>>()
                        .join(", ")
                );
                if let Err(e) =
                    self.sym
                        .declare_or_upgrade(prototype_symbol, &proto_sig, &proto_sig)
                {
                    self.diagnostics.push(e);
                }
            }
        }
    }

    pub fn analyse_stmt(&mut self, stmt: &Stmt) {
        match stmt {
            Stmt::VarDecl(qty, name, init, span) => {
                let resolved_qty = self.resolve_type(qty);
                // Em C o nome já vale dentro do próprio inicializador, como em
                // `struct N *p = malloc(sizeof *p);`, então é declarado antes.
                let symbol = Symbol {
                    name: name.clone(),
                    ty: resolved_qty.clone(),
                    mutable: !is_read_only(&resolved_qty),
                    params: None,
                    decl_span: span.clone(),
                    prototype_only: false,
                    // Locais começam "não usadas"; a leitura marca `used = true`.
                    used: false,
                    // Arrays e structs são preenchidos por partes: não há um
                    // ponto único em que passem a estar inicializados.
                    initialized: init.is_some()
                        || matches!(resolved_qty.ty, Type::Array(..) | Type::Struct(_)),
                };
                if let Err(e) = self.sym.declare(symbol) {
                    self.diagnostics.push(e);
                }
                if let Some(expr) = init {
                    self.analyse_initializer(&resolved_qty, expr);
                }
            }
            Stmt::DeclList(decls, _) => {
                for decl in decls {
                    self.analyse_stmt(decl);
                }
            }
            Stmt::StaticDecl(decl, _) => {
                self.analyse_stmt(decl);
                if let Stmt::VarDecl(_, name, _, _) = decl.as_ref() {
                    // Sem inicializador, uma variável estática começa em zero.
                    if let Some(symbol) = self.sym.lookup_mut(name) {
                        symbol.initialized = true;
                    }
                }
            }
            Stmt::Block(stmts, _) => {
                self.sym.enter_scope();
                for s in stmts {
                    self.analyse_stmt(s);
                }
                self.exit_scope_checking_unused();
            }
            Stmt::ExprStmt(expr, _) => {
                self.analyse_expr(expr);
            }
            Stmt::Return(expr, span) => {
                let expected_fn_type = self.current_fn_ret.clone();

                match (expected_fn_type, expr) {
                    (Some(expected), Some(e)) if expected.ty == Type::Void => {
                        self.analyse_expr(e);
                        self.diagnostics
                            .push(CompilerError::Semantic(SemanticError {
                                span: span.clone(),
                                kind: SemanticErrorKind::ReturnInVoid,
                            }));
                    }
                    (Some(expected), Some(e)) => {
                        let found_expr_qty = self.analyse_expr(e);
                        if !assignable(&expected.ty, e, &found_expr_qty.ty) {
                            self.diagnostics
                                .push(CompilerError::Semantic(SemanticError {
                                    span: span.clone(),
                                    kind: SemanticErrorKind::TypeMismatch {
                                        expected: type_name(&expected.ty),
                                        found: type_name(&found_expr_qty.ty),
                                    },
                                }));
                        }
                    }
                    (Some(expected), None) if expected.ty != Type::Void => {
                        self.diagnostics
                            .push(CompilerError::Semantic(SemanticError {
                                span: span.clone(),
                                kind: SemanticErrorKind::TypeMismatch {
                                    expected: type_name(&expected.ty),
                                    found: "void (retorno vazio)".to_string(),
                                },
                            }));
                    }
                    _ => {}
                }
            }
            Stmt::If(cond, then, else_, _) => {
                self.analyse_condition(cond);
                self.analyse_stmt(then);
                if let Some(e) = else_ {
                    self.analyse_stmt(e);
                }
            }
            Stmt::While(cond, body, _) => {
                self.analyse_condition(cond);
                self.loop_depth += 1;
                self.analyse_stmt(body);
                self.loop_depth -= 1;
            }
            Stmt::DoWhile(cond, body, _) => {
                self.loop_depth += 1;
                self.analyse_stmt(body);
                self.loop_depth -= 1;
                self.analyse_condition(cond);
            }
            Stmt::For(init, cond, inc, body, _) => {
                self.sym.enter_scope();
                if let Some(s) = init {
                    self.analyse_stmt(s);
                }
                if let Some(e) = cond {
                    self.analyse_condition(e);
                }
                if let Some(e) = inc {
                    self.analyse_expr(e);
                }
                self.loop_depth += 1;
                self.analyse_stmt(body);
                self.loop_depth -= 1;
                self.exit_scope_checking_unused();
            }
            Stmt::Switch(expr, cases, span) => {
                let disc_ty = self.analyse_expr(expr);
                // Em C, o discriminante do switch deve ser de tipo inteiro ou enum.
                let is_switch_ok = matches!(
                    disc_ty.ty,
                    Type::Int | Type::Long | Type::Short | Type::Char | Type::Bool | Type::Enum(_)
                );
                if !is_switch_ok {
                    self.diagnostics
                        .push(CompilerError::Semantic(SemanticError {
                            span: span.clone(),
                            kind: SemanticErrorKind::InvalidSwitchType {
                                found: type_name(&disc_ty.ty),
                            },
                        }));
                }
                self.switch_depth += 1;
                for case in cases {
                    if let crate::common::ast::stmt::SwitchLabel::Case(case_expr) = &case.label {
                        self.analyse_expr(case_expr);
                    }
                    for s in &case.stmts {
                        self.analyse_stmt(s);
                    }
                }
                self.switch_depth -= 1;
            }
            Stmt::Break(span) => {
                if self.loop_depth == 0 && self.switch_depth == 0 {
                    self.diagnostics
                        .push(CompilerError::Semantic(SemanticError {
                            span: span.clone(),
                            kind: SemanticErrorKind::BreakOutsideLoop,
                        }));
                }
            }
            Stmt::Continue(span) => {
                if self.loop_depth == 0 {
                    self.diagnostics
                        .push(CompilerError::Semantic(SemanticError {
                            span: span.clone(),
                            kind: SemanticErrorKind::ContinueOutsideLoop,
                        }));
                }
            }
        }
    }

    /// Analisa uma expressão, verifica compatibilidade de tipos e retorna o tipo inferido.
    /// Tipos não resolvíveis retornam `Type::Void` como sentinela.
    pub fn analyse_expr(&mut self, expr: &Expr) -> QualifierType {
        match expr {
            Expr::Literal(lit, _) => infer_literal_type(lit),
            Expr::Ident(name, span) => {
                let mut maybe_uninit = false;
                let ty = match self.sym.lookup_mut(name) {
                    Some(sym) => {
                        sym.used = true;
                        if !sym.initialized {
                            // Marca como inicializado para não repetir o aviso nos usos seguintes.
                            sym.initialized = true;
                            maybe_uninit = true;
                        }
                        sym.ty.clone()
                    }
                    None => {
                        self.diagnostics
                            .push(CompilerError::Semantic(SemanticError {
                                span: span.clone(),
                                kind: SemanticErrorKind::UndefinedVariable(name.clone()),
                            }));
                        unknown_type()
                    }
                };
                if maybe_uninit {
                    self.warnings
                        .push(CompilerWarning::Semantic(SemanticWarning {
                            span: span.clone(),
                            kind: SemanticWarningKind::MayBeUninitialized(name.clone()),
                        }));
                }
                ty
            }
            Expr::Assign(lhs, rhs, span) => {
                // O LHS de uma atribuição é uma escrita: marca usado + inicializado,
                // sem disparar o aviso de "uso sem inicialização".
                let lhs_ty = match lhs.as_ref() {
                    Expr::Ident(name, _) => self.assign_target_type(name, span),
                    _ => self.analyse_place(lhs, span),
                };
                let rhs_ty = self.analyse_expr(rhs);
                if !assignable(&lhs_ty.ty, rhs, &rhs_ty.ty) {
                    self.type_mismatch(span.clone(), type_name(&lhs_ty.ty), type_name(&rhs_ty.ty));
                }
                lhs_ty
            }
            Expr::Binary(l, op, r, span) => {
                let lhs_ty = self.analyse_expr(l);
                let rhs_ty = self.analyse_expr(r);
                if matches!(op, BinOp::Eq | BinOp::Neq)
                    && ((is_pointer(&lhs_ty.ty) && is_null_constant(r))
                        || (is_pointer(&rhs_ty.ty) && is_null_constant(l)))
                {
                    return int_type();
                }
                match binary_result_type(&decay(&lhs_ty.ty), op, &decay(&rhs_ty.ty)) {
                    Ok(result_ty) => result_ty,
                    Err((expected, found)) => {
                        self.diagnostics
                            .push(CompilerError::Semantic(SemanticError {
                                span: span.clone(),
                                kind: SemanticErrorKind::TypeMismatch { expected, found },
                            }));
                        unknown_type()
                    }
                }
            }
            Expr::Unary(UnOp::AddrOf, e, _) => {
                // Tomar o endereço não lê a variável; quem recebe o ponteiro
                // pode inicializá-la.
                if let Expr::Ident(name, _) = e.as_ref() {
                    if let Some(symbol) = self.sym.lookup_mut(name) {
                        symbol.initialized = true;
                    }
                }
                let inner = self.analyse_expr(e);
                QualifierType {
                    ty: Type::Pointer(Box::new(inner.ty)),
                    ..inner
                }
            }
            Expr::Unary(op, e, span) => {
                let inner = self.analyse_expr(e);
                let ty = decay(&inner.ty);
                let expected = match op {
                    UnOp::Deref => match ty {
                        Type::Pointer(base) if *base != Type::Void => {
                            return QualifierType { ty: *base, ..inner };
                        }
                        _ => "pointer",
                    },
                    UnOp::Not if is_scalar(&ty) => return int_type(),
                    UnOp::Not => "scalar",
                    UnOp::Neg if is_numeric(&ty) => {
                        return QualifierType {
                            ty: numeric_promotion(&ty, &Type::Int),
                            is_const: false,
                            is_unsigned: inner.is_unsigned,
                        }
                    }
                    UnOp::Neg => "numeric",
                    _ if is_integer(&ty) => {
                        return QualifierType {
                            ty: numeric_promotion(&ty, &Type::Int),
                            is_const: false,
                            is_unsigned: inner.is_unsigned,
                        }
                    }
                    _ => "integer",
                };
                self.type_mismatch(span.clone(), expected.to_string(), type_name(&inner.ty));
                unknown_type()
            }
            Expr::Prefix(_, e, span) | Expr::Postfix(_, e, span) => {
                let ty = self.analyse_place(e, span);
                if !is_numeric(&ty.ty) && !matches!(ty.ty, Type::Pointer(_)) {
                    self.type_mismatch(
                        span.clone(),
                        "numeric or pointer".to_string(),
                        type_name(&ty.ty),
                    );
                }
                ty
            }
            Expr::CompoundAssign(op, lhs, rhs, span) => {
                let lhs_ty = self.analyse_place(lhs, span);
                let rhs_ty = self.analyse_expr(rhs);
                let result = binary_result_type(&lhs_ty.ty, op, &decay(&rhs_ty.ty));
                match result {
                    Ok(result) if types_compatible_for_assign(&lhs_ty.ty, &result.ty) => {}
                    Ok(result) => {
                        self.type_mismatch(
                            span.clone(),
                            type_name(&lhs_ty.ty),
                            type_name(&result.ty),
                        );
                    }
                    Err((expected, found)) => self.type_mismatch(span.clone(), expected, found),
                }
                lhs_ty
            }
            Expr::Comma(first, second, _) => {
                self.analyse_expr(first);
                self.analyse_expr(second)
            }
            Expr::InitList(items, span) => {
                // O parser só aceita `{...}` como inicializador, tratado em
                // `analyse_initializer`.
                for item in items {
                    self.analyse_expr(item);
                }
                self.type_mismatch(span.clone(), "expression".into(), "{...}".into());
                unknown_type()
            }
            Expr::Cast(qty, e, _) => {
                self.analyse_expr(e);
                self.resolve_type(qty)
            }
            Expr::Sizeof(e, _) => {
                // O operando não é avaliado: nada nele conta como leitura.
                let warnings = self.warnings.len();
                self.analyse_expr(e);
                self.warnings.truncate(warnings);
                size_type()
            }
            Expr::SizeofType(_, _) => size_type(),
            Expr::Call(callee, args, span) => {
                if let Expr::Ident(name, id_span) = callee.as_ref() {
                    if self.sym.lookup(name).is_none() {
                        if let Some(function) = libc::lookup(name) {
                            return self.analyse_library_call(name, function, args, span, id_span);
                        }
                    }

                    match self.sym.lookup(name) {
                        None => {
                            self.diagnostics
                                .push(CompilerError::Semantic(SemanticError {
                                    span: id_span.clone(),
                                    kind: SemanticErrorKind::UndefinedVariable(name.clone()),
                                }));
                            for a in args {
                                self.analyse_expr(a);
                            }
                            return unknown_type();
                        }
                        Some(sym) => {
                            let params_clone = sym.params.clone();
                            let ret_ty_clone = sym.ty.clone();

                            match params_clone {
                                None => {
                                    self.diagnostics
                                        .push(CompilerError::Semantic(SemanticError {
                                            span: id_span.clone(),
                                            kind: SemanticErrorKind::CallNonFunction(name.clone()),
                                        }));
                                    for a in args {
                                        self.analyse_expr(a);
                                    }
                                    return unknown_type();
                                }
                                Some(param_types) => {
                                    self.analyse_args(&param_types, args, span, false);

                                    return QualifierType {
                                        ty: ret_ty_clone.ty,
                                        is_const: ret_ty_clone.is_const,
                                        is_unsigned: ret_ty_clone.is_unsigned,
                                    };
                                }
                            }
                        }
                    }
                }

                self.analyse_expr(callee);
                for a in args {
                    self.analyse_expr(a);
                }
                unknown_type()
            }
            Expr::Index(arr, idx, span) => {
                let arr_ty = self.analyse_expr(arr);
                let idx_ty = self.analyse_expr(idx);

                if !is_integer(&idx_ty.ty) {
                    self.diagnostics
                        .push(CompilerError::Semantic(SemanticError {
                            span: span.clone(),
                            kind: SemanticErrorKind::InvalidIndexType {
                                found: type_name(&idx_ty.ty),
                            },
                        }));
                }

                match arr_ty.ty {
                    Type::Array(inner, _) | Type::Pointer(inner) => QualifierType {
                        ty: *inner,
                        is_const: arr_ty.is_const,
                        is_unsigned: arr_ty.is_unsigned,
                    },
                    _ => {
                        self.diagnostics
                            .push(CompilerError::Semantic(SemanticError {
                                span: span.clone(),
                                kind: SemanticErrorKind::NotIndexable {
                                    found: type_name(&arr_ty.ty),
                                },
                            }));
                        unknown_type()
                    }
                }
            }
            Expr::Ternary(cond, then, else_, span) => {
                let cond_ty = self.analyse_expr(cond);
                // 1. A condição deve ser um tipo escalar (numérico, ponteiro ou enum)
                if !is_scalar(&decay(&cond_ty.ty)) {
                    self.diagnostics
                        .push(CompilerError::Semantic(SemanticError {
                            span: cond.span(),
                            kind: SemanticErrorKind::TypeMismatch {
                                expected: "scalar".to_string(),
                                found: type_name(&cond_ty.ty),
                            },
                        }));
                    return unknown_type();
                }

                let decayed = |qty: QualifierType| QualifierType {
                    ty: decay(&qty.ty),
                    ..qty
                };
                let then_ty = decayed(self.analyse_expr(then));
                let else_ty = decayed(self.analyse_expr(else_));

                // `p ? p : 0`: o zero literal é um ponteiro nulo.
                if is_pointer(&then_ty.ty) && is_null_constant(else_) {
                    return then_ty;
                }
                if is_pointer(&else_ty.ty) && is_null_constant(then) {
                    return else_ty;
                }

                // 2. Verificar compatibilidade entre os ramos then/else
                if !ternary_branches_compatible(&then_ty.ty, &else_ty.ty) {
                    self.diagnostics
                        .push(CompilerError::Semantic(SemanticError {
                            span: span.clone(),
                            kind: SemanticErrorKind::TypeMismatch {
                                expected: type_name(&then_ty.ty),
                                found: type_name(&else_ty.ty),
                            },
                        }));
                    return unknown_type();
                }

                // 3. Retornar o tipo promovido
                ternary_result_type(&then_ty, &else_ty)
            }
            Expr::Member(obj, access_kind, field_name, span) => {
                let mut left_type = self.analyse_expr(obj);
                if matches!(access_kind, MemberAccess::Pointer) {
                    left_type.ty = decay(&left_type.ty);
                }

                let struct_name = match access_kind {
                    MemberAccess::Direct => match &left_type.ty {
                        Type::Struct(name) => name.clone(),
                        _ => {
                            self.diagnostics
                                .push(CompilerError::Semantic(SemanticError {
                                    span: span.clone(),
                                    kind: SemanticErrorKind::TypeMismatch {
                                        expected: "Struct".to_string(),
                                        found: format!("{:?}", left_type.ty),
                                    },
                                }));
                            return unknown_type();
                        }
                    },
                    MemberAccess::Pointer => match &left_type.ty {
                        Type::Pointer(inner) => match &**inner {
                            Type::Struct(name) => name.clone(),
                            _ => {
                                self.diagnostics
                                    .push(CompilerError::Semantic(SemanticError {
                                        span: span.clone(),
                                        kind: SemanticErrorKind::TypeMismatch {
                                            expected: "*Struct".to_string(),
                                            found: format!("{:?}", left_type.ty),
                                        },
                                    }));
                                return unknown_type();
                            }
                        },
                        _ => {
                            self.diagnostics
                                .push(CompilerError::Semantic(SemanticError {
                                    span: span.clone(),
                                    kind: SemanticErrorKind::TypeMismatch {
                                        expected: "Pointer".to_string(),
                                        found: format!("{:?}", left_type.ty),
                                    },
                                }));
                            return unknown_type();
                        }
                    },
                };

                let fields = match self.sym.lookup_struct(&struct_name) {
                    Some(f) => f.to_vec(),
                    None => {
                        self.diagnostics
                            .push(CompilerError::Semantic(SemanticError {
                                span: span.clone(),
                                kind: SemanticErrorKind::UndefinedStruct(struct_name.clone()),
                            }));
                        return unknown_type();
                    }
                };

                match fields.iter().find(|(_, name)| name == field_name) {
                    Some((field_type, _)) => {
                        let field = self.resolve_type(field_type);
                        QualifierType {
                            is_const: field.is_const || left_type.is_const,
                            ..field
                        }
                    }
                    None => {
                        self.diagnostics
                            .push(CompilerError::Semantic(SemanticError {
                                span: span.clone(),
                                kind: SemanticErrorKind::FieldNotFound {
                                    struct_name: struct_name.clone(),
                                    field_name: field_name.clone(),
                                },
                            }));
                        unknown_type()
                    }
                }
            }
        }
    }

    fn resolve_type(&self, qty: &QualifierType) -> QualifierType {
        let mut is_const = qty.is_const;
        let mut is_unsigned = qty.is_unsigned;
        let ty = self.resolve_type_inner(&qty.ty, &mut is_const, &mut is_unsigned);
        QualifierType {
            ty,
            is_const,
            is_unsigned,
        }
    }

    /// Troca aliases pelo tipo real, acumulando os qualificadores do `typedef`
    /// (`typedef unsigned int u32;` torna `u32 x` sem sinal).
    fn resolve_type_inner(&self, ty: &Type, is_const: &mut bool, is_unsigned: &mut bool) -> Type {
        match ty {
            Type::Array(inner, size) => Type::Array(
                Box::new(self.resolve_type_inner(inner, is_const, is_unsigned)),
                *size,
            ),
            Type::Pointer(inner) => Type::Pointer(Box::new(self.resolve_type_inner(
                inner,
                is_const,
                is_unsigned,
            ))),
            Type::Alias(name) => match self.sym.lookup_type_alias(name) {
                // O alias já foi resolvido ao ser registrado.
                Some(resolved) => {
                    *is_const |= resolved.is_const;
                    *is_unsigned |= resolved.is_unsigned;
                    resolved.ty.clone()
                }
                None => Type::Alias(name.clone()),
            },
            other => other.clone(),
        }
    }

    fn type_mismatch(&mut self, span: Span, expected: String, found: String) {
        self.diagnostics
            .push(CompilerError::Semantic(SemanticError {
                span,
                kind: SemanticErrorKind::TypeMismatch { expected, found },
            }));
    }

    /// Condição de `if`/`while`/`for`: precisa ser comparável com zero.
    fn analyse_condition(&mut self, cond: &Expr) {
        let ty = self.analyse_expr(cond);
        let failed = matches!(ty.ty, Type::Void) && !self.diagnostics.is_empty();
        if !failed && !is_scalar(&ty.ty) {
            self.type_mismatch(cond.span(), "scalar".to_string(), type_name(&ty.ty));
        }
    }

    /// Alvo de `=`, `+=`, `++` ou `--`: precisa ser algo que se possa escrever.
    fn analyse_place(&mut self, target: &Expr, span: &Span) -> QualifierType {
        let ty = self.analyse_expr(target);
        let name = match target {
            Expr::Ident(name, _) => {
                let read_only = self.sym.lookup(name).is_some_and(|s| !s.mutable);
                read_only.then(|| name.clone())
            }
            Expr::Member(_, _, field, _) => is_read_only(&ty).then(|| field.clone()),
            Expr::Index(..) | Expr::Unary(UnOp::Deref, ..) => {
                is_read_only(&ty).then(|| "*".to_string())
            }
            _ => {
                self.type_mismatch(span.clone(), "lvalue".into(), "temporary value".into());
                None
            }
        };
        if let Some(name) = name {
            self.diagnostics
                .push(CompilerError::Semantic(SemanticError {
                    span: span.clone(),
                    kind: SemanticErrorKind::AssignToConst(name),
                }));
        }
        ty
    }

    /// Confere um inicializador contra o tipo declarado, entrando em `{...}`.
    fn analyse_initializer(&mut self, target: &QualifierType, init: &Expr) {
        let part = |ty: Type| QualifierType {
            ty,
            is_const: target.is_const,
            is_unsigned: target.is_unsigned,
        };
        match (&target.ty, init) {
            (Type::Array(inner, Some(size)), Expr::Literal(Literal::String(text), span))
                if matches!(**inner, Type::Char) =>
            {
                // O terminador pode ficar de fora; o texto, não.
                let length = c_bytes(text).len();
                if length > *size {
                    self.type_mismatch(
                        span.clone(),
                        type_name(&target.ty),
                        format!("char[{}]", length + 1),
                    );
                }
            }
            (Type::Array(inner, size), Expr::InitList(items, span)) => {
                if size.is_some_and(|size| items.len() > size) {
                    self.type_mismatch(
                        span.clone(),
                        type_name(&target.ty),
                        format!("{} values", items.len()),
                    );
                }
                let element = part((**inner).clone());
                for item in items {
                    self.analyse_initializer(&element, item);
                }
            }
            (Type::Struct(name), Expr::InitList(items, span)) => {
                let Some(fields) = self.sym.lookup_struct(name).map(<[_]>::to_vec) else {
                    self.diagnostics
                        .push(CompilerError::Semantic(SemanticError {
                            span: span.clone(),
                            kind: SemanticErrorKind::UndefinedStruct(name.clone()),
                        }));
                    return;
                };
                if items.len() > fields.len() {
                    self.type_mismatch(
                        span.clone(),
                        type_name(&target.ty),
                        format!("{} values", items.len()),
                    );
                }
                for ((field, _), item) in fields.iter().zip(items) {
                    let field = self.resolve_type(field);
                    self.analyse_initializer(&field, item);
                }
            }
            (_, Expr::InitList(items, _)) if items.len() == 1 => {
                self.analyse_initializer(target, &items[0]);
            }
            _ => {
                let found = self.analyse_expr(init);
                if !assignable(&target.ty, init, &found.ty) {
                    self.type_mismatch(init.span(), type_name(&target.ty), type_name(&found.ty));
                }
            }
        }
    }

    /// Confere quantidade e tipos dos argumentos de uma chamada.
    fn analyse_args(
        &mut self,
        params: &[QualifierType],
        args: &[Expr],
        span: &Span,
        variadic: bool,
    ) -> Vec<QualifierType> {
        if args.len() < params.len() || (args.len() > params.len() && !variadic) {
            self.diagnostics
                .push(CompilerError::Semantic(SemanticError {
                    span: span.clone(),
                    kind: SemanticErrorKind::ArityMismatch {
                        expected: params.len(),
                        found: args.len(),
                    },
                }));
        }
        let mut types = Vec::with_capacity(args.len());
        for (i, arg) in args.iter().enumerate() {
            let found = self.analyse_expr(arg);
            if let Some(param) = params.get(i) {
                if !assignable(&param.ty, arg, &found.ty) {
                    self.type_mismatch(arg.span(), type_name(&param.ty), type_name(&found.ty));
                }
            }
            types.push(found);
        }
        types
    }

    fn analyse_library_call(
        &mut self,
        name: &str,
        function: LibFunction,
        args: &[Expr],
        span: &Span,
        id_span: &Span,
    ) -> QualifierType {
        if !self.builtins.includes(function.header) {
            self.diagnostics
                .push(CompilerError::Semantic(SemanticError {
                    span: id_span.clone(),
                    kind: SemanticErrorKind::MissingLibraryHeader {
                        header: function.header.to_string(),
                        symbol: name.to_string(),
                    },
                }));
            for arg in args {
                self.analyse_expr(arg);
            }
            return unknown_type();
        }

        let types = self.analyse_args(&function.params, args, span, function.variadic);
        if let ("printf", Some(Expr::Literal(Literal::String(format), format_span))) =
            (name, args.first())
        {
            self.check_format(format, format_span, &args[1..], &types[1..]);
        }
        function.ret
    }

    /// Confere os argumentos do `printf` contra o formato. Classe errada (texto
    /// onde se espera número) é erro; só o tamanho errado é aviso, como no gcc.
    fn check_format(&mut self, format: &str, span: &Span, args: &[Expr], types: &[QualifierType]) {
        let pieces = match libc::parse_format(&c_bytes(format)) {
            Ok(pieces) => pieces,
            Err(conversion) => {
                self.type_mismatch(
                    span.clone(),
                    "printf conversion".to_string(),
                    format!("%{conversion}"),
                );
                return;
            }
        };

        // (conversão, precisa de 64 bits) de cada argumento consumido.
        let mut expected: Vec<(u8, bool)> = Vec::new();
        for piece in &pieces {
            if let FormatPiece::Spec(spec) = piece {
                for count in [spec.width, spec.precision] {
                    if count == Count::Argument {
                        expected.push((b'd', false));
                    }
                }
                expected.push((spec.conversion, spec.length > 0));
            }
        }
        if args.len() < expected.len() {
            self.diagnostics
                .push(CompilerError::Semantic(SemanticError {
                    span: span.clone(),
                    kind: SemanticErrorKind::ArityMismatch {
                        expected: expected.len() + 1,
                        found: args.len() + 1,
                    },
                }));
        }

        for ((conversion, long), (arg, found)) in expected.into_iter().zip(args.iter().zip(types)) {
            let ty = decay(&found.ty);
            let (matches, wanted) = match conversion {
                b's' => (is_string_like(&ty), "char*"),
                b'p' => (is_pointer(&ty), "pointer"),
                b'f' | b'F' | b'e' | b'E' | b'g' | b'G' => {
                    (matches!(ty, Type::Float | Type::Double), "double")
                }
                _ => (is_integer(&ty), if long { "long" } else { "int" }),
            };
            // `void` num argumento que já deu erro é só consequência dele.
            let already_reported = ty == Type::Void
                && self
                    .diagnostics
                    .iter()
                    .any(|d| d.to_report().span == Some(arg.span()));
            if already_reported {
                continue;
            }
            if !matches {
                self.type_mismatch(arg.span(), wanted.to_string(), type_name(&found.ty));
            } else if is_integer(&ty) && long != (ty == Type::Long) {
                self.warnings
                    .push(CompilerWarning::Semantic(SemanticWarning {
                        span: arg.span(),
                        kind: SemanticWarningKind::FormatMismatch {
                            expected: wanted.to_string(),
                            found: type_name(&found.ty),
                        },
                    }));
            }
        }
    }

    /// Resolve o tipo do alvo de uma atribuição (`x = ...`).
    /// Marca o símbolo como usado e inicializado (é uma escrita), verifica
    /// mutabilidade e emite os erros apropriados — sem disparar o aviso de
    /// "uso sem inicialização", já que atribuir inicializa a variável.
    fn assign_target_type(&mut self, name: &str, span: &Span) -> QualifierType {
        let (ty, undefined, not_mutable) = match self.sym.lookup_mut(name) {
            Some(sym) => {
                sym.used = true;
                sym.initialized = true;
                let not_mutable = !sym.mutable;
                (sym.ty.clone(), false, not_mutable)
            }
            None => (unknown_type(), true, false),
        };

        if undefined {
            self.diagnostics
                .push(CompilerError::Semantic(SemanticError {
                    span: span.clone(),
                    kind: SemanticErrorKind::UndefinedVariable(name.to_string()),
                }));
        } else if not_mutable {
            self.diagnostics
                .push(CompilerError::Semantic(SemanticError {
                    span: span.clone(),
                    kind: SemanticErrorKind::AssignToConst(name.to_string()),
                }));
        }
        ty
    }

    /// Remove o escopo atual e emite avisos de `unused-variable` para cada
    /// símbolo local declarado que nunca foi lido.
    fn exit_scope_checking_unused(&mut self) {
        if let Some(scope) = self.sym.drain_scope() {
            for (_, sym) in scope {
                if !sym.used {
                    self.warnings
                        .push(CompilerWarning::Semantic(SemanticWarning {
                            span: sym.decl_span.clone(),
                            kind: SemanticWarningKind::UnusedVariable(sym.name.clone()),
                        }));
                }
            }
        }
    }
}

/// API pública: analisa o programa e retorna todos os diagnósticos semânticos
/// (erros e avisos) como `Vec<Diagnostic>`.
pub fn analyse(prog: &Program) -> Vec<Diagnostic> {
    analyse_with_builtins(prog, BuiltinsLibs::default())
}

pub fn analyse_with_builtins(prog: &Program, builtins: BuiltinsLibs) -> Vec<Diagnostic> {
    let mut analyser = SemanticAnalyser::with_builtins(builtins);
    analyser.analyse_program(prog);
    analyser
        .diagnostics
        .into_iter()
        .map(Diagnostic::Error)
        .chain(analyser.warnings.into_iter().map(Diagnostic::Warning))
        .collect()
}

/// Heurística conservadora: retorna `true` se o último statement do corpo é
/// `Stmt::Return(Some(_))` ou se algum statement de nível de topo claramente
/// sempre retorna (ex.: `if` com then E else ambos retornando).
///
/// Não tenta análise de fluxo completa; apenas evita falsos positivos nas
/// situações mais comuns de funções de disciplina.
fn body_always_returns(stmts: &[Stmt]) -> bool {
    match stmts.last() {
        Some(Stmt::Return(Some(_), _)) => true,
        Some(Stmt::If(_, then, Some(else_), _)) => {
            stmt_always_returns(then) && stmt_always_returns(else_)
        }
        Some(Stmt::Block(inner, _)) => body_always_returns(inner),
        _ => false,
    }
}

/// Verifica se um único statement sempre retorna (auxiliar de `body_always_returns`).
fn stmt_always_returns(stmt: &Stmt) -> bool {
    match stmt {
        Stmt::Return(Some(_), _) => true,
        Stmt::Block(stmts, _) => body_always_returns(stmts),
        Stmt::If(_, then, Some(else_), _) => {
            stmt_always_returns(then) && stmt_always_returns(else_)
        }
        _ => false,
    }
}

fn infer_literal_type(lit: &Literal) -> QualifierType {
    let ty = match lit {
        Literal::Int(_) => Type::Int,
        Literal::Double(_) => Type::Double,
        Literal::Char(_) => Type::Char,
        Literal::String(_) => Type::Pointer(Box::new(Type::Char)),
    };
    QualifierType {
        ty,
        is_const: false,
        is_unsigned: false,
    }
}

fn unknown_type() -> QualifierType {
    QualifierType {
        ty: Type::Void,
        is_const: false,
        is_unsigned: false,
    }
}

fn size_type() -> QualifierType {
    QualifierType {
        ty: Type::Long,
        is_const: false,
        is_unsigned: true,
    }
}

fn int_type() -> QualifierType {
    QualifierType {
        ty: Type::Int,
        is_const: false,
        is_unsigned: false,
    }
}

fn is_string_like(ty: &Type) -> bool {
    matches!(ty, Type::Pointer(inner) if matches!(&**inner, Type::Char | Type::Void))
}

// ── Type helpers ────────────────────────────────────────────────────────────

/// Tipo de um valor quando usado em expressão: um array vira ponteiro para o
/// primeiro elemento.
fn decay(ty: &Type) -> Type {
    match ty {
        Type::Array(inner, _) => Type::Pointer(inner.clone()),
        other => other.clone(),
    }
}

/// `const T` impede a escrita, mas `const T *p` só protege o que `p` aponta.
fn is_read_only(qty: &QualifierType) -> bool {
    fn holds_pointer(ty: &Type) -> bool {
        match ty {
            Type::Pointer(_) => true,
            Type::Array(inner, _) => holds_pointer(inner),
            _ => false,
        }
    }
    qty.is_const && !holds_pointer(&qty.ty)
}

/// Constante de ponteiro nulo: `0` ou `(void*)0`.
fn is_null_constant(expr: &Expr) -> bool {
    match expr {
        Expr::Literal(Literal::Int(0), _) => true,
        Expr::Cast(qty, inner, _) => {
            matches!(&qty.ty, Type::Pointer(p) if **p == Type::Void) && is_null_constant(inner)
        }
        _ => false,
    }
}

/// `target = value` é válido? Considera decaimento de array e ponteiro nulo.
fn assignable(target: &Type, value: &Expr, found: &Type) -> bool {
    types_compatible_for_assign(target, &decay(found))
        || (matches!(target, Type::Pointer(_)) && is_null_constant(value))
}

fn is_integer(ty: &Type) -> bool {
    matches!(
        ty,
        Type::Int | Type::Long | Type::Short | Type::Char | Type::Bool | Type::Enum(_)
    )
}

/// Retorna `true` se o tipo é numérico (inteiro ou ponto flutuante).
fn is_numeric(ty: &Type) -> bool {
    is_integer(ty) || matches!(ty, Type::Float | Type::Double)
}

/// Retorna `true` se o tipo é ponteiro ou array (array decai para ponteiro em C).
fn is_pointer(ty: &Type) -> bool {
    matches!(ty, Type::Pointer(_) | Type::Array(_, _))
}

/// Retorna `true` se o tipo é escalar (numérico, ponteiro ou enum).
/// Enums são tipos inteiros em C e são válidos como condições.
fn is_scalar(ty: &Type) -> bool {
    is_numeric(ty) || is_pointer(ty)
}

/// Converte `Type` em string legível para mensagens de erro.
fn type_name(ty: &Type) -> String {
    match ty {
        Type::Int => "int".into(),
        Type::Long => "long".into(),
        Type::Short => "short".into(),
        Type::Char => "char".into(),
        Type::Float => "float".into(),
        Type::Double => "double".into(),
        Type::Void => "void".into(),
        Type::Bool => "_Bool".into(),
        Type::Pointer(inner) => format!("{}*", type_name(inner)),
        Type::Array(inner, size) => match size {
            Some(size) => format!("{}[{size}]", type_name(inner)),
            None => format!("{}[]", type_name(inner)),
        },
        Type::Struct(n) => format!("struct {}", n),
        Type::Enum(n) => format!("enum {}", n),
        Type::Alias(n) => n.clone(),
        Type::Function(ret, params) => format!(
            "{}({})",
            type_name(&ret.ty),
            params
                .iter()
                .map(|p| type_name(&p.ty))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

/// Promoção numérica implícita de C: Double > Float > Long > Int > Short/Char.
fn numeric_promotion(a: &Type, b: &Type) -> Type {
    use Type::*;
    match (a, b) {
        (Double, _) | (_, Double) => Double,
        (Float, _) | (_, Float) => Float,
        (Long, _) | (_, Long) => Long,
        _ => Int,
    }
}

/// Verifica se `rhs` é atribuível a uma variável do tipo `lhs`.
///
/// Regras (subconjunto de C):
/// - Tipos iguais → sempre compatível.
/// - Numérico ← Numérico → compatível (coerção implícita).
/// - `T*` ← `T*` (mesmo inner) → compatível.
/// - Qualquer outro par → incompatível.
fn types_compatible_for_assign(lhs: &Type, rhs: &Type) -> bool {
    if lhs == rhs {
        return true;
    }
    if is_numeric(lhs) && is_numeric(rhs) {
        return true;
    }
    if let (Type::Pointer(l_inner), Type::Pointer(r_inner)) = (lhs, rhs) {
        // `void*` converte de e para qualquer ponteiro de dados.
        return l_inner == r_inner || **l_inner == Type::Void || **r_inner == Type::Void;
    }
    false
}

/// Verifica compatibilidade entre os ramos `then`/`else` de um ternário.
///
/// Nota: a regra do null pointer constant (`T* : 0`) exigiria constant folding
/// e está fora do escopo desta verificação.
fn ternary_branches_compatible(a: &Type, b: &Type) -> bool {
    types_compatible_for_assign(a, b)
}

/// Determina o tipo resultante do operador ternário a partir dos tipos dos ramos.
///
/// - Ambos numéricos → promoção numérica dominante (Double > Float > Long > Int).
/// - Demais casos (tipos iguais, ponteiros iguais) → tipo do ramo `then`.
fn ternary_result_type(then_ty: &QualifierType, else_ty: &QualifierType) -> QualifierType {
    let make = |ty: Type| QualifierType {
        ty,
        is_const: false,
        is_unsigned: false,
    };
    if is_numeric(&then_ty.ty) && is_numeric(&else_ty.ty) {
        return make(numeric_promotion(&then_ty.ty, &else_ty.ty));
    }
    then_ty.clone()
}

/// Calcula o tipo resultante de `lhs op rhs`.
///
/// Retorna `Ok(QualifierType)` se a operação é válida ou
/// `Err((expected, found))` com strings de diagnóstico se inválida.
///
/// Regras (subconjunto de C):
/// - `+`, `-`: numérico OP numérico → promoção; ponteiro ± inteiro → ponteiro.
/// - `*`, `/`: numérico OP numérico → promoção.
/// - `%`: **inteiro** OP **inteiro** (float proibido) → promoção.
/// - Bitwise (`&`, `|`, `^`, `<<`, `>>`): **inteiro** OP **inteiro** → promoção.
/// - Relacionais (`==`, `!=`, `<`, `>`, `<=`, `>=`): num↔num ou ptr↔ptr → `Int`.
/// - Lógicos (`&&`, `||`): escalar OP escalar → `Int`.
fn binary_result_type(
    lhs: &Type,
    op: &BinOp,
    rhs: &Type,
) -> Result<QualifierType, (String, String)> {
    let make = |ty: Type| QualifierType {
        ty,
        is_const: false,
        is_unsigned: false,
    };

    match op {
        // ── Adição e Subtração ───────────────────────────────────────────────
        BinOp::Add | BinOp::Sub => {
            // numérico OP numérico → promoção
            if is_numeric(lhs) && is_numeric(rhs) {
                return Ok(make(numeric_promotion(lhs, rhs)));
            }
            // ponteiro ± inteiro → ponteiro (aritmética de ponteiro)
            if is_pointer(lhs) && is_integer(rhs) {
                return Ok(make(lhs.clone()));
            }
            // inteiro + ponteiro → ponteiro (só para Add)
            if is_integer(lhs) && is_pointer(rhs) && matches!(op, BinOp::Add) {
                return Ok(make(rhs.clone()));
            }
            // ponteiro - ponteiro → distância em elementos
            if is_pointer(lhs) && lhs == rhs && matches!(op, BinOp::Sub) {
                return Ok(make(Type::Long));
            }
            Err((
                "numeric or pointer".into(),
                format!("{} op {}", type_name(lhs), type_name(rhs)),
            ))
        }
        // ── Multiplicação e Divisão ──────────────────────────────────────────
        BinOp::Mul | BinOp::Div => {
            if is_numeric(lhs) && is_numeric(rhs) {
                return Ok(make(numeric_promotion(lhs, rhs)));
            }
            Err((
                "numeric".into(),
                format!("{} op {}", type_name(lhs), type_name(rhs)),
            ))
        }
        // ── Módulo ──────────────────────────────────────────────────────────
        BinOp::Mod => {
            if is_integer(lhs) && is_integer(rhs) {
                return Ok(make(numeric_promotion(lhs, rhs)));
            }
            Err((
                "integer".into(),
                format!("{} % {}", type_name(lhs), type_name(rhs)),
            ))
        }
        // ── Bitwise ─────────────────────────────────────────────────────────
        BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor | BinOp::Shl | BinOp::Shr => {
            if is_integer(lhs) && is_integer(rhs) {
                return Ok(make(numeric_promotion(lhs, rhs)));
            }
            Err((
                "integer".into(),
                format!("{} bitop {}", type_name(lhs), type_name(rhs)),
            ))
        }
        // ── Relacionais ─────────────────────────────────────────────────────
        BinOp::Eq | BinOp::Neq | BinOp::Less | BinOp::Greater | BinOp::Leq | BinOp::Geq => {
            let both_numeric = is_numeric(lhs) && is_numeric(rhs);
            let both_pointer = is_pointer(lhs) && is_pointer(rhs);
            if both_numeric || both_pointer || lhs == rhs {
                return Ok(make(Type::Int)); // bool em C é representado como int
            }
            Err((
                "comparable types".into(),
                format!("{} vs {}", type_name(lhs), type_name(rhs)),
            ))
        }
        // ── Lógicos ─────────────────────────────────────────────────────────
        BinOp::And | BinOp::Or => {
            let lhs_scalar = is_numeric(lhs) || is_pointer(lhs);
            let rhs_scalar = is_numeric(rhs) || is_pointer(rhs);
            if lhs_scalar && rhs_scalar {
                return Ok(make(Type::Int));
            }
            Err((
                "scalar".into(),
                format!("{} logical {}", type_name(lhs), type_name(rhs)),
            ))
        }
    }
}
