mod ast;

fn main() {
    println!("{:?}", ast::parse("
function b() {
    function a() {
        let fuck = true;
        fuck = 1 + 2;
    }
}
function c() {}
".into()));
}
