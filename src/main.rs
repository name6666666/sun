mod ast;

fn main() {
    println!("{:?}", ast::parse("
function b(foo: 0): 67 {
    function a() {
        let fuck = true;
        fuck = 1 + 2;
    }
}
let test = {
    a = 0,
    [666] = 2,
    function fuck() {},
    fuck = function() {}
};
let test, k[0] = [0, 1, 2], 6;
function c() {}
".into()));
}
