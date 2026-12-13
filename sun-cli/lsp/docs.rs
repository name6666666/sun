//! 悬浮文档：关键字、以及编译器注入的全局。
//!
//! 这里只放「用户在问『这是什么』」的东西。本地符号的文档来自源码本身
//! （[`crate::lsp::symbols::Decl::signature`]）——鼠标停在 `update` 上看到的
//! 应该就是他写的那行 `update(dt) {`，而不是服务器另编一句话。
//!
//! 示例一律写成 `sun` 代码块：客户端会按 TextMate 语法给文档里的代码染色，
//! 于是 hover 里的代码和编辑器里的代码是同一个配色。
//!
//! **一条硬规矩：语义以 `src/semantics/lower.rs` 为准，不以「这个词看着像什么」为准。**
//! `raw` / `in` / `by` 都是一词多用，只写其中一种就会误导人（上一版就是 `raw`
//! 只讲了取长度、`in` 只讲了 `for … in`）。改语法或改降级时记得回来同步。
//!
//! 写法以 `src/parser.lalrpop` 为准。

/// 一个关键字。
pub struct Keyword {
    pub name: &'static str,
    /// 一句话概括（hover 标题）。
    pub title: &'static str,
    /// 语法骨架，`inline code` 展示。
    pub syntax: &'static str,
    /// 详细说明（markdown）。
    pub body: &'static str,
    /// 示例（`sun` 代码块，带染色）。
    pub example: &'static str,
}

/// 编译器注入的全局。
pub struct Global {
    pub name: &'static str,
    /// 一段 `sun` 代码：它在运行时是什么东西。
    pub signature: &'static str,
    pub body: &'static str,
    pub example: &'static str,
}

pub fn keyword(name: &str) -> Option<&'static Keyword> {
    KEYWORDS.iter().find(|k| k.name == name)
}

pub fn global(name: &str) -> Option<&'static Global> {
    GLOBALS.iter().find(|g| g.name == name)
}

/// 语法文件 `match { … }` 里的每一个关键字，一个不多一个不少
/// （和 `lexer::KEYWORDS` 的集合一致，有测试盯着）。
pub const KEYWORDS: &[Keyword] = &[
    Keyword {
        name: "function",
        title: "定义函数",
        syntax: "[ @装饰器 ] function 名字(形参) [ -> 返回类型 ] { 函数体 }",
        body: "具名函数。形参可以带默认值 `= 值`、可选标记 `名字?`；\n\
               `...` 是变长参数，只能放最后，在函数里当值用（要把多个值透传下去就写 `f(...)`）。\n\
               **类型注解（`名字: 类型`、`-> 返回类型`）语法里留了位置，但类型解析还没实现**，\n\
               现在写会解析失败——暂时别写。\n\
               不写名字就是**匿名函数表达式**：`let f = function(a) { return a; };`，一样是值。\n\
               要闭包不一定写 `function`：`对象:方法`（**不带括号**）就是绑好接收者的闭包，\n\
               详见 `class`。\n\
               `@装饰器` 按**逆序**套在函数外面：`@a @b function f` 得到 `a(b(f))`，\n\
               离函数最近的先执行（和 Python 一致），所以装饰器要写成「接收函数、返回函数」。",
        example: "function damage(hp, amount = 10) {\n    return hp - amount;\n}\n\nlet twice = function(x) {\n    return x * 2;\n};\n\n@memoize\nfunction fib(n) {\n    return n if n < 2 else fib(n - 1) + fib(n - 2);\n}",
    },
    Keyword {
        name: "return",
        title: "从函数返回",
        syntax: "return [ 值, 值, ... ] ;",
        body: "结束当前函数并返回。逗号分隔可以返回多个值（`return a, b;`）；不写值等价于\n\
               返回 `nil`。可以出现在任意嵌套的块里，`if` / `do` / `for` / `try` 里面都行。\n\
               `try` 的受保护块会被包进闭包（`pcall` 只吃函数），里面的 `return` 因此回不到\n\
               外层函数——编译器把它改写成「存值 + 置标记 + 退出闭包」，由 `try` 语句后面的\n\
               收尾代码真正返回。写代码时不用管这层，`try` 里照常 `return` 就行。",
        example: "function min_max(list) {\n    if list:len() == 0 {\n        return nil, nil;\n    }\n    return list[1], list[list:len()];\n}",
    },
    Keyword {
        name: "let",
        title: "声明局部变量",
        syntax: "let [ const | defer ] 名字 , ... [ = 值, ... ] ;",
        body: "声明局部变量，可见范围是它所在的那个块。可以一次声明多个（逗号分隔），\n\
               **整条语句只有一个 `=`**，右边的值按位置一一对应：`let a, b = 1, 2;`。\n\
               所以不能每个名字各带初值（`let a = 1, b = 2;` 不合法），要各自初始化就\n\
               分成两条 `let`。没有 `=` 时初值是 `nil`。类型标注只用于提示，不进 Lua。\n\
               属性写在名字前面，可以分别加：`let const MAX, MIN = 999, 0;`。\n\
               `const` 之后再赋值是编译期错误；`defer` 在离开作用域时自动关闭（必须在\n\
               声明时给值）。\n\
               内层块里的同名 `let` 会遮蔽外层，两个是不同的变量。",
        example: "let hp = 100;\nlet mp = 50;\nlet x, y = 1, 2;\nlet const MAX, MIN = 999, 0;\ndo {\n    let hp = 1;\n    print(hp);\n}",
    },
    Keyword {
        name: "break",
        title: "跳出循环",
        syntax: "break [ 标签 ] ;",
        body: "跳出循环。不带标签跳**最内层**；带标签跳 `label 名字:` 标的那一层，\n\
               多层嵌套里只想跳出外面那层时用。标签可以标在 `for` / `while` / `do`\n\
               （含 `do…until`）上。\n\
               降级成 `goto`：`break` 的落点在这层构造**之后**，所以从内层跳出来以后，\n\
               外层循环后面的代码照常执行，不会被跳过。",
        example: "label outer: while true {\n    for i = 0 -> 10 {\n        if i == 3 {\n            break outer;\n        }\n    }\n}",
    },
    Keyword {
        name: "continue",
        title: "跳过本轮循环",
        syntax: "continue [ 标签 ] ;",
        body: "跳到本轮循环的末尾，进入下一轮（`for` / `while` / `do…until` 都能用）。\n\
               对 `do…until` 来说「末尾」就是去求 `until` 的条件，不是直接跳出去。\n\
               带标签时作用于 `label 名字:` 标的那一层循环。\n\
               降级成 `goto`：循环体末尾按需插一个标签（没人 `continue` 就不插），\n\
               所以不会给每层循环都白加一个标签。",
        example: "for i = 0 -> 9 {\n    if i % 2 == 0 {\n        continue;\n    }\n    print(i);\n}",
    },
    Keyword {
        name: "in",
        title: "遍历迭代器 / 判断键在表里",
        syntax: "for 变量, ... in 迭代器 { 循环体 }      键 in 表",
        body: "两个用途，靠位置区分：\n\
               * `for … in`：右边是迭代器，`for k, v in pairs(t) { … }`。也可以给多个\n\
                 表达式（迭代器三元组）：`for k, v in next, t, nil { … }`。\n\
               * 表达式 `键 in 表`：判断键是否存在，降级成 `表[键] ~= nil`。\n\
                 **只有 `nil` 算不存在**——值是 `false` 的键照样算「在」。会触发\n\
                 `__index`（和 `t[k]` 的读语义一致）；想绕开元方法用 `键 raw in 表`。\n\
                 注意求值顺序：生成代码先算 `表` 再算 `键`，和书写顺序相反\n\
                 （为了不包一层闭包，这层代价是有意接受的）。\n\
                 `[...]` 数组是 1 基的：`1 in arr` 是第一项，`arr:len() + 1 in arr` 是 `false`。",
        example: "for key, value in pairs(config) {\n    print(key, value);\n}\n\nif \"name\" in config {\n    print(config.name);\n}\n\nif 1 in list {\n    print(list[1]);\n}",
    },
    Keyword {
        name: "do",
        title: "块 / 至少执行一次的循环",
        syntax: "do { 块 }   或   [ label 名字: ] do { 块 } until 条件 ;",
        body: "`do { … }` 只是引入一个新作用域：块里的 `let` 出了块就看不见，常用来限制\n\
               临时变量的寿命（也让 GC 能早点回收）。\n\
               写成 `do { … } until 条件;` 就是「至少执行一次」的循环（Lua 的\n\
               `repeat…until`）：先跑块再判断，条件为真就结束；条件里能看到块内声明的\n\
               变量（作用域把条件包在里面）。\n\
               两种都能加标签，供 `break 名字;` / `continue 名字;` 指定这一层。",
        example: "do {\n    let tmp = load();\n    print(tmp);\n}\n\nlet hp = 0;\ndo {\n    hp += 30;\n} until hp >= 100;",
    },
    Keyword {
        name: "raw",
        title: "绕过元方法 / 原始字符串",
        syntax: "a raw == b      k raw in t      raw oneof… x\nraw \"…\"      raw '…'      raw 反引号模板",
        body: "`raw` **不是**通用的「原始」前缀，只在下面五个固定位置有意义，共同点是\n\
               **不看元方法、只碰真值**：\n\
               * `a raw == b` → `_G.rawequal(a, b)`：比较原值，不调 `__eq`。\n\
               * `k raw in t` → `_G.rawget(t, k) ~= nil`：只看表里真有的键，不触发 `__index`。\n\
                 和 `in` 一样，值是 `false` 也算存在。\n\
               * `raw oneof… x` → `_G.rawlen(x)`：读长度不触发 `__len`。`rawlen` 是 Lua 5.2\n\
                 才有的函数，给 LuaJIT / 5.1 编译时加 `--no-rawlen`，这里改发 `#x`\n\
                 （那两版的 `#` 本来就不看 `__len`，等价）；走编译期开关，**不注入运行时兜底**。\n\
               * `raw \"…\"` / `raw '…'` → **原始字符串**：反斜杠就是反斜杠，`\\n` 是两个字符。\n\
                 唯一的例外是定界引号本身（`\\\"` / `\\'`），因为词法上没别的办法把它写进去。\n\
               * ``raw `…` `` → **原始模板**：文本段不转义，但 `$…$` 插值照常进行。\n\
               前三种和普通比较同级（同一层、左结合），和 `&&` / `||` 混写不必加括号：\n\
               `a raw == b && c` 就是 `(a raw == b) && c`。但**比较连着比较**要加括号——\n\
               `a == b raw == c` 会按左结合解析成 `(a == b) raw == c`，完全不是本意。",
        example: "let same = a raw == b;\nlet has = \"hp\" raw in state;\nlet n = raw oneofnonnegativeintborderorstrlenof list;\n\nprint(raw \"C:\\new\\table\");\nprint(raw `a\\nb = $1 + 1$`);",
    },
    Keyword {
        name: "true",
        title: "布尔字面量 true",
        syntax: "true",
        body: "布尔真。Sun 里只有 `false` 和 `nil` 是假，`0` 和空字符串 `\"\"` 都是真\n\
               （和 Lua 一致）。所以判断空要用 `len()` 或显式比较，别写成 `if str { }`。",
        example: "let visible = true;\nif visible {\n    draw();\n}",
    },
    Keyword {
        name: "false",
        title: "布尔字面量 false",
        syntax: "false",
        body: "布尔假。注意 `0` 在 Sun（以及 Lua）里是真，判断数量为空要写\n\
               `if list:len() == 0 { }`。\n\
               另有 `a if 条件 else b` 这种 if 表达式，取值时二选一。",
        example: "let paused = false;\nif !paused {\n    update(dt);\n}",
    },
    Keyword {
        name: "nil",
        title: "空值",
        syntax: "nil",
        body: "表示「没有值」。没写初值的 `let` 就是 `nil`；函数不写 `return` 也返回 `nil`。\n\
               把 `nil` 赋给表的字段等于**把这个字段删掉**（Lua 语义），所以之后\n\
               `\"key\" in t` 就是 `false` 了。`[...]` 数组不要用 `arr[i] = nil` 删元素：\n\
               下标还在、长度不变，要用 `arr:remove(i)`。",
        example: "let target = nil;\nif target != nil {\n    target:update(dt);\n}\n\nstate.hp = nil;\nprint(\"hp\" in state);",
    },
    Keyword {
        name: "oneofnonnegativeintborderorstrlenof",
        title: "取长度运算符（`#`）",
        syntax: "oneofnonnegativeintborderorstrlenof 值       （raw 版：raw oneof… 值）",
        body: "取长度的前缀运算符，原样对应 Lua 的 `#值`。名字长得离谱是有意的：这个位置\n\
               想留给真正好记的关键字，所以先把 Lua 的 `#` 语义搬过来。\n\
               ⚠️ 对 `[...]` 数组**别依赖它**：数组是 1 基连续表，`#` 通常数得对，\n\
               但 `proxy` 按下标灌值会留空洞，而 LuaJIT / Lua 5.1 又不认 `__len`\n\
               （`#arr` 只能靠数组部分的连续性）。长度统一写 `arr:len()`。\n\
               `raw` 前缀版走 `rawlen`（`--no-rawlen` 时退化成 `#`），只对「需要绕开\n\
               `__len` 的普通表」有意义。",
        example: "let n = oneofnonnegativeintborderorstrlenof list;\nprint(n);\n\nprint(arr:len());",
    },
    Keyword {
        name: "for",
        title: "循环",
        syntax: "for i = 起点 -> 终点 [ by 步长 ] { 循环体 }\nfor 变量, ... in 迭代器 { 循环体 }",
        body: "两种形式：\n\
               * **数值**：`for i = 0 -> 9 by 2 { … }`，起止都包含（步长能整除时）；\n\
                 省略 `by` 时步长是 1，所以 `for i = 10 -> 0` 一次都不跑，倒着走要写\n\
                 `by -1`。步长可以是小数（`by 0.25`），步长 0 是死循环。\n\
                 降级成 Lua 的 `for i = 起, 止, 步`；起点、终点、步长按这个顺序各求值一次。\n\
               * **迭代**：`for k, v in pairs(t) { … }`，右边可以给多个表达式（三元组）。\n\
                 数组写 `for i, v in arr:iter() { … }`——`iter` 给的是 1 基下标和值。\n\
               循环变量都是**新的局部变量**，循环结束后不可见，也不会改到外面的同名变量。\n\
               可以加 `label 名字:` 前缀，供 `break` / `continue` 指定层。",
        example: "for i = 0 -> 9 by 2 {\n    print(i);\n}\n\nfor i = 10 -> 0 by -1 {\n    print(i);\n}\n\nfor index, item in ipairs(items) {\n    print(index, item.name);\n}\n\nfor i, v in arr:iter() {\n    print(i, v);\n}",
    },
    Keyword {
        name: "while",
        title: "条件循环",
        syntax: "[ label 名字: ] while 条件 { 循环体 }",
        body: "条件为真就一直执行。条件每轮开头求值一次，所以循环体里的修改会影响下一次\n\
               判断。可以用 `label 名字:` 给这层循环起名，供 `break` / `continue` 用。\n\
               和 `do…until` 的区别：`while` 先判断（可能一次都不跑），`do…until` 先跑\n\
               一遍再判断（至少一次）。",
        example: "let i = 0;\nwhile i < 10 {\n    i += 1;\n}",
    },
    Keyword {
        name: "if",
        title: "条件分支",
        syntax: "if 条件 { 块 } [ else if 条件 { 块 } ] … [ else { 块 } ]   /   值 if 条件 else 另一个值",
        body: "语句形式是条件分支：`else if` 可以接任意多段，最后可选的 `else` 兜底。\n\
               **整条链只生成一个 Lua `if`**：每段 `else if` 是它的 `elseif`，不会写成\n\
               `else` 里再套一层 `if`。`else` 后面也不一定非得是块——`if` / `match` /\n\
               `match by` 都能直接挂上去（见 `else`），整条链照样摊平。整串里只可能\n\
               跑一支：`elseif` 的条件按顺序试，第一条成立就进去，后面的不再求值。\n\
               另有一个**表达式**形式：`a if 条件 else b`，取值时二选一（`else` 必须写）。\n\
               表达式形式降级成一个立即调用的闭包，只求值被选中的那个分支，语义没问题，\n\
               但热路径上多一层函数调用——性能敏感的循环里还是用语句 + 变量\n\
               （或者 `iife`，它至少是显式的）。\n\
               条件按 Lua 的真假判断：只有 `false` / `nil` 为假。",
        example: "if hp <= 0 {\n    die();\n} else if hp < 30 {\n    flash();\n} else {\n    idle();\n}\n\nlet state = \"hit\" if hp > 0 else \"dead\";",
    },
    Keyword {
        name: "else",
        title: "否则（可以嫁给 if / match）",
        syntax: "else { 块 }   /   else if 条件 { 块 }   /   else match 值 { … }   /   a if 条件 else b",
        body: "`else` 是「前面都不成立」时的兜底。它能挂在三种语句后面：`if`、`match`、\n\
               `match by`；而它自己后面除了裸块 `{ … }`，**还能直接接 `if` / `match` /\n\
               `match by`**——这就是「嫁接」：怎么接都行，`else match …` 的 `else` 里还能\n\
               再来一条 `if … else if …`。\n\
               \n\
               生成的 Lua 会**摊平一条 `if … elseif … else … end`**：`else if` 就是下一个\n\
               `elseif`，`match` 的分支也是——`elseif` 只走第一支成立的，所以一整个\n\
               串**不可能命中多个分支**，也不再需要「已匹配」标志。\n\
               \n\
               唯一摊不平的是 `else match …` / `else match by …`：它们的目标要等\n\
               前面全不成立才求值，而那是语句、塞不进 `elseif` 的条件里，于是整段落\n\
               进 `else` 块——但它自己又是一条摊平的 `if` 链，不会退回多条独立 `if`。\n\
               \n\
               注意 `match` 的**任意匹配**（变量模式 `名字`，不带守卫）和 `else` 是冲突的：\n\
               它无条件成立，`else` 就成了死代码，编译器当场报错。\n\
               `else` 也出现在 if 表达式 `值 if 条件 else 另一个值` 里——那里 `else`\n\
               是必须的，没有「省略即 nil」。",
        example: "if ready {\n    start();\n} else if waiting {\n    idle();\n} else {\n    abort();\n}\n\nmatch state {\n    == \"quit\" {\n        stop();\n    }\n} else if retry {\n    start();\n} else {\n    wait();\n}",
    },
    Keyword {
        name: "until",
        title: "重复到条件成立",
        syntax: "do { 块 } until 条件 ;",
        body: "「至少执行一次」的循环：先跑块，再判断条件，条件为真就结束。\n\
               条件里能看到块内声明的变量（作用域把条件包在里面），这点和 `while` 不同。\n\
               降级成 Lua 的 `repeat … until`。循环体里的 `continue` 会跳到条件求值，\n\
               不是跳过条件直接重来。",
        example: "let n = 0;\ndo {\n    n += 1;\n} until n >= 3;",
    },
    Keyword {
        name: "const",
        title: "编译期常量属性",
        syntax: "let const 名字 = 值 ;",
        body: "变量属性，写在名字前面。声明成常量之后，任何赋值给它都是**编译期错误**\n\
               （只在看得见的那次声明上生效，内层同名变量不受影响）。\n\
               变量属性开着时（默认）降级成 Lua 5.4 的 `<const>` 局部变量，运行期也保证\n\
               不被改；给 LuaJIT / 5.1 编译时加 `--no-var-attrs`，`<const>` 去掉，\n\
               只剩编译期检查。",
        example: "let const WIDTH = 960;\nlet const GRAVITY = 9.8;",
    },
    Keyword {
        name: "defer",
        title: "离开作用域时自动关闭",
        syntax: "let defer 名字 = 值 ;",
        body: "变量属性，写在名字前面。变量在离开作用域时自动关闭，用来管文件、锁、\n\
               临时状态。降级成 Lua 5.4 的 `<close>`，所以值必须带 `__close`。\n\
               两个硬要求：**声明时就得有值**（`let defer f;` 没东西可关，报错）；\n\
               目标运行时得支持 `<close>`——`--no-var-attrs` 下 `defer` 直接报错\n\
               （它没有 `const` 那种「退化成编译期检查」的替代方案）。",
        example: "let defer f = io.open(\"save.txt\", \"w\");\nf:write(\"hp=100\");",
    },
    Keyword {
        name: "try",
        title: "捕获运行时错误",
        syntax: "try { 受保护块 } catch 错误名 [ by 处理器 ] { 处理块 }",
        body: "接住受保护块里抛出的错误，不让它穿出去。不写 `by` 走 `pcall`，写了走 `xpcall`。\n\
               受保护块被包成一个闭包（`pcall` 只吃函数），所以里面的 `return` / `break` /\n\
               `continue` 会被截住——编译器把它们改写成「记号 + 退出闭包」，由 `try` 语句\n\
               后面的收尾代码按记号落实，于是 `try` 里照样能正常返回和外跳。\n\
               catch 块**不进**闭包，是内联的 `if not ok then … end`：它自己的 `return` /\n\
               `break` / `continue` 和再抛错都是原生行为（catch 里 `throw` 会继续往上冒，\n\
               和 JS 的 catch 一样）。\n\
               受保护块里用到 `...` 时，要求外层函数本身是可变参数（闭包要把它透传进去）。",
        example: "try {\n    risky();\n} catch e {\n    print(`failed: $e$`);\n}\n\ntry {\n    risky();\n} catch e by debug.traceback {\n    print(e);\n}",
    },
    Keyword {
        name: "catch",
        title: "捕获到的错误",
        syntax: "catch 错误名 [ by 处理器 ] { 处理块 }",
        body: "`try` 的后半段。错误名是处理块里的局部变量（可以再赋值，不是常量），\n\
               类型任意：字符串、表、`throw` 抛出的任何值都**原样**保留——\n\
               `throw { code = 7 }` 之后 `e.code` 能用；裸写 `throw \"x\"` 时 `e` 是\n\
               带位置前缀的字符串（Lua 的 `error` 会加上「文件:行:」）。\n\
               写了 `by` 的话，这里拿到的是**处理器返回的值**，不是原始错误——见 `by`。",
        example: "try {\n    load_config();\n} catch err {\n    print(err);\n}\n\ntry {\n    throw { code = 404 };\n} catch e {\n    print(e.code);\n}",
    },
    Keyword {
        name: "by",
        title: "步长 / 错误处理器 / 自定义匹配",
        syntax: "for i = 起点 -> 终点 by 步长      catch e by 处理器      match 值 by 函数 { … }",
        body: "三个不相干的位置，都用这个词：\n\
               * **数值 `for` 的步长**。省略时是 1；可以负数倒着走（`by -1`）、可以小数\n\
                 （`by 0.25`）、步长 0 是死循环。起止都包含（步长能整除时）。\n\
                 降级成 Lua `for i = 起, 止, 步`，三者在进入循环前各求值一次。\n\
               * **`try` 的错误处理器**。写了就走 `xpcall`，不写走 `pcall`。处理器就是\n\
                 `xpcall` 的第二个实参，所以在**进入 try 时**求值一次（不是出错时才求值）；\n\
                 它收到原始错误值，必须返回一个值——**catch 变量拿到的正是这个返回值**，\n\
                 不是原始错误。所以 `by debug.traceback` 之后 `e` 是一段带栈的字符串，\n\
                 想拿原始错误就别加 `by`。处理器自己再出错时，`e` 会是\n\
                 `\"error in error handling\"`。\n\
               * **`match 值 by 函数 { … }` 的比较函数**。`函数` 在进入 match 时求值一次；\n\
                 每条分支写的是**普通表达式**，自上而下逐条求值 `函数(值, 分支表达式)`\n\
                 ——**目标是第一个参数**，和 `值 == 分支` 的左右顺序一致。返回真就算命中，\n\
                 命中后后面的分支连表达式都不求（懒求值）。分支**不绑定名字**（不是模式），\n\
                 要兜底写 `else { … }`；`else` 是一条都没命中时才跑，里面的\n\
                 `return` / `break` / `continue` 和普通块一样是原生行为。\n\
                 \n\
                 **目标可以省略**：`match by 函数 { … }` 里函数只收**一个**参数——分支值\n\
                 （`函数(分支表达式)`）。适合匹配条件本身就是值的场合（`match by isEven\n\
                 { 2 { … } 4 { … } }`）；要拿外面的东西当基准，就用带目标的形态，或者\n\
                 让函数自己把它闭包进去。两种形态生成同一条 `if` 链，只差参数个数。",
        example: "for i = 10 -> 0 by -1 {\n    print(i);\n}\n\nlet near = function(a, b) {\n    return a - b < 2 && b - a < 2;\n};\n\nmatch 10 by near {\n    9 {\n        print(\"差不多是 9\");\n    }\n    42 if false {\n        print(\"守卫挡住\");\n    }\n} else {\n    print(\"都不像\");\n}",
    },
    Keyword {
        name: "class",
        title: "定义类",
        syntax: "[ @装饰器 ] class 名字 [ extends 父类 ] { 成员 }",
        body: "类就是普通表 + 元表。成员两种：\n\
               * 字段：`名字 [ : 类型 ] [ = 初值 ] ;` —— **分号不能省**；\n\
               * 方法：`名字(形参) [ -> 返回类型 ] { … }` —— 不写分号。\n\
               类型注解（`: 类型` / `-> 类型`）语法里留了位置，但**类型解析还没实现**，\n\
               现在写会解析失败——暂时别写。\n\
               \n\
               方法引用：`对象:方法`（**不带括号**）得到把 `对象` 绑好的闭包，等价于\n\
               `function(...) { return 对象:方法(...); }`，接收者只在绑定时求值一次；\n\
               带括号的 `对象:方法(...)` 仍是普通方法调用。\n\
               `static` 修饰的属于类本身（不占实例字段，静态方法没有隐式 `self`）。\n\
               实例方法自动补一个隐式 `self` 形参，调用写 `obj:method(...)`。\n\
               构造走 `类名.new(...)`：建一张元表为类表的空表 → 跑字段初值（父类的先、\n\
               自己的后）→ 调 `init(...)`（返回值丢掉）→ 返回实例。类本身不是可调用值，\n\
               写 `类名(...)` 不会构造。\n\
               成员按源码顺序求值，静态初值因此能引用前面已定义的静态成员，也能沿元表\n\
               取到父类的。\n\
               `@装饰器` 套在**类本身**上（和函数装饰器同一套写法与顺序），拿到类表、\n\
               返回的东西再赋回类名；装饰单个方法就写在那方法前面。\n\
               成员不能叫 `new`（构造入口）或 `__index`（实例索引链），编译期报错。",
        example: "class Entity {\n    hp = 100;\n    static count = 0;\n\n    init(hp) {\n        self.hp = hp;\n    }\n\n    update(dt) {\n        self.hp -= dt;\n    }\n\n    static spawn() {\n        Entity.count += 1;\n        return Entity.new(100);\n    }\n}\n\nlet e = Entity.new(50);",
    },
    Keyword {
        name: "throw",
        title: "抛出错误",
        syntax: "throw 值 ;      或   throw 值 -> 层级 ;",
        body: "抛出错误（底层 `_G.error`）。**只抛一个值**：`f()` / `...` 这种会摊成多个\n\
               实参的表达式会被括起来截断，免得第二个值被 `error` 当成层级。\n\
               抛出的值原样保留：抛表、抛自定义对象都行，`catch` 拿到的就是它。\n\
               `-> 层级` 原样传给 `error` 的 level：不写是 1（指向 `throw` 自己那一行，\n\
               通常最准），写 `-> 2` 表示「报在我上一层调用者头上」。level 是运行时栈\n\
               层级，编译器不替你加减——中间隔了 `pcall` 或闭包，写多少要自己算。",
        example: "if hp < 0 {\n    throw \"hp 不能为负\";\n}\n\nif !valid {\n    throw \"配置坏了\" -> 2;\n}",
    },
    Keyword {
        name: "isof",
        title: "判断实例属于哪个类",
        syntax: "值 isof 类",
        body: "从 `值` 的元表开始沿 `getmetatable` 链上溯，链上出现 `类` 就是 `true`。\n\
               类的降级形状正好是「实例的元表 = 类表，类表的元表 = 父类」，所以**子类实例\n\
               对父类也成立**，`extends` 多少层都认，不需要另记祖先表。\n\
               * 非表值（数字、字符串、`nil`）一律 `false`；右操作数是 `nil` 也不报错，\n\
                 直接 `false`——它是表达式，不该抛。\n\
               * **只看元表链，不认 `type`**：裸表 `{}` 对任何类都是 `false`；反过来，\n\
                 手写了 `setmetatable(t, 某个类)` 的普通表也照样算这个类的实例。\n\
               * 优先级和比较运算符同级（`==` / `in` 那一层），要取反得加括号：\n\
                 `!(a isof B)`。\n\
               降级成 `_G._SunIsof(a, B)` 函数调用：Lua 没有现成的「属于某类」运算符，\n\
               元方法也帮不上忙（`__eq` 只管两个值比较，拿不到类）。实现只有一处，\n\
               见 `src/ir/runtime/isof.lua`，编译期压成一行注入。\n\
               它也是 `match` 的模式之一：`isof 类 { … }`，判定方式完全相同。\n\
               枚举成员也是实例，所以 `Color.RED isof Color` 为真。",
        example: "class Animal { speak() { return \"...\"; } }\nclass Dog extends Animal { speak() { return \"woof\"; } }\n\nlet d = Dog.new();\nprint(d isof Dog);\nprint(d isof Animal);\nprint(!(d isof Animal));",
    },
    Keyword {
        name: "import",
        title: "引入模块",
        syntax: "import a.b [ as 别名 ] [ -> 名字 [ as 别名 ] , ... ] ;",
        body: "引入另一个模块，降级成 `_G.require(\"a.b\")`：点号是模块路径分隔符，\n\
               **不在编译期解析路径**，由运行时的 `package.path` 决定落到哪个文件\n\
               （所以字节码 / 打包器换路径时行为一致）。\n\
               不写 `->` 时绑定模块本身，名字取路径最后一段，`as` 可以改名。\n\
               写 `->` 时先把模块放进一个局部变量（`require` 只调一次），再逐个取字段：\n\
               `import m -> clamp, lerp as mix;`。取出来的必须是模块表上真有的字段——\n\
               编译产物**不会**自动 `return` 顶层声明，所以被引入的 Sun 文件要自己在末尾\n\
               `return { 名字 = 名字, ... };`。",
        example: "import game.entity;\nimport game.entity as Entity;\nimport game.math -> clamp, lerp as mix;",
    },
    Keyword {
        name: "extends",
        title: "继承",
        syntax: "class 名字 extends 父类 { 成员 }",
        body: "单继承。父类可以是类名，也可以是任意求值出类的表达式，**只求值一次**\n\
               （先存进局部变量，元表和字段链都用它）。\n\
               两条链都继承：\n\
               * 实例方法：实例的元表是类表，类表的 `__index` 指向自己，`self.foo` 找不到\n\
                 就沿类的元表（父类）继续找；\n\
               * 静态成员：类表的元表设成了父类，`子类.静态成员` 沿元表取到父类的。\n\
               没有 `super` 关键字：要调父类方法就写 `父类.方法(self, ...)`。\n\
               字段初值按「父类先、自己后」执行，同名时自己的覆盖父类的。",
        example: "class Player extends Entity {\n    update(dt) {\n        Entity.update(self, dt);\n        self.cooldown -= dt;\n    }\n}",
    },
    Keyword {
        name: "as",
        title: "起别名",
        syntax: "import 模块 as 别名      import 模块 -> 名字 as 别名",
        body: "给引入的模块或名字换一个本地名字，避免重名、或者把长名字缩短。\n\
               两个位置：模块后面（整个模块改名）、`->` 列表里某一项后面（只改那一项）。\n\
               两处可以同时写：`import m as p -> f;` 会先 `local p = require(\"m\")`，\n\
               再取 `local f = p.f;`（`as` 之后那个名字还能接着用）。",
        example: "import physics.collision as collision;\nimport math -> sqrt as root;",
    },
    Keyword {
        name: "static",
        title: "静态成员",
        syntax: "static 名字 = 值 ;      static 名字(形参) { … }",
        body: "修饰类成员，表示它属于类本身而不是实例：用 `类名.成员` 访问，不占实例的\n\
               字段。静态方法**不补**隐式 `self`，所以 `self` 在静态方法里是 nil（要用类名\n\
               或显式传参）。\n\
               静态成员沿类的元表继承：子类没定义时能取到父类那份；子类定义同名成员会\n\
               遮盖父类的。",
        example: "class Counter {\n    static total = 0;\n\n    static bump() {\n        Counter.total += 1;\n    }\n}",
    },
    Keyword {
        name: "enum",
        title: "定义枚举",
        syntax: "enum 名字 { 成员, 成员 = 值, ... }",
        body: "一组有名字的常量。降级成**一个继承 `_SunEnum` 的类，每个成员一个实例**：\n\
               基类 `_SunEnum` 由编译器注入（`src/ir/runtime/enum.lua`），`init` / `value` /\n\
               `name` / `__tostring` 只有这一份；每个枚举只是 `setmetatable(类, _SunEnum)`、\n\
               记下自己的类型名，然后 `类.成员 = 类.new(序号)`、`类[类.成员] = \"成员\"`。\n\
               \n\
               * `成员:value()` —— 序号；\n\
               * `成员:name()` —— 成员名（就是 `类[成员]` 那条反查）；\n\
               * `tostring(成员)` / `print(成员)` —— 拼成 `枚举.成员`；\n\
               * `类[成员]` —— 反查名字；`成员 isof 类` 为真，`match 值 { isof 类 { … } }` 认得出。\n\
               \n\
               元方法只放基类不够：Lua 找元方法只看元表的**原始字段**、不沿 `__index`，\n\
               所以每个枚举顺手把基类的 `__tostring` 复制到自己的类表上（函数体共用）。\n\
               \n\
               比较仍是比较同一个实例：`Phase.Menu == Phase.Menu` 为真、`== Phase.Playing`\n\
               为假；同值的两个成员是不同实例，也不跨枚举判等（不提供 `__eq`）。\n\
               \n\
               序号默认从 0 开始，之后每个成员是「上一个 + 1」，也可以显式给数字；\n\
               显式值会重置这个序列（第一个是 0，`B = 2` 后面的 `C` 就是 3）。序号在\n\
               编译期算好，存在成员自己身上（`_sunEnumNumber`），不靠位置去数。\n\
               成员名重复是编译期错误；`new` / `init` / `value` / `name` / `__index` /\n\
               `__tostring` / `_sunEnumType` 是类表上的入口，也不能当成员名。\n\
               只收数字字面量：类型标注和字符串值都不支持。",
        example: "enum Color {\n    RED,\n    GREEN = 2,\n    BLUE\n}\n\nprint(Color.BLUE:value());\nprint(Color.BLUE:name());\nprint(Color.BLUE);\nprint(Color[Color.GREEN]);\nprint(Color.RED isof Color);\n\nlet c = Color.GREEN;\nmatch c {\n    == Color.RED {\n        print(\"red\");\n    }\n    isof Color {\n        print(\"some color\");\n    }\n}",
    },
    Keyword {
        name: "label",
        title: "给循环起名",
        syntax: "label 名字: for / while / do …",
        body: "标在循环（或 `do` 块）前面，让 `break 名字;` / `continue 名字;` 能指定跳到\n\
               哪一层。多层嵌套里只想跳出外面那层时用，比加标志变量干净。\n\
               标签只在这条语句上生效，不占变量名、也不进作用域。",
        example: "label outer: for row in rows {\n    for cell in row {\n        if cell == nil {\n            continue outer;\n        }\n    }\n}",
    },
    Keyword {
        name: "match",
        title: "按模式分支",
        syntax: "match 目标 { 模式 [ if 守卫 ] { … }  … } [ else … ]\n\
                 /   match [目标] by 函数 { 表达式 [ if 守卫 ] { … }  … } [ else … ]",
        body: "把 `目标` 求值**一次**，然后从上往下试每一条分支，第一条成立的就执行它的块；\n\
               全都不成立时：有 `else` 就跑 `else`，没有就什么也不做（兜底也可以写\n\
               变量模式 `x { … }`，但那样就别再写 `else` 了，见下）。\n\
               一条分支都不写（`match 值 { }`）时整条语句**什么也不生成**，连目标都\n\
               不求值——分支表被条件编译掉时不用留空壳；带 `else` 的话 `else` 无条件执行。\n\
               目标先存进内部局部变量，分支里再引用它——所以 `match f() { … }` 里 `f`\n\
               只跑一趟，带副作用的表达式不会被各分支重复求值。\n\
               \n\
               模式（全部列出）：\n\
               * `== 值` —— 普通相等，会触发 `__eq`；\n\
               * `raw == 值` —— `rawequal`，不看 `__eq`，和 `raw ==` 运算符同一套；\n\
               * `isof 类` —— 沿元表链判断，子类实例对父类也成立（同 `isof` 运算符）；\n\
               * `{ 键 = 名, 名, [表达式] = 名 }` —— **表模式**，只做绑定；\n\
               * `[名, 名, …]` —— **数组模式**，按位置绑定（1 基），**只匹配 `_SunArray`\n\
                 实例**（数组字面量那种）；普通表哪怕有 `[1]`/`[2]` 也不算数组；\n\
               * `名字` —— **变量模式**，无条件匹配并绑定整个目标，通常放最后当兜底；\n\
               * 空模式 `{}` / `[]` —— 表模式只校验「是个表」，数组模式只校验「是数组」。\n\
               \n\
               **表/数组模式是子集匹配**（和 Python 的 mapping pattern 一致）：模式里的\n\
               键/位置必须都在、值不是 `nil`，但目标里**多出来的键或元素不影响匹配**。\n\
               读取一律走 `_G.rawget`，**不触发 `__index`**：判定的是「表里真有这个键」，\n\
               否则数组取 `arr.len` 永远能拿到方法，`{ len }` 会把所有数组都匹配上。\n\
               也因此表模式**只绑定、不做值比较**——要按值分支就嵌套一层 `match`，\n\
               或者把它写成 `== 值`。\n\
               表模式前面有一道 `type(目标) == \"table\"` 守卫，数组模式用\n\
               `getmetatable(目标) == _SunArray`：拿数字、字符串进来只是不匹配，\n\
               不会崩在 `rawget` 上。\n\
               \n\
               守卫 `模式 if 条件` 在**绑定之后**求值，可以直接用模式绑定的名字；\n\
               守卫失败**继续试下一条分支**（不是就此放弃整个 `match`）。\n\
               绑定的名字只在**那条分支的块**里可见，是普通局部变量（可赋值、可遮蔽\n\
               外层同名变量）；同一个模式里绑两次同名是编译期错误。\n\
               分支体**不是闭包**：`return` / `break` / `continue` 作用在外层，和 `if` 一样。\n\
               \n\
               **`else`**：一条都没命中时跑。它和分支一起收进**同一条** Lua\n\
               `if … elseif … else … end`：每条分支是一个 `elseif`，`else` 就是链尾——\n\
               `elseif` 只走第一支成立的，所以「中多个分支」在结构上就不可能。\n\
               `else` 后面还能接 `if` / `match` / `match by`（见 `else`），接着摊平。\n\
               注意 `else` 和**变量模式**（任意匹配）是冲突的：变量模式不带守卫就无条件\n\
               成立，`else` 永远走不到，编译器直接报错——要么删 `else`，要么给那条分支\n\
               补个守卫。\n\
               \n\
               另有一种 **`match 值 by 函数 { 表达式 [ if 守卫 ] { … } } else { … }`**：\n\
               判定不靠内置模式，而是逐条调用 `函数(值, 表达式)`，返回真就算命中；\n\
               分支不绑定名字，兜底用 `else`。**目标可省略**（`match by 函数 { … }`），\n\
               那时函数只收一个参数（分支值）。详见 `by`。",
        example: "class Error { message = \"\"; }\n\nlet shape = { kind = \"circle\", r = 2 };\nlet nums = [10, 20, 30];\nlet msg = \"quit\";\n\nmatch shape {\n    { kind, r } if r > 1 {\n        print(\"大圆\", kind, r);\n    }\n    { kind } {\n        print(\"有 kind\", kind);\n    }\n    other {\n        print(\"不是带 kind 的表\");\n    }\n}\n\nmatch nums {\n    [first, second] {\n        print(first, second);\n    }\n    other {\n        print(\"不是数组\");\n    }\n}\n\nmatch msg {\n    == \"quit\" {\n        print(\"退出\");\n    }\n    isof Error {\n        print(\"出错\");\n    }\n    text {\n        print(\"其它\", text);\n    }\n}",
    },
    Keyword {
        name: "iife",
        title: "立即调用的块（表达式）",
        syntax: "iife { 块 }",
        body: "把一块语句当成**表达式**用：`iife { … }` 立刻建一个匿名函数、立刻调用它，\n\
               块里 `return` 的值就是整个表达式的值（`return a, b;` 就返回两个）。\n\
               降级成 `(function() … end)()`，所以它是**函数边界**：\n\
               * `return` 退出的是这个块，不是外层函数；\n\
               * `break` / `continue` 落不到外层循环（在里面写就是「只能出现在循环里」）；\n\
               * 块里用 `...` 时闭包自动变参、调用处把 `...` 透传（外层得是可变参数）。\n\
               \n\
               和 `do { … }` 的区别：`do` 只是分段、不产出值；`iife` 产出值。\n\
               和 if 表达式 `a if 条件 else b` 的区别：那个是专门为二选一做的语法糖，\n\
               多分支就直接写 `iife { if … { return …; } return …; }`。\n\
               块里声明的变量只活在块里，外边看不见。",
        example: "let grade = iife {\n    if score >= 90 {\n        return \"A\";\n    }\n    if score >= 60 {\n        return \"B\";\n    }\n    return \"F\";\n};\n\nlet small = iife {\n    let a, b = 2, 3;\n    return a if a < b else b;\n};\nprint(grade, small);",
    },

];

/// 编译器无条件注入的三个全局。它们不在任何 `.sun` 文件里声明，但生成的 Lua
/// 里一定存在，所以补全、hover、染色都要当全局认。
pub const GLOBALS: &[Global] = &[
    Global {
        name: "_sun",
        signature: "table _sun  -- Lua 的 source 字符串 → { path, transformLine }",
        body: "编译器注入的**行号映射表**。键是 `debug.getinfo(n, \"S\").source` 的原文\n\
               （带 `@` 前缀，不改写），值里有 `path`（对应的 Sun 文件）和\n\
               `transformLine(lua_line)`（把 Lua 行号翻回 Sun 行号，查不到返回 `nil`）。\n\n\
               因为注入的代码全压在第 1 行，Lua 文件里看到的行号比 Sun 源码**多 1**\n\
               （Sun 第 1 行 = Lua 第 2 行）——`transformLine` 就是减掉这个偏移的。\n\
               做栈回溯、包一层 `xpcall` 时用它把 Lua 的行号换成人能看懂的位置。\n\
               同一份产物重复装载不会互相覆盖：`_sun` 已存在就往里插新条目。",
        example: "let entry = _sun[debug.getinfo(1, \"S\").source];\nif entry != nil {\n    print(entry.path, entry.transformLine(2));\n}",
    },
    Global {
        name: "_SunArray",
        signature: "class _SunArray  -- 数组字面量 [ ... ] 的元表",
        body: "编译器注入的数组类，**1 基**（和 Lua 自己的表对齐），长度记在 `__sun_len`\n\
               上（代理按下标灌值会留空洞，LuaJIT 又不认 `__len`，所以取长度一律用\n\
               `a:len()`）。`[a, b]` 降级成挂了这个元表的表，`a[1]` 就是第一个元素。\n\n\
               只能通过 `push` / `insert` / `splice` 增加元素：`a[len + 1] = v` 这种\n\
               「新下标」会撞上 `__newindex` 报错（已存在的下标可以正常赋值）；非数字键\n\
               （`a.name = v`）允许。删元素用 `remove`，别赋 `nil`。要无检查地按下标写，\n\
               用 `proxy()`。\n\
               方法（全部）：\n\
               `push` / `pop` / `shift` / `unshift` / `append` / `insert` / `remove` /\n\
               `swapRemove` / `splice` / `slice` / `concat` / `join` / `reverse` / `sort` /\n\
               `fill` / `copy` / `clear` / `toTable` / `len` / `isEmpty` / `first` /\n\
               `last` / `iter`（给泛型 `for` 用的迭代器，`for i, v in a:iter()`）/\n\
               `each`（只给值的迭代器，`for v in a:each()`）/ `forEach` / `map` /\n\
               `filter` / `reduce` / `every` / `some` / `find` / `findIndex` / `indexOf` /\n\
               `lastIndexOf` / `includes` / `proxy`。\n\
               删元素用 `remove`（保序，`O(n)` 搬移）或 `swapRemove`（把末尾挪过来，\n\
               `O(1)`，会打乱顺序）；两者都支持负下标。`shift` / `unshift` / `insert` /\n\
               `splice` / `slice` 的负下标同样从末尾算（`-1` 是最后一个）。\n\
               下标、回调收到的 `index`、`indexOf` 的返回值一律 1 基（找不到是 `-1`）。\n\
               要交给只认原生表的 Lua 库时，用 `toTable()` 拿一份副本（下标不变），\n\
               或用 `proxy()` 拿一个跟着变的视图（见 `_SunArrayProxy`）。\n\
               注入段整段压在生成代码的第 1 行，`_G._SunArray` 已有值就跳过，不覆盖\n\
               使用者自己的实现。",
        example: "let list = [1, 2, 3];\nprint(list:len());\nlist:push(4);\nprint(list[2]);\nlist[2] = 20;\nprint(list:indexOf(20));\nfor i, v in list:iter() {\n    print(i, v);\n}",
    },
    Global {
        name: "_SunArrayProxy",
        signature: "class _SunArrayProxy  -- _SunArray 的无检查视图",
        body: "`数组:proxy()` 返回的东西：一个**不复制元素**的视图，下标和数组本身一样是\n\
               1 基（`view[1]` 就是 `array[1]`）。\n\n\
               它存在的理由是**没有任何检查**：\n\
               * 数组的 `a[k] = v` 只允许改已有下标，新增要 `push`；视图上直接 `rawset`，\n\
                 越界写会把 `__sun_len` 拉到 `k`（中间空位仍是 `nil`）；\n\
               * 连 `0` / 负数这种怪下标也照写不误——写进去的键长度和迭代都看不见，\n\
                 属于使用者自己的责任；\n\
               * 数组变了视图跟着变（视图里没有缓存），`array:push(v)` 之后\n\
                 `view[view:len()]` 立刻是新元素；\n\
               * 数组的方法照样能用（`view:sort()`、`view:len()`、`view:toTable()`）：\n\
                 视图会把 `self` 换回原来的 `_SunArray` 再调，所以 `view:sort()` 排的\n\
                 就是数组本身；\n\
               * `view:len()` 到处都能用；`#view` 需要宿主支持表的 `__len`（Lua 5.2+）。\n\
                 **Lua 5.1 / LuaJIT 上 `#view` 恒为 0**，`pairs` 也走不到元方法——\n\
                 这两个宿主要么用 `view:len()` + 显式下标，要么改用 `toTable()`；\n\
               * 判定用 `getmetatable(x) == _SunArrayProxy`，别靠字段名嗅探。",
        example: "let list = [3, 1, 2];\nlet view = list:proxy();\nprint(view[1], view:len());\nview[1] = 30;\nprint(list[1]);\nview[4] = 0;\nprint(list:len(), list[4]);\nlist:sort();\nprint(view[1], view:len());",
    },
    Global {
        name: "_SunIsof",
        signature: "function _SunIsof(value, cls) -> boolean",
        body: "`isof` 的运行时实现，编译器注入。从 `value` 的元表开始沿 `getmetatable`\n\
               链上溯，链上出现 `cls` 就返回 `true`，否则 `false`（`cls` 是 `nil` 也不报错）。\n\n\
               一般不用直接调——源码里写 `值 isof 类` 就会降级成 `_G._SunIsof(值, 类)`，\n\
               求值顺序和书写顺序一致（先值后类）。链的形状正好对上类的降级：实例的\n\
               元表是类表，类表的元表是父类，所以继承天然被覆盖。\n\
               只用到了 `getmetatable`，因此手写了元表的普通表也能判断。",
        example: "print(_SunIsof(Dog.new(), Animal));\nprint(Dog.new() isof Animal);",
    },
    Global {
        name: "_SunEnum",
        signature: "class _SunEnum  -- 所有 enum 的基类",
        body: "编译器注入的枚举基类。`enum 名字 { … }` 生成的类都\n\
               `setmetatable(名字, _SunEnum)`，`init` / `value` / `name` / `__tostring`\n\
               只有这一份：\n\
               * `init(number)`：构造时把序号存进 `self._sunEnumNumber`；\n\
               * `value()`：读回序号；\n\
               * `name()`：成员名（查类表上的 `类[成员]` 反查项）；\n\
               * `__tostring`：拼成 `枚举.成员`，类型名取自类表上的 `_sunEnumType`。\n\
               \n\
               元方法不会被继承（Lua 只看元表的原始字段），所以每个枚举生成时会把\n\
               `__tostring` 复制到自己的类表上，函数体仍是这一个。\n\
               `__eq` 故意不给：同值成员是不同实例、跨枚举也不该判等。\n\
               注入段整段压在生成代码第 1 行，`_G._SunEnum` 已有值就跳过，不覆盖\n\
               使用者自己的实现。",
        example: "enum Color { RED, GREEN }\nprint(Color.RED:value(), Color.RED:name());\nprint(tostring(Color.GREEN));",
    },
];
