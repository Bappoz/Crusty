use crate::common::ast::{ast::QualifierType, expr::Expr};
use crate::common::errors::error_data::Span;

#[derive(Debug, Clone, PartialEq)]
pub enum Stmt {
    Block(Vec<Stmt>, Span),
    If(Expr, Box<Stmt>, Option<Box<Stmt>>, Span),
    While(Expr, Box<Stmt>, Span),
    For(
        Option<Box<Stmt>>,
        Option<Expr>,
        Option<Expr>,
        Box<Stmt>,
        Span,
    ), // For(Init, Cond, Inc, Body, Span)
    DoWhile(Expr, Box<Stmt>, Span),
    Switch(Expr, Vec<SwitchCase>, Span),
    Break(Span),
    Continue(Span),
    ExprStmt(Expr, Span),
    Return(Option<Expr>, Span),
    VarDecl(QualifierType, String, Option<Expr>, Span),
    /// `int a, *b = 0, c[3];`: várias declarações no mesmo escopo.
    DeclList(Vec<Stmt>, Span),
    /// Variável local `static`: a declaração interna vive o programa todo.
    StaticDecl(Box<Stmt>, Span),
}

#[derive(Debug, Clone, PartialEq)]
pub struct SwitchCase {
    pub label: SwitchLabel,
    pub stmts: Vec<Stmt>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum SwitchLabel {
    Case(Expr),
    Default,
}

impl Stmt {
    pub fn span(&self) -> Span {
        match self {
            Stmt::Block(_, s) => s.clone(),
            Stmt::If(_, _, _, s) => s.clone(),
            Stmt::While(_, _, s) => s.clone(),
            Stmt::For(_, _, _, _, s) => s.clone(),
            Stmt::DoWhile(_, _, s) => s.clone(),
            Stmt::Switch(_, _, s) => s.clone(),
            Stmt::Break(s) => s.clone(),
            Stmt::Continue(s) => s.clone(),
            Stmt::ExprStmt(_, s) => s.clone(),
            Stmt::Return(_, s) => s.clone(),
            Stmt::VarDecl(_, _, _, s) => s.clone(),
            Stmt::DeclList(_, s) => s.clone(),
            Stmt::StaticDecl(_, s) => s.clone(),
        }
    }
}
