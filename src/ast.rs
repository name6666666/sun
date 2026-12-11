use super::solve_str::*;
use lalrpop_util::{ParseError, lalrpop_mod, lexer::Token};

lalrpop_mod!(parser, "parser.rs");

pub fn parse<'input>(
    src: &'input str,
) -> Result<BlockNode, ParseError<usize, Token<'input>, &'static str>> {
    let parser = parser::StartParser::new();
    parser.parse(src)
}

#[derive(Debug, Clone)]
pub struct Node<T> {
    pub node: T,
    pub span: (usize, usize),
}

pub type StringNode = Node<String>;

pub type TypeNode = Node<Type>;
pub type TypeBox = Box<TypeNode>;
#[derive(Debug, Clone)]
pub enum Type {
    Const(ExprBox),
    Number,
    String,
    Boolean,
    Nil,
    Function {
        params: Vec<TypeNode>,
        ret: TypeBox
    },
    Thread,
    Interface(Vec<(TypeNode, TypeNode)>),
    Array(TypeBox),
}

#[derive(Debug, Clone)]
pub enum TwoUnitOp {
    Pow,
    Mul,
    Div,
    FloorDiv,
    Rem,
    Add,
    Sub,
    Concat,
    LShift,
    RShift,
    BAnd,
    BOr,
    BXor,
    GT,
    LT,
    GTE,
    LTE,
    NE,
    Eq,
    And,
    Or,
    In,
    RawEq,
    RawIn,
    Isof,
}

pub type ExprNode = Node<Expr>;
pub type ExprBox = Box<ExprNode>;
#[derive(Debug, Clone)]
pub enum Expr {
    Number(String),
    String(String),
    Boolean(bool),
    Nil,
    Table(Vec<(ExprNode, ExprNode)>),
    Array(Vec<ExprNode>),
    Function {
        args: Vec<ArgNode>,
        ret: Option<TypeNode>,
        body: BlockNode,
    },
    BNot(ExprBox),
    Not(ExprBox),
    Len(ExprBox),
    RawLen(ExprBox),
    Neg(ExprBox),
    TwoUnitOp {
        lhs: ExprBox,
        op: TwoUnitOp,
        rhs: ExprBox,
    },
    Index {
        target: ExprBox,
        index: ExprBox,
    },
    Call {
        target: ExprBox,
        args: Vec<ExprNode>,
    },
    Var(String),
    Vararg,
    MethodCall {
        target: ExprBox,
        name: StringNode,
        args: Vec<ExprNode>,
    },
    Bind {
        target: ExprBox,
        name: StringNode,
    },
    IfExpr {
        cond: ExprBox,
        then: ExprBox,
        otherwise: ExprBox,
    },
    Tmpl {
        former: Vec<(StringNode, ExprNode)>,
        last: StringNode,
    },
    Err(String),
    Iife(BlockNode),
}

impl Expr {
    fn solve_single_str(s: &str) -> Self {
        solve_str(inner(s, 1))
    }
    fn solve_r_single_str(s: &str) -> Self {
        solve_r_str(inner(s, 1), '\'')
    }
    fn solve_double_str(s: &str) -> Self {
        solve_str(inner(s, 1))
    }
    fn solve_r_double_str(s: &str) -> Self {
        solve_r_str(inner(s, 1), '"')
    }
}

pub type ArgNode = Node<Arg>;
#[derive(Debug, Clone)]
pub enum Arg {
    Normal {
        name: StringNode,
        optional: bool,
        r#type: Option<TypeNode>,
        default: Option<ExprNode>,
    },
    Vararg {
        r#type: Option<TypeNode>,
    },
}

pub type AssignTargetNode = Node<AssignTarget>;
#[derive(Debug, Clone)]
pub enum AssignTarget {
    Var(String),
    Index { target: ExprNode, index: ExprNode },
}

pub type AttrNode = Node<Attr>;
#[derive(Debug, Clone)]
pub enum Attr {
    Const,
    Defer,
}

pub type AssignOpNode = Node<AssignOp>;
#[derive(Debug, Clone)]
pub enum AssignOp {
    Pow,
    Mul,
    Div,
    FloorDiv,
    Rem,
    Add,
    Sub,
    Concat,
    LShift,
    RShift,
    BAnd,
    BOr,
    BXor,
    And,
    Or,
    Common,
}

pub type TopNode = Node<Top>;
pub type TopBox = Box<TopNode>;
#[derive(Debug, Clone)]
pub enum Top {
    Function {
        decorators: Vec<ExprNode>,
        name: StringNode,
        args: Vec<ArgNode>,
        ret: Option<TypeNode>,
        body: BlockNode,
    },
    Let {
        vars: Vec<(Option<AttrNode>, StringNode, Option<TypeNode>)>,
        values: Option<Vec<ExprNode>>,
    },
    Assign {
        targets: Vec<AssignTargetNode>,
        op: AssignOpNode,
        values: Vec<ExprNode>,
    },
    Return {
        values: Vec<ExprNode>,
    },
    Break(Option<StringNode>),
    Continue(Option<StringNode>),
    Block {
        label: Option<StringNode>,
        body: BlockNode,
    },
    If {
        cond: ExprNode,
        body: BlockNode,
        r#else: Option<TopBox>,
    },
    While {
        label: Option<StringNode>,
        cond: ExprNode,
        body: BlockNode,
    },
    RepeatUntil {
        label: Option<StringNode>,
        body: BlockNode,
        cond: ExprNode,
    },
    ForIn {
        label: Option<StringNode>,
        vars: Vec<(StringNode, Option<TypeNode>)>,
        values: Vec<ExprNode>,
        body: BlockNode,
    },
    For {
        label: Option<StringNode>,
        var: StringNode,
        start: ExprNode,
        end: ExprNode,
        step: Option<ExprNode>,
        body: BlockNode,
    },
    Call {
        target: ExprNode,
        args: Vec<ExprNode>,
    },
    MethodCall {
        target: ExprNode,
        name: StringNode,
        args: Vec<ExprNode>,
    },
    Try {
        try_body: BlockNode,
        catch: StringNode,
        by: Option<ExprNode>,
        catch_body: BlockNode,
    },
    Throw {
        value: ExprNode,
        offset: Option<ExprNode>,
    },
    Import {
        path: Vec<StringNode>,
        r#as: Option<StringNode>,
        items: Option<Vec<(StringNode, Option<StringNode>)>>,
    },
    Class {
        decorators: Vec<ExprNode>,
        name: StringNode,
        extends: Option<ExprNode>,
        members: Vec<MemberNode>,
    },
    Enum {
        name: StringNode,
        members: Vec<(StringNode, Option<StringNode>)>,
    },
    Match {
        target: ExprNode,
        branches: Vec<(PatternNode, Option<ExprNode>, BlockNode)>,
        r#else: Option<TopBox>,
    },
    MatchBy {
        target: Option<ExprNode>,
        by: ExprNode,
        branches: Vec<(ExprNode, Option<ExprNode>, BlockNode)>,
        r#else: Option<TopBox>,
    },
}

pub type PatternNode = Node<Pattern>;
#[derive(Debug, Clone)]
pub enum Pattern {
    Table(Vec<(ExprNode, StringNode)>),
    Array(Vec<StringNode>),
    Var(String),
    Eq(Expr),
    Isof(Expr),
    RawEq(Expr),
}

pub type MemberNode = Node<Member>;
#[derive(Debug, Clone)]
pub enum Member {
    Method {
        decorators: Vec<ExprNode>,
        is_static: bool,
        name: StringNode,
        args: Vec<ArgNode>,
        ret: Option<TypeNode>,
        body: BlockNode,
    },
    Attr {
        is_static: bool,
        var: StringNode,
        r#type: Option<TypeNode>,
        value: Option<ExprNode>,
    },
}

pub type Block = Vec<TopNode>;
pub type BlockNode = Node<Block>;
