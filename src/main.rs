mod ast;

fn main() {
    println!("{:?}", ast::parse("
function b() {
    function a() {}
}
function c() {}
".into()));
}
