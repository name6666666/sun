mod ast;
mod ir;
mod semantics;

const SAMPLE: &str = "
function b(foo: 0 = 67, ...: 0) -> 67 {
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
let biggest = test[0] if test[0] > test[1] else test[1];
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
";

fn main() {
    let path = "sample.sun";
    match semantics::emit(SAMPLE, path) {
        Ok(out) => {
            println!("========== Lua ==========");
            print!("{}", out.code);
            println!("\n========== 映射表（{} 段）==========", out.map.len());
            println!("{}", out.map_json(SAMPLE));
        }
        Err(e) => eprintln!("{}", e.render(SAMPLE)),
    }
}
