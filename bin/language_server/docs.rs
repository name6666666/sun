//! 悬浮文档：关键字、以及编译器注入的全局。
//!
//! 这里只放「用户在问『这是什么』」的东西。本地符号的文档来自源码本身
//! （[`crate::symbols::Decl::signature`]）——鼠标停在 `update` 上看到的
//! 应该就是他写的那行 `update(dt) {`，而不是服务器另编一句话。
//!
//! 示例一律写成 `sun` 代码块：客户端会按 TextMate 语法给文档里的代码染色，
//! 于是 hover 里的代码和编辑器里的代码是同一个配色。
//!
//! 语法以 `src/parser.lalrpop` 为准。改语法时记得回来同步这里的「写法」。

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
        body: "顶层具名函数。形参可以带类型标注 `名字: 类型`、默认值 `= 值`、\n\
               以及可选标记 `名字?`；`...` 是变长参数，只能放最后。`->` 后面写返回类型，\n\
               只用于提示，不影响生成的 Lua。函数是第一类值：可以赋给变量（`let f = function(){}`）、\n\
               当实参传、当返回值。`@装饰器` 在函数定义前求值，用来包一层。",
        example: "function damage(hp, amount = 10) -> number {\n    return hp - amount;\n}\n\n@memoize\nfunction fib(n) {\n    return n if n < 2 else fib(n - 1) + fib(n - 2);\n}",
    },
    Keyword {
        name: "return",
        title: "从函数返回",
        syntax: "return [ 值, 值, ... ] ;",
        body: "结束当前函数并返回。逗号分隔可以返回多个值；不写值等价于返回 `nil`。\n\
               `return` 可以出现在任意嵌套的块里（`if` / `do` 里面都行），编译器会处理好\n\
               需要穿透的跳转。",
        example: "function min_max(list) {\n    if list:len() == 0 {\n        return nil, nil;\n    }\n    return list[0], list[list:len() - 1];\n}",
    },
    Keyword {
        name: "let",
        title: "声明局部变量",
        syntax: "let 名字 [ : 类型 ] [ = 值 ] , ... ;",
        body: "声明局部变量，可见范围是它所在的那个块。可以一次声明多个（逗号分隔），\n\
               右边的值按位置一一对应。没有 `=` 时初值是 `nil`。名字前面可以加属性：\n\
               `let const x = 1;`（编译期常量）或 `let defer f = ...;`（离开作用域时自动关闭）。\n\
               内层块里的同名 `let` 会遮蔽外层，两个是不同的变量。",
        example: "let hp = 100, mp: number = 50;\nlet const MAX_HP = 999;\ndo {\n    let hp = 1;\n    print(hp);\n}",
    },
    Keyword {
        name: "break",
        title: "跳出循环",
        syntax: "break [ 标签 ] ;",
        body: "跳出最内层循环。带标签时跳出 `label 名字:` 标记的那一层——多层嵌套里\n\
               只想跳出外面那层时用。标签必须标在循环上（`for` / `while` / `do…until`）。",
        example: "label outer: while true {\n    for i = 0 -> 10 {\n        if i == 3 {\n            break outer;\n        }\n    }\n}",
    },
    Keyword {
        name: "continue",
        title: "跳过本轮循环",
        syntax: "continue [ 标签 ] ;",
        body: "跳到循环的下一次迭代（`for` / `while` / `do…until` 都能用）。\n\
               带标签时作用于 `label 名字:` 标记的那一层循环。",
        example: "for i = 0 -> 9 {\n    if i % 2 == 0 {\n        continue;\n    }\n    print(i);\n}",
    },
    Keyword {
        name: "in",
        title: "遍历迭代器",
        syntax: "for 变量, ... in 迭代器 { 循环体 }",
        body: "`for … in` 的形式：右边是迭代器（通常是 `pairs(t)` / `ipairs(t)`，\n\
               也可以是自己写的迭代函数）。左边可以接多个变量——`pairs` 给键和值，\n\
               `ipairs` 给下标和值。",
        example: "for key, value in pairs(config) {\n    print(key, value);\n}\n\nfor i, v in ipairs(list) {\n    print(i, v);\n}",
    },
    Keyword {
        name: "do",
        title: "块 / 重复执行",
        syntax: "do { 块 }   或   do { 块 } until 条件 ;",
        body: "`do { … }` 引入一个新作用域：块里的 `let` 出了块就看不见，常用来限制\n\
               临时变量的寿命。写成 `do { … } until 条件;` 就是「至少执行一次」的循环\n\
               （对应 Lua 的 `repeat … until`），条件在块末尾求值，块里声明的变量在\n\
               条件里也能用。",
        example: "do {\n    let tmp = 1;\n}\n\ndo {\n    hp += 1;\n} until hp >= 100;",
    },
    Keyword {
        name: "raw",
        title: "取原始长度",
        syntax: "raw oneofnonnegativeintborderorstrlenof 值",
        body: "走 Lua 的 `rawlen`：读长度时**不触发** `__len` 元方法，只看表本身。\n\
               平时用不着，只有在实现容器、元表，或怀疑 `__len` 被改过时才需要。",
        example: "let n = raw oneofnonnegativeintborderorstrlenof list;",
    },
    Keyword {
        name: "true",
        title: "布尔字面量 true",
        syntax: "true",
        body: "布尔真。Sun 里只有 `false` 和 `nil` 是假，`0` 和空字符串都是真（和 Lua 一致）。",
        example: "let visible = true;\nif visible {\n    draw();\n}",
    },
    Keyword {
        name: "false",
        title: "布尔字面量 false",
        syntax: "false",
        body: "布尔假。注意 `0` 在 Sun（以及 Lua）里是真，判断空要用 `len` 或显式比较。",
        example: "let paused = false;\nif !paused {\n    update(dt);\n}",
    },
    Keyword {
        name: "nil",
        title: "空值",
        syntax: "nil",
        body: "表示「没有值」。没写初值的 `let` 就是 `nil`。把 `nil` 赋给表的字段\n\
               等于把这个字段删掉（Lua 语义），用 `_SunArray` 时下表要用 `remove`。",
        example: "let target = nil;\nif target != nil {\n    target:update(dt);\n}",
    },
    Keyword {
        name: "oneofnonnegativeintborderorstrlenof",
        title: "取长度运算符（`#`）",
        syntax: "oneofnonnegativeintborderorstrlenof 值",
        body: "取长度的前缀运算符，对应 Lua 的 `#值`。名字长得离谱是有意的：这个\n\
               位置想留给真正好记的关键字，所以先把 Lua 的 `#` 语义原样搬过来。\n\
               对 `_SunArray`（`[...]` 数组字面量）取长度走的是 `len()`，不受 Lua\n\
               `#` 对 0 基表不可靠的影响。",
        example: "let n = oneofnonnegativeintborderorstrlenof list;\nprint(n);",
    },
    Keyword {
        name: "for",
        title: "循环",
        syntax: "for i = 起点 -> 终点 [ by 步长 ] { 循环体 }   或   for 变量 in 迭代器 { 循环体 }",
        body: "两种形式：数值循环 `for i = 0 -> 9 by 2 { … }`（`by` 省略时步长为 1，\n\
               起止都包含在内）；以及遍历迭代器的 `for k, v in pairs(t) { … }`。\n\
               循环变量都是**新的局部变量**，循环结束后不可见。",
        example: "for i = 0 -> 9 by 2 {\n    print(i);\n}\n\nfor index, item in ipairs(items) {\n    print(index, item.name);\n}",
    },
    Keyword {
        name: "while",
        title: "条件循环",
        syntax: "[ label 名字: ] while 条件 { 循环体 }",
        body: "条件为真就一直执行。条件每轮开头求值一次，所以循环体里的修改会影响\n\
               下一次判断。可以用 `label 名字:` 给这层循环起名，供 `break` / `continue` 用。",
        example: "let i = 0;\nwhile i < 10 {\n    i += 1;\n}",
    },
    Keyword {
        name: "if",
        title: "条件分支",
        syntax: "if 条件 { 块 } [ else if 条件 { 块 } ] [ else { 块 } ]",
        body: "条件分支。`else if` 可以接任意多段，最后可选的 `else` 兜底。\n\
               另外还有**表达式**形式：`a if 条件 else b`（取值时二选一），写在一行里\n\
               比先声明再赋值短。",
        example: "if hp <= 0 {\n    die();\n} else if hp < 30 {\n    flash();\n} else {\n    idle();\n}\n\nlet label = \"hit\" if hp > 0 else \"dead\";",
    },
    Keyword {
        name: "else",
        title: "否则",
        syntax: "else { 块 }   或   a if 条件 else b",
        body: "`if` 的兜底分支，或者 `else if` 的接续。也出现在 if 表达式\n\
               `值 if 条件 else 另一个值` 里。",
        example: "if ready {\n    start();\n} else {\n    wait();\n}",
    },
    Keyword {
        name: "until",
        title: "重复到条件成立",
        syntax: "do { 块 } until 条件 ;",
        body: "「至少执行一次」的循环：先跑块，再判断条件，条件为真就结束。\n\
               条件里能看到块内声明的变量（块的作用域把条件包在里面）。",
        example: "let n = 0;\ndo {\n    n += 1;\n} until n >= 3;",
    },
    Keyword {
        name: "const",
        title: "编译期常量属性",
        syntax: "let const 名字 = 值 ;",
        body: "变量属性：声明成常量，之后赋值给它就是编译期错误。降级成 Lua 的\n\
               `<const>` 局部变量；关掉变量属性特性时退化成只做编译期检查。",
        example: "let const WIDTH = 960;\nlet const GRAVITY = 9.8;",
    },
    Keyword {
        name: "defer",
        title: "离开作用域时自动关闭",
        syntax: "let defer 名字 = 值 ;",
        body: "变量属性：变量在离开作用域时自动关闭，用来管文件、锁、临时状态。\n\
               降级成 Lua 5.4 的 `<close>`，所以值必须是可关闭的（带 `__close`）；\n\
               也必须在声明时就有值，否则没东西可关。",
        example: "let defer f = io.open(\"save.txt\", \"w\");\nf:write(\"hp=100\");",
    },
    Keyword {
        name: "try",
        title: "捕获运行时错误",
        syntax: "try { 块 } catch 错误名 { 处理块 }",
        body: "把块里抛出的错误接住，不让它穿出去。底层是 `pcall`；带 `by` 时用\n\
               `xpcall`——先调你给的处理器，再进 catch 块（处理器能拿到完整的栈信息，\n\
               见 `debug.traceback`）。catch 绑定的是错误值，作用域只在处理块内。",
        example: "try {\n    risky();\n} catch e {\n    print(`failed: $e$`);\n}\n\ntry {\n    risky();\n} catch e by debug.traceback {\n    print(e);\n}",
    },
    Keyword {
        name: "catch",
        title: "捕获到的错误",
        syntax: "catch 错误名 [ by 处理器 ] { 处理块 }",
        body: "`try` 的后半段。错误名只在处理块里可见，类型是任意值——可能是字符串、\n\
               表，也可能是 `throw` 抛出来的自定义对象。",
        example: "try {\n    load_config();\n} catch err {\n    print(err);\n}",
    },
    Keyword {
        name: "by",
        title: "步长 / 错误处理器",
        syntax: "for i = 起点 -> 终点 by 步长      或      catch e by 处理器",
        body: "两个不相干但都用这个词的地方：数值 `for` 的步长（可以是小数、负数）；\n\
               以及 `try` 里指定错误处理器——写了就走 `xpcall`，处理器在处理块之前调用。",
        example: "for i = 10 -> 0 by -1 {\n    print(i);\n}\n\ntry {\n    boom();\n} catch e by debug.traceback {\n    print(e);\n}",
    },
    Keyword {
        name: "class",
        title: "定义类",
        syntax: "[ @装饰器 ] class 名字 [ extends 父类 ] { 成员 }",
        body: "定义一个类。成员有两种：方法 `名字(形参) { … }` 和字段\n\
               `名字 [ : 类型 ] [ = 初值 ] ;`；`static` 修饰的属于类本身。\n\
               实例方法里 `self` 是隐式可用的。类本身是值，可以当表达式用。",
        example: "class Entity {\n    hp = 100;\n    static count = 0;\n\n    update(dt) {\n        self.hp -= dt;\n    }\n\n    static spawn() -> Entity {\n        return Entity();\n    }\n}",
    },
    Keyword {
        name: "throw",
        title: "抛出错误",
        syntax: "throw 值 [ -> 层级 ] ;",
        body: "抛出一个错误（底层 `error`）。只抛一个值，而且会原样保留——抛表、抛\n\
               自定义对象都可以。`-> 层级` 指定 `error` 的 level，用来控制报错位置：\n\
               不写时指向 throw 自己那行，通常是最准的；写 `-> 2` 表示「算在我上一层头上」。",
        example: "if hp < 0 {\n    throw \"hp 不能为负\";\n}\n\nif !valid {\n    throw \"配置坏了\" -> 2;\n}",
    },
    Keyword {
        name: "import",
        title: "引入模块",
        syntax: "import a.b [ as 别名 ] [ -> 名字 [ as 别名 ] , ... ] ;",
        body: "引入另一个 Sun 文件（`a.b` 对应 `a/b.sun`）。只写模块名时绑定的是模块本身；\n\
               `->` 后面列出要取出来的名字，`as` 可以改名。编译器会把取出来的名字变成\n\
               模块表上的字段访问，所以被引入的名字必须是模块里定义过的。",
        example: "import game.entity;\nimport game.entity as Entity;\nimport game.math -> clamp, lerp as mix;",
    },
    Keyword {
        name: "extends",
        title: "继承",
        syntax: "class 名字 extends 父类 { 成员 }",
        body: "单继承。父类可以是类名，也可以是任意求值出类的表达式。子类实例能访问\n\
               父类的字段和方法，`self` 上的方法查找会顺着继承链走。",
        example: "class Player extends Entity {\n    update(dt) {\n        Entity.update(self, dt);\n        self.cooldown -= dt;\n    }\n}",
    },
    Keyword {
        name: "as",
        title: "起别名",
        syntax: "import 模块 as 别名 ；import 模块 -> 名字 as 别名",
        body: "给引入的模块或名字换一个本地名字，避免重名、或者把长名字缩短。",
        example: "import physics.collision as collision;\nimport math -> sqrt as root;",
    },
    Keyword {
        name: "static",
        title: "静态成员",
        syntax: "static 名字 = 值 ;      static 名字(形参) { … }",
        body: "修饰类成员，表示它属于类本身而不是实例：用 `类名.成员` 访问，不占实例的\n\
               字段。静态方法里没有隐式的 `self`。",
        example: "class Counter {\n    static total = 0;\n\n    static bump() {\n        Counter.total += 1;\n    }\n}",
    },
    Keyword {
        name: "enum",
        title: "定义枚举",
        syntax: "enum 名字 { 成员, 成员 = 值, ... }",
        body: "一组有名字的常量。成员默认从 0 开始递增，也可以显式指定数字。\n\
               成员通过 `枚举名.成员` 访问。",
        example: "enum Color {\n    RED,\n    GREEN = 2,\n    BLUE\n}\n\nlet c = Color.GREEN;",
    },
    Keyword {
        name: "label",
        title: "给循环起名",
        syntax: "label 名字: for / while / do …",
        body: "标在循环前面，让 `break 名字;` / `continue 名字;` 能指定跳到哪一层。\n\
               多层嵌套里只想跳出外面那层时用，比加标志变量干净。",
        example: "label outer: for row in rows {\n    for cell in row {\n        if cell == nil {\n            continue outer;\n        }\n    }\n}",
    },
];

/// 编译器无条件注入的两个全局。它们不在任何 `.sun` 文件里声明，但生成的 Lua
/// 里一定存在，所以补全、hover、染色都要当全局认。
pub const GLOBALS: &[Global] = &[
    Global {
        name: "_sun",
        signature: "table _sun  -- Lua 的 source 字符串 → { path, transformLine }",
        body: "编译器注入的**行号映射表**。键是 `debug.getinfo(n, \"S\").source` 的原文\n\
               （带 `@` 前缀，不改写），值里有 `path`（对应的 Sun 文件）和\n\
               `transformLine(lua_line)`（把 Lua 行号翻回 Sun 行号，查不到返回 `nil`）。\n\n\
               因为注入的代码全压在第 1 行，Lua 里看到的行号会比 Sun 源码少 1——\n\
               `transformLine` 就是干这个的。做栈回溯、包一层 `xpcall` 时用它把\n\
               Lua 的行号换成人能看懂的位置。",
        example: "let entry = _sun[debug.getinfo(1, \"S\").source];\nif entry != nil {\n    print(entry.path, entry.transformLine(2));\n}",
    },
    Global {
        name: "_SunArray",
        signature: "class _SunArray  -- 数组字面量 [ ... ] 的元表",
        body: "编译器注入的数组类，**0 基**，长度记在 `__sun_len` 上（Lua 的 `#` 对 0 基\n\
               表不可靠）。`[a, b]` 会降级成挂了这个元表的表。\n\n\
               只能通过 `push` / `insert` / `splice` 增加元素：直接 `a[5] = v` 会撞上\n\
               `__newindex` 报错；已存在的下标可以正常赋值。非数字键（`a.name = v`）允许。\n\
               注入段整段压在生成代码的第 1 行，`_G._SunArray` 已有值就跳过，不覆盖\n\
               使用者自己的实现。",
        example: "let list = [1, 2, 3];\nprint(list:len());\nlist:push(4);\nprint(list[1]);\nlist[1] = 20;",
    },
];
