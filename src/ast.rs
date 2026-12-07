use std::collections::HashMap;
use lalrpop_util::lalrpop_mod;


lalrpop_mod!(parser, "parser.rs");

pub fn parse(src: String) -> Vec<TopNode> {
    let parser = parser::StartParser::new();
    parser.parse(&src).unwrap()
}

type TypeBox = Box<Node<Type>>;
type TypeNode = Node<Type>;
#[derive(Debug)]
pub enum Type {
    IdentType(String),
    Array{inner_t: TypeBox, size: ExprNode},
    Pointer(TypeBox),
    Func{args: Vec<TypeNode>, ret: TypeBox},
    Tuple(Vec<TypeNode>),
}

#[derive(Debug)]
pub enum TwoUnitOp {
    Add, Sub, Mul, Div, Rem, Eq, GT, LT, GTE, LTE, NE, And, Or, RShift, LShift, BAnd, BOr, BXor
}

type ExprBox = Box<Node<Expr>>;
type ExprNode = Node<Expr>;
#[derive(Debug)]
pub enum Expr {
    /* 字面量 */
    Int(String),
    Float(String),
    String(String),
    Bool(bool),
    /* 聚合类型 */
    Array(Vec<ExprNode>),
    Tuple(Vec<ExprNode>),
    Struct{fields: HashMap<String, ExprNode>},
    /* 变量 */
    Var(String),
    /* 编译期表达式 */
    Comptime(ExprBox),
    /* 表达式块 */
    Block{stmts: Vec<StmtNode>, value: ExprBox},
    /* 运算 */
    TwoUnitOp{lhs: ExprBox, op: TwoUnitOp, rhs: ExprBox},
    Not(ExprBox),
    BNot(ExprBox),
    Derefer(ExprBox),
    Address(ExprBox),
    Index{expr: ExprBox, index: ExprBox},
    Call{callable: ExprBox, args: Vec<ExprNode>},
}

type ArgNode = Node<Arg>;
#[derive(Debug)]
pub struct Arg {
    name: String,
    type_: TypeNode,
}

type StmtNode = Node<Stmt>;
#[derive(Debug)]
pub enum Stmt {
    Expr(ExprNode),
    Return(ExprNode),
    Let{mut_: bool, name: String, type_: Option<TypeNode>, value: ExprNode},
}

type TopNode = Node<Top>;
#[derive(Debug)]
pub enum Top {
    Func{
        name: String,
        args: Vec<ArgNode>,
        ret: Option<TypeNode>,
        body: Vec<StmtNode>,
    }
}

#[derive(Debug, Clone)]
pub struct Node<T> {
    pub node: T,
    pub span: (usize, usize)
}
