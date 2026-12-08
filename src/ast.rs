use lalrpop_util::lalrpop_mod;


lalrpop_mod!(parser, "parser.rs");

pub fn parse(src: String) -> Vec<TopNode> {
    let parser = parser::StartParser::new();
    parser.parse(&src).unwrap()
}

#[derive(Debug, Clone)]
pub struct Node<T> {
    pub node: T,
    pub span: (usize, usize)
}

type IdentNode = Node<String>;
type StringNode = Node<String>;

#[derive(Debug, Clone)]
pub enum Op {
    Pow, Mul, Div, FloorDiv, Rem, Add, Sub, Concat, LShift, RShift, BAnd, BNor,
    GT, LT, GTE, LTE, NE, Eq, And, Or
}

type ExprNode = Node<Expr>;
type ExprBox = Box<ExprNode>;
#[derive(Debug, Clone)]
pub enum Expr {
    Number(f64),
    String(StringNode),
    Boolean(bool),
    Nil,
    Table(Vec<(ExprNode, ExprNode)>),
    Function {
        args: Vec<ArgNode>,
        ret: Option<ExprBox>,
        body: BlockNode
    },
    Not(ExprBox),
    Len(ExprBox),
    Neg(ExprBox),
    TwoUnitOp{lhs: ExprBox, op: Op, rhs: ExprBox}
}

type ArgNode = Node<Arg>;
#[derive(Debug, Clone)]
pub struct Arg {
    name: IdentNode,
    optional: bool,
    r#type: Option<ExprNode>,
    default: Option<ExprNode>
}

type TopNode = Node<Top>;
#[derive(Debug, Clone)]
pub enum Top {
    Function {
        name: IdentNode,
        args: Vec<ArgNode>,
        ret: Option<ExprNode>,
        body: BlockNode
    },
    Let {
        vars: Vec<(IdentNode, Option<ExprNode>)>,
        values: Vec<ExprNode>
    },
    VarAssign {
        vars: Vec<IdentNode>,
        values: Vec<ExprNode>
    },
    Return {
        values: Vec<ExprNode>
    }
}

pub type Block = Vec<TopNode>;
type BlockNode = Node<Block>;
