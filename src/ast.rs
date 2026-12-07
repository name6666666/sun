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

type ExprNode = Node<Expr>;
#[derive(Debug, Clone)]
pub enum Expr {
    
}

type ArgNode = Node<Arg>;
#[derive(Debug, Clone)]
pub struct Arg {
    name: String,
    optional: bool,
    default: Option<ExprNode>
}

type TopNode = Node<Top>;
#[derive(Debug, Clone)]
pub enum Top {
    Function {
        name: String,
        args: Vec<ArgNode>,
        body: BlockNode
    }
}

pub type Block = Vec<TopNode>;
type BlockNode = Node<Block>;
