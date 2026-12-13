//! Lua 源码生成器。
//!
//! 一个 [`Emitter`] 同时干三件事：拼字符串、维护「当前行列」、在每个节点进出时
//! 落一条映射段。因为位置是**写的时候顺手算出来的**，所以映射表永远和代码一致，
//! 不存在「生成完再解析回来对不齐」的问题。
//!
//! 括号全部由 [`BinOp::prec`] / [`UNARY_PREC`] 推出来，IR 里不需要 `Paren` 节点，
//! 也不会出现 `((a))` 这种冗余括号。

use std::fmt::Write as _;

use super::Span;
use super::ast::*;
use super::map::{Mapping, Seg};

/// 生成结果。
///
/// `Debug` / `Clone` 是给调用方的：`Result<Output, _>::unwrap_err()` 要求 `Output`
/// 能 `Debug`，构建系统也常想先留一份产物、失败了再决定写不写盘。
#[derive(Clone, Debug)]
pub struct Output {
    pub code: String,
    pub map: Mapping,
}

/// 前置段的选择：往产物第 1 行塞什么。
///
/// `semantics::Options` 到这里只剩两个布尔——`ir` 不认识「目标版本」「编译选项」
/// 这些上层概念，只认「这段代码要不要」。
///
/// 两者都会把用户代码顶到第 2 行（`path` 为空时 `runtime` 不生效，见 [`Output::inject`]）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Injection {
    /// 运行时四段：`_G._SunArray`（数组类）、`_G._SunIsof`（`isof` 助手）、
    /// `_G._SunEnum`（枚举基类）、`_G._sun`（行号登记表）。
    pub runtime: bool,
    /// 把整个产物包进 `xpcall`，并注入错误处理器 `_G._SunTrace`。
    ///
    /// 未捕获的错误会打印「Sun 文件:行」的完整栈回溯，然后按**原错误值**重新抛出
    /// ——外层 `pcall` / LÖVE 的 `love.errorhandler` 看到的还是原来那个值。
    pub traceback: bool,
}

impl Injection {
    /// 要哪些段，就给哪些段——`path` 为空时 `runtime` 会被 [`Output::inject`] 否掉。
    pub fn new(runtime: bool, traceback: bool) -> Self {
        Injection {
            runtime,
            traceback,
        }
    }
}

impl Output {
    /// 带 Sun 行列的映射 JSON（`sl/sc/el/ec`）。
    pub fn map_json(&self, src: &str) -> String {
        self.map.to_json_with_source(&super::SourceIndex::new(src))
    }

    /// 在生成的 Lua **最前面**注入前置段，按 [`Injection`] 决定塞哪几段。
    ///
    /// 所有段都**压在第 1 行**。LÖVE / LuaJIT 装载一个 chunk 时按行号记账，注入占多少行
    /// 就把用户代码顶下去多少行；压成一行后用户代码永远从第 2 行开始，跑起来看到的
    /// 行号和源码基本对得上，注入量再大也不会改变这一点。
    ///
    /// [`Injection::runtime`] 那一段是**编译期常量**（`build.rs` 把 `runtime/*.lua`
    /// 压成一行写进 `OUT_DIR`，这里 `include!` 进来），运行时只做一次 `push_str`；
    /// 只有行号映射段是现拼的，因为 `rows` 随源文件而变。
    ///
    /// `_SunArray` / `_SunIsof` / `_SunEnum` **无条件注入**（只要给了 `path`）：用它
    /// 不只是数组字面量、`isof`、`enum`——跨文件传来的数组、别的模块造出来的表都可能
    /// 落到这里，少注入一次，别处拿到的就可能是没有元方法的裸表。全局都已存在时
    /// 整段跳过，所以多处重复注入不会互相覆盖。
    ///
    /// `_sun` 是「Lua 侧 source → 条目」的全局表：条目里 `path` 是 Sun 源文件路径，
    /// `transformLine(lua_line)` 返回这个 Lua 行对应的 Sun 行号（查不到返回 `nil`）。
    /// 运行时栈回溯（`debug.traceback` / `xpcall`）和 Lua 5.1/LuaJIT 的
    /// `debug.getinfo(2, 'l')` 都只给行号、拿不到列，所以这里只做行号翻译。
    ///
    /// 键**原样用** `debug.getinfo(1, "S").source`（含 `@` 前缀，不剥不改），
    /// 这样 `_sun[debug.getinfo(n, "S").source]` 一定命中；同一个 Lua 状态里
    /// 装载多少个编译产物都不会互相覆盖，`_sun` 已存在就往里插，不存在才新建。
    /// 它在 [`Injection::runtime`] 和 [`Injection::traceback`] 任一开着时都要有：
    /// 前者带它走，后者离了它翻不回 Sun 行。
    ///
    /// 代价是第 1 行里的行号全是 1，所以映射表整体下移 1 行（`delta`），行号翻译照旧准确。
    ///
    /// [`Injection::traceback`] 那一段做两件事：注入 `_G._SunTrace`（`xpcall` 的
    /// 错误处理器 + 栈回溯格式化，见下面 `TRACEBACK_PRELUDE` 的说明），并把**整个
    /// 产物**包进它调用的闭包——第 1 行写 `return _G._SunTrace(function(...)`，
    /// 文件末尾补 `end,{n=…,...}`。用户代码一行不动、行号也不移位，所以映射表用
    /// 同一个 `delta`。
    ///
    /// `path` 为空时：运行时和 `_sun` 都不注入（没有路径就没有 `_sun` 的键），
    /// 但 traceback 包装照样成立——那时栈里显示的是 Lua 行号。
    pub fn inject(mut self, src: &str, path: &str, inj: Injection) -> Self {
        let has_path = !path.is_empty();
        let runtime = inj.runtime && has_path;
        // `_sun` 登记：运行时前言本来带着它；只开 traceback 时也必须有。
        let map = has_path && (inj.runtime || inj.traceback);
        if !runtime && !map && !inj.traceback {
            // 什么都不加。有路径时只把文件名记到映射表上（报错定位、外部工具查行号都要它）。
            return self.label_source(path);
        }

        // 注入内容整段占第 1 行，用户代码从第 2 行开始。
        const DELTA: u32 = 1;
        let mut head = String::with_capacity(
            ARRAY_PRELUDE.len()
                + ISOF_PRELUDE.len()
                + ENUM_PRELUDE.len()
                + TRACEBACK_PRELUDE.len()
                + 1024,
        );
        if runtime {
            for part in [ARRAY_PRELUDE, ISOF_PRELUDE, ENUM_PRELUDE] {
                head.push_str(part);
                head.push(' ');
            }
        }
        if map {
            let index = super::SourceIndex::new(src);
            let rows = self.map.to_rows(&index);
            head.push_str(&position_helper(path, &rows, DELTA));
            head.push(' ');
        }
        if inj.traceback {
            head.push_str(TRACEBACK_PRELUDE);
            head.push(' ');
            // 产物从这里开始整个进闭包。用户代码的每一行都还在原位（第 2 行起），
            // 所以映射表只按 DELTA 下移一次就够。
            head.push_str("return _G._SunTrace(function(...)");
        }
        if head.ends_with(' ') {
            head.pop();
        }
        head.push('\n');

        self.map.shift_lines(DELTA);
        if has_path {
            self.map.set_file(path);
        }
        self.code.insert_str(0, &head);

        if inj.traceback {
            // 闭包收尾：`end` + 参数包。顶层 `...` 原样转交给闭包，
            // 否则 `require` 的 `(modname, path)` 之类会在地上丢掉。
            let keep = self.code.trim_end_matches('\n').len();
            self.code.truncate(keep);
            self.code.push('\n');
            self.code.push_str(TRACEBACK_TAIL);
        }
        self
    }

    /// 只把源路径记到映射表上，**不**往产物里塞任何东西。
    ///
    /// 关掉注入（`Options::inject == false`）时走这里：`Output.map` 仍然知道自己
    /// 来自哪个文件，报错定位和外部工具查行号都靠它；生成代码保持裸 Lua，
    /// 运行时（`_SunArray` / `_SunIsof` / `_SunEnum` / `_sun`）由宿主自己提供。
    ///
    /// 行号**不移位**：没往前面插东西，Lua 行号就是 `to_lua` 刚吐出来的那个。
    pub fn label_source(mut self, path: &str) -> Self {
        if !path.is_empty() {
            self.map.set_file(path);
        }
        self
    }
}

// 数组字面量（`[...]`）用的全局 `_SunArray` 类，**已经是压好的一行**。
//
// 源码在 `src/ir/runtime/array.lua`（给人读的缩进排版，能被 LuaJIT 单独语法检查），
// `build.rs` 在编译期逐行 trim、用空格拼成一行，写成 `const &'static str`。
// 这里 include 进来之后，运行时不碰任何字符串处理：注入只是把它和 `_sun` 登记段
// 拼在一起（一次 `push_str`）。
//
// 语义要点（和 `lower` 里数组字面量的生成对应）：
//
// * 索引从 **1** 开始（和 Lua 自己的表对齐），长度仍单独记在实例的 `__sun_len` 上：
//   `#a` 在 Lua 5.4 走 `__len`、LuaJIT 忽略，而 `proxy` 写出来的空洞让它不可靠，
//   取长度一律用 `a:len()`；
// * 只能通过 `push` / `insert` / `splice` 新增元素：`a[len+1] = v` 走 `__newindex`，
//   键是数字就报错；已存在的下标赋值是普通赋值，不触发 `__newindex`，所以能改；
// * 非数字键（`a.name = v`）允许，方便挂附属字段；
// * 遍历两个口子：`iter()` 给 `for i, v in a:iter()`（零分配，控制变量是下标），
//   `each()` 给 `for v in a:each()`（只要值）。`each` 必须是**闭包**而不是
//   「迭代函数 + 初值」三元组：Lua 泛型 for 的控制变量永远是迭代函数的**第一个**
//   返回值，若直接返回值本身，下一轮就会拿「上一轮的元素」当游标推进，
//   跑一个元素就停。代价是每次 `each()` 建一个闭包，热路径仍用 `iter`；
// * 删除两个口子：`remove` 保序（`O(n)` 搬移），`swapRemove` 把末尾挪到空位
//   （`O(1)`，顺序被打乱）。无序集合（登记表、存活连接）该用后者；
// * 和原生 Lua 表互操作走两个口子：`toTable()` 复制一份普通表（下标一模一样，
//   现在不再需要平移），`proxy()` 返回 `_SunArrayProxy`——一个没有自己的元素、
//   读写与长度都转发回来的视图。代理的用处是**没有检查**：`a[k] = v` 在数组上
//   会撞 `__newindex`（只能 push），在代理上就是一句 `rawset`，越界顺带把长度拉长。
//   视图故意**不**缓存元素：缓存了 `array:push` 之后视图就过期，而 Lua 5.1 拦不住
//   对已有下标的赋值，只会得到「一半新一半旧」的静默错误。代价是 `#view` 依赖宿主的
//   表 `__len`（5.2+ 有，5.1/LuaJIT 没有，那边只能 `view:len()` 或 `toTable()`）；
//   数组的方法在视图上也照常能用：`P.__index` 拿到方法后返回一个把 `self` 换回原数组
//   的闭包（并按 proxy 缓存），于是 `view:sort()` 排的就是数组本身；
// * `_G._SunArray` 已经有值就整段跳过，不覆盖使用者自己的实现。
//
// 实现约定（性能相关，改动前先读）：
//
// * 所有系统函数（`rawset` / `type` / `error` / `select` / `setmetatable` /
//   `table.sort` / `table.concat` / `tostring`）在进入本段时一次性捕获成
//   **local upvalue**：方法体里不再做 `_G.xxx` 的表查找，也顺手隔掉用户的同名局部变量；
// * 方法内部**读用 `self[i]`、写用 `rawset`**。读不触发元方法，索引读是一条 `GETTABLE`
//   字节码，比 `rawget` 这个 C 函数调用快得多（关掉 JIT 的解释器下实测约 2 倍）；
//   写必须走 `rawset`，因为一旦键不存在就会撞上 `__newindex`
//   （`push` / `insert` / `splice` 正是这种情况）；
// * `push` 有单参快速路径（最常见的 `a:push(v)` 只走一次 `select('#')`）；
// * **构造新数组时先填表、再 `setmetatable`**（`slice` / `map` / `filter` / `copy` /
//   `splice` 的返回值），填表阶段是原生赋值，不经过元方法；
// * `__index` 指向类表本身（而不是函数），JIT 能把方法查找收敛成一次表读。
include!(concat!(env!("OUT_DIR"), "/array_prelude.rs"));

// `isof` 的运行时助手 `_G._SunIsof`，同样是构建期压好的一行。
//
// 源码在 `src/ir/runtime/isof.lua`。做的事只有一件：从 `value` 的元表开始
// 沿 `getmetatable` 链往上走，链上出现 `cls` 就返回 true。
//
// 之所以沿元表链走，是因为类就是这么降级的（见 `lower::class_stmt`）：
// 实例的元表是类表本身，类表的元表是父类。于是继承天然被覆盖，
// 不需要另外记一张「祖先集合」，也不影响 `extends` 的生成代码。
//
// 非表值（数字、字符串）的元表是类型元表，链走完自然返回 false；
// `cls` 是 nil / 不是链上任何一环时同样返回 false，不会误判。
include!(concat!(env!("OUT_DIR"), "/isof_prelude.rs"));

// 枚举基类 `_G._SunEnum`，同样是构建期压好的一行。
//
// 源码在 `src/ir/runtime/enum.lua`。`enum 名字 { … }` 生成的类都
// `setmetatable(名字, _G._SunEnum)`，`init` / `value` / `name` / `__tostring` 只有
// 这一份；每个枚举只额外记自己的类型名（`_sunEnumType`），供 `__tostring` 拼出
// `名字.成员`。
//
// 为什么元方法要在每个枚举上再复制一次：Lua 找元方法只读元表的**原始字段**
// （`luaT_gettmbyobj` 是 rawget），不沿 `__index` 走。基类上的 `__tostring`
// 因此不会自动被枚举类「继承」，降级时显式挂一份（函数体仍是同一个）。
//
// 基类自己 `__index` 指回自己：类表的元表是基类，`名字.init` 这类类级访问
// 才能沿元表找到基类方法；实例的 `__index` 是类表，再到类表的元表，链就通了。
include!(concat!(env!("OUT_DIR"), "/enum_prelude.rs"));

// `xpcall` 包装用到的 `_G._SunTrace`，同样是构建期压好的一行。
//
// 源码在 `src/ir/runtime/traceback.lua`。它做的不是「把 Lua 的回溯字符串拼一下」，
// 而是**全程用 `debug` 拿结构化数据**，再拿 `_sun` 把坐标翻回 Sun：
//
// * 栈：`debug.getinfo(level, "Slnf")` 逐层取 `source` / `currentline` / `what` /
//   `name` / `namewhat` / `linedefined`。不解析任何错误文本；
// * 坐标：`source` 直接下标 `_sun`（键就是 source 原文），`transformLine(lua行)`
//   给 Sun 行；查不到（宿主自己的 Lua 代码、C 函数）就退回 Lua 的 `short_src:行`；
// * 错误消息里 Lua 自己加的那层 `<short_src>:<行>: ` 前缀（`luaL_where` 加的）
//   要剥掉，否则头顶会出现两份位置。剥法是**用同一层 debug 信息算出这个前缀再逐
//   字节比**，不做任何模式匹配——`luaL_where` 用的正是 `short_src`，两者必然一致；
// * 自己的转发闭包按**函数身份**（`info.func == call`）认出来，走到它就停：
//   于是栈底不是 `<文件>:1: in function <…>` 这种由包装引入的噪音；
// * 顶层代码现在整个在那个闭包里，它的那一帧改叫 `in main chunk`（和未包装时一致）。
//
// 改这段之前先记住两条（都是踩过的）：
//
// 1. **取栈只能在处理器本体里做**。`debug.getinfo` 的层级是从「当前函数」往上数的，
//    中间多一层 Lua 函数（比如为了兜错先 `pcall(格式化, …)`）整份栈就错一位——
//    表现是头顶冒出一个 `<文件>:1:` 的假位置、第一帧变成我们自己。所以要格式化的
//    东西都做成「吃 info 表」的纯函数（`where` / `describe`），只有处理器里那一次
//    循环碰 `debug.getinfo(2, …)`。
// 2. 处理器**不许抛**：本体外面没有第二道 `pcall` 兜着（见上一条），所以里面只做
//    不会抛的事——`tostring` 包了 `pcall`、`_sun` 条目的字段先查类型。
//
// 宿主**必须加载 debug 库**：这条路的栈和坐标全靠 `debug.getinfo`。宿主没加载时
// （`mlua` 的 `Lua::new()` 就是——它只开 `StdLib::ALL_SAFE`，debug 属于 unsafe 库）
// 会静默退化：`_sun` 登记不上，行号是**生成 Lua 的**，栈也取不到；更阴的是宿主若把
// chunkname 设成 `.sun` 路径（`sun run` 就是这么做的），报错看起来是 `.sun:10`，
// 实则是 Lua 的第 10 行。所以退化时会额外打一行提示，别让这个坑再埋一次。
//
// 语义上的保证：返回值和顶层 `...` 都由 `pack` / `unpack` 原样透传，所以
// 「包一层」对 `require` 拿到的东西、对 Lua 脚本的命令行参数都不可见。
//
// 重抛出去的**值**只动一处：`error("x")` 自带的前缀（`luaL_where` 加的
// `short_src:行: `）换成 Sun 的 `path:行: `，剥法同上（算出来再逐字节比）。
// 不改的话，报告写着 `a.sun:15`、而外层 `pcall` / 宿主错误处理器抓到的还是
// `a.sun:10`（Lua 行号），两边对不上——`mlua` 就会拿后者再打一份错误。
// 非字符串、或本来就带 `0` 偏移（没有前缀）的值原样返回。
include!(concat!(env!("OUT_DIR"), "/traceback_prelude.rs"));

/// 包装的收尾：关掉闭包，再把顶层 `...` 打成表交给 `_SunTrace`。
///
/// `n` 是**参数的个数**（`select('#', ...)` 而不是 `#`）——`nil` 参数在表里留不住，
/// 只有 `n` 能说清到底传了几个。和 `_SunTrace` 里的 `pack` 是同一个约定。
const TRACEBACK_TAIL: &str = r##"end,{n=_G.select("#",...),...})"##;

/// 注入段（`_SunArray` / `_SunIsof` / `_SunEnum` / `_SunTrace`）的指纹。
///
/// **现在没有调用方**：`sun build` 每次全量重编，不需要「生成器变了没有」这个判断，
/// 上一版写在 `<out>/.sunbuild` 里的那套（指纹对不上就全量重编）也一起删了。
/// 留着它是给将来的增量/缓存留一个现成的、可判定的口子——真要恢复增量，
/// 从这里接着往下写，别再回到「靠人记得升 `CARGO_PKG_VERSION`」那条路上去。
///
/// 为什么「生成器变了」必须能自动判定：产物是自包含的（每个文件都自带 prelude 段），
/// 改一个没升版本的 runtime 会留下「旧运行时 + 新源码」，而混装的表现是
/// **先加载的那个文件说了算**——`_G._SunArray` 已经有值，后来者整段跳过，
/// 于是新方法凭空消失，报错点还落在别处。
///
/// `_sun` 登记段是按文件现拼的，不在这份指纹里；影响它的是映射算法本身。
pub fn prelude_fingerprint() -> u64 {
    fn mix(mut h: u64, s: &str) -> u64 {
        for b in s.as_bytes() {
            h ^= u64::from(*b);
            h = h.wrapping_mul(0x100000001b3);
        }
        h
    }
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for s in [ARRAY_PRELUDE, ISOF_PRELUDE, ENUM_PRELUDE, TRACEBACK_PRELUDE] {
        h = mix(h, s);
    }
    h
}

/// 生成注入到 Lua 的 `_sun` 登记代码（按 Lua 侧 source 索引，值是 `path` + `transformLine`）。
///
/// 整段**一行、无注释**：读生成结果时它就是噪音，注释更会让「第 1 行是什么」变得可疑；
/// 压成一行后，用户代码严格从第 2 行开始（`delta` = 1，但这里仍按实参算，不写死）。
/// 结尾**不带换行**——第 1 行后面还要拼别的段，由调用方收口。
///
/// 语句之间显式写 `;`：单行时靠换行分辨语句的机会没了，
/// 而 Lua 的 `a = b\n(f)()`、`return\nx` 这类歧义正是拿换行当分隔符的。
fn position_helper(path: &str, rows: &[[u32; 8]], delta: u32) -> String {
    // 固定部分 ~700 字节，每段 8 个数字最多 6 位 + 分隔符；估个容量，省掉中途扩容。
    let mut s = String::with_capacity(768 + rows.len() * 32);
    // 表按需新建：同一个 Lua 状态里多个编译产物共用一个 `_sun`。
    //
    // `end do` 之间**不能写分号**：`do ;` 里的裸 `;` 是 Lua 5.2 才允许的空语句，
    // Lua 5.1 / LuaJIT（LÖVE 里那个严格 5.1 模式）会报 `unexpected symbol near ';'`。
    s.push_str(
        "if _G._sun==nil then _G._sun={} end do local function transformLine(line) local segs={",
    );
    for r in rows {
        // 一行 8 个数：Lua 起止行列、Sun 起止行列……翻行只用到行，列留着给调试
        let _ = write!(
            s,
            "{{{},{},{},{},{},{},{},{}}},",
            r[0] + delta,
            r[1],
            r[2] + delta,
            r[3],
            r[4],
            r[5],
            r[6],
            r[7]
        );
    }
    // 只有行号可用（`xpcall` / `debug.getinfo` 都不给列），所以只按行区间
    // `[起行, 止行]` 判断是否命中。同一行上往往压着好几段，取「Lua 行数最少
    // （本行独占优先）→ Sun 行数最少 → 最靠左」，落到这条语句在 Sun 里的起始行。
    s.push_str("};local best,best_lua_lines,best_sun_lines,best_col;");
    s.push_str("for i=1,#segs do local s=segs[i];if line>=s[1] and line<=s[3] then ");
    s.push_str("local lua_lines=s[3]-s[1];local sun_lines=s[7]-s[5];local better;");
    s.push_str("if best==nil then better=true elseif lua_lines~=best_lua_lines then better=lua_lines<best_lua_lines ");
    s.push_str("elseif sun_lines~=best_sun_lines then better=sun_lines<best_sun_lines else better=s[2]<best_col end;");
    s.push_str("if better then best=s;best_lua_lines,best_sun_lines=lua_lines,sun_lines;best_col=s[2] end ");
    s.push_str("end end;if best==nil then return nil end;return best[5] end;");
    // debug 库被裁掉时静默跳过：这条路只给回溯用，不该让装载失败。
    // 走 `_G.debug`：用户可能声明了同名的局部 `debug`，裸写会拿到那个。
    s.push_str("local info=_G.debug and _G.debug.getinfo and _G.debug.getinfo(1,\"S\");local file=info and info.source;");
    let _ = write!(
        // 键是 source 原文（`@a.lua` / `=(command line)` / `[string "..."]` 都照抄）
        s,
        "if file~=nil then _G._sun[file]={{path={},transformLine=transformLine}} end end",
        lua_str(path)
    );
    s
}

/// Lua 短字符串字面量（只转义 `\` 和 `"`，路径里这两种最常见）。
fn lua_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// 一步到位：`Block` → Lua 源码 + 映射表。
pub fn generate(block: &Block) -> Output {
    Emitter::new().emit_program(block)
}

pub struct Emitter {
    out: String,
    indent: usize,
    indent_width: usize,
    line: u32,
    col: u32,
    segs: Vec<Seg>,
}

impl Default for Emitter {
    fn default() -> Self {
        Self::new()
    }
}

impl Emitter {
    pub fn new() -> Self {
        Emitter {
            out: String::new(),
            indent: 0,
            indent_width: 4,
            line: 1,
            col: 1,
            segs: Vec::new(),
        }
    }

    /// 缩进宽度，默认 4 空格。
    pub fn with_indent_width(mut self, n: usize) -> Self {
        self.indent_width = n;
        self
    }

    pub fn emit_program(mut self, block: &Block) -> Output {
        self.block(block);
        if !self.out.is_empty() && !self.out.ends_with('\n') {
            self.write("\n");
        }
        Output {
            code: self.out,
            map: Mapping::from_segs(self.segs),
        }
    }

    // -----------------------------------------------------------------
    // 光标 / 映射
    // -----------------------------------------------------------------

    fn write(&mut self, s: &str) {
        self.out.push_str(s);
        for ch in s.chars() {
            if ch == '\n' {
                self.line += 1;
                self.col = 1;
            } else {
                self.col += 1;
            }
        }
    }

    fn write_indent(&mut self) {
        debug_assert_eq!(self.col, 1, "write_indent 只能在行首调用");
        for _ in 0..self.indent * self.indent_width {
            self.out.push(' ');
            self.col += 1;
        }
    }

    /// 换行并把缩进 +1（`do` / `then` 之后用）。
    fn open(&mut self) {
        self.write("\n");
        self.indent += 1;
    }

    /// 缩进 -1 并回到行首（`end` 之前用）。
    fn close(&mut self) {
        self.indent -= 1;
        self.write_indent();
    }

    /// 包住一个节点：记录它占用的 Lua 区间，然后落一条映射。
    fn node<T>(&mut self, sp: Span, f: impl FnOnce(&mut Self) -> T) -> T {
        let start = (self.line, self.col);
        let v = f(self);
        let end = (self.line, self.col);
        if !sp.is_dummy() && start != end {
            self.push_seg(sp, start, end);
        }
        v
    }

    fn push_seg(&mut self, sun: Span, lua_start: (u32, u32), lua_end: (u32, u32)) {
        // 同一个节点重复记录（比如加了括号后内外两段完全一致）没必要
        if let Some(last) = self.segs.last() {
            if last.sun == sun && last.lua_start == lua_start && last.lua_end == lua_end {
                return;
            }
        }
        self.segs.push(Seg {
            sun,
            lua_start,
            lua_end,
        });
    }

    // -----------------------------------------------------------------
    // 语句
    // -----------------------------------------------------------------

    fn block(&mut self, b: &Block) {
        // 不直接用 node()：块的结束位置要停在最后一条语句的末尾，
        // 而不是它后面那个换行，否则行尾位置会被误判成落在块里。
        let start = (self.line, self.col);
        let last = b.stmts.len().saturating_sub(1);
        let mut end = start;
        for (i, s) in b.stmts.iter().enumerate() {
            end = self.stmt(s, i == last);
        }
        if !b.span.is_dummy() && start != end {
            self.push_seg(b.span, start, end);
        }
    }

    /// 生成一条语句，返回它内容的结束位置（不含尾随换行）。
    fn stmt(&mut self, s: &Stmt, is_last: bool) -> (u32, u32) {
        // Lua 只允许 return / break 是块的最后一条语句。Sun 里如果它写在中间
        // （比如 `if` 之后还有语句，或者循环体末尾要补 `continue` 标签），
        // 包一层 `do ... end` 就能合法化，语义不变（`break` 照样跳出外面那层循环）。
        if matches!(s.kind, StmtKind::Return(_) | StmtKind::Break) && !is_last {
            self.write_indent();
            self.write("do\n");
            self.indent += 1;
            self.stmt(s, true);
            self.indent -= 1;
            self.write_indent();
            self.write("end");
            let end = (self.line, self.col);
            self.write("\n");
            return end;
        }

        self.write_indent();
        self.node(s.span, |e| e.stmt_body(&s.kind));
        let end = (self.line, self.col);
        self.write("\n");
        end
    }

    fn stmt_body(&mut self, k: &StmtKind) {
        match k {
            StmtKind::Local { names, values } => {
                self.write("local ");
                for (i, n) in names.iter().enumerate() {
                    if i > 0 {
                        self.write(", ");
                    }
                    self.node(n.span, |e| {
                        e.node(n.name.span, |me| me.write(&n.name.text));
                        match n.attr {
                            Some(Attrib::Const) => e.write(" <const>"),
                            Some(Attrib::Close) => e.write(" <close>"),
                            None => {}
                        }
                    });
                }
                if !values.is_empty() {
                    self.write(" = ");
                    self.expr_list(values);
                }
            }

            StmtKind::Assign { targets, values } => {
                debug_assert!(targets.iter().all(Expr::is_assignable));
                self.expr_list(targets);
                self.write(" = ");
                self.expr_list(values);
            }

            StmtKind::Call(f) => {
                debug_assert!(matches!(
                    f.kind,
                    ExprKind::Call { .. } | ExprKind::Method { .. }
                ));
                self.expr_ctx(f, 0);
            }

            StmtKind::Do(b) => {
                self.write("do");
                self.open();
                self.block(b);
                self.close();
                self.write("end");
            }

            StmtKind::While { cond, body } => {
                self.write("while ");
                self.expr_ctx(cond, 0);
                self.write(" do");
                self.open();
                self.block(body);
                self.close();
                self.write("end");
            }

            StmtKind::Repeat { body, cond } => {
                self.write("repeat");
                self.open();
                self.block(body);
                self.close();
                self.write("until ");
                self.expr_ctx(cond, 0);
            }

            StmtKind::If { arms, else_block } => {
                if arms.is_empty() {
                    debug_assert!(false, "if 至少要有一个分支");
                    self.write("if false then");
                    self.open();
                    self.close();
                    self.write("end");
                    return;
                }
                for (i, arm) in arms.iter().enumerate() {
                    self.write(if i == 0 { "if " } else { "elseif " });
                    self.node(arm.span, |e| e.expr_ctx(&arm.cond, 0));
                    self.write(" then");
                    self.open();
                    self.block(&arm.body);
                    self.close();
                }
                if let Some(b) = else_block {
                    self.write("else");
                    self.open();
                    self.block(b);
                    self.close();
                }
                self.write("end");
            }

            StmtKind::NumericFor {
                var,
                start,
                limit,
                step,
                body,
            } => {
                self.write("for ");
                self.node(var.span, |e| e.write(&var.text));
                self.write(" = ");
                self.expr_ctx(start, 0);
                self.write(", ");
                self.expr_ctx(limit, 0);
                if let Some(s) = step {
                    self.write(", ");
                    self.expr_ctx(s, 0);
                }
                self.write(" do");
                self.open();
                self.block(body);
                self.close();
                self.write("end");
            }

            StmtKind::GenericFor { names, exprs, body } => {
                self.write("for ");
                for (i, n) in names.iter().enumerate() {
                    if i > 0 {
                        self.write(", ");
                    }
                    self.node(n.span, |e| e.write(&n.text));
                }
                self.write(" in ");
                self.expr_list(exprs);
                self.write(" do");
                self.open();
                self.block(body);
                self.close();
                self.write("end");
            }

            StmtKind::FunctionDecl { name, body } => {
                self.write("function ");
                self.func_name(name);
                self.func_body(body);
            }

            StmtKind::LocalFunction { name, body } => {
                self.write("local function ");
                self.node(name.span, |e| e.write(&name.text));
                self.func_body(body);
            }

            StmtKind::Return(values) => {
                self.write("return");
                if !values.is_empty() {
                    self.write(" ");
                    self.expr_list(values);
                }
            }

            StmtKind::Break => self.write("break"),
            StmtKind::Goto(name) => {
                self.write("goto ");
                self.node(name.span, |e| e.write(&name.text));
            }
            StmtKind::Label(name) => {
                self.write("::");
                self.node(name.span, |e| e.write(&name.text));
                self.write("::");
            }
        }
    }

    fn func_name(&mut self, f: &FuncName) {
        self.node(f.span, |e| {
            e.node(f.base.span, |me| me.write(&f.base.text));
            for field in &f.fields {
                e.write(".");
                e.node(field.span, |me| me.write(&field.text));
            }
            if let Some(m) = &f.method {
                e.write(":");
                e.node(m.span, |me| me.write(&m.text));
            }
        });
    }

    fn func_body(&mut self, b: &FuncBody) {
        self.node(b.span, |e| {
            e.write("(");
            for (i, p) in b.params.iter().enumerate() {
                if i > 0 {
                    e.write(", ");
                }
                e.node(p.span, |me| me.write(&p.name.text));
            }
            if b.vararg {
                if !b.params.is_empty() {
                    e.write(", ");
                }
                e.write("...");
            }
            e.write(")");
            e.open();
            e.block(&b.body);
            e.close();
            e.write("end");
        });
    }

    // -----------------------------------------------------------------
    // 表达式
    // -----------------------------------------------------------------

    fn expr_list(&mut self, xs: &[Expr]) {
        for (i, x) in xs.iter().enumerate() {
            if i > 0 {
                self.write(", ");
            }
            self.expr_ctx(x, 0);
        }
    }

    /// 生成表达式，`min_prec` 是「父节点要求的最低优先级」，低于它就补括号。
    fn expr_ctx(&mut self, e: &Expr, min_prec: u8) {
        let paren = own_prec(e) < min_prec;
        if paren {
            self.write("(");
        }
        self.node(e.span, |me| me.expr_body(e));
        if paren {
            self.write(")");
        }
    }

    fn expr_body(&mut self, e: &Expr) {
        match &e.kind {
            ExprKind::Nil => self.write("nil"),
            ExprKind::True => self.write("true"),
            ExprKind::False => self.write("false"),
            ExprKind::Vararg => self.write("..."),
            ExprKind::Number(n) => {
                let s = number_to_lua(n);
                self.write(&s);
            }
            ExprKind::Str(s) => {
                let s = quote_str(s);
                self.write(&s);
            }
            ExprKind::Name(n) => self.write(n),

            ExprKind::Index { obj, key } => {
                self.prefix(obj);
                // key 是合法标识符且不是关键字时写 `a.b`，否则 `a["b"]`
                if let ExprKind::Str(s) = &key.kind {
                    if is_dot_key(s) {
                        self.write(".");
                        self.node(key.span, |me| me.write(s));
                        return;
                    }
                }
                self.write("[");
                self.expr_ctx(key, 0);
                self.write("]");
            }

            ExprKind::Call { func, args } => {
                self.prefix(func);
                self.args(args);
            }

            ExprKind::Method { obj, name, args } => {
                if is_dot_key(&name.text) {
                    self.prefix(obj);
                    self.write(":");
                    self.node(name.span, |me| me.write(&name.text));
                    self.args(args);
                } else {
                    // 关键字方法名写不出 `obj:end()`，退成 `obj["end"](obj, ...)`。
                    // 代价是 `obj` 会求值两次——Sun 里方法名是关键字本来就极罕见。
                    self.prefix(obj);
                    self.write("[");
                    self.node(name.span, |me| {
                        let s = quote_str(&name.text);
                        me.write(&s);
                    });
                    self.write("](");
                    self.expr_ctx(obj, 0);
                    if let Args::Paren(xs) = args {
                        if !xs.is_empty() {
                            self.write(", ");
                        }
                        self.expr_list(xs);
                    }
                    self.write(")");
                }
            }

            ExprKind::Bin { op, lhs, rhs } => {
                let p = op.prec();
                let right = op.right_assoc();
                self.expr_ctx(lhs, if right { p + 1 } else { p });
                self.write(" ");
                self.write(op.symbol());
                self.write(" ");
                self.expr_ctx(rhs, if right { p } else { p + 1 });
            }

            ExprKind::Un { op, expr } => {
                self.write(op.symbol());
                if matches!(op, UnOp::Not) {
                    self.write(" ");
                }
                // `-(-x)` 必须加括号，否则拼出 `--` 变成注释
                let min = if matches!(op, UnOp::Neg)
                    && matches!(expr.kind, ExprKind::Un { op: UnOp::Neg, .. })
                {
                    UNARY_PREC + 1
                } else {
                    UNARY_PREC
                };
                self.expr_ctx(expr, min);
            }

            ExprKind::Table(fields) => {
                if fields.is_empty() {
                    self.write("{}");
                } else {
                    self.write("{");
                    for (i, f) in fields.iter().enumerate() {
                        if i > 0 {
                            self.write(", ");
                        }
                        self.field(f);
                    }
                    self.write("}");
                }
            }

            ExprKind::Function(b) => {
                self.write("function");
                self.func_body(b);
            }

            // 括号是用户/降级层显式要求的，原样输出（自己已经带了，不再套一层）
            ExprKind::Paren(e) => {
                self.write("(");
                self.expr_ctx(e, 0);
                self.write(")");
            }
        }
    }

    /// 作为前缀表达式（`f(...)` 的 `f`、`a.b` 的 `a`）使用时的生成。
    /// 不是 `Name` / `Index` / `Call` / `Method` 的要加括号，否则 `a + b.c` 会拼错。
    fn prefix(&mut self, e: &Expr) {
        match &e.kind {
            ExprKind::Name(_)
            | ExprKind::Index { .. }
            | ExprKind::Call { .. }
            | ExprKind::Method { .. }
            | ExprKind::Paren(_) => self.expr_ctx(e, 0),
            _ => {
                self.write("(");
                self.expr_ctx(e, 0);
                self.write(")");
            }
        }
    }

    fn args(&mut self, a: &Args) {
        match a {
            Args::Paren(xs) => {
                self.write("(");
                self.expr_list(xs);
                self.write(")");
            }
            Args::Table(t) => {
                debug_assert!(matches!(t.kind, ExprKind::Table(_)));
                self.expr_ctx(t, 0);
            }
            Args::Str(s) => {
                let s = quote_str(s);
                self.write(&s);
            }
        }
    }

    fn field(&mut self, f: &Field) {
        self.node(f.span, |e| match &f.kind {
            FieldKind::Pos(v) => e.expr_ctx(v, 0),
            FieldKind::Named { name, value } => {
                // 字段名是字符串键：不是合法点号键（含 Lua 关键字）时写 `["end"]`
                if is_dot_key(&name.text) {
                    e.node(name.span, |me| me.write(&name.text));
                } else {
                    e.node(name.span, |me| {
                        let s = quote_str(&name.text);
                        me.write("[");
                        me.write(&s);
                        me.write("]");
                    });
                }
                e.write(" = ");
                e.expr_ctx(value, 0);
            }
            FieldKind::Computed { key, value } => {
                e.write("[");
                e.expr_ctx(key, 0);
                e.write("] = ");
                e.expr_ctx(value, 0);
            }
        });
    }
}

// ---------------------------------------------------------------------------
// 叶子节点格式化
// ---------------------------------------------------------------------------

fn own_prec(e: &Expr) -> u8 {
    match &e.kind {
        ExprKind::Bin { op, .. } => op.prec(),
        ExprKind::Un { .. } => UNARY_PREC,
        _ => u8::MAX,
    }
}

fn number_to_lua(n: &Number) -> String {
    match n {
        Number::Int(v) => v.to_string(),
        Number::Raw(s) => s.clone(),
        Number::Float(f) => {
            if f.is_nan() {
                // Lua 没有 NaN 字面量
                "(0/0)".to_string()
            } else if f.is_infinite() {
                if *f > 0.0 {
                    "(1/0)".to_string()
                } else {
                    "(-1/0)".to_string()
                }
            } else if f.fract() == 0.0 && f.abs() < 1e16 {
                // 保留 `.0`，否则 `1.0` 会变成整数字面量
                format!("{:.1}", f)
            } else {
                format!("{:?}", f)
            }
        }
    }
}

fn quote_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            // 控制字符统一走三位十进制转义，且**固定三位**，
            // 这样 `"\0" .. "1"` 不会变成 `\01`
            c if (c as u32) < 0x20 || c as u32 == 0x7f => {
                out.push_str(&format!("\\{:03}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn is_dot_key(s: &str) -> bool {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() || c == '_' => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_') && !super::is_lua_keyword(s)
}
