//! 降级的回归测试：每条都从 Sun 源码出发，断言生成出来的 Lua 长什么样。

use super::*;

fn lua(src: &str) -> String {
    match emit(src, "") {
        Ok(out) => out.code,
        Err(e) => panic!("本该成功却报错：{} —— {}", e, src),
    }
}

fn err(src: &str) -> String {
    match emit(src, "") {
        Ok(out) => panic!("本该报错却成功了：\n{}\n源码：{}", out.code, src),
        Err(e) => e.message().to_string(),
    }
}

fn lua_no_attrs(src: &str) -> String {
    match emit_with(src, "", &Options::without_var_attrs()) {
        Ok(out) => out.code,
        Err(e) => panic!("本该成功却报错：{} —— {}", e, src),
    }
}

fn err_no_attrs(src: &str) -> String {
    match emit_with(src, "", &Options::without_var_attrs()) {
        Ok(out) => panic!("本该报错却成功了：\n{}\n源码：{}", out.code, src),
        Err(e) => e.message().to_string(),
    }
}

// ---------------------------------------------------------------------------
// 声明与赋值
// ---------------------------------------------------------------------------

#[test]
fn let_becomes_local() {
    assert_eq!(lua("let x = 1;"), "local x = 1\n");
    assert_eq!(lua("let a, b = 1, 2;"), "local a, b = 1, 2\n");
    // 类型注解的解析还没实现（`Type` 是空语法），暂时没有 `let x: T = 1` 的用例
}

#[test]
fn local_attributes() {
    assert_eq!(lua("let const x = 1;"), "local x <const> = 1\n");
    assert_eq!(lua("let defer f = open();"), "local f <close> = open()\n");
}

#[test]
fn const_degrades_to_compile_time_check() {
    // 属性关掉：不发射 `<const>`，靠降级期的作用域记录拦赋值
    assert_eq!(lua_no_attrs("let const x = 1;"), "local x = 1\n");
    assert!(err_no_attrs("let const x = 1; x = 2;").contains("const"));
    assert!(err_no_attrs("let const x = 1; x += 1;").contains("const"));
    // 闭包里改外层 `const`：Lua 里也是非法的
    assert!(err_no_attrs("let const x = 1; f = function() { x = 2; };").contains("const"));
    // 属性开着的时候照样拦（报错比 Lua 的 load 错误多带 Sun 的行列）
    assert!(err("let const x = 1; x = 2;").contains("const"));
}

#[test]
fn const_check_respects_shadowing() {
    // 内层重新声明成普通局部变量：合法
    assert!(lua_no_attrs("let const x = 1; do { let x = 2; x = 3; }").contains("local x = 2"));
    // 形参遮蔽外层 `const`：合法
    lua_no_attrs("let const x = 1; function f(x) { x = 2; }");
    // 循环变量同理
    lua_no_attrs("let const i = 1; for i = 0 -> 3 { i = 2; }");
    // 局部函数也是一次声明，同样遮蔽外层 `const`
    lua_no_attrs("let const f = 1; function f() {} f = 2;");
    // 没声明过的名字是全局，不归 `const` 管
    lua_no_attrs("x = 1;");
}

#[test]
fn defer_needs_var_attrs() {
    let msg = err_no_attrs("let defer f = open();");
    assert!(
        msg.contains("defer") && msg.contains("变量属性"),
        "实际消息：{}",
        msg
    );
    // `const` 不受影响，只是降级
    assert_eq!(lua_no_attrs("let const x = 1;"), "local x = 1\n");
}

#[test]
fn declaration_without_initializer() {
    // `let x;` → `local x`（值为 nil）
    assert_eq!(lua("let x;"), "local x\n");
    assert_eq!(lua("let a, b;"), "local a, b\n");
    // 声明和赋值可以分开
    assert_eq!(lua("let x; x = 1;"), "local x\nx = 1\n");
    // `const` 不给初值也合法（Lua 允许 `local x <const>`，只是永远 nil）
    assert_eq!(lua("let const x;"), "local x <const>\n");
    assert_eq!(lua_no_attrs("let const x;"), "local x\n");
    assert!(err_no_attrs("let const x; x = 1;").contains("const"));
    // `defer` 不行：没有可关闭的东西
    assert!(err("let defer f;").contains("defer"));
}

#[test]
fn in_is_a_membership_test() {
    // `x in t` → `t[x] ~= nil`
    assert_eq!(lua("let r = k in t;"), "local r = t[k] ~= nil\n");
    // 和比较运算符同级、左结合
    assert_eq!(
        lua("let r = k in t == true;"),
        "local r = t[k] ~= nil == true\n"
    );
    // 链式：`a in b in c` = `(a in b) in c`
    assert_eq!(
        lua("let r = a in b in c;"),
        "local r = c[b[a] ~= nil] ~= nil\n"
    );
    assert_eq!(
        lua("if k in t { print(1); }"),
        "if t[k] ~= nil then\n    print(1)\nend\n"
    );
    // 数组字面量是 1 基：`[10, 20]` 的 1 号就是第一个元素
    // （表构造当左操作数时 printer 会自动补括号：`{...}[1]` 在 Lua 里是语法错误）
    assert_eq!(
        lua("let r = 1 in [10, 20];"),
        "local r = _G.setmetatable({[1] = 10, [2] = 20, __sun_len = 2}, _G._SunArray)[1] ~= nil\n"
    );
}

#[test]
fn in_runs() {
    let src = r#"
let t = [10, 20];
print(1 in t, 2 in t, 3 in t);
let u = {a = 1};
print("a" in u, "b" in u);
"#;
    if let Some(out) = run(src) {
        assert_eq!(out, "true\ttrue\tfalse\ntrue\tfalse");
    }
}

// ---------------------------------------------------------------------------
// 原始操作（`raw`）：全部绕过元方法
// ---------------------------------------------------------------------------

/// `raw ==` → `_G.rawequal(a, b)`：比较原值，不看 `__eq`。
#[test]
fn raw_equality_bypasses_eq() {
    assert_eq!(lua("let r = a raw == b;"), "local r = _G.rawequal(a, b)\n");
    // 和 `==` 同一层、左结合：`a raw == b == c` 是 `(a raw == b) == c`
    assert_eq!(
        lua("let r = a raw == b == c;"),
        "local r = _G.rawequal(a, b) == c\n"
    );
    let src = r#"
let mt = {__eq = function (x, y) { return true; }};
let p = setmetatable({}, mt);
let q = setmetatable({}, mt);
print(p == q, p raw == q);
"#;
    if let Some(out) = run(src) {
        assert_eq!(out, "true\tfalse");
    }
}

/// `raw in` → `_G.rawget(t, k) ~= nil`：只看表里真有的键，不看 `__index`。
#[test]
fn raw_in_bypasses_index() {
    assert_eq!(
        lua("let r = k raw in t;"),
        "local r = _G.rawget(t, k) ~= nil\n"
    );
    let src = r#"
let base = {greet = "hi"};
let t = setmetatable({}, {__index = base});
print("greet" in t, "greet" raw in t);
"#;
    if let Some(out) = run(src) {
        assert_eq!(out, "true\tfalse");
    }
}

/// `raw oneofnonnegativeintborderorstrlenof` → `_G.rawlen(x)`：不看 `__len`。
///
/// 目标没有 `rawlen`（5.1 / LuaJIT）时加 `--no-rawlen`，降级成 `#x`——两边都只在
/// 编译期选，生成代码里不出现任何运行时兜底。
#[test]
fn raw_len_lowers_to_rawlen() {
    assert_eq!(
        lua("let n = raw oneofnonnegativeintborderorstrlenof s;"),
        "local n = _G.rawlen(s)\n"
    );
    // 生成代码只有这一句：不注入任何运行时支持段
    assert_eq!(
        emit(
            "let n = raw oneofnonnegativeintborderorstrlenof \"ab\";",
            "",
        )
        .unwrap()
        .code,
        "local n = _G.rawlen(\"ab\")\n"
    );
    // 真编译（有 path）时多的是 `_SunArray` + `_sun` 两段，没有 `_SunRawLen`
    let used = emit(
        "let n = raw oneofnonnegativeintborderorstrlenof \"ab\";",
        "test.sun",
    )
    .unwrap()
    .code;
    assert!(!used.contains("_SunRawLen"));
}

/// `--no-rawlen`：降级成 `#x`，不注入兜底，能在 LuaJIT 上跑。
#[test]
fn raw_len_can_target_runtimes_without_rawlen() {
    let code = emit_with(
        "let n = raw oneofnonnegativeintborderorstrlenof s;",
        "",
        &Options::without_rawlen(),
    )
    .unwrap()
    .code;
    assert_eq!(code, "local n = #s\n");

    // LuaJIT 没有 rawlen，这条只有走 `#` 才跑得起来
    let out = emit_with(
        r#"print(raw oneofnonnegativeintborderorstrlenof "abcdef");"#,
        "test.sun",
        &Options::without_rawlen(),
    )
    .unwrap()
    .code;
    assert!(!out.contains("rawlen"));
    if let Some(r) = luajit(&out) {
        assert!(
            r.status.success(),
            "生成的 Lua 跑挂了：\n{}\n--- stderr ---\n{}",
            out,
            String::from_utf8_lossy(&r.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&r.stdout).trim(), "6");
    }
}

/// `raw` 现在是关键字，不能再当标识符（和 `in` / `do` 一样）。
#[test]
fn raw_is_a_keyword() {
    assert!(err("let raw = 1;").contains("raw"));
}

// ---------------------------------------------------------------------------
// `isof`：靠元表链判断「属于哪个类」
// ---------------------------------------------------------------------------

/// `a isof C` → `_G._SunIsof(a, C)`。
///
/// Lua 没有「属于某类」的运算符，元方法也帮不上忙（`__eq` 只管两个值比较，
/// 拿不到类），所以只能落成函数调用——`_SunIsof` 由 `build.rs` 压成一行注入。
#[test]
fn isof_lowers_to_a_runtime_call() {
    assert_eq!(lua("let r = a isof C;"), "local r = _G._SunIsof(a, C)\n");
    // 和比较运算符同级，但取反要比它松（`!` 套在外面），所以要括号
    assert_eq!(
        lua("let r = !(a isof B);"),
        "local r = not _G._SunIsof(a, B)\n"
    );
    // 右操作数是任意表达式（括号只是语法上的分组，IR 里没有 Paren 节点）
    assert_eq!(
        lua("let r = a isof (b || c);"),
        "local r = _G._SunIsof(a, b or c)\n"
    );
    // 和 `&&` 混用：调用自身是原子的，不用括号
    assert_eq!(
        lua("let r = a isof B && c;"),
        "local r = _G._SunIsof(a, B) and c\n"
    );
    // 不是标识符，是关键字：不能拿来当变量名
    assert!(err("let isof = 1;").contains("isof"));
}

/// 真跑一遍：继承链、非表值、`nil` 右操作数。
#[test]
fn isof_follows_the_class_chain() {
    let src = r#"
class Animal {
    init(n) { self.name = n; }
}
class Dog extends Animal {
}
let a = Animal.new("cat");
let d = Dog.new("rex");
print(a isof Animal, d isof Animal, d isof Dog, a isof Dog);
print(42 isof Animal, nil isof Animal, "s" isof Animal);
"#;
    if let Some(out) = run(src) {
        assert_eq!(out, "true\ttrue\ttrue\tfalse\nfalse\tfalse\tfalse");
    }
}

// ---------------------------------------------------------------------------
// match / 表字面量简写
// ---------------------------------------------------------------------------

/// 目标只求值**一次**，分支展开成**一条** `if / elseif` 链，整体包在 `do` 里。
/// 没有 `else` 了：兜底是变量模式（这里 `x`），展开成 `elseif true`。
#[test]
fn match_evaluates_the_target_once() {
    let out = lua(
        "let r = 1;\nmatch r {\n    == 1 { print(1); }\n    x { print(0); }\n}\n",
    );
    assert!(out.contains("local __sun_internal_match0 = r"), "{out}");
    // 一条链：`if` + `elseif`，没有「已匹配」标志、没有第二条独立 if
    assert!(out.contains("if __sun_internal_match0 == 1 then"), "{out}");
    assert!(out.contains("elseif true then"), "{out}");
    assert!(!out.contains("matched"), "{out}");
    assert_eq!(out.matches("\n    if ").count(), 1, "{out}");
    // 兜底分支把整个目标绑给 `x`
    assert!(out.contains("local x = __sun_internal_match0"), "{out}");
}

/// 表模式是**子集匹配**：模式里的键必须都在，目标多出来的键不影响
/// （和 Python 的 mapping pattern 一致）。
#[test]
fn match_table_pattern_is_a_subset_match() {
    let src = r#"
let t = { a = 1, b = 2, c = 3 };
match t {
    { a, b } { print("hit", a, b); }
    other { print("miss"); }
}
match t {
    { a, z } { print("wrong"); }
    other { print("miss"); }
}
"#;
    if let Some(out) = run(src) {
        assert_eq!(out, "hit\t1\t2\nmiss");
    }
}

/// 计算键 `[expr] = 名` 和 `名 = 绑定名` 两种写法都要能取值。
#[test]
fn match_table_pattern_handles_computed_keys_and_renames() {
    let src = r#"
let t = { a = 1, b = 2 };
let key = "b";
match t {
    { a = first, [key] = second } { print(first, second); }
    other { print("miss"); }
}
"#;
    if let Some(out) = run(src) {
        assert_eq!(out, "1\t2");
    }
}

/// 数组模式按位置绑定（1 基），元素比模式多不影响匹配。
#[test]
fn match_array_pattern_binds_zero_based_positions() {
    let src = r#"
let arr = [10, 20, 30];
match arr {
    [x, y] { print(x, y); }
    other { print("miss"); }
}
"#;
    if let Some(out) = run(src) {
        assert_eq!(out, "10\t20");
    }
}

/// 数组模式**只认 `_SunArray` 实例**：长得一样的普通表不算数组。
#[test]
fn match_array_pattern_requires_a_sun_array() {
    let src = r#"
let arr = [10, 20];
let plain = { [1] = 10, [2] = 20, __sun_len = 2 };
match plain {
    [x, y] { print("plain-as-array", x, y); }
    other { print("plain", type(other)); }
}
match arr {
    [x, y] { print("array", x, y); }
    other { print("not-array"); }
}
"#;
    if let Some(out) = run(src) {
        assert_eq!(out, "plain\ttable\narray\t10\t20");
    }
}

/// 表模式前面有 `type` 守卫：拿数字进来只是不匹配，不会崩在 `rawget` 上。
#[test]
fn match_guards_table_patterns_against_non_tables() {
    let src = r#"
match 42 {
    { a } { print("table"); }
    [x] { print("array"); }
    == 42 { print("number"); }
    other { print("miss"); }
}
"#;
    if let Some(out) = run(src) {
        assert_eq!(out, "number");
    }
}

/// `isof 类` 模式走 `_SunIsof`，子类实例对父类也成立。
#[test]
fn match_isof_pattern_uses_the_class_chain() {
    let src = r#"
class Animal { }
class Dog extends Animal { }
let d = Dog.new();
match d {
    isof Dog { print("dog"); }
    isof Animal { print("animal"); }
    other { print("miss"); }
}
match d {
    isof Animal { print("animal"); }
    other { print("miss"); }
}
"#;
    if let Some(out) = run(src) {
        assert_eq!(out, "dog\nanimal");
    }
}

/// 分支里的 `return` 作用于**外层函数**（分支体没被包进闭包）。
#[test]
fn match_return_escapes_the_enclosing_function() {
    let src = r#"
function pick(v) {
    match v {
        == 1 { return "one"; }
        == 2 { return "two"; }
    }
    return "other";
}
print(pick(1), pick(2), pick(3));
"#;
    if let Some(out) = run(src) {
        assert_eq!(out, "one\ttwo\tother");
    }
}

/// 带副作用的目标表达式只跑一次，后面的模式不会各自再求值。
#[test]
fn match_target_runs_once_even_with_several_branches() {
    let src = r#"
let n = 0;
function bump() { n += 1; return { k = 1 }; }
match bump() {
    { x } { print("first"); }
    { k } { print("second"); }
    other { print("miss"); }
}
print(n);
"#;
    if let Some(out) = run(src) {
        assert_eq!(out, "second\n1");
    }
}

/// 守卫在**绑定之后**求值：`{ a } if a > 1` 里的 `a` 就是模式绑定的那个。
#[test]
fn match_guard_can_see_the_bindings() {
    let src = r#"
let t = { a = 1, b = 7 };
match t {
    { a } if a > 5 { print("big", a); }
    { a } { print("small", a); }
    other { print("miss"); }
}
match t {
    { b } if b > 5 { print("b-big", b); }
    other { print("miss"); }
}
"#;
    if let Some(out) = run(src) {
        assert_eq!(out, "small\t1\nb-big\t7");
    }
}

/// 变量模式无条件匹配并绑定整个目标；放在最后就是兜底。
#[test]
fn match_var_pattern_binds_the_target() {
    let src = r#"
let v = "hello";
match v {
    == "bye" { print("bye"); }
    x { print("captured", x); }
}
match 3 {
    n if n > 10 { print("big"); }
    n { print("any", n); }
}
"#;
    if let Some(out) = run(src) {
        assert_eq!(out, "captured\thello\nany\t3");
    }
}

/// 守卫并进**同一条条件**（`elseif` 的条件里没法声明 `local`，所以守卫里的绑定名
/// 直接换成取值表达式），守卫不成立自然落到下一条分支；分支体里的绑定照旧落成
/// `local`，对分支体可见。
#[test]
fn match_guard_joins_the_chain_condition() {
    let out = lua("match 1 {\n    n if n > 0 { print(n); }\n}\n");
    // 变量模式的绑定就是目标本身，守卫里的 `n` 直接换成它（恒真的 `true` 被折掉）
    assert!(out.contains("if __sun_internal_match0 > 0 then"), "{out}");
    assert!(out.contains("local n = __sun_internal_match0"), "{out}");
    assert!(out.contains("print(n)"), "{out}");
    // 守卫失败继续试下一条：表模式的守卫引用 `rawget` 取值
    let out = lua("match t { { hp } if hp > 0 { p(); } } else { q(); }");
    assert!(out.contains(r#"_G.rawget(__sun_internal_match0, "hp") > 0 then"#), "{out}");
}

/// 同一个模式里绑两个同名变量是笔误，编译期直接拒绝。
#[test]
fn match_rejects_duplicate_bindings() {
    assert!(err("match 1 { { a, b = a } { print(a); } }").contains("两次"));
}

/// 空 `match` 一条分支也不生成——目标都不求值，整条语句凭空消失。
#[test]
fn empty_match_compiles_to_nothing() {
    assert_eq!(lua("match 1 { }"), "");
    assert_eq!(lua("let x = 1;\nmatch x { }\nprint(x);"), "local x = 1\nprint(x)\n");
    // 分支表可能整张被条件编译掉，所以 `match` 本身不该因为「空了」报错
    assert_eq!(lua("function f() {\n    match 1 { }\n    return 2;\n}"), "local function f()\n    return 2\nend\n");
}

// ---------------------------------------------------------------------------
// bind（`obj:名字`，不带括号）/ `match … by … else`
// ---------------------------------------------------------------------------

/// `obj:名字` 是「把 `obj` 固定成 `self` 的闭包」，不是方法调用。
///
/// 生成形状刻意多包一层立即调用的函数：接收者**只求值一次**，放进参数里被内层
/// 闭包捕获。内层是变参 + `return`，参数和多返回值都原样透传。
#[test]
fn bind_lowers_to_a_captured_closure() {
    let out = lua("let f = a:len;");
    assert!(
        out.contains("local f = (function(__sun_internal_bind)"),
        "{out}"
    );
    assert!(out.contains("return function(...)"), "{out}");
    assert!(
        out.contains("return __sun_internal_bind:len(...)"),
        "{out}"
    );
    // 立即调用，只传一个参数：被绑的那个值
    assert!(out.contains("end)(a)"), "{out}");
    // 方法名不做校验，调用时才查表——这里也不能把 `a:len` 当成方法调用展开
    assert!(!out.contains("a:len("), "{out}");
}

/// 接收者求值一次、参数透传、多返回值透传。
#[test]
fn bind_captures_the_receiver_once_and_forwards_arguments() {
    let src = r#"
class Box {
    n = 0;
    push(v) { self.n += v; return self.n; }
    pair() { return self.n, self.n + 1; }
}
let calls = 0;
function make() { calls += 1; return Box.new(); }
let box = make();
let push = box:push;
let pair = box:pair;
print(calls);
print(push(1), push(2));
let a, b = pair();
print(a, b);
"#;
    if let Some(out) = run(src) {
        // 用了三次闭包，接收者只求值过一次；`pair` 的两个返回值都传了出来
        assert_eq!(out, "1\n1\t3\n3\t4");
    }
}

/// 名字在**调用时**才查表，所以绑好之后再换掉方法也认（和 `obj:名字(...)` 一致）。
#[test]
fn bind_looks_the_method_up_at_call_time() {
    let src = r#"
class Box {
    len() { return 1; }
}
let b = Box.new();
let f = b:len;
b.len = function(self) { return 2; };
print(f());
"#;
    if let Some(out) = run(src) {
        assert_eq!(out, "2");
    }
}

/// `match 目标 by 函数`：判定条件换成 `函数(目标, 分支值)`，分支和 `else`
/// 一起收进**同一条** `if / elseif / else` 链。
#[test]
fn match_by_calls_the_custom_matcher() {
    let out = lua(
        "match 10 by near {\n    9 { print(1); }\n    42 if ok { print(2); }\n} else {\n    print(0);\n}\n",
    );
    assert!(out.contains("local __sun_internal_match0 = 10"), "{out}");
    assert!(out.contains("local __sun_internal_by0 = near"), "{out}");
    // 参数顺序是 `(目标, 分支值)`
    assert!(
        out.contains("if __sun_internal_by0(__sun_internal_match0, 9) then"),
        "{out}"
    );
    // 守卫接在匹配结果后面，同一条条件
    assert!(
        out.contains("elseif __sun_internal_by0(__sun_internal_match0, 42) and ok then"),
        "{out}"
    );
    // else 就是链尾
    assert!(out.contains("else\n        print(0)"), "{out}");
    assert!(!out.contains("matched"), "{out}");
}


/// 一整个串摊平成一条 `if` 链，所以**只可能跑一个分支**：哪怕两条分支的条件
/// 都成立，第二条也进不去。
#[test]
fn an_elseable_chain_runs_at_most_one_branch() {
    let src = r#"
let n = 1;
match n {
    == 1 { print("a"); }
    == 1 { print("b"); }
    x { print("c"); }
}
print("done");
"#;
    if let Some(out) = run(src) {
        assert_eq!(out, "a\ndone");
    }

    // 守卫失败继续试下一条（这是 `elseif` 的自然行为，不是「放弃整个 match」）
    let src = r#"
let n = 1;
match n {
    == 1 if false { print("a"); }
    == 1 { print("b"); }
    x { print("c"); }
}
"#;
    if let Some(out) = run(src) {
        assert_eq!(out, "b");
    }
}


/// 分支值是调用的**最后一个**实参：多返回值会被摊成多个实参，得先加括号截住。
#[test]
fn match_by_truncates_a_multi_value_branch() {
    let out = lua("match 10 by f { pair() { p(); } }");
    assert!(out.contains("__sun_internal_by0(__sun_internal_match0, (pair()))"), "{out}");
    let out = lua("match by f { pair() { p(); } }");
    assert!(out.contains("__sun_internal_by0((pair()))"), "{out}");
}

/// `match by` 省略目标时，函数只收到分支值；分支值照旧懒求值（命中后不再求）。
#[test]
fn match_by_without_target_is_lazy_too() {
    let src = r#"
let evals = 0;
function probe() { evals += 1; return 1; }
function positive(v) { return v > 0; }
match by positive {
    1 { print("one"); }
    probe() { print("never"); }
}
print(evals);
"#;
    if let Some(out) = run(src) {
        assert_eq!(out, "one\n0");
    }
}

/// 目标可以省略：`match by 函数 { … }` 里函数只收**一个**参数（分支值）。
#[test]
fn match_by_without_a_target_passes_one_argument() {
    let out = lua("match by f { 1 { p(); } 2 { q(); } }");
    assert!(out.contains("if __sun_internal_by0(1) then"), "{out}");
    assert!(out.contains("elseif __sun_internal_by0(2) then"), "{out}");
    // 没有目标就不用存目标，链前只有那个函数
    assert!(!out.contains("__sun_internal_match0"), "{out}");

    let src = r#"
let positive = function(v) { return v > 0; };
match by positive {
    1 { print("one"); }
    -1 { print("minus"); }
}
"#;
    if let Some(out) = run(src) {
        assert_eq!(out, "one");
    }
}

/// 一条分支命中后，后面的分支连带它们的值和守卫都不再求值
/// （`and` 短路，所以分支值天生是懒的）。
#[test]
fn match_by_evaluates_each_part_once_and_lazily() {
    let src = r#"
let evals = 0;
function subject() { evals += 1; return 0; }
function matcher(v, target) { evals += 1; return true; }
function probe() { evals += 1; return 1; }
match subject() by matcher {
    probe() { print("first"); }
    probe() { print("second"); }
}
print(evals);
"#;
    if let Some(out) = run(src) {
        // 目标 1 次 + 函数 1 次 + 第一条分支的值 1 次；第二条分支整个短路
        assert_eq!(out, "first\n3");
    }
}

/// 守卫可以否掉一次「函数说命中」的分支，落到下一条。
#[test]
fn match_by_guard_can_veto_a_hit() {
    let src = r#"
function eq(v, target) { return v == target; }
match 5 by eq {
    5 if false { print("denied"); }
    5 { print("ok"); }
} else { print("none"); }
"#;
    if let Some(out) = run(src) {
        assert_eq!(out, "ok");
    }
}

/// 一条都没中（或者干脆没有分支）时走 `else`。
#[test]
fn match_by_else_catches_everything_else() {
    let src = r#"
function eq(v, target) { return v == target; }
match 5 by eq {
    6 { print("six"); }
} else { print("none"); }
match 5 by eq {
    } else { print("bare"); }
"#;
    if let Some(out) = run(src) {
        assert_eq!(out, "none\nbare");
    }
}

/// 没有分支也没有 `else`：整条语句凭空消失，目标和函数都不求值。
#[test]
fn empty_match_by_compiles_to_nothing() {
    assert_eq!(lua("match 1 by f { }"), "");
    assert_eq!(
        lua("let x = 1;\nmatch x by f { }\nprint(x);"),
        "local x = 1\nprint(x)\n"
    );
}

#[test]
fn table_literal_shorthand_expands_to_key_value() {
    assert_eq!(
        lua("let x = 1;\nlet t = { x, y = 2 };"),
        "local x = 1\nlocal t = {x = x, y = 2}\n"
    );
}

#[test]
fn plain_assign() {
    assert_eq!(lua("x = 1;"), "x = 1\n");
    assert_eq!(lua("a, b = b, a;"), "a, b = b, a\n");
    assert_eq!(lua("t.x = 1;"), "t.x = 1\n");
}

#[test]
fn compound_assign_is_expanded() {
    assert_eq!(lua("x += 1;"), "x = x + 1\n");
    assert_eq!(lua("x -= 1;"), "x = x - 1\n");
    assert_eq!(lua("x *= 2;"), "x = x * 2\n");
    assert_eq!(lua("t[0] **= 2;"), "t[0] = t[0] ^ 2\n");
    assert_eq!(lua("s ..= 1;"), "s = s .. 1\n");
    assert_eq!(lua("x &&= y;"), "x = x and y\n");
    assert_eq!(lua("x ||= y;"), "x = x or y\n");
    // 多目标逐个展开
    assert_eq!(lua("a, b += 1, 2;"), "a, b = a + 1, b + 2\n");
}

#[test]
fn compound_assign_needs_matching_counts() {
    assert!(err("a, b += 1;").contains("个数"));
}

// ---------------------------------------------------------------------------
// 控制流
// ---------------------------------------------------------------------------

#[test]
fn if_chain() {
    assert_eq!(lua("if a {}"), "if a then\nend\n");
    // `else if` 摊平成 `elseif`：是**一条** `if`，不是 `else` 里套 `if`
    assert_eq!(
        lua("if a {} else if b {} else {}"),
        "if a then\nelseif b then\nelse\nend\n"
    );
    assert_eq!(
        lua("if a {} else if b {} else if c {} else {}"),
        "if a then\nelseif b then\nelseif c then\nelse\nend\n"
    );
    // 没有收尾的 `else` 就少那一段，链头照样合并
    assert_eq!(
        lua("if a {} else if b {}"),
        "if a then\nelseif b then\nend\n"
    );
}

/// `else` 能嫁给任意一种能接 `else` 的语句：`if` 后面接 `match`、`match` 后面接
/// `if`、再往后随便接。生成的是**一条** `if / elseif / else` 链——`elseif` 只走
/// 第一支成立的，所以「一个串里中多个分支」在结构上就不可能。
#[test]
fn else_grafts_onto_any_elseable() {
    // `match … else if … else { … }`：分支和 `else if` 是同一条链上的 `elseif`
    let out = lua("match a { == 1 { p(); } } else if b { q(); } else { r(); }");
    assert!(out.starts_with("do\n    local __sun_internal_match0 = a\n    if __sun_internal_match0 == 1 then"), "{out}");
    assert!(out.contains("    elseif b then\n        q()\n    else\n        r()\n    end"), "{out}");
    // 整条串只有一个 `if`
    assert_eq!(out.matches("\n    if ").count(), 1, "{out}");
    assert!(!out.contains("matched"), "{out}");

    // `if … else if … else if … else`：一个 `if` + 两个 `elseif`
    let out = lua("if a { } else if b { } else if c { } else { }");
    assert_eq!(
        out,
        "if a then\nelseif b then\nelseif c then\nelse\nend\n"
    );

    // `match by … else if …`：一样并进同一条链
    let out = lua("match a by f { 1 { p(); } } else if b { q(); }");
    assert!(out.contains("if __sun_internal_by0(__sun_internal_match0, 1) then"), "{out}");
    assert!(out.contains("elseif b then"), "{out}");

    // `if … else match …`：`match` 的目标得等前面全不成立才求值（是语句，塞不进
    // `elseif` 的条件），所以落在 `else` 里，但它自己也是一条 `if` 链
    let out = lua("if a { p(); } else match b { == 1 { q(); } } else { r(); }");
    assert!(out.starts_with("if a then\n    p()\nelse\n    do\n"), "{out}");
    assert!(out.contains("local __sun_internal_match0 = b"), "{out}");
    assert!(out.contains("if __sun_internal_match0 == 1 then"), "{out}");
}

/// 「任意匹配」和 `else` 冲突：变量模式无条件成立，`else` 是死代码 → 编译期报错。
#[test]
fn catch_all_pattern_conflicts_with_else() {
    let msg = err("match a { v { p(); } } else { q(); }");
    assert!(msg.contains("永远不会执行") && msg.contains("变量模式"), "{msg}");
    // 带守卫就不是无条件了，`else` 重新有意义
    lua("match a { v if v > 0 { p(); } } else { q(); }");
    // 别的模式都不影响
    lua("match a { == 1 { p(); } [x] { q(); } } else { r(); }");
}

/// 空 `match` 带 `else`：必然「一条都没中」，`else` 无条件执行——不发光标志，
/// 也不包 `do`。
#[test]
fn empty_match_with_else_runs_the_else() {
    assert_eq!(lua("match a { } else { p(); }"), "p()\n");
    assert_eq!(lua("match a by f { } else { p(); }"), "p()\n");
    assert_eq!(
        lua("match a { } else if b { p(); }"),
        "if b then\n    p()\nend\n"
    );
}

/// `else` 链是内联的：里面的 `return` / `break` / `continue` 都作用在外层。
#[test]
fn else_chains_are_inline() {
    let out = lua("function f(n) {\n    match n { == 1 { return 1; } } else { return 2; }\n}");
    assert!(out.contains("        return 2\n"), "{out}");
    let out = lua("while a {\n    match b { == 1 { break; } } else { continue; }\n}");
    assert!(out.contains("break"), "{out}");
    assert!(out.contains("goto __sun_internal_continue0"), "{out}");
}

#[test]
fn loops() {
    assert_eq!(lua("while a {}"), "while a do\nend\n");
    // `do ... until` 是 Sun 的 repeat
    assert_eq!(lua("do {} until c;"), "repeat\nuntil c\n");
    // 裸 `do` 块
    assert_eq!(lua("do {}"), "do\nend\n");
    assert_eq!(lua("for i = 0 -> 10 by 2 {}"), "for i = 0, 10, 2 do\nend\n");
    assert_eq!(
        lua("for k, v in pairs(t) {}"),
        "for k, v in pairs(t) do\nend\n"
    );
}

#[test]
fn break_and_continue() {
    assert_eq!(lua("while a { break; }"), "while a do\n    break\nend\n");

    // continue 展开成 goto + 块尾标签
    assert_eq!(
        lua("while a { continue; }"),
        "while a do\n    goto __sun_internal_continue0\n    ::__sun_internal_continue0::\nend\n"
    );

    // 嵌套循环各用各的标签
    assert_eq!(
        lua("while a { while b { continue; } continue; }"),
        "while a do\n    while b do\n        goto __sun_internal_continue1\n        ::__sun_internal_continue1::\n    end\n    goto __sun_internal_continue0\n    ::__sun_internal_continue0::\nend\n"
    );

    // 没用到 continue 就不插标签
    assert!(!lua("while a { b(); }").contains("__sun_internal_continue"));
}

#[test]
fn break_and_continue_outside_loop() {
    assert!(err("break;").contains("break"));
    assert!(err("continue;").contains("continue"));
    // 函数体是边界：循环里的闭包不能 continue 到外面
    assert!(err("while a { let f = function() { continue; }; }").contains("continue"));
}

// ---------------------------------------------------------------------------
// 函数
// ---------------------------------------------------------------------------

#[test]
fn functions_are_always_local() {
    // 函数声明一律降成 `local function`，不再污染 `_G`
    assert_eq!(lua("function f(a, b) {}"), "local function f(a, b)\nend\n");
    assert_eq!(lua("function f(...) {}"), "local function f(...)\nend\n");
    assert_eq!(
        lua("let f = function(a) {};"),
        "local f = function(a)\nend\n"
    );
    // 返回类型 / 形参类型都丢掉——但类型解析还没实现，这里先不写 `a: T` / `-> T`
    // 嵌套声明也是局部的
    assert_eq!(
        lua("function outer() { function inner() {} }"),
        "local function outer()\n    local function inner()\n    end\nend\n"
    );
}

#[test]
fn default_params_become_guards() {
    assert_eq!(
        lua("function f(a = 1) {}"),
        "local function f(a)\n    if a == nil then\n        a = 1\n    end\nend\n"
    );
}

#[test]
fn optional_and_default_are_exclusive() {
    // 可选参数本身没问题（Lua 里不传就是 nil）；类型标注暂不解析，不在这里写
    assert_eq!(lua("function f(a?) {}"), "local function f(a)\nend\n");
    assert_eq!(
        lua("function f(a?, b?) {}"),
        "local function f(a, b)\nend\n"
    );
    // 只有默认值也没问题
    assert_eq!(
        lua("function f(a = 1) {}"),
        "local function f(a)\n    if a == nil then\n        a = 1\n    end\nend\n"
    );

    // 两者同写要报错
    for src in ["function f(a? = 1) {}"] {
        let msg = err(src);
        assert!(msg.contains("可选参数"), "{} → {}", src, msg);
    }

    // 位置要指到那个形参上，而不是整个函数
    let src = "function f(a? = 1) {}";
    let e = match emit(src, "") {
        Err(e) => e,
        Ok(_) => panic!("本该报错却成功了：{}", src),
    };
    assert_eq!(
        &src[e.span().start as usize..e.span().end as usize],
        "a? = 1"
    );
}

#[test]
fn vararg_must_be_last() {
    assert!(err("function f(..., a) {}").contains("..."));
}

/// `local function` 在 Lua 里是"先绑定名字再执行函数体"，所以自递归直接可用。
/// 互递归则要先把两个名字声明出来（这就是 `local function` 和全局函数的差别）。
#[test]
fn local_functions_can_recurse() {
    let src = r#"
function fact(n) {
    if n < 2 { return 1; }
    return n * fact(n - 1);
}
print(fact(5));
"#;
    if let Some(stdout) = run(src) {
        assert_eq!(stdout, "120");
    }

    let mutual = r#"
let even, odd = nil, nil;
even = function(n) { if n == 0 { return true; } return odd(n - 1); };
odd = function(n) { if n == 0 { return false; } return even(n - 1); };
print(even(10), odd(10));
"#;
    if let Some(stdout) = run(mutual) {
        assert_eq!(stdout, "true\tfalse");
    }
}

/// `return;` 可以不返回值：早退时调用方拿到 0 个值（和 Lua 的裸 `return` 一致）。
///
/// 语法侧以前写的是 `"return" <Seq<Expr>> ";"`，`Seq` 至少要一个元素，
/// 于是最常用的「提前结束」反而成了语法错误。
#[test]
fn return_may_be_empty() {
    assert_eq!(
        lua("function f() { return; }"),
        "local function f()\n    return\nend\n"
    );
    let src = r#"
function f(x) {
    if x { return; }
    return 1;
}
print(f(true) == nil, f(false));
"#;
    if let Some(stdout) = run(src) {
        assert_eq!(stdout, "true\t1");
    }
    // try 体里的裸 return 也要能穿出 pcall 闭包（`{n = 0}` + 解包 0 个值）
    lua("function f() { try { return; } catch e { print(e); } }");
}

// ---------------------------------------------------------------------------
// 装饰器
// ---------------------------------------------------------------------------

#[test]
fn decorator_rebinds_after_definition() {
    // 先定义局部函数，再重绑定：`local function f` 保证递归和局部性都还在
    assert_eq!(
        lua("@dec function f() {}"),
        "local function f()\nend\nf = dec(f)\n"
    );
    // 装饰器本身可以是调用、取值链
    assert_eq!(
        lua("@wrap(1) function f() {}"),
        "local function f()\nend\nf = wrap(1)(f)\n"
    );
    assert_eq!(
        lua("@a.b.c function f(x) {}"),
        "local function f(x)\nend\nf = a.b.c(f)\n"
    );
}

/// 和 Python 一样从内往外套：离 `function` 最近的那个先进。
#[test]
fn decorators_apply_from_the_inside_out() {
    assert_eq!(
        lua("@a\n@b\nfunction f() {}"),
        "local function f()\nend\nf = b(f)\nf = a(f)\n"
    );
}

/// 装饰过的函数仍然是局部函数，且自递归走的是**装饰后**的那个（和 Python 一致）。
#[test]
fn decorated_function_stays_local_and_recursive() {
    let src = r#"
function memo(f) {
    let calls = 0;
    return function(...) { calls += 1; return f(...); };
}

@memo
function fact(n) {
    if n < 2 { return 1; }
    return n * fact(n - 1);
}

print(fact(5), type(_G.fact));
"#;
    if let Some(stdout) = run(src) {
        assert_eq!(stdout, "120\tnil");
    }
}

/// 装饰器那条重绑定语句的 span 落在装饰器表达式（`@` 后面那截）上，
/// 运行时装饰器挂掉能指回原行。
#[test]
fn decorator_statement_maps_to_the_at_line() {
    let src = "@dec\nfunction f() {}\n";
    let out = emit(src, "").unwrap();
    let (line, col) = lua_pos(&out.code, "dec(f)");
    let span = out.map.lookup(line, col).expect("没查到映射");
    assert_eq!(&src[span.start as usize..span.end as usize], "dec");
    // 落在源码第 1 行（`@dec` 那行）
    assert_eq!(src[..span.start as usize].matches('\n').count() + 1, 1);
}

// ---------------------------------------------------------------------------
// 表达式
// ---------------------------------------------------------------------------

#[test]
fn literals_and_containers() {
    // Sun 的 `[...]` 是数组字面量：1 基、挂 `_G._SunArray` 元表、带 `__sun_len`
    assert_eq!(
        lua("let a = [1, 2];"),
        "local a = _G.setmetatable({[1] = 1, [2] = 2, __sun_len = 2}, _G._SunArray)\n"
    );
    assert_eq!(
        lua("let a = [];"),
        "local a = _G.setmetatable({__sun_len = 0}, _G._SunArray)\n"
    );
    // `{}` 仍是普通记录表，没有元表
    assert_eq!(lua("let a = {};"), "local a = {}\n");
    assert_eq!(
        lua("let a = {x = 1, [2] = 3};"),
        "local a = {x = 1, [2] = 3}\n"
    );
    assert_eq!(lua("let a = true;"), "local a = true\n");
    assert_eq!(lua("let a = nil;"), "local a = nil\n");
    // 数字原样保留写法
    assert_eq!(lua("let a = 1.5;"), "local a = 1.5\n");
}

/// 数组：1 基、`push` 追加、`len` 取 `__sun_len`、下标只能改不能增。
#[test]
fn arrays_are_one_based_with_array_metatable() {
    let src = r#"
let a = [10, 20];
print(a[1], a[2], a:len());
a[1] = 11;
print(a[1]);
a:push(30);
print(a[3], a:len());
a.name = "x";
print(a.name);
"#;
    if let Some(out) = run(src) {
        assert_eq!(out, "10\t20\t2\n11\n30\t3\nx");
    }
}

/// 视图按下标写值**不做任何检查**：越界顺带把数组拉长，`0` 这种也照写不误。
///
/// 数组本身只允许改已有下标（新增必须 `push`），代理就是那个「我知道自己在干什么」
/// 的口子——批量灌值、按位置填洞时用。`0` 这类写进去的键长度和迭代都看不见，
/// 只有 `a[0]` 读得到，属于使用者自己的责任。
#[test]
fn proxy_writes_by_index_without_checks() {
    let src = r#"
let a = [1, 2];
let v = a:proxy();
v[3] = 30;
print(a:len(), a[3]);
v[2] = 20;
print(a:join(","));
v[0] = 0;
print(a:len(), a[0]);
"#;
    if let Some(out) = run(src) {
        assert_eq!(out, "3\t30\n1,20,30\n3\t0");
    }
}

/// `a[5] = v` 走 `__newindex`：数字键新增直接报错（只能改已存在的下标）。
#[test]
fn array_index_assignment_cannot_add() {
    let src = "let a = [1];\na[5] = 9;\n";
    let out = emit(src, "test.sun").unwrap();
    if let Some(r) = luajit(&out.code) {
        assert!(!r.status.success(), "下标新增应该报错，但跑成功了");
        // 文案用 ASCII：luajit 在 Windows 控制台按 GBK 输出，中文会乱码
        let msg = String::from_utf8_lossy(&r.stderr);
        assert!(
            msg.contains("cannot add an element by index"),
            "报错文案不对：{msg}"
        );
    }
}

/// 结构性方法：push / pop / shift / unshift / insert / remove / splice。
#[test]
fn array_mutation_methods() {
    let src = r#"
let a = [1, 2, 3];
a:push(4, 5);
print(a:join(","), a:len());
print(a:pop(), a:pop(), a:len());
a:unshift(0, -1);
print(a:join(","));
a:insert(2, 99);
print(a:join(","));
print(a:remove(2), a:join(","));
let r = a:splice(1, 2, "x");
print(a:join(","), r:join(","));
print(a:shift(), a:join(","));
"#;
    if let Some(out) = run(src) {
        assert_eq!(
            out,
            "1,2,3,4,5\t5\n5\t4\t3\n0,-1,1,2,3\n0,99,-1,1,2,3\n99\t0,-1,1,2,3\nx,1,2,3\t0,-1\nx\t1,2,3"
        );
    }
}

/// 查询与变换方法：map / filter / reduce / find / some / every / fill /
/// slice / concat / indexOf / reverse / sort。
#[test]
fn array_query_and_transform_methods() {
    let src = r#"
let a = [1, 2, 3, 4, 5];
print(a:map(function (v) { return v * 10; }):join(","));
print(a:filter(function (v) { return v % 2 == 0; }):join(","));
print(a:reduce(function (acc, v) { return acc + v; }, 0));
print(a:reduce(function (acc, v) { return acc + v; }));
print(a:find(function (v) { return v > 3; }), a:findIndex(function (v) { return v > 3; }));
print(a:some(function (v) { return v > 4; }), a:every(function (v) { return v > 0; }));
let b = a:copy();
b:fill(0, 1, 3);
print(b:join(","));
print(a:slice(1, 3):join(","), a:slice(-2):join(","));
print(a:concat([7, 8], 9):join(","));
print(a:indexOf(3), a:lastIndexOf(5), a:includes(9));
a:reverse();
print(a:join(","));
a:sort();
print(a:join(","));
a:sort(function (x, y) { return x > y; });
print(a:join(","));
"#;
    if let Some(out) = run(src) {
        assert_eq!(
            out,
            "10,20,30,40,50
2,4
15
15
4\t4
true\ttrue
0,0,3,4,5
1,2\t4,5
1,2,3,4,5,7,8,9
3\t5\tfalse
5,4,3,2,1
1,2,3,4,5
5,4,3,2,1"
        );
    }
}

/// 迭代、与 Lua 表互转、清空、`tostring`，以及空数组上的所有边界行为。
#[test]
fn array_iteration_and_empty_edges() {
    let src = r#"
let a = [10, 20];
let acc = [];
for i, v in a:iter() { acc:push(i .. ":" .. v); }
print(acc:join(" "));
let t = a:toTable();
print(t[1], t[2]);
print(tostring(a));
a:clear();
print(a:len(), a:isEmpty());
let e = [];
print(e:pop(), e:shift(), e:remove(), e:first(), e:last(), e:join("-"), e:isEmpty());
"#;
    if let Some(out) = run(src) {
        assert_eq!(
            out,
            "1:10 2:20\n10\t20\n_SunArray(2)\n0\ttrue\nnil\tnil\tnil\tnil\tnil\t\ttrue"
        );
    }
}

/// 视图上调方法：`self` 换成原数组、且**不多传**。
///
/// 两个坑连在一起：不换 `self` 的话视图没有 `__sun_len`（方法会读到 `nil`）；
/// 换了但没吞掉传进来的视图，`sort` 会把视图当 `cmp`、`push` 会把视图当成一个元素
/// 塞进数组。
#[test]
fn array_proxy_method_calls_swallow_self() {
    let src = r#"
let a = [3, 1, 2];
let v = a:proxy();
v:sort(function (x, y) { return x > y; });
print(v[1], v:len());
v:push(0);
print(a:len(), v[4]);
"#;
    if let Some(out) = run(src) {
        assert_eq!(out, "3\t3\n4\t0");
    }
}

/// 生成代码一律用 `_G.` 取 `_SunArray` / `setmetatable`，用户的同名局部变量遮不住。
#[test]
fn array_ignores_shadowing_locals() {
    let src = r#"
let _SunArray = 0;
let setmetatable = 0;
let a = [1, 2];
print(a:len());
"#;
    if let Some(out) = run(src) {
        assert_eq!(out, "2");
    }
}

/// `each` 与 `swapRemove`：遍历只给值；无序删除把末尾挪过来。
///
/// 这两个是 `_SunArray` 能完全替掉「手写 1 基表 + 计数」的关键——
/// 前者免掉 `for i = 1 -> a:len() { a[i] }`，后者免掉手写 swap-remove。
#[test]
fn array_each_and_swap_remove() {
    let src = r#"
let a = [10, 20, 30];
let acc = 0;
for v in a:each() { acc += v; }
print(acc);
let e = [];
for v in e:each() { print("不该进来"); }
print(e:len());
-- swapRemove：删中间那个，末尾 30 挪到 2 号位
let gone = a:swapRemove(2);
print(gone, a:join(","));
-- 默认删最后一个
print(a:swapRemove(), a:join(","));
-- 负下标与越界
let b = [1, 2, 3, 4];
print(b:swapRemove(-1), b:join(","));
print(b:swapRemove(9));
print(b:len());
"#;
    if let Some(out) = run(src) {
        assert_eq!(out, "60\n0\n20\t10,30\n30\t10\n4\t1,2,3\nnil\n3");
    }
}

/// `_SunArray` **无条件注入**：不写数组字面量的文件也带这段。
///
/// 数组会跨文件流动（别的模块建、这个模块用），少注入一次就可能拿到没有元方法的裸表；
/// `_G._SunArray` 已存在就整段跳过，重复注入不互相覆盖。
#[test]
fn array_class_is_always_injected() {
    for src in ["let a = [1];", "let x = 1;"] {
        let code = emit(src, "a.sun").unwrap().code;
        assert!(code.starts_with("if _G._SunArray==nil then"), "{code}");
    }
    // 内存里编译（不给 path）仍然什么都不注入：那份输出是给人看代码的
    let bare = emit("let x = 1;", "").unwrap().code;
    assert!(
        !bare.contains("_SunArray") && !bare.contains("_sun"),
        "{bare}"
    );
}

/// 关掉注入：产物是裸 Lua，但映射表照样带文件名。
///
/// 宿主集中提供运行时（打包只留一份、LÖVE 工程自带 `sun_runtime.lua`）时用。
/// 和「`path` 为空」不是一回事：这里**知道**文件是谁，只是不往代码里塞东西。
#[test]
fn injection_can_be_turned_off() {
    let src = "let a = [1, 2];\nprint(a:len());\n";
    let out = emit_with(src, "game/main.sun", &Options::without_inject()).unwrap();

    // 四段注入一个字节都不该剩。注意**不能**断言「不含 `_SunArray`」：
    // 数组字面量生成的就是 `_G.setmetatable({…}, _G._SunArray)`，那个引用
    // 是用户代码的一部分——关掉注入之后它才真的指向宿主提供的那份。
    // 该断言的是注入段的特征：`if _G.X==nil then`。
    for needle in [
        "if _G._SunArray==nil then",
        "if _G._SunIsof==nil then",
        "if _G._SunEnum==nil then",
        "if _G._sun==nil then",
    ] {
        assert!(!out.code.contains(needle), "{needle} 还在：{}", out.code);
    }

    // 第 1 行就是用户代码：行号没被顶下去，所以映射表也不该移位
    assert!(out.code.starts_with("local a"), "{}", out.code);
    assert_eq!(out.code.lines().count(), 2, "{}", out.code);

    // 映射表仍然知道自己来自哪个文件（报错定位、外部工具查行号都要这个）
    assert_eq!(out.map.file(), Some("game/main.sun"));
}

/// `inject` 和「编给哪个 Lua」是两件事：5.1 目标照样默认注入。
///
/// 写这条是因为两个开关以前是混着表达的——`inject` 曾经只看 `path` 空不空，
/// 于是一关 `rawlen` 很容易顺手以为注入也关了。
#[test]
fn lua51_target_still_injects() {
    let out = emit_with("let x = 1;", "a.sun", &Options::for_lua51()).unwrap();
    assert!(out.code.starts_with("if _G._SunArray==nil then"), "{}", out.code);
}

/// 注入内容**全部压在第 1 行**：用户代码从第 2 行开始。
///
/// LÖVE / LuaJIT 按行号记账，注入占几行就把用户代码顶下去几行；压成一行后，
/// 注入量（`_SunArray` 有几百行）再大也不影响用户代码的行号。
#[test]
fn injection_fits_on_the_first_line() {
    let out = emit("let a = [1, 2];\nprint(a:len());\n", "game/main.sun").unwrap();
    let first = out.code.lines().next().expect("至少有注入行");

    assert!(first.contains("if _G._SunArray==nil then"), "{}", first);
    assert!(first.contains("if _G._sun==nil then"), "{}", first);
    // 注入段是给机器看的：不带注释、不带换行
    assert!(!first.contains("--"), "{}", first);
    // 第 2 行就是第一句用户代码，整个文件只有 3 行
    assert!(
        out.code.starts_with(&format!("{first}\nlocal a")),
        "{}",
        out.code
    );
    assert_eq!(out.code.lines().count(), 3, "{}", out.code);

    // 映射表跟着下移：查到的是 Sun 里的位置，不是 Lua 行号
    let (line, col) = lua_pos(&out.code, "print(a:len())");
    assert_eq!(line, 3);
    assert!(out.map.lookup(line, col).is_some(), "第 3 行该有映射");
}

// ---------------------------------------------------------------------------
// 栈回溯包装（Options::traceback）
// ---------------------------------------------------------------------------

/// 默认不包：没要求就别改「错误怎么出去」。
#[test]
fn traceback_is_off_by_default() {
    let out = emit("let x = 1;\n", "a.sun").unwrap();
    assert!(!out.code.contains("_SunTrace"), "{}", out.code);
    assert!(!Options::default().traceback);
}

/// 包装的形状：第 1 行以 `return _G._SunTrace(function(...)` 收尾，文件末尾补
/// `end,{n=…,…}`。**用户代码一行不动、也不缩进**——所以行号和映射表都不受影响。
#[test]
fn traceback_wraps_the_whole_program() {
    let src = "let a = [1, 2];\nprint(a:len());\n";
    let out = emit_with(src, "game/main.sun", &Options::with_traceback()).unwrap();
    let first = out.code.lines().next().unwrap();

    // 第 1 行里同时有：运行时、`_sun` 登记、`_SunTrace` 本体、闭包的开口
    assert!(first.contains("if _G._SunArray==nil then"), "{}", first);
    assert!(first.contains("if _G._sun==nil then"), "{}", first);
    assert!(first.contains("if _G._SunTrace==nil then"), "{}", first);
    assert!(
        first.ends_with("return _G._SunTrace(function(...)"),
        "{}",
        first
    );
    // 注入段依旧是给机器看的：不带注释
    assert!(!first.contains("--"), "{}", first);

    // 用户代码还在第 2 行，和不开包装时一模一样
    assert!(
        out.code.starts_with(&format!("{first}\nlocal a")),
        "{}",
        out.code
    );
    // 收尾：`end` + 顶层 `...` 的参数包（`n` 记个数，nil 参数才不丢）
    assert!(
        out.code
            .trim_end()
            .ends_with(r##"end,{n=_G.select("#",...),...})"##),
        "{}",
        out.code
    );

    // 映射表只按「注入占 1 行」下移，多出来的闭包不改变任何行号
    let (line, col) = lua_pos(&out.code, "print(a:len())");
    assert_eq!(line, 3);
    assert!(out.map.lookup(line, col).is_some(), "第 3 行该有映射");
    assert_eq!(out.map.file(), Some("game/main.sun"));
}

/// 只开包装、不开运行时：`_SunArray` 那些一个字节都不出现，但 `_sun` 登记还在
/// ——没有它，栈里翻不回 Sun 行（那就只是个普通的 Lua 回溯）。
#[test]
fn traceback_without_runtime_still_registers_the_map() {
    let out = emit_with("let x = 1;\n", "a.sun", &Options::traceback_only()).unwrap();
    let first = out.code.lines().next().unwrap();
    assert!(!first.contains("_SunArray"), "{}", first);
    assert!(!first.contains("_SunIsof"), "{}", first);
    assert!(!first.contains("_SunEnum"), "{}", first);
    assert!(first.contains("if _G._sun==nil then"), "{}", first);
    assert!(first.contains("return _G._SunTrace(function(...)"), "{}", first);
    // 代码仍然是用户代码本身，别的一句没多
    assert!(out.code.starts_with(&format!("{first}\nlocal x")), "{}", out.code);
}

/// 没给路径也照样包：包装不依赖路径，只是 `_sun` 登记不写（栈里显示 Lua 行号）。
#[test]
fn traceback_without_path_has_no_map() {
    let out = emit_with("let x = 1;\n", "", &Options::with_traceback()).unwrap();
    let first = out.code.lines().next().unwrap();
    assert!(!first.contains("_SunArray"), "{}", first);
    // 只查「登记段」，别查 `_G._sun`：处理器自己要读那张表（查不到就退回 Lua 行号）
    assert!(!first.contains("if _G._sun==nil then"), "{}", first);
    // 处理器本体还是要有的，否则包装立刻 `attempt to call a nil value`
    assert!(first.contains("if _G._SunTrace==nil then"), "{}", first);
    assert!(first.ends_with("return _G._SunTrace(function(...)"), "{}", first);
    // 用户代码仍在第 2 行
    assert!(out.code.starts_with(&format!("{first}\nlocal x")), "{}", out.code);
}

/// 端到端：真挂了，stderr 上是**Sun 坐标**的栈，Lua 的 `short_src:行:` 前缀被剥掉。
///
/// 栈的每一层都来自 `debug.getinfo` 的结构化字段，不解析任何错误文本；
/// 头顶的位置也来自它，所以不会出现「`a.sun:2: a.lua:2: …`」这种两份位置。
#[test]
fn traceback_prints_the_sun_stack() {
    // 别用尾调用（`return boom(nil)`）：尾调用会把 `outer` 那一帧抹掉，
    // 而我们要看的是「每层调用各占一行」。
    let src = "function boom(t) {\n    return t.x;\n}\n\
               function outer() {\n    let r = boom(nil);\n    return r;\n}\n\
               outer();\n";
    let out = emit_with(src, "lib/a.sun", &Options::with_traceback()).unwrap();

    // 丢进文件再 `dofile`：这样 `luajit` 自己的报错不会掺进来，stderr 上只剩
    // `_SunTrace` 打的那份报告——要验的正是「我们打的那一份长什么样」。
    let dir = std::env::temp_dir().join(format!("sun-traceback-edge-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("boom.lua");
    std::fs::write(&file, &out.code).unwrap();
    let Some(r) = luajit(&format!("pcall(dofile,{:?})", file)) else {
        eprintln!("跳过：没找到 luajit");
        return;
    };
    let err = String::from_utf8_lossy(&r.stderr).replace("\r\n", "\n");

    // 头顶：Sun 路径 + Sun 行 + 原始消息（Lua 自己加的 `…:行: ` 前缀没了）
    assert!(
        err.starts_with("lib/a.sun:2: attempt to index"),
        "{err}"
    );
    // 栈：由内向外，全是 Sun 的 `文件:行`
    assert!(err.contains("\nstack traceback:\n"), "{err}");
    assert!(err.contains("lib/a.sun:2: in function 'boom'"), "{err}");
    assert!(err.contains("lib/a.sun:5: in function 'outer'"), "{err}");
    // 顶层代码现在整个在包装闭包里，但回溯里它还是 main chunk
    assert!(err.contains("lib/a.sun:8: in main chunk"), "{err}");
    // 包装引入的那几层（转发闭包、`_SunTrace` 自己）都不该露出来
    assert!(!err.contains("in function <"), "{err}");
    assert!(!err.contains("_SunTrace"), "{err}");
    assert!(!err.contains("[C]"), "{err}");
    // 整个文件只有这三行栈，没有多出来的「宿主 Lua」坐标
    assert_eq!(err.trim_end().lines().count(), 5, "{err}");
    let _ = std::fs::remove_dir(&dir);
}

/// 重抛出去的值也换成 Sun 坐标：外层 `pcall` / 宿主的错误处理器拿到的
/// 第一行就是 `文件:行: 消息`，不是生成 Lua 的行号。
///
/// 不带这一手的话，`throw` 在 Sun 里是第 3 行、在生成 Lua 里是第 4 行，
/// 打出来的报告写着 3，宿主 `pcall` 抓到的却是 `t.lua:4: boom`，两边对不上。
#[test]
fn traceback_translates_the_thrown_message() {
    let src = "let a = 1;\nlet b = 2;\nthrow \"boom\";\n";
    let out = emit_with(src, "lib/t.sun", &Options::with_traceback()).unwrap();

    let dir = std::env::temp_dir().join(format!("sun-traceback-value-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("t.lua");
    std::fs::write(&file, &out.code).unwrap();

    let prog = format!(
        "local f=assert(loadfile({file:?}))\n\
         local ok,e=pcall(f)\n\
         print(tostring(e))",
        file = file
    );
    if let Some(r) = luajit(&prog) {
        let stdout = String::from_utf8_lossy(&r.stdout).replace("\r\n", "\n");
        assert_eq!(stdout.trim(), "lib/t.sun:3: boom");
    }
    let _ = std::fs::remove_dir(&dir);
}

/// 包一层对调用者不可见：返回值、多返回值、顶层 `...` 都原样穿出去。
#[test]
fn traceback_keeps_return_values_and_varargs() {
    let src = "let n = select('#', ...);\nreturn n, ...;\n";
    let out = emit_with(src, "a.sun", &Options::with_traceback()).unwrap();

    let dir = std::env::temp_dir().join(format!("sun-traceback-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("ret.lua");
    std::fs::write(&file, &out.code).unwrap();

    // 把编译产物当 chunk 调：`(nil, 2, nil)` 里的 nil 也要留住，所以看 `n`
    let prog = format!(
        "local f=assert(loadfile({file:?}))\n\
         local n,a,b,c=f(nil,2,nil)\n\
         print(n,a,b,c)",
        file = file
    );
    if let Some(r) = luajit(&prog) {
        assert!(
            r.status.success(),
            "--- stderr ---\n{}",
            String::from_utf8_lossy(&r.stderr)
        );
        let stdout = String::from_utf8_lossy(&r.stdout).replace("\r\n", "\n");
        // 参数个数 3（nil 也算），返回值 `3, nil, 2, nil` 一个不少
        assert_eq!(stdout.trim(), "3\tnil\t2\tnil");
    }
    let _ = std::fs::remove_dir(&dir);
}

/// 压成一行的注入段能过 LuaJIT（LÖVE 用的那套 5.1 语义）。
///
/// 这行有好几千字符，全靠空格分隔语句：一旦拼错（比如漏了空格、或误加 `;`），
/// 装载时就会报 syntax error——那正是「过不了 love 运行时」的样子。
#[test]
fn one_line_prelude_loads_under_luajit() {
    let out = emit(
        "let a = [1, 2];\nprint(a:len(), a:join(\",\"));\n",
        "game/main.sun",
    )
    .unwrap();
    if let Some(r) = luajit(&out.code) {
        assert!(
            r.status.success(),
            "--- stderr ---\n{}\n--- code ---\n{}",
            String::from_utf8_lossy(&r.stderr),
            out.code
        );
        assert_eq!(
            String::from_utf8_lossy(&r.stdout)
                .replace("\r\n", "\n")
                .trim(),
            "2\t1,2"
        );
    }
}

#[test]
fn unary_ops() {
    assert_eq!(lua("let a = !b;"), "local a = not b\n");
    assert_eq!(
        lua("let a = oneofnonnegativeintborderorstrlenof t;"),
        "local a = #t\n"
    );
    assert_eq!(lua("let a = -b;"), "local a = -b\n");
    assert_eq!(lua("let a = ~b;"), "local a = ~b\n");
}

/// 彩蛋关键字是逃生舱：原样透传成 Lua 的 `#`，**不做任何修正**。
///
/// 对字符串是长度（唯一正确的场景），对 `_SunArray` 恰好也对：数组是 1 基连续表，
/// `#` 数得出来。但 `proxy` 按下标灌值会留下空洞，那时候 `#` 就不作数了，
/// 所以数组长度还是请用 `a:len()`——这一条钉的是「编译器不改写 `#`」。
#[test]
fn len_operator_passes_through_unchanged() {
    let src = r#"
let s = "abc";
let a = [1, 2];
print(oneofnonnegativeintborderorstrlenof s);
print(oneofnonnegativeintborderorstrlenof a);
"#;
    if let Some(out) = run(src) {
        assert_eq!(out, "3\n2");
    }
}

// ---------------------------------------------------------------------------
// 字符串
// ---------------------------------------------------------------------------

/// 原始字符串用 `raw` 前缀（`raw "…"` / `raw '…'`）：反斜杠**不成对**，`\n` 就是两个字符。
#[test]
fn raw_string_literals_keep_backslashes() {
    // `\` 在生成出来的 Lua 里要再转义一次，所以字面量写成 `\\`
    assert_eq!(lua(r#"let s = raw "a\nb";"#), "local s = \"a\\\\nb\"\n");
    // 顺手验值：`raw '…'` 的点号和普通字符串一样
    if let Some(stdout) = run(r#"print(raw "a\nb");"#) {
        assert_eq!(stdout, r"a\nb");
    }
}

/// 没有插值的模板就是普通字符串字面量，唯一的区别是转义集多了 `` \` `` / `\$`。
#[test]
fn template_without_interpolation() {
    assert_eq!(lua("let s = `abc`;"), "local s = \"abc\"\n");
    assert_eq!(lua("let s = ``;"), "local s = \"\"\n");
    assert_eq!(lua(r"let s = `a\nb`;"), "local s = \"a\\nb\"\n");
    // 模板可以跨行（短字符串不行）
    assert_eq!(lua("let s = `a\nb`;"), "local s = \"a\\nb\"\n");
    // 转义掉的定界符回到普通字符
    assert_eq!(lua(r"let s = `a\`b`;"), "local s = \"a`b\"\n");
    // `${x}` 不再是插值，只是一段文本（`\$` 解成 `$`）
    assert_eq!(lua(r"let s = `\${x}`;"), "local s = \"${x}\"\n");
    // `}` 不用转义
    assert_eq!(lua("let s = `{a}`;"), "local s = \"{a}\"\n");
}

/// 插值一律过 `_G.tostring`：Lua 的 `..` 只认字符串和数字，`nil` / 表会直接报错。
#[test]
fn template_interpolates_with_tostring() {
    assert_eq!(
        lua("let s = `a$x$b`;"),
        "local s = \"a\" .. _G.tostring(x) .. \"b\"\n"
    );
    // 表达式照样走自己的优先级，不用额外括号（调用本身最高）
    assert_eq!(
        lua("let s = `n=$n + 1$`;"),
        "local s = \"n=\" .. _G.tostring(n + 1)\n"
    );
    // 裸写 `tostring` 会被用户的同名局部变量挡住，所以走 `_G`
    if let Some(stdout) = run("let tostring = 7; print(`$tostring$`);") {
        assert_eq!(stdout, "7");
    }
}

/// 空文本段直接丢掉：`` `$a$$b$` `` 中间那段是空串，不该拼出 `.. "" ..`。
#[test]
fn template_drops_empty_segments() {
    assert_eq!(
        lua("let s = `$a$$b$`;"),
        "local s = _G.tostring(a) .. _G.tostring(b)\n"
    );
    // 只有一段插值时连 `..` 都不用
    assert_eq!(lua("let s = `$a$`;"), "local s = _G.tostring(a)\n");
    // 结尾的空文本段同样丢掉
    assert_eq!(
        lua("let s = `a$x$`;"),
        "local s = \"a\" .. _G.tostring(x)\n"
    );
}

/// 原始模板 `raw` + 反引号：普通转义不还原，但定界符相关的两个仍然要还原
///（`` \` ``、`\$`）。反斜杠不参与转义，`\\` 就是两个反斜杠。
#[test]
fn raw_template_keeps_escapes() {
    assert_eq!(
        lua(r"let s = raw `a\n$x$`;"),
        "local s = \"a\\\\n\" .. _G.tostring(x)\n"
    );
    if let Some(stdout) = run(r#"print(raw `a\n$1$`);"#) {
        assert_eq!(stdout, r"a\n1");
    }
    // `\\` 在两个原始串里给出同一个值（曾经不一样：模板还原成一个反斜杠）
    if let Some(stdout) = run(r#"print(raw `a\\b` == raw "a\\b");"#) {
        assert_eq!(stdout, "true");
    }
}

/// 插值结束后的 `}` / `{` 就是普通文本（用 `${…}` 时这里得写 `\}`）。
#[test]
fn template_braces_after_interpolation_are_plain_text() {
    assert_eq!(
        lua("let s = `a$x$}b`;"),
        "local s = \"a\" .. _G.tostring(x) .. \"}b\"\n"
    );
    // 表字面量在插值里也不受影响（表字面量当下标前 Lua 要求加括号）
    assert_eq!(
        lua("let s = `$ {a = 1}.a $`;"),
        "local s = _G.tostring(({a = 1}).a)\n"
    );
}

/// 插值里可以再套模板：`` `<$`y`$>` `` → `"<" .. tostring("y") .. ">"`。
#[test]
fn template_nests_inside_interpolation() {
    assert_eq!(
        lua("let s = `<$`y`$>`;"),
        "local s = \"<\" .. _G.tostring(\"y\") .. \">\"\n"
    );
    if let Some(stdout) = run("print(`<$`y`$>`);") {
        assert_eq!(stdout, "<y>");
    }
}

/// 端到端：插值、多行、转义混在一起真跑一遍。
#[test]
fn template_runs() {
    let src = "let name = \"world\";\nlet n = 2;\nprint(`hi $name$, $n + 1$ times`);";
    if let Some(stdout) = run(src) {
        assert_eq!(stdout, "hi world, 3 times");
    }
    // 跨行的模板段
    let src = "let x = 1;\nprint(`a\n$x$\nb`);";
    if let Some(stdout) = run(src) {
        assert_eq!(stdout, "a\n1\nb");
    }
}

/// 文本段 token 以 `$` 开头（不是 `}`），所以普通代码里的 `}` 不会被词法器当成
/// 模板段——这是 `$…$` 方案相对 `${…}` 的关键好处。
#[test]
fn template_after_code_with_a_brace() {
    assert_eq!(
        lua("if c { print(1); }\nprint(`x`);"),
        "if c then\n    print(1)\nend\nprint(\"x\")\n"
    );
    // 表字面量的 `}` + 后面出现的反引号，曾经会把整段吃成一个 TMPL_END
    assert_eq!(
        lua("let t = {a = 1};\nlet s = `x`;"),
        "local t = {a = 1}\nlocal s = \"x\"\n"
    );
    if let Some(stdout) = run("function a() { return 1; }\nfunction b() { print(`x`); }\nb();") {
        assert_eq!(stdout, "x");
    }
}

#[test]
fn ternary_becomes_iife() {
    // Lua 没有三元，展开成立即调用的闭包
    assert_eq!(
        lua("let x = 1 if c else 2;"),
        "local x = (function()\n    if c then\n        return 1\n    else\n        return 2\n    end\nend)()\n"
    );
    // 作为子表达式时不用额外括号：调用本身就是最高优先级
    assert_eq!(
        lua("let y = (1 if c else 2) + 3;"),
        "local y = (function()\n    if c then\n        return 1\n    else\n        return 2\n    end\nend)() + 3\n"
    );
    // 分支里再套一个三元（靠括号）
    assert_eq!(
        lua("let z = 1 if (2 if c else 3) else 4;"),
        "local z = (function()\n    if (function()\n        if c then\n            return 2\n        else\n            return 3\n        end\n    end)() then\n        return 1\n    else\n        return 4\n    end\nend)()\n"
    );
}

/// 三元最容易写错的地方：`(c and A) or B` 在 A 为 false/nil 时会错选 B。这里真机验。
#[test]
fn ternary_keeps_falsey_branch() {
    let src = r#"
let a = 10 if false else 20;
let b = 1 if true else 2;
let c = false if true else 9;
let d = nil if false else 7;
print(a, b, c, d);
"#;
    if let Some(stdout) = run(src) {
        assert_eq!(stdout, "20\t1\tfalse\t7");
    }
}

#[test]
fn ternary_evaluates_only_one_branch() {
    let src = r#"
let hits = 0;
function side(v) { hits += 1; return v; }
let x = side(1) if true else side(2);
let y = side(3) if false else side(4);
print(hits, x, y);
"#;
    if let Some(stdout) = run(src) {
        assert_eq!(stdout, "2\t1\t4");
    }
}

/// 分支里用到 `...` 时，闭包必须声明成可变参数并把 `...` 透传进去。
#[test]
fn ternary_with_vararg() {
    assert_eq!(
        lua("function f(...) { let x = ... if true else 0; print(x); }"),
        "local function f(...)\n    local x = (function(...)\n        if true then\n            return ...\n        else\n            return 0\n        end\n    end)(...)\n    print(x)\nend\n"
    );

    let src = r#"
function f(...) { let a, b = ... if true else 0; print(a, b); }
f(1, 2);
"#;
    if let Some(stdout) = run(src) {
        assert_eq!(stdout, "1\t2");
    }
}

#[test]
fn ternary_vararg_inside_template() {
    // `uses_vararg` 得看进模板的插值段，否则展开出来的闭包拿不到 `...`
    let src = "function f(...) { let s = `v=$...$` if true else \"0\"; print(s); }\nf(7);";
    if let Some(stdout) = run(src) {
        assert_eq!(stdout, "v=7");
    }
}

#[test]
fn ternary_vararg_outside_vararg_function() {
    let msg = err("function f() { let x = ... if true else 0; }");
    assert!(msg.contains("..."), "{}", msg);
}

#[test]
fn calls_and_indexing() {
    assert_eq!(lua("obj:m(1);"), "obj:m(1)\n");
    assert_eq!(lua("print(1);"), "print(1)\n");
    assert_eq!(lua("let x = a.b[0].c;"), "local x = a.b[0].c\n");
}

/// 二元运算符的阶梯和 Lua 完全一致（`**` 与一元的关系仍是 Sun 自己的规则），
/// 这里既验证结合方向，也验证构出来的树和 Lua 的优先级表对得上。
#[test]
fn precedence_is_preserved() {
    assert_eq!(lua("let a = 1 + 2 * 3;"), "local a = 1 + 2 * 3\n");
    // `..` 比 `+` 松、右结合
    assert_eq!(lua("let a = 1 .. 2 + 3;"), "local a = 1 .. 2 + 3\n");
    assert_eq!(lua("let a = 1 + 2 .. 3;"), "local a = 1 + 2 .. 3\n");
    assert_eq!(
        lua(r#"let a = "a" .. "b" .. "c";"#),
        "local a = \"a\" .. \"b\" .. \"c\"\n"
    );
    // `&&` 比 `||` 紧
    assert_eq!(lua("let a = 1 || 2 && 3;"), "local a = 1 or 2 and 3\n");
    assert_eq!(lua("let a = 1 && 2 || 3;"), "local a = 1 and 2 or 3\n");
    // 位运算：`|` < `^`（异或）< `&`
    assert_eq!(lua("let a = 1 | 2 ^ 3 & 4;"), "local a = 1 | 2 ~ 3 & 4\n");
    assert_eq!(lua("let a = 1 & 2 | 3;"), "local a = 1 & 2 | 3\n");
    // 这两条仍是 Sun 和 Lua 的差异：`**` 左结合、且比一元松
    assert_eq!(lua("let a = -2 ** 2;"), "local a = (-2) ^ 2\n");
    assert_eq!(lua("let a = 2 ** 3 ** 2;"), "local a = (2 ^ 3) ^ 2\n");
    assert_eq!(lua("let a = (1 + 2) * 3;"), "local a = (1 + 2) * 3\n");
}

/// 真跑一遍，确认改完的优先级和 Lua 的语义一致（没有 lua/luajit 就跳过）。
#[test]
fn precedence_matches_lua_at_runtime() {
    let src = r#"
let a, b, c = true, false, true;
print(a || b && c);
print("a" .. 1 + 2);
print(7 & 3 | 8 ^ 1);
"#;
    if let Some(stdout) = run(src) {
        assert_eq!(stdout, "true\na3\n11");
    }
}

// ---------------------------------------------------------------------------
// 映射表
// ---------------------------------------------------------------------------

#[test]
fn mapping_points_back_to_sun() {
    let src = "let x = 12345;";
    let out = emit(src, "").unwrap();
    assert_eq!(out.code, "local x = 12345\n");

    // Lua 第 1 行第 11 列是数字 12345 的开头 → Sun 的 8..13
    assert_eq!(out.map.lookup(1, 11), Some(ir::Span::new(8, 13)));
    // 第 1 列是整条语句 → Sun 的 0..14
    assert_eq!(out.map.lookup(1, 1), Some(ir::Span::new(0, 14)));
}

// ---------------------------------------------------------------------------
// 文件路径 / 注入的 _sun 表（path + transformLine）
// ---------------------------------------------------------------------------

/// 某个子串在生成的 Lua 里的 `(行, 列)`，都 1 基。
fn lua_pos(code: &str, needle: &str) -> (u32, u32) {
    let idx = code
        .find(needle)
        .unwrap_or_else(|| panic!("找不到 `{}`", needle));
    let before = &code[..idx];
    let line = before.matches('\n').count() as u32 + 1;
    let col = before.rsplit('\n').next().unwrap().chars().count() as u32 + 1;
    (line, col)
}

#[test]
fn error_carries_file_path() {
    let src = "let x = ;";
    let e = match emit(src, "examples/a.sun") {
        Err(e) => e,
        Ok(_) => panic!("本该报错却成功了"),
    };
    assert_eq!(e.path(), Some("examples/a.sun"));
    let rendered = e.render(src);
    assert!(rendered.starts_with("examples/a.sun:1:"), "{}", rendered);
    assert!(rendered.contains(e.message()), "{}", rendered);

    // 不给路径时退回 `行:列: 消息`
    let e2 = match emit(src, "") {
        Err(e) => e,
        Ok(_) => panic!("本该报错却成功了"),
    };
    assert_eq!(e2.path(), None);
    assert!(e2.render(src).starts_with("1:"), "{}", e2.render(src));
}

/// 运行期取出「当前 chunk 在 `_sun` 里的条目」：键就是 `debug.getinfo` 的 source 原文。
///
/// 不剥 `@`、不改写——这正是要保证的性质：拿到 source 直接下标就能命中。
fn sun_entry() -> &'static str {
    r#"local _e = assert(_sun[debug.getinfo(1, "S").source], "_sun 里没有当前文件")"#
}

#[test]
fn injects_transform_line() {
    let src = "let x = 12345;\n";
    let out = emit(src, "a.sun").unwrap();

    // 注入整段只有一行、不含注释：它是给机器的，不能占用户的行
    let prelude = out.code.lines().next().unwrap();
    assert!(!prelude.contains("--"), "{}", prelude);
    // `do ;` 里的裸分号是 5.2 才允许的空语句：Lua 5.1 / LuaJIT（LÖVE 那套严格
    // 5.1 模式）会在装载时报 `unexpected symbol near ';'`，所以开关语句之间只留空格。
    assert!(!prelude.contains("do;"), "{}", prelude);
    assert!(
        prelude.contains("if _G._sun==nil then _G._sun={} end")
            && prelude.contains("transformLine")
            && prelude.contains(r#"path="a.sun""#),
        "{}",
        prelude
    );
    // 用户代码严格从第 2 行开始
    assert!(
        out.code.starts_with(&format!("{}\nlocal x", prelude)),
        "{}",
        out.code
    );
    // 全局表按需新建，条目里是 path + transformLine
    assert!(out.code.contains("if _G._sun==nil then"), "{}", out.code);
    assert!(
        out.code
            .contains(r#"_G._sun[file]={path="a.sun",transformLine=transformLine}"#),
        "{}",
        out.code
    );
    // 键直接取 source，不做任何改写（剥 `@` 会让 `_sun[info.source]` 查不到）
    assert!(
        out.code.contains(r#"local file=info and info.source"#),
        "{}",
        out.code
    );
    assert!(!out.code.contains("file:sub"), "{}", out.code);

    // 注入把代码顶下去了，映射表也同步下移：查到的是 Sun 里 12345 的区间
    let (line, col) = lua_pos(&out.code, "12345");
    assert_eq!(
        out.map.lookup(line, col),
        Some(ir::Span::new(8, 13)),
        "Lua {}:{}",
        line,
        col
    );

    let prog = format!(
        "{}\n{}\nprint(_e.transformLine(1))\nprint(_e.transformLine({}))\nprint(_e.path)",
        out.code,
        sun_entry(),
        line
    );
    if let Some(r) = luajit(&prog) {
        assert!(
            r.status.success(),
            "--- stderr ---\n{}",
            String::from_utf8_lossy(&r.stderr)
        );
        let stdout = String::from_utf8_lossy(&r.stdout).replace("\r\n", "\n");
        // 第 1 行是注入的登记代码，不在映射范围里 → nil；再是 Sun 第 1 行；最后是路径
        assert_eq!(stdout.trim(), "nil\n1\na.sun");
    }
}

/// 同一个 Lua 状态里编译产物不止一个：`_sun` 只建一次，各文件按自己的 source 插进去。
#[test]
fn sun_table_keeps_every_file() {
    let dir = std::env::temp_dir().join(format!("sun-sun-table-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let a = dir.join("a.lua");
    let b = dir.join("b.lua");
    // 每个文件里留一个函数：它自己向 debug 要 source，再拿 source 下标查 `_sun`
    let probe = |name: &str| {
        format!(r#"{name} = function() {{ return _sun[debug.getinfo(1, "S").source].path; }};"#)
    };
    std::fs::write(&a, emit(&probe("who_a"), "a.sun").unwrap().code).unwrap();
    std::fs::write(&b, emit(&probe("who_b"), "b.sun").unwrap().code).unwrap();

    let prog = format!(
        "dofile({a:?})\ndofile({b:?})\n\
         print(who_a(), who_b())\n\
         local n = 0\nfor _ in pairs(_sun) do n = n + 1 end\nprint(n)",
        a = a,
        b = b
    );
    if let Some(r) = luajit(&prog) {
        assert!(
            r.status.success(),
            "--- stderr ---\n{}",
            String::from_utf8_lossy(&r.stderr)
        );
        let stdout = String::from_utf8_lossy(&r.stdout).replace("\r\n", "\n");
        assert_eq!(stdout.trim(), "a.sun\tb.sun\n2");
    }
    let _ = std::fs::remove_dir(&dir);
}

#[test]
fn transform_line_on_multi_line_program() {
    let src = r#"
function add(a, b) {
    return a + b;
}
let s = add(1, 2);
"#;
    let out = emit(src, "lib/sun/add.sun").unwrap();
    let (line, _) = lua_pos(&out.code, "a + b");
    let prog = format!(
        "{}\n{}\nprint(_e.transformLine({}))",
        out.code,
        sun_entry(),
        line
    );
    if let Some(r) = luajit(&prog) {
        assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
        let stdout = String::from_utf8_lossy(&r.stdout).replace("\r\n", "\n");
        // `a + b` 在 Sun 第 3 行
        assert_eq!(stdout.trim(), "3");
    }
}

#[test]
fn map_json_carries_file() {
    let src = "let x = 1;\n";
    let out = emit(src, "b.sun").unwrap();
    let json = out.map_json(src);
    assert!(
        json.starts_with("{\"version\":2,\"file\":\"b.sun\""),
        "{}",
        json
    );
    // prelude 顶下去后，最小行号已经大于 1
    assert!(!json.contains("\"gl\":1,"), "{}", json);
}

/// Windows 路径里的 `\` 要在两处都转义：JSON 里 `\\`，Lua 字符串里也是 `\\`。
#[test]
fn windows_path_is_escaped() {
    let src = "let x = 1;\n";
    let out = emit(src, r"src\main.sun").unwrap();
    assert!(out.code.contains(r#"path="src\\main.sun""#), "{}", out.code);
    assert!(
        out.map_json(src).contains(r#""file":"src\\main.sun""#),
        "{}",
        out.map_json(src)
    );

    // 转义对了才跑得起来：条目里的 `path` 必须和原路径一致
    let (line, _) = lua_pos(&out.code, "local x");
    let prog = format!(
        "{}\n{}\nprint(_e.path)\nprint(_e.transformLine({}))",
        out.code,
        sun_entry(),
        line
    );
    if let Some(r) = luajit(&prog) {
        assert!(
            r.status.success(),
            "--- stderr ---\n{}",
            String::from_utf8_lossy(&r.stderr)
        );
        let stdout = String::from_utf8_lossy(&r.stdout).replace("\r\n", "\n");
        assert_eq!(stdout.trim(), "src\\main.sun\n1");
    }
}

/// 端到端：真跑挂了，把 Lua 报错行翻译回 Sun 的 `文件:行`。
#[test]
fn runtime_error_maps_back_to_sun() {
    let src = "function boom(t) {\n    return t.x;\n}\n";
    let out = emit(src, "a.sun").unwrap();
    let (line, _) = lua_pos(&out.code, "t.x");

    let prog = format!(
        "{}\n{}\nlocal ok, msg = pcall(boom, nil)\nprint(msg)\nprint(_e.path .. \":\" .. _e.transformLine({}))",
        out.code,
        sun_entry(),
        line
    );
    if let Some(r) = luajit(&prog) {
        assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
        let stdout = String::from_utf8_lossy(&r.stdout).replace("\r\n", "\n");
        let lines: Vec<&str> = stdout.trim().lines().collect();
        assert!(
            lines[0].contains(&format!(":{}:", line)),
            "报错行没落在预期位置：{}",
            lines[0]
        );
        // 报错行在 Sun 第 2 行，路径从 `_sun[文件].path` 来
        assert_eq!(lines[1], "a.sun:2");
    }
}

// ---------------------------------------------------------------------------
// 真机跑一遍（没有 luajit 就跳过）
// ---------------------------------------------------------------------------

fn luajit(code: &str) -> Option<std::process::Output> {
    std::process::Command::new("luajit")
        .arg("-e")
        .arg(code)
        .output()
        .ok()
}

/// 跑一段 JS，用来把 try/catch 的行为和 JS 对照；没装 node 时返回 None。
fn node(js: &str) -> Option<std::process::Output> {
    std::process::Command::new("node")
        .arg("-e")
        .arg(js)
        .output()
        .ok()
}

/// 生成 + 执行，返回标准输出；没装 luajit 时返回 None。
///
/// 传非空 path：真实编译会在第 1 行注入 `_sun` 映射和全局 `_SunArray` 类，
/// 数组字面量才有元表可挂。
fn run(src: &str) -> Option<String> {
    let out = emit(src, "test.sun").unwrap();
    match luajit(&out.code) {
        Some(r) => {
            assert!(
                r.status.success(),
                "生成的 Lua 跑挂了：\n{}\n--- stderr ---\n{}",
                out.code,
                String::from_utf8_lossy(&r.stderr)
            );
            // Windows 上 luajit 输出 CRLF，统一成 LF 再比
            Some(
                String::from_utf8_lossy(&r.stdout)
                    .replace("\r\n", "\n")
                    .trim()
                    .to_string(),
            )
        }
        None => {
            eprintln!("跳过：没找到 luajit\n{}", out.code);
            None
        }
    }
}

#[test]
fn whole_program_runs() {
    let src = r#"
let sum = 0;
for i = 0 -> 10 by 2 {
    sum += i;
    if sum > 100 { break; }
}
do { sum += 1; } until sum > 3;
function add(a = 1) { return a + 1; }
let r = add();
print(sum, r);
"#;

    if let Some(stdout) = run(src) {
        assert_eq!(stdout, "31\t2");
    }
}

/// `continue` 展开成 `goto` + 块尾标签后，必须仍然能通过 Lua 的
/// 「不能跳进局部变量作用域」检查——局部变量声明在 goto 之前时最容易踩。
#[test]
fn continue_with_locals_is_valid_lua() {
    let while_src = r#"
let i = 0;
while i < 4 {
    let cur = i;
    i += 1;
    if cur % 2 == 0 { continue; }
    print(cur);
}
"#;
    if let Some(stdout) = run(while_src) {
        assert_eq!(stdout, "1\n3");
    }

    let repeat_src = r#"
let n = 0;
do {
    let x = 1;
    n += x;
    if n > 3 { continue; }
    n += 1;
} until n > 6;
print(n);
"#;
    if let Some(stdout) = run(repeat_src) {
        assert_eq!(stdout, "7");
    }
}

// ---------------------------------------------------------------------------
// try / catch [by h]
//
// 语义**以 JS 的 `try { B } catch (e) { C }` 为准**，逐条对：
//   1. B 正常结束 → C 不跑
//   2. B 抛错 → C 拿到 e；C 正常结束 → 错被吞掉，继续往下
//   3. C 自己抛错 → 原样往外冒（不重抛、不额外套位置）
//   4. B 里 return/break/continue → C 不跑，跳转落在外层
//   5. C 里 return/break/continue → 原生跳转，落在外层（C 不进闭包）
//   6. e 只活在 C 里，且可赋值
//   7. 非字符串的抛出值（表、数字、nil）原样传递
//   8. 嵌套 try：内层 C 抛的错被外层 catch 接住
// `by h` 是 Sun 自己的（= xpcall 的第二个参数），h 的返回值成为 C 里的 e。
// ---------------------------------------------------------------------------

#[test]
fn try_catch_shape() {
    let out = lua(r#"try { boom("x"); } catch e { print(e); }"#);
    assert!(
        out.contains("local __sun_internal_ok, __sun_internal_err = _G.pcall(function()"),
        "{}",
        out
    );
    assert!(out.contains("if not __sun_internal_ok then"), "{}", out);
    assert!(out.contains("local e = __sun_internal_err"), "{}", out);
    // 只有 B 进闭包；C 内联，所以整体只有一处 `function()`
    assert_eq!(out.matches("function()").count(), 1, "{}", out);
    // 没有 finally，也就没有守卫 pcall 和重抛
    assert!(!out.contains("__sun_internal_ok2"), "{}", out);
    assert!(!out.contains("error(__sun_internal_err"), "{}", out);
}

/// B 不抛错时 C 不跑（JS 同理）。
#[test]
fn catch_is_skipped_without_error() {
    let src = r#"
try {
    print("b");
} catch e {
    print("c");
}
print("d");
"#;
    if let Some(stdout) = run(src) {
        assert_eq!(stdout, "b\nd");
    }
}

#[test]
fn try_with_by_uses_xpcall() {
    let out = lua("try { f(); } catch e by h { print(e); }");
    assert!(out.contains("_G.xpcall(function()"), "{}", out);
    assert!(out.contains("end, h)"), "{}", out);
}

/// C 内联：里面的 `break` / `continue` 是原生跳转，不经过逃逸标志。
#[test]
fn catch_body_jumps_are_native() {
    let src = r#"
for i = 0 -> 4 {
    try {
        error("x");
    } catch e {
        if i == 1 { continue; }
        if i == 3 { break; }
        print("c", i);
    }
}
print("done");
"#;
    if let Some(stdout) = run(src) {
        assert_eq!(stdout, "c\t0\nc\t2\ndone");
    }
    let out = lua(src);
    // C 里的跳转不再置标志（只有 B 这种在闭包里的才需要）
    assert!(!out.contains("__sun_internal_brk"), "{}", out);
    assert!(!out.contains("__sun_internal_cont ="), "{}", out);
    // 整段 try 只有 B 那一处 `function()`
    assert_eq!(out.matches("function()").count(), 1, "{}", out);
}

#[test]
fn return_in_try_goes_through_a_sentinel() {
    let out = lua(r#"
function f() {
    try {
        return 1, 2;
    } catch e {
        return "caught";
    }
}
"#);
    // 闭包里的 `return` 只能退回闭包，所以要存表 + 在外面重新返回
    assert!(out.contains("local __sun_internal_ret"), "{}", out);
    assert!(
        out.contains("__sun_internal_ret = {n = 2, 1, 2}"),
        "{}",
        out
    );
    assert!(
        out.contains(
            "return (_G.table.unpack or _G.unpack)(__sun_internal_ret, 1, __sun_internal_ret.n)"
        ),
        "{}",
        out
    );
}

/// B 抛错、C 正常结束 → 错被吞掉，后面的代码继续跑（JS 同理）。
#[test]
fn catch_swallows_and_flow_continues() {
    let src = r#"
function boom(m) { error(m); }
try {
    boom("a");
    print("never");
} catch e {
    print("c1");
}
print("after");
"#;
    if let Some(stdout) = run(src) {
        assert_eq!(stdout, "c1\nafter");
    }
}

/// C 自己抛的错原样往外冒：不包装、不添位置（旧版有 finally 时这里是
/// `error(__sun_internal_err2, 0)` 重抛，traceback 会丢）。
#[test]
fn error_in_catch_propagates_unwrapped() {
    let src = r#"
try {
    try {
        error("inner");
    } catch e {
        error("second");
    }
} catch e2 {
    print(e2);
}
print("after");
"#;
    if let Some(stdout) = run(src) {
        let lines: Vec<&str> = stdout.lines().collect();
        assert_eq!(lines.len(), 2, "{}", stdout);
        assert!(lines[0].ends_with(": second"), "{}", lines[0]);
        assert_eq!(lines[1], "after");
    }
    let out = lua(src);
    assert!(!out.contains("error(__sun_internal_err"), "{}", out);
}

/// 抛出的值原样传给 `e`：和 `pcall` 的第二个返回值**逐位相等**，try/catch 不加工。
///
/// 不直接断言 `e == 42` 是因为 `error` 对非字符串值的处理随 Lua 版本变：5.1/LuaJIT
/// 会 `tostring` 后拼上位置（变成字符串），5.2+ 才原样保留。这属于 `error` 的行为，
/// 不是 try/catch 的；这里要锁的是「C 拿到的就是 pcall 交出来的那个值」。
#[test]
fn thrown_values_are_pcall_values_verbatim() {
    let src = r#"
function boom(m) { error(m); }
let t = {k = 7};
let ok1, err1 = pcall(boom, 42);
try { boom(42); } catch e { print(e == err1); }
let ok2, err2 = pcall(boom, t);
try { boom(t); } catch e { print(e == err2); }
let ok3, err3 = pcall(boom, nil);
try { boom(nil); } catch e { print(e == err3, e == nil); }
"#;
    if let Some(stdout) = run(src) {
        assert_eq!(stdout, "true\ntrue\ntrue\ttrue");
    }
}

/// `e` 只活在 C 里：C 里改它不影响外层同名变量。
#[test]
fn catch_binding_is_scoped_to_catch() {
    let src = r#"
let e = "outer";
try { error("boom"); } catch e { e = "inner"; print(e); }
print(e);
"#;
    if let Some(stdout) = run(src) {
        assert_eq!(stdout, "inner\nouter");
    }
    let out = lua(src);
    assert!(out.contains("local e = __sun_internal_err"), "{}", out);
    assert!(out.contains("local e = \"outer\""), "{}", out);
}

/// `return f()` / `return ...` 在 try 里也要原样带出全部值。
///
/// 个数是运行期才知道的（`f()` 展开几个值），字面量 `{n = 1, f()}` 会把多值截成一个，
/// 所以最后一位是调用/`...` 时走 `table.pack`（5.1 用一个等价闭包顶上）。
#[test]
fn return_in_try_keeps_multi_values() {
    let src = r#"
function g() { return 1, 2, 3; }
function f() {
    try {
        return g();
    } catch e {
        return 9;
    }
}
print(f());
function h(...) {
    try {
        return 0, ...;
    } catch e {
        return 9;
    }
}
print(h(7, 8, 9));
"#;
    if let Some(stdout) = run(src) {
        assert_eq!(stdout, "1\t2\t3\n0\t7\t8\t9");
    }
    let out = lua(src);
    assert!(out.contains("table.pack or function(...)"), "{}", out);
}

/// 三层嵌套 try 里的 `return` 要一层层穿出去，落在外层函数上。
#[test]
fn nested_tries_send_one_return_out() {
    let src = r#"
function f() {
    try {
        try {
            try {
                return "three";
            } catch e {
            }
        } catch e {
        }
        print("mid");
    } catch e {
    }
    print("end");
}
print(f());
"#;
    if let Some(stdout) = run(src) {
        assert_eq!(stdout, "three");
    }
}

/// `by h`：handler 的返回值成为 C 里的 `e`（JS 没有对应语法，这是 Sun 的扩展）。
#[test]
fn by_handler_transforms_the_error() {
    let src = r#"
function h(e) { print(e != nil); return "handled"; }
try {
    error("x");
} catch e by h {
    print(e);
}
"#;
    if let Some(stdout) = run(src) {
        // handler 拿到原始错误（非 nil），它的返回值成为 `e`
        assert_eq!(stdout, "true\nhandled");
    }
    let out = lua(r#"try { f(); } catch e by h { print(e); }"#);
    // handler 就是 xpcall 的第二个参数，原样传进去；C 仍然内联
    assert!(out.contains("_G.xpcall(function()"), "{}", out);
    assert_eq!(out.matches("function()").count(), 1, "{}", out);
}

/// `return` 的**值**也是在 try 里求值的：`return f()` 里 `f` 抛错要被同一个 catch 接住
/// （JS 同理——表达式属于 try 块的完成过程）。
#[test]
fn return_value_evaluation_happens_inside_try() {
    let src = r#"
function f() { error("boom"); }
function g() {
    try {
        return f();
    } catch e {
        return "caught";
    }
}
print(g());
function h() {
    try {
        return 1, f();
    } catch e {
        return "caught2";
    }
}
print(h());
"#;
    if let Some(stdout) = run(src) {
        assert_eq!(stdout, "caught\ncaught2");
    }
}

/// 假值也能被捕获：判断只看 `__sun_internal_ok`，不看错误值本身（`error(false)` / `error(nil)`
/// 都会让 `__sun_internal_err` 是假值，靠它判断会漏）。
#[test]
fn falsy_error_values_are_caught() {
    let src = r#"
try { error(false); } catch e { print("caught-false"); }
try { error(nil); } catch e { print("caught-nil"); }
print("done");
"#;
    if let Some(stdout) = run(src) {
        assert_eq!(stdout, "caught-false\ncaught-nil\ndone");
    }
}

/// catch 内联，所以 `...` 直接就是外层函数的可变参数（不必再往里透传一层）。
#[test]
fn vararg_is_visible_in_catch() {
    let src = r#"
function f(...) {
    try {
        error("x");
    } catch e {
        print("in-catch", ...);
    }
}
f(1, 2, 3);
"#;
    if let Some(stdout) = run(src) {
        assert_eq!(stdout, "in-catch\t1\t2\t3");
    }
}

/// try 是函数（或 chunk）的最后一条语句时，收尾的 `return` 仍然合法；
/// B 里 `return` 之后的代码永远不会跑（JS 的 unreachable 同理）。
#[test]
fn try_as_last_statement_returns_values() {
    let src = r#"
function g() {
    try {
        return "r";
        print("unreachable-in-B");
    } catch e {
        print("never-catch");
    }
}
print(g());
function last() {
    try { return 1, 2; } catch e { return 3, 4; }
}
print(last());
"#;
    if let Some(stdout) = run(src) {
        assert_eq!(stdout, "r\n1\t2");
    }
}

/// `by` 的 handler 自己抛错：走 Lua 的 xpcall 规则——handler 挂掉后
/// catch 拿到的是 `error in error handling`，而不是原来的错。
#[test]
fn erroring_by_handler_yields_error_in_error_handling() {
    let src = r#"
function h(e) { error("handler-boom"); }
try { error("orig"); } catch e by h { print(e); }
print("done");
"#;
    if let Some(stdout) = run(src) {
        assert_eq!(stdout, "error in error handling\ndone");
    }
}

/// 多层块（`do` / `while` / `for` / `do..until`）里的 try：跳转落在各自的目标层，
/// 不会多跳一层也不会少跳一层。
#[test]
fn jumps_target_the_right_loop_layer() {
    let src = r#"
function a() {
    do {
        for i = 0 -> 3 {
            try {
                if i == 1 { return "a-ret"; }
            } catch e {
            }
        }
    }
    return "a-no";
}
print(a());
let n = 0;
while n < 5 {
    n += 1;
    do {
        try {
            if n == 3 { break; }
            if n == 2 { continue; }
            print("n", n);
        } catch e {
        }
    }
    print("tail", n);
}
print("end", n);
let k = 0;
do {
    k += 1;
    try {
        if k == 2 { continue; }
        if k == 4 { break; }
        print("k", k);
    } catch e {
    }
} until k > 10;
print("kd", k);
"#;
    if let Some(stdout) = run(src) {
        assert_eq!(stdout, "a-ret\nn\t1\ntail\t1\nend\t3\nk\t1\nk\t3\nkd\t4");
    }
}

/// 把同一串控制流交给 JS 跑一遍，逐行比对输出。
///
/// 覆盖的是 try/catch 的完成状态（completion）：B 正常、B 抛、C 抛、B 返回、
/// C 返回、B 里 break/continue、C 里 break/continue、内层吞掉外层不跑。
/// 两边只打印标记，不打印错误对象本身（Lua 的 error 消息带 `文件:行` 前缀，
/// 这是 `error` 的差异，不是 try 的）。
#[test]
fn matches_js_completion_semantics() {
    let sun_src = r#"
function boom(m) { error(m); }
function push(v) { print(v); }
try { push("1b"); } catch e { push("1c"); }
try { boom("x"); push("2never"); } catch e { push("2c"); }
push("2after");
try {
    try { boom("x"); } catch e { boom("y"); }
} catch e2 { push("3outer"); }
function f1() {
    try { return "4ret"; } catch e { return "4c"; }
}
push(f1());
function f2() {
    try { boom("x"); } catch e { return "5c"; }
}
push(f2());
for i = 0 -> 4 {
    try {
        if i == 1 { continue; }
        if i == 3 { break; }
        push("6" .. i);
    } catch e { push("6c"); }
}
for i = 0 -> 4 {
    try { error("x"); } catch e {
        if i == 1 { continue; }
        if i == 3 { break; }
        push("7" .. i);
    }
}
try {
    try { boom("x"); } catch e { push("8inner"); }
    push("8after-inner");
} catch e2 { push("8outer"); }
"#;
    let js_src = r#"
function boom(m) { throw m; }
function push(v) { console.log(v); }
try { push("1b"); } catch (e) { push("1c"); }
try { boom("x"); push("2never"); } catch (e) { push("2c"); }
push("2after");
try { try { boom("x"); } catch (e) { boom("y"); } } catch (e2) { push("3outer"); }
function f1() { try { return "4ret"; } catch (e) { return "4c"; } }
push(f1());
function f2() { try { boom("x"); } catch (e) { return "5c"; } }
push(f2());
for (let i = 0; i < 4; i++) {
    try { if (i === 1) continue; if (i === 3) break; push("6" + i); } catch (e) { push("6c"); }
}
for (let i = 0; i < 4; i++) {
    try { boom("x"); } catch (e) { if (i === 1) continue; if (i === 3) break; push("7" + i); }
}
try { try { boom("x"); } catch (e) { push("8inner"); } push("8after-inner"); } catch (e2) { push("8outer"); }
"#;
    let Some(r) = node(js_src) else {
        eprintln!("跳过：没找到 node");
        return;
    };
    assert!(
        r.status.success(),
        "--- node stderr ---\n{}",
        String::from_utf8_lossy(&r.stderr)
    );
    let js = String::from_utf8_lossy(&r.stdout)
        .replace("\r\n", "\n")
        .trim()
        .to_string();
    let Some(sun) = run(sun_src) else { return };
    assert_eq!(sun, js, "\n--- Sun ---\n{}\n--- JS ---\n{}", sun, js);
}

/// try 在循环里：B 里的 `break` / `continue` 得穿出闭包，C 不跑。
#[test]
fn break_and_continue_escape_try() {
    let src = r#"
for i = 0 -> 4 {
    try {
        if i == 1 { continue; }
        if i == 3 { break; }
        print("i", i);
    } catch e {
        print("ce");
    }
}
print("done");
"#;
    if let Some(stdout) = run(src) {
        assert_eq!(stdout, "i\t0\ni\t2\ndone");
    }
}

/// 逃逸标志是「每个函数一份」的，落点用完必须清零；而且没用到 continue 的循环
/// 不能凭空生成 `goto`（标签不存在），循环外的 try 也不能生成 `break`。
#[test]
fn escaped_jumps_do_not_leak_between_tries() {
    let src = r#"
let n = 0;
while n < 2 {
    n += 1;
    try {
        if n == 1 { continue; }
        print("n", n);
    } catch e {
        print("ce");
    }
}
try {
    error("x");
} catch e {
    print("ce2");
}
print("done");
"#;
    if let Some(stdout) = run(src) {
        assert_eq!(stdout, "n\t2\nce2\ndone");
    }
    // 第二层循环之后没有 continue 的循环，不该出现 goto
    let out = lua("try { error(\"x\"); } catch e { }");
    assert!(!out.contains("goto"), "{}", out);
    assert!(!out.contains("break"), "{}", out);
}

#[test]
fn vararg_passes_through_try() {
    let src = r#"
function f(...) {
    try {
        let a, b = ...;
        print(a, b);
        return a;
    } catch e {
        return "caught";
    }
}
print(f(1, 2));
"#;
    if let Some(stdout) = run(src) {
        assert_eq!(stdout, "1\t2\n1");
    }
    let out = lua(src);
    // 闭包要可变参数，调用处把 `...` 透传进去
    assert!(out.contains("_G.pcall(function(...)"), "{}", out);
    assert!(out.contains("end, ...)"), "{}", out);
}

/// `catch e` 里的 `e` 是普通局部变量：可以赋值，也能遮蔽外层 `const`。
#[test]
fn catch_variable_is_a_normal_local() {
    let out = lua_no_attrs(
        r#"let const c = 1;
try { error("x"); } catch c { c = c .. "!"; print(c); }"#,
    );
    assert!(out.contains("local c = __sun_internal_err"), "{}", out);
}

// ---------------------------------------------------------------------------
// throw
// ---------------------------------------------------------------------------

/// 一律走 `_G.error`：用户声明了同名局部 `error` 时也调得到真正的那个。
#[test]
fn throw_uses_global_error() {
    let out = lua(r#"let error = 1; throw "x";"#);
    assert!(out.contains("_G.error(\"x\")"), "{}", out);
    // 没写偏移就不传第二个实参（默认 level 1，指向 throw 自己那行）
    assert!(!out.contains("_G.error(\"x\","), "{}", out);
}

/// 偏移原样传下去，编译器不替用户加减栈层数。
#[test]
fn throw_offset_is_verbatim() {
    let out = lua(r#"function f() { try { throw "x" -> 2; } catch e { } }"#);
    assert!(out.contains("_G.error(\"x\", 2)"), "{}", out);
    // 只有一层 try 也不会变成 3
    assert!(!out.contains("_G.error(\"x\", 3)"), "{}", out);
}

#[test]
fn throw_is_caught_and_control_continues() {
    let src = r#"
function f() {
    try { throw "boom"; } catch e { print("caught"); }
    print("after");
}
f();
"#;
    if let Some(stdout) = run(src) {
        assert_eq!(stdout, "caught\nafter");
    }
    // 抛出去的值不改写：非字符串原样交给 pcall 的第二个返回值。
    // （数字故意不用——Lua 5.1/LuaJIT 的 `error` 会把数字当字符串，拼上位置；
    //  5.2+ 才原样保留。这不是 throw 的职责，交给 Lua 版本去决定。）
    let src = r#"
let t = {k = 1};
let ok, err = pcall(function() { throw t; });
print(ok, err == t);
"#;
    if let Some(stdout) = run(src) {
        assert_eq!(stdout, "false\ttrue");
    }
}

// ---------------------------------------------------------------------------
// import
// ---------------------------------------------------------------------------

/// 没写 `->` 时绑到路径最后一段。
#[test]
fn import_binds_last_path_segment() {
    assert_eq!(lua("import a.b.c;"), "local c = _G.require(\"a.b.c\")\n");
    assert_eq!(
        lua("import utils;"),
        "local utils = _G.require(\"utils\")\n"
    );
}

#[test]
fn import_as_renames() {
    assert_eq!(
        lua("import a.b.c as m;"),
        "local m = _G.require(\"a.b.c\")\n"
    );
}

/// 带 `->`：模块只取一次，各项按字段名取出来。
#[test]
fn import_items_destructure() {
    let out = lua("import a.b.c -> x, y as z;");
    assert!(
        out.contains("local __sun_internal_import1 = _G.require(\"a.b.c\")"),
        "{}",
        out
    );
    assert!(
        out.contains("local x, z = __sun_internal_import1.x, __sun_internal_import1.y"),
        "{}",
        out
    );
    // 每个项都登记成了新变量：`let` 能遮蔽、也能再赋值
    assert_eq!(
        lua("import a.b.c -> x; x = 2;").lines().last().unwrap(),
        "x = 2"
    );
}

#[test]
fn import_items_run() {
    let src = r#"
import a.b.c -> x, y as z;
print(x, z);
"#;
    let out = emit(src, "").unwrap();
    // 把 require 换成查表，别依赖真实文件
    let prog = format!(
        "local __mods = {{['a.b.c'] = {{x = 1, y = 2}}}}\n\
         _G.require = function(n) return __mods[n] end\n{}\n",
        out.code
    );
    if let Some(r) = luajit(&prog) {
        assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
        let stdout = String::from_utf8_lossy(&r.stdout).replace("\r\n", "\n");
        assert_eq!(stdout.trim(), "1\t2");
    }
}

/// `throw` 只跳过本轮：被 catch 之后循环照常往下走。
#[test]
fn throw_in_loop_only_skips_that_iteration() {
    let src = r#"
for i = 0 -> 3 {
    try {
        if i == 1 { throw "mid"; }
        print("ok", i);
    } catch e {
        print("caught", i);
    }
}
print("done");
"#;
    if let Some(stdout) = run(src) {
        assert_eq!(stdout, "ok\t0\ncaught\t1\nok\t2\nok\t3\ndone");
    }
}

/// catch 里再 `throw`：原样上冒，外层拿到的是内层抛出的那个值，不包装。
#[test]
fn throw_in_catch_propagates_unwrapped() {
    let src = r#"
function f() {
    try {
        try {
            throw {msg = "inner"};
        } catch e {
            throw {msg = "outer", inner = e.msg};
        }
    } catch e2 {
        print(e2.msg, e2.inner);
    }
}
f();
"#;
    if let Some(stdout) = run(src) {
        assert_eq!(stdout, "outer\tinner");
    }
    // 内层抛的错只会被内层 catch 接一次，修改后再抛出去，外层直接收
    let out = lua(r#"try { try { throw "a"; } catch e { throw "b"; } } catch e2 { print(e2); }"#);
    // 两层 try = 两个 pcall，不是三层
    assert_eq!(out.matches("_G.pcall(").count(), 2, "{}", out);
}

/// 偏移可以是运行期表达式，原样当 `error` 的第二个实参。
#[test]
fn throw_offset_may_be_an_expression() {
    let out = lua(r#"function f(n) { try { throw "x" -> n; } catch e { } }"#);
    assert!(out.contains("_G.error(\"x\", n)"), "{}", out);
}

/// 多返回值只取第一个：`f()` 直接当实参会把第二个值顶到 `level` 上。
#[test]
fn throw_truncates_multi_value() {
    let out = lua("function g() { return 1, 2; } try { throw g(); } catch e { }");
    assert!(out.contains("_G.error((g()))"), "{}", out);

    let src = r#"
function g() { return "first", 2, 3; }
try { throw g(); } catch e { print(e); }
"#;
    if let Some(stdout) = run(src) {
        // 位置前缀随 Lua 版本走，只认「抛出去的是第一个值」这件事
        assert!(stdout.contains("first"), "{}", stdout);
        assert!(!stdout.contains("second"), "{}", stdout);
    }
}

/// `throw ...` 在 try 体里：闭包要可变参数，值也只取第一个。
#[test]
fn throw_vararg_passes_through_try() {
    let src = r#"
function f(...) {
    try { throw ...; } catch e { print(e); }
}
f("v1", "v2");
"#;
    if let Some(stdout) = run(src) {
        assert!(stdout.ends_with("v1"), "{}", stdout);
    }
    let out = lua(src);
    assert!(out.contains("_G.pcall(function(...)"), "{}", out);
    assert!(out.contains("end, ...)"), "{}", out);
    assert!(out.contains("_G.error((...))"), "{}", out);
}

/// 抛 `nil` 也能捕获：判断只看 `__sun_internal_ok`，不看抛出的值。
#[test]
fn throw_nil_is_caught() {
    let src = r#"
try { throw nil; } catch e { print(e == nil); }
print("after");
"#;
    if let Some(stdout) = run(src) {
        assert_eq!(stdout, "true\nafter");
    }
}

/// `->` 里每一项都能用 `as` 改名。
#[test]
fn import_every_item_can_be_renamed() {
    let out = lua("import a.b -> y as p, z as q;");
    assert!(
        out.contains("local p, q = __sun_internal_import1.y, __sun_internal_import1.z"),
        "{}",
        out
    );
}

/// 每条 import 的临时变量各拿各的号，不会互相覆盖。
#[test]
fn import_temp_names_are_unique() {
    let out = lua("import a -> x; import b -> y;");
    assert!(
        out.contains("local __sun_internal_import1 = _G.require(\"a\")"),
        "{}",
        out
    );
    assert!(
        out.contains("local __sun_internal_import2 = _G.require(\"b\")"),
        "{}",
        out
    );
    assert!(
        out.contains("local x = __sun_internal_import1.x"),
        "{}",
        out
    );
    assert!(
        out.contains("local y = __sun_internal_import2.y"),
        "{}",
        out
    );
}

/// 拿多个项时 `require` 只调一次（模块返回 `nil` 时多次调会重复执行）。
#[test]
fn import_calls_require_once() {
    let src = r#"
import a.b -> x, y as z;
print(x, z);
"#;
    let out = emit(src, "").unwrap();
    let prog = format!(
        "local __calls = 0\n\
         _G.require = function(n) __calls = __calls + 1; return {{x = 1, y = 2}} end\n\
         {}\n\
         print(__calls)\n",
        out.code
    );
    if let Some(r) = luajit(&prog) {
        assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
        let stdout = String::from_utf8_lossy(&r.stdout).replace("\r\n", "\n");
        assert_eq!(stdout.trim().lines().last().unwrap(), "1");
    }
}

/// import 引入的名字是当前块的新局部：外层同名 `const` 拦不住它，它也拦不住外层。
#[test]
fn import_name_shadows_outer_const() {
    // 函数里的 `c` 是 import 带来的新局部，可以赋值
    let out = lua_no_attrs("let const c = 1; function f() { import a.b.c; c = 2; }");
    assert!(out.contains("local c = _G.require(\"a.b.c\")"), "{}", out);
    // 顶层 import 来的 `c` 同样是普通局部，赋值不该被 `const` 检查拦
    let _ = lua_no_attrs("import a.b.c; c = 2;");
}

/// import 在函数体里就是该函数的局部变量，不会漏到外面。
#[test]
fn import_inside_function_is_local() {
    let out = lua("function g() { import a.b.c; return c; }");
    assert!(out.contains("local c = _G.require(\"a.b.c\")"), "{}", out);
    // 只有函数里那一处声明，顶层没有再冒一个出来
    assert_eq!(out.matches("local c = _G.require").count(), 1, "{}", out);
}

/// 不写偏移时 `error` 的默认 level 1 指向 throw 自己那行——位置能映射回 Sun。
#[test]
fn throw_position_maps_back_to_sun() {
    // 只定义不调用：下面用 pcall 接住，不然错误直接终止整个脚本
    let src = "function f() {\n    throw \"boom\";\n}\n";
    let out = emit(src, "a.sun").unwrap();
    let (line, _) = lua_pos(&out.code, "_G.error(\"boom\")");
    let prog = format!(
        "{}\n{}\nlocal ok, msg = pcall(f)\nprint(msg)\nprint(_e.path .. \":\" .. _e.transformLine({}))",
        out.code,
        sun_entry(),
        line
    );
    if let Some(r) = luajit(&prog) {
        assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
        let stdout = String::from_utf8_lossy(&r.stdout).replace("\r\n", "\n");
        let lines: Vec<&str> = stdout.trim().lines().collect();
        // 第一行是 Lua 自己加的「文件:行: 消息」，行号是生成后的 Lua 行
        assert!(
            lines[0].contains(&format!(":{}: boom", line)),
            "位置没落在 throw 那行：{}",
            lines[0]
        );
        // 第二行是翻回 Sun 的：`throw` 在 Sun 第 2 行
        assert_eq!(lines[1], "a.sun:2");
    }
}

// ---------------------------------------------------------------------------
// Lua 关键字 / 内部命名空间
// ---------------------------------------------------------------------------

/// Sun 允许用 Lua 的关键字当标识符，落下去要改名。
#[test]
fn lua_keywords_are_renamed() {
    let out = lua("let end = 1; print(end);");
    assert!(out.contains("local __sun_internal_kw_end = 1"), "{}", out);
    assert!(out.contains("print(__sun_internal_kw_end)"), "{}", out);
    if let Some(stdout) = run("let local = 4; print(local);") {
        assert_eq!(stdout, "4");
    }
}

/// 字段是**字符串键**，不改名，只把 `a.end` / `{end = 1}` 写成方括号。
#[test]
fn keyword_fields_use_brackets() {
    let out = lua("let t = {end = 1, local = 2}; print(t.end);");
    assert!(out.contains("{[\"end\"] = 1, [\"local\"] = 2}"), "{}", out);
    assert!(out.contains("t[\"end\"]"), "{}", out);
    assert!(!out.contains("t.end"), "{}", out);
}

/// 方法名是关键字时写不出 `obj:end()`，退成 `obj["end"](obj)`。
#[test]
fn keyword_method_falls_back_to_bracket_call() {
    let src = "let o = {end = function(self) { return 9; }}; print(o:end());";
    let out = lua(src);
    assert!(out.contains("o[\"end\"](o)"), "{}", out);
    if let Some(stdout) = run(src) {
        assert_eq!(stdout, "9");
    }
}

/// 生成了 `_G.pcall` / `_G.error` / `_G.require`：用户声明同名局部也挡不住。
#[test]
fn global_functions_survive_shadowing() {
    let src = r#"
let pcall = 1;
let error = 2;
let require = 3;
try { throw "boom"; } catch e { print("caught"); }
import a.b;
print(pcall, error, require);
"#;
    let out = lua(src);
    assert!(out.contains("_G.pcall(function()"), "{}", out);
    assert!(out.contains("_G.error(\"boom\")"), "{}", out);
    assert!(out.contains("_G.require(\"a.b\")"), "{}", out);
    // 注入的位置表也不吃局部的 `debug`
    let injected = emit(src, "a.sun").unwrap().code;
    assert!(injected.contains("_G.debug.getinfo"), "{}", injected);
}

/// 用户手写了内部名的字面量，前缀要自动换一个，不能撞。
#[test]
fn internal_prefix_avoids_user_identifiers() {
    let src = "let __sun_internal_ret = 5;\nfunction f() { try { return 1; } catch e { return 2; } }\nprint(f(), __sun_internal_ret);\n";
    let out = lua(src);
    assert!(out.contains("__sun2_internal_ret"), "{}", out);
    assert!(out.contains("__sun_internal_ret = 5"), "{}", out);
    if let Some(stdout) = run(src) {
        assert_eq!(stdout, "1\t5");
    }
}

// ---------------------------------------------------------------------------
// class
// ---------------------------------------------------------------------------

/// 类就落成「普通表 + 元表」：名字先声明、再赋表，`new` 造实例后一定返回 self。
#[test]
fn class_lowers_to_table_and_metatable() {
    let out = lua(r#"class Test { init(a) { self.a = a; } }
class Child extends Test { static a = 0; b = 2; static foo(x) { return x; } }"#);

    // 名字先声明、再填内容：把函数塞进表字面量时 `Child` 会绑到外层同名变量
    assert!(out.contains("local Child\nChild = {}"), "{}", out);
    assert!(out.contains("Child.__index = Child"), "{}", out);
    // extends 只求值一次，元表和字段链共用这个局部
    assert!(
        out.contains("local __sun_internal_super1 = Test"),
        "{}",
        out
    );
    assert!(
        out.contains("_G.setmetatable(Child, __sun_internal_super1)"),
        "{}",
        out
    );
    // 实例字段进 `_attrs`，静态字段落在类表上
    assert!(out.contains("self.b = 2"), "{}", out);
    assert!(out.contains("Child.a = 0"), "{}", out);
    // 实例方法补隐式 self；static 方法不补
    assert!(out.contains("Test.init = function(self, a)"), "{}", out);
    assert!(out.contains("Child.foo = function(x)"), "{}", out);
    assert!(out.contains("Child.new = function(...)"), "{}", out);
    assert!(out.contains("return self"), "{}", out);
}

/// 用户给的例子原样跑：`init` 收到构造实参，静态字段/方法可用。
#[test]
fn class_matches_the_intended_structure_at_runtime() {
    let src = r#"
class Test {
    init(a) {
        self.a = a;
    }
}
class Child extends Test {
    static a = 0;
    b = 2;
    static foo(a) {
        return a * 2;
    }
}
let t = Test.new(1);
print(t.a);
let c = Child.new(5);
print(c.a, c.b);
print(Child.foo(3), Child.a, Test.a);
"#;
    if let Some(stdout) = run(src) {
        // `Child.new` 没写 init，继承到 `Test.init`；`Test.a` 是静态字段（类表上）
        assert_eq!(stdout, "1\n5\t2\n6\t0\tnil");
    }
}

/// 实例字段沿继承链按「父先子后」初始化，`init` 可以显式调父类的。
#[test]
fn class_fields_and_init_inherit_in_order() {
    let src = r#"
class A {
    x = 1;
    init(v) { self.tag = "A"; self.v = v; }
    who() { return "A:" .. self.tag; }
}
class B extends A {
    y = 2;
    init(v) { A.init(self, v); self.tag = "B"; }
    who() { return "B:" .. self.tag; }
}
class C extends B {
    z = 3;
}
let c = C.new(9);
print(c.x, c.y, c.z, c.v, c.tag);
print(c:who());
"#;
    if let Some(stdout) = run(src) {
        // 字段顺序：A.x → B.y → C.z；init 解析到 B，B 里调了 A.init
        assert_eq!(stdout, "1\t2\t3\t9\tB\nB:B");
    }
}

/// 静态字段的初值能引用类自己，也能沿元表拿到父类的静态成员。
#[test]
fn class_static_fields_see_class_and_parent() {
    let src = r#"
class P {
    static base = 10;
    static doubled = P.base * 2;
}
class Q extends P {
    static own = P.base + 1;
    static inherited = Q.base;
}
print(P.base, P.doubled, Q.own, Q.inherited);
"#;
    if let Some(stdout) = run(src) {
        assert_eq!(stdout, "10\t20\t11\t10");
    }
}

/// 没有 `init` 也能构造（`new` 里对 init 做了 nil 判断），而且照样返回实例。
#[test]
fn class_without_init_still_returns_instance() {
    let src = r#"
class NoInit {
    b = 7;
}
let n = NoInit.new();
print(n.b, n.init == nil, type(n));
"#;
    if let Some(stdout) = run(src) {
        assert_eq!(stdout, "7\ttrue\ttable");
    }
    let out = lua("class Empty {}");
    assert!(out.contains("if self.init ~= nil then"), "{}", out);
}

/// 成员的构造实参原样交给 `init`（含 `...`）。
#[test]
fn class_init_receives_constructor_arguments() {
    let src = r##"
class V {
    init(...) {
        self.first = ...;
        self.count = select("#", ...);
    }
}
let v = V.new(1, 2, 3);
print(v.first, v.count);
"##;
    if let Some(stdout) = run(src) {
        assert_eq!(stdout, "1\t3");
    }
}

/// Sun 允许把 Lua 的关键字当成员名：方法/字段都退成方括号写法。
#[test]
fn class_keyword_members_use_brackets() {
    let src = r#"
class K {
    static local = 2;
    goto = 3;
    end() { return "method-end"; }
    repeat(a) { return "method-repeat:" .. a; }
}
let k = K.new();
print(K["local"], k.goto, k:end(), k:repeat("x"));
"#;
    let out = lua(src);
    assert!(out.contains(r#"K["local"] = 2"#), "{}", out);
    assert!(out.contains(r#"K["end"] = function(self)"#), "{}", out);
    assert!(out.contains(r#"self["goto"] = 3"#), "{}", out);
    if let Some(stdout) = run(src) {
        assert_eq!(stdout, "2\t3\tmethod-end\tmethod-repeat:x");
    }
}

/// 装饰器：类套 `Class = dec(Class)`，成员套 `Class.m = dec(Class.m)`。
#[test]
fn class_and_member_decorators() {
    let src = r#"
function dec(cls) {
    cls.decorated = true;
    return cls;
}
function mdec(f) {
    return function(self, a) { return "wrapped:" .. a; };
}
@dec class D {
    @mdec greet(a) {
        return a;
    }
}
let d = D.new();
print(d.decorated, D.decorated, d:greet("hi"));
"#;
    let out = lua(src);
    assert!(out.contains("D = dec(D)"), "{}", out);
    assert!(out.contains("D.greet = mdec(D.greet)"), "{}", out);
    if let Some(stdout) = run(src) {
        assert_eq!(stdout, "true\ttrue\twrapped:hi");
    }
}

/// 三个保留名各有各的说法：`new` / `__index` / 显式 `self`。
#[test]
fn class_reserved_names_are_rejected() {
    assert!(err("class X { new() {} }").contains("`new`"));
    assert!(err("class X { static new = 1; }").contains("`new`"));
    assert!(err("class X { __index() {} }").contains("`__index`"));
    assert!(err("class X { init(self, a) {} }").contains("隐式形参"));
    // 实例字段的初值在构造时求值，那里没有 `...`
    assert!(err("function f(...) { class Y { b = ...; } }").contains("可变参数"));
}

/// 类可以在函数、`do` 块、`try` 体里：作用域跟块走，静态初值照样能用外层的 `...`。
#[test]
fn class_is_a_block_statement() {
    let src = r#"
function make(...) {
    class Local {
        static v = ...;
        init(a) { self.a = a; }
    }
    return Local.new(7);
}
let o = make(42);
print(o.a, o.v);
function inTry(...) {
    try {
        class T {
            static v = ...;
        }
        return T.v;
    } catch e {
        return "err";
    }
}
print(inTry(5));
do {
    class Inner { init() { self.x = 1; } }
    print(Inner.new().x);
}
print(Inner);
"#;
    let out = lua(src);
    // try 体进了闭包，静态初值用的 `...` 要跟着透传
    assert!(out.contains("_G.pcall(function(...)"), "{}", out);
    assert!(out.contains("T.v = ..."), "{}", out);
    if let Some(stdout) = run(src) {
        // 块作用域：出了 `do` 就看不到 Inner
        assert_eq!(stdout, "7\t42\n5\n1\nnil");
    }
}

// ---------------------------------------------------------------------------
// enum
// ---------------------------------------------------------------------------

/// 枚举落成一个继承 `_SunEnum` 的类 + 一串实例成员（含序号与「实例 → 名字」的反查）。
#[test]
fn enum_lowers_to_a_class_of_instances() {
    let out = lua("enum Test { A, B = 2, C }");
    for needle in [
        "local Test",
        "Test = {}",
        "Test.__index = Test",
        "Test.new = function",
        // 基类只有一份：挂上、记住类型名、复制元方法
        "setmetatable(Test, _G._SunEnum)",
        "Test._sunEnumType = \"Test\"",
        "Test.__tostring = _G._SunEnum.__tostring",
        "Test.A = Test.new(0)",
        "Test[Test.A] = \"A\"",
        "Test.B = Test.new(2)",
        "Test[Test.B] = \"B\"",
        "Test.C = Test.new(3)",
        "Test[Test.C] = \"C\"",
    ] {
        assert!(out.contains(needle), "缺少 `{}`：\n{}", needle, out);
    }
    // 每个枚举不再各生成一份 init / value
    assert!(!out.contains("Test.init ="), "{}", out);
    assert!(!out.contains("Test.value ="), "{}", out);
    // 隐式值是「上一个成员 + 1」：显式值会重置序列，浮点保持浮点
    assert!(lua("enum E { A = 5, B, C = 1.5, D }").contains("E.D = E.new(2.5)"));
}

/// 基类补的东西：`name()` 报成员名，`__tostring` 拼成 `枚举.成员`。
#[test]
fn enum_members_print_as_type_dot_member() {
    let src = r#"
enum Color {
    RED, GREEN = 2
}
print(Color.GREEN);
print(Color.GREEN:name(), Color.RED:name());
print(tostring(Color.RED) .. "!");
print(Color);
"#;
    if let Some(stdout) = run(src) {
        assert_eq!(stdout, "Color.GREEN\nGREEN\tRED\nColor.RED!\n<enum Color>");
    }
    // 空枚举没有成员，但类型名照样挂在类表上
    assert!(lua("enum Empty {}").contains("Empty._sunEnumType = \"Empty\""));
}

/// 成员是实例：序号在 `value()` 上，名字靠 `Enum[成员]` 反查，`isof` 也认。
#[test]
fn enum_members_behave_like_instances() {
    let src = r#"
enum Test {
    A, B = 2, C
}
print(Test.A:value(), Test.B:value(), Test.C:value());
print(Test[Test.A], Test[Test.B], Test[Test.C]);
print(Test.A isof Test);
print(Test.A == Test.B, Test.A == Test.A);
"#;
    if let Some(stdout) = run(src) {
        assert_eq!(stdout, "0\t2\t3\nA\tB\tC\ntrue\nfalse\ttrue");
    }
}

/// 同值成员各有各的实例，反查互不干扰（以前是「后写的覆盖前面的」）。
#[test]
fn enum_duplicate_values_are_still_distinct_members() {
    let src = r#"
enum E { A = 1, B = 1 }
print(E.A:value(), E.B:value());
print(E[E.A], E[E.B]);
print(E.A == E.B);
"#;
    if let Some(stdout) = run(src) {
        assert_eq!(stdout, "1\t1\nA\tB\nfalse");
    }
}

/// 成员名可以是 Lua 关键字：类表上退成方括号键。
#[test]
fn enum_keyword_members_use_brackets() {
    let src = r#"
enum K {
    end, local = 3
}
print(K["end"]:value(), K["local"]:value());
print(K[K["end"]], K[K["local"]]);
"#;
    let out = lua(src);
    assert!(out.contains(r#"K["end"] = K.new(0)"#), "{}", out);
    assert!(out.contains(r#"K["local"] = K.new(3)"#), "{}", out);
    if let Some(stdout) = run(src) {
        assert_eq!(stdout, "0\t3\nend\tlocal");
    }
}

/// 空枚举就是空类：能 `new`，但没有成员。
#[test]
fn empty_enum_is_an_empty_class() {
    let src = r#"
enum Empty {}
let e = Empty.new();
print(type(e), e:value(), e:name());
"#;
    let out = lua(src);
    assert!(out.contains("Empty.__index = Empty"), "{}", out);
    assert!(out.contains("Empty.new = function"), "{}", out);
    assert!(out.contains("setmetatable(Empty, _G._SunEnum)"), "{}", out);
    if let Some(stdout) = run(src) {
        assert_eq!(stdout, "table\tnil\tnil");
    }
}

/// 枚举是一次声明，不是常量：可以重新赋值；也可以在块里定义，出了块就没了。
#[test]
fn enum_is_a_block_statement() {
    let src = r#"
enum E { A }
E = nil;
do {
    enum Inner { X, Y }
    print(Inner.X:value(), Inner.Y:value(), Inner[Inner.Y]);
}
print(Inner);
"#;
    if let Some(stdout) = run(src) {
        assert_eq!(stdout, "0\t1\tY\nnil");
    }
    // 同名 `const` 被这次声明遮蔽，不算改常量
    lua_no_attrs("let const E = 1; enum E { A }");
}

/// 成员重名、值越界、占用生成的入口，都要在编译期说清楚。
#[test]
fn enum_rejects_duplicate_names_and_overflow() {
    assert!(err("enum E { A, A }").contains("出现了两次"));
    // 字面量本身就超出 i64
    assert!(err("enum E { A = 9223372036854775808 }").contains("64 位"));
    // 隐式加 1 溢出
    assert!(err("enum E { A = 9223372036854775807, B }").contains("64 位"));
    // `new` / `init` / `value` / `name` / `__index` / `__tostring` / `_sunEnumType`
    // 都是类表上的入口
    for name in [
        "new",
        "init",
        "value",
        "name",
        "__index",
        "__tostring",
        "_sunEnumType",
    ] {
        assert!(
            err(&format!("enum E {{ {} }}", name)).contains("不能当成员名"),
            "`{}` 应该被拒绝",
            name
        );
    }
}

// ---------------------------------------------------------------------------
// 标签
// ---------------------------------------------------------------------------

/// 带标签的循环：`break L` 落在循环**后面**，`continue L` 落在循环体**末尾**，
/// 两者都是 `goto`，所以从内层循环跳出去也不用一层层 `break`。
#[test]
fn labeled_loops_jump_to_their_own_labels() {
    let src = r#"
label outer: for i = 0 -> 2 {
    for j = 0 -> 2 {
        if j == 1 { continue outer; }
        print("a", i, j);
    }
}
print("mid");
label L: while true {
    try {
        print("b");
        break L;
    } catch e { }
    print("never");
}
print("end");
"#;
    let out = lua(src);
    assert!(out.contains("goto __sun_internal_continue0"), "{}", out);
    assert!(out.contains("::__sun_internal_continue0::"), "{}", out);
    assert!(out.contains("goto __sun_internal_done2"), "{}", out);
    // `break` 的落点在循环外面
    assert!(
        out.contains("::__sun_internal_done2::\nprint(\"end\")"),
        "{}",
        out
    );
    if let Some(stdout) = run(src) {
        assert_eq!(stdout, "a\t0\t0\na\t1\t0\na\t2\t0\nmid\nb\nend");
    }
}

/// 带标签的 `do` 块只提供 `break`：它没有「下一轮」，`continue` 过去等于跳过块尾。
#[test]
fn labeled_block_only_breaks() {
    let src = r#"
label L: do {
    print("in");
    try {
        break L;
    } catch e { }
    print("never");
}
print("after");
"#;
    let out = lua(src);
    assert!(out.contains("::__sun_internal_done0::"), "{}", out);
    if let Some(stdout) = run(src) {
        assert_eq!(stdout, "in\nafter");
    }
    let msg = err("label L: do { continue L; }");
    // 提示里两边都带上单引号，用户照着抄就能用
    assert!(msg.contains("只能 `break L`"), "实际消息：{}", msg);
    assert!(msg.contains("不能 `continue L`"), "实际消息：{}", msg);
}

/// 不带标签的 `break` 仍然只认循环：中间的 `do` 块不算，直接跳出最内层循环。
#[test]
fn unlabeled_break_skips_do_blocks() {
    let src = r#"
let n = 0;
while n < 3 {
    n += 1;
    label L: do {
        if n == 2 { break; }
        print("n", n);
    }
    print("body", n);
}
"#;
    let out = lua(src);
    // 这层 `do` 块没有任何 `break L`，就不该生成落点标签
    assert!(!out.contains("__sun_internal_done"), "{}", out);
    if let Some(stdout) = run(src) {
        assert_eq!(stdout, "n\t1\nbody\t1");
    }
}

/// 标签要穿出 try 闭包：里层收尾只往外送一层，落点由外层派发；
/// 标签在 try 体里则完全不用逃逸。
#[test]
fn labels_escape_try_closures() {
    let src = r#"
label A: while true {
    try {
        try {
            break A;
        } catch e { print("inner"); }
    } catch e2 { print("outer"); }
    print("never2");
}
print("ok");
label M: for i = 0 -> 2 {
    for j = 0 -> 2 {
        try {
            if j == 1 { continue M; }
            print("m", i, j);
        } catch e { }
    }
}
print("end");
try {
    label L: do {
        print("in");
        break L;
        print("never");
    }
} catch e { }
"#;
    let out = lua(src);
    // 两层 pcall 夹着同一个目标：里层 `if esc ~= 0 then return end`，外层才派发
    assert!(out.contains("goto __sun_internal_done0"), "{}", out);
    assert!(out.contains("goto __sun_internal_continue1"), "{}", out);
    assert!(out.contains("__sun_internal_esc ~= 0"), "{}", out);
    if let Some(stdout) = run(src) {
        assert_eq!(stdout, "ok\nm\t0\t0\nm\t1\t0\nm\t2\t0\nend\nin");
    }
}

/// 同名标签内层优先（和 Lua 的标签可见性一致），生成的名字各自带编号不会撞。
#[test]
fn labels_shadow_by_innermost() {
    let src = r#"
label A: while true {
    label A: while true {
        break A;
    }
    print("inner done");
    break A;
}
print("shadow ok");
"#;
    if let Some(stdout) = run(src) {
        assert_eq!(stdout, "inner done\nshadow ok");
    }
}

/// `repeat` 的 `continue` 落在 `until` 之前：条件会重新求值，不是直接退出。
#[test]
fn labeled_repeat_until_continues_to_condition() {
    let src = r#"
let n = 0;
label R: do {
    n += 1;
    if n == 2 { continue R; }
    print("r", n);
} until n >= 3;
"#;
    if let Some(stdout) = run(src) {
        assert_eq!(stdout, "r\t1\nr\t3");
    }
}

/// 标签不跨函数：函数体里跳外层标签是编译错误（帧栈在函数边界清空）。
#[test]
fn labels_do_not_cross_functions() {
    assert!(err("label L: while true { function f() { break L; } }").contains("找不到标签"));
    assert!(err("label L: do { function f() { break L; } }").contains("找不到标签"));
    assert!(err("label L: do { function f() { break; } }").contains("只能出现在循环里"));
    let msg = err("break nope;");
    assert!(msg.contains("找不到标签 `nope`"), "实际消息：{}", msg);
    // 顺带提示标签在哪儿写（声明处要带 `label`）
    assert!(msg.contains("`label nope:`"), "实际消息：{}", msg);
    // 有带标签的 `do` 块时，裸 `break` 报错会提示写法
    assert!(err("label L: do { break; }").contains("`break L`"));
}

/// `repeat` 里的标签跳转（含穿出 try 闭包）：`continue` 回到 `until` 之前，
/// `break` 落在整个 `repeat` 之后。
#[test]
fn labels_work_in_repeat_with_try() {
    let src = r#"
let n = 0;
label R: do {
    n += 1;
    try {
        if n == 2 { continue R; }
        if n == 4 { break R; }
    } catch e { }
    print("r", n);
} until n >= 5;
print("after", n);
"#;
    if let Some(stdout) = run(src) {
        assert_eq!(stdout, "r\t1\nr\t3\nafter\t4");
    }
}

/// 循环体以 `break` 结尾、又用到了 `continue` 时，标签会排在 `break` 后面；
/// Lua 5.1 要求 `break` 是块尾，所以打印时得把它包进 `do ... end`。
#[test]
fn break_before_a_label_is_wrapped() {
    let src = r#"
let i = 0;
while i < 5 {
    i += 1;
    if i == 2 { continue; }
    break;
}
print(i);
"#;
    let out = lua(src);
    assert!(out.contains("do\n        break\n    end"), "{}", out);
    if let Some(stdout) = run(src) {
        assert_eq!(stdout, "1");
    }
}

/// 标签声明必须带 `label` 关键字：没有它的 `L:` 会被当成方法调用语句的开头。
/// `break L;` 里的 `L` 不需要关键字（`break` 后面的 `IDENT` 没有别的解释）。
#[test]
fn label_syntax_requires_keyword() {
    // 合法写法：声明处带 `label`，引用处只写名字
    lua_no_attrs("label L: do { break L; }");
    // 漏掉 `label`：`L:` 被当成方法调用语句开头，后面跟着关键字 `do` → 解析错误
    let msg = err("L: do { break L; }");
    assert!(msg.contains("意外的"), "实际消息：{}", msg);
    // 引用侧不需要关键字，但名字必须在外层有声明
    let msg = err("break nope;");
    assert!(msg.contains("找不到标签 `nope`"), "实际消息：{}", msg);
}

/// 标签名不参与变量重命名，所以 Lua 关键字也能当标签名（用 `#` 前缀的任意标识符写就行）。
#[test]
fn label_names_may_be_a_keyword() {
    let src = r#"
label #end: do {
    print("in");
    break #end;
    print("never");
}
print("after");
"#;
    let out = lua(src);
    assert!(out.contains("print(\"after\")"), "{}", out);
    if let Some(stdout) = run(src) {
        assert_eq!(stdout, "in\nafter");
    }
}

// ---------------------------------------------------------------------------
// 词汇：`#名字` 任意标识符、`--` 行注释、块注释
// ---------------------------------------------------------------------------

/// `#名字` 是「任意标识符」：`#` 只是解码时剥掉的前缀，Sun 关键字、Lua 关键字
/// 都能当变量名、表键、函数名，落到 Lua 侧再统一改名／改方括号键。
#[test]
fn hash_prefix_marks_any_identifier() {
    let src = r#"
let #end = 1;
let #local = 2;
let #if = 3;
let t = {#end = 10, #local = 20};
print(#end + #local + #if, t.end, t.local);
function #do() { return 4; }
class K { #local() { return 5; } }
print(#do(), K.new():#local());
"#;
    let out = lua(src);
    // 变量类（含函数名）：Lua 关键字改名，前缀统一是内部命名空间
    assert!(out.contains("local __sun_internal_kw_end = 1"), "{}", out);
    assert!(out.contains("local __sun_internal_kw_local = 2"), "{}", out);
    assert!(out.contains("function __sun_internal_kw_do()"), "{}", out);
    // 字段类、方法类：关键字退成方括号键
    assert!(out.contains(r#"{["end"] = 10, ["local"] = 20}"#), "{}", out);
    assert!(out.contains(r#"K["local"] = function(self)"#), "{}", out);
    if let Some(stdout) = run(src) {
        assert_eq!(stdout, "6\t10\t20\n4\t5");
    }
}

/// `--` 到行尾是注释；块注释里可以随便写 `*`（`/* **/` 这种也要过）。
#[test]
fn dash_comments_and_star_block_comments() {
    let src = r#"
-- 行注释：一直到换行
let x = 1; -- 行尾注释
/* 2 * 3 ** 4 */
let y = 2 * 3; /* 夹在中间 */ print(x + y);
/**/
/* 单独一颗星 * 后面还有字 */
print("done");
"#;
    let out = lua(src);
    // 注释内容不该有一星半点漏进生成代码
    assert!(!out.contains("行注释"), "{}", out);
    assert!(!out.contains("2 * 3 ** 4"), "{}", out);
    if let Some(stdout) = run(src) {
        assert_eq!(stdout, "7\ndone");
    }
}

/// `--` 是注释，但 `-=`、单个 `-` 仍是运算符：最长匹配不会把 `a -= 1` 吃掉。
#[test]
fn dash_does_not_eat_minus_operators() {
    let src = "let a = 3;\na -= 1;\nprint(a - -1);\n";
    let out = lua(src);
    assert!(out.contains("a = a - 1"), "{}", out);
    if let Some(stdout) = run(src) {
        assert_eq!(stdout, "3");
    }
}

/// `#` 不再是注释：单独一个 `#` 只能报词法错误，`#名字` 才是标识符。
#[test]
fn hash_alone_is_not_a_comment() {
    assert!(err("# 注释\nlet x = 1;").contains("词法错误"));
    // 反过来，`a--1` 里 `--1` 是注释，表达式就此断掉（和 Lua 一样，减负数要空格）
    assert!(err("let a = 3;\nlet b = a--1;\n").contains("源码意外结束"));
}

/// `example/` 下的示例工程必须能编译。
///
/// 语法或者降级改过之后，示例最容易烂在仓库里没人发现（它不在任何测试的
/// 覆盖范围内）。这里直接把每个 `*.sun` 都过一遍 [`emit`]。
#[test]
fn example_projects_compile() {
    fn collect(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(dir).expect("能读 example/") {
            let path = entry.expect("目录项").path();
            if path.is_dir() {
                collect(&path, out);
            } else if path.extension().is_some_and(|e| e == "sun") {
                out.push(path);
            }
        }
    }

    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("example");
    let mut files = Vec::new();
    collect(&root, &mut files);
    files.sort();
    assert!(!files.is_empty(), "example/ 里一个 .sun 都没有？");

    for file in files {
        let src = std::fs::read_to_string(&file).expect("读示例");
        let name = file
            .strip_prefix(&root)
            .unwrap_or(&file)
            .display()
            .to_string();
        emit(&src, &name).unwrap_or_else(|e| panic!("示例 `{name}` 编译失败：{}", e.message()));
    }
}

// ---------------------------------------------------------------------------
// iife：立即调用的块
// ---------------------------------------------------------------------------

/// `iife { … }` 是「立刻建、立刻调」的匿名函数，块里 `return` 的值就是它的值。
#[test]
fn iife_is_an_immediately_called_closure() {
    assert_eq!(
        lua("let x = iife { return 1; };"),
        "local x = (function()\n    return 1\nend)()\n"
    );
    // 多返回值照样传出来
    assert_eq!(
        lua("let a, b = iife { return 1, 2; };"),
        "local a, b = (function()\n    return 1, 2\nend)()\n"
    );
    // 作为子表达式：调用本身就是最高优先级，不用额外括号
    assert_eq!(
        lua("let y = iife { return 1; } + 2;"),
        "local y = (function()\n    return 1\nend)() + 2\n"
    );
}

/// 它是**函数边界**：`return` 只退出这个块，`break` / `continue` 落不到外层循环。
#[test]
fn iife_is_a_function_boundary() {
    let out = lua("function f() {\n    let x = iife { return 1; };\n    return x;\n}");
    assert!(
        out.contains("    local x = (function()\n        return 1\n    end)()"),
        "{out}"
    );
    assert!(out.contains("    return x\n"), "{out}");

    // 块里声明的东西不外泄
    assert!(lua("let x = iife { let t = 1; return t; };").contains("local t = 1"));
    assert!(lua("let t = 1;\nlet x = iife { let t = 2; return t; };").contains("local t = 2"));

    // 跳不出去
    assert!(err("while a { let x = iife { break; }; }").contains("break"));
    assert!(err("while a { let x = iife { continue; }; }").contains("continue"));
}

/// 块里用到 `...` 时闭包自动变参，调用处把 `...` 透传——和 if 表达式同一套规矩。
#[test]
fn iife_forwards_vararg() {
    let out = lua("function f(...) { return iife { return select(\"#\", ...); }; }");
    assert!(
        out.contains("(function(...)\n        return select(\"#\", ...)\n    end)(...)"),
        "{out}"
    );
    assert!(err("function f() { return iife { return ...; }; }").contains("可变参数"));

    let src = r##"
function f(...) { return iife { return select("#", ...); }; }
print(f(1, 2, 3));
"##;
    if let Some(out) = run(src) {
        assert_eq!(out, "3");
    }
}

/// 真机跑一遍：多分支取值 + 提前 `return`。
#[test]
fn iife_runs() {
    let src = r#"
let score = 75;
let grade = iife {
    if score >= 90 { return "A"; }
    if score >= 60 { return "B"; }
    return "F";
};
let small = iife {
    let a, b = 2, 3;
    return a if a < b else b;
};
print(grade, small);
"#;
    if let Some(out) = run(src) {
        assert_eq!(out, "B\t2");
    }
}
