mod ast;
mod semantics;
mod ir;

fn main() {
    println!("{:?}", ast::parse("
function b(foo: 0, ...: 0) -> 67 {
    a, b = ...;
    function a() {
        let fuck = true;
        fuck = 1 + 2;
    }
}
const test = {
    a = 0,
    [666] = 2,
    function fuck() {},
    fuck = function() {}
};
let test: 67, k: 67 = [0, 1, 2], lenof -6;
test[0] **= tetst(1, 2);
function c() {}
if 6767 {} else if true {} else {}
while 67 {}
do {} until 67;
do {}
for i, j in pair() {
    fuck();
}
for i = 0 -> 10, 2 {
    fuck:foo(67);
}
".into()).unwrap());
}
