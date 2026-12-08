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

type TypeNode = Node<Type>;
type TypeBox = Box<Node<Type>>;
#[derive(Debug, Clone)]
pub enum Type {
    Number,
    String,
    Boolean,
    Nil,
    Function{},
    Table{
        
    },
    Thread,
    Userdata
}

type ExprNode = Node<Expr>;
#[derive(Debug, Clone)]
pub enum Expr {
    
}

type ArgNode = Node<Arg>;
#[derive(Debug, Clone)]
pub struct Arg {
    name: IdentNode,
    optional: bool,
    r#type: Option<TypeNode>,
    default: Option<ExprNode>
}

type TopNode = Node<Top>;
#[derive(Debug, Clone)]
pub enum Top {
    Function {
        name: IdentNode,
        args: Vec<ArgNode>,
        body: BlockNode
    },
    Let {
        vars: Vec<(IdentNode, Option<TypeNode>)>,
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
