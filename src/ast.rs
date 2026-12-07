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

pub enum Expr {
    
}

pub struct Arg {
    name: String,
    optional: bool,
    default: Option<Expr>
}

type TopNode = Node<Top>;
pub enum Top {
    Function {
        name: String,
        args: Vec<Arg>,
        body: Vec<Top>
    }
}
