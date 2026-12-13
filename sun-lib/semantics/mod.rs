//! 此模块及子模块由AI负责
//! 语义层：Sun 语法树 → Lua 目标代码。
//!
//! 管线是三段式的：
//!
//! ```text
//! Sun 源码 --ast::parse--> ast::BlockNode --Lowerer--> ir::Block --to_lua--> Lua 源码 + 映射表
//! ```
//!
//! 这一层**只做降级**（lowering），不建符号表、不做类型检查。`let` 的类型标注、
//! 函数返回类型、形参类型在降级时直接丢掉——Lua 5.4 没有类型这回事，真要检查
//! 就是 lowering 之前独立的一遍。
//!
//! 降级过程中每个 Sun 节点都把自己的 span 传给对应的 IR 节点，所以映射表是
//! 顺带产出的：Lua 里报错的行列能直接查回 Sun 的位置。
//!
//! `try` / `catch` 也在这里落地：受保护的块变成 `pcall`/`xpcall` 的闭包，catch 块
//! **内联**（不在闭包里，所以它的跳转和抛错都是原生行为），只有 try 块里的
//! `return` / `break` / `continue` 要用逃逸标志穿出来（详见 [`lower`]）。
//!
//! `class` 同样只是降级成普通 Lua 表：类表带 `__index` 指回自己，派生类再
//! `setmetatable(Child, Parent)` 继承静态成员；实例方法补一个隐式 `self` 形参，
//! 实例字段沿构造路径的 `_attrs` 按「父先子后」初始化（详见 [`lower`]）。
//!
//! `enum` 降级成**一个继承 `_SunEnum` 的类 + 每个成员一个实例**：`init` / `value` /
//! `name` / `__tostring` 都在注入的基类上（`src/ir/runtime/enum.lua`），每个枚举只
//! 记一条自己的类型名、建实例、写 `Enum[成员] = "名字"` 的反查。于是
//! `Enum.A isof Enum` 成立、`match` 的 `isof` 模式认得出、`tostring(Enum.A)` 就是
//! `"Enum.A"`。序号仍在编译期算好（详见 [`lower`]）。
//!
//! 数组字面量 `[...]` 是 **1 基**表，元表指向全局 `_SunArray`，长度记在 `__sun_len`
//! 上（LuaJIT 不认 `__len`，代理写出来的空洞也让 `#` 不可靠）：`[a, b]` 降级成
//! `_G.setmetatable({[1] = a, [2] = b, __sun_len = 2}, _G._SunArray)`。真编译（给了
//! 源文件路径）时 [`emit`] **无条件**注入 `_SunArray` 类——跨文件传来的数组、别的模块
//! 造出来的表都可能落到这里；`_G._SunArray` 已经有值就整段跳过，不覆盖使用者自己的实现。
//! 源码在 `src/ir/runtime/array.lua`，构建期压成一行常量（见 `ir/emit.rs`）。
//!
//! `_SunArray` 的接口按 JS 数组设计，但下标**从 1 开始**（越界返回 `nil` 而不是抛错），
//! 和 Lua、和 `table.sort` / `unpack` / `love.graphics.*` 这些只认 1 基的库对齐：
//!
//! * 长度：`len` / `isEmpty`；
//! * 增删：`push`（可变参数）/ `pop` / `shift` / `unshift` / `insert(i, v)` /
//!   `remove([i])`（保序，`O(n)`）/ `swapRemove([i])`（把末尾挪过来，`O(1)`，乱序）/
//!   `splice(start, deleteCount, …)` / `clear`；
//! * 取片段：`slice(from, to)` / `concat(…)` / `append(…)`（就地） / `copy` /
//!   `toTable`（转成普通表，下标不变——现在只是复制）；
//! * 查找：`indexOf` / `lastIndexOf` / `includes` / `find` / `findIndex`；
//! * 遍历与变换：`map` / `filter` / `reduce` / `forEach` / `some` / `every` /
//!   `reverse` / `sort([cmp])` / `fill` / `iter`（`for i, v in a:iter()`）/
//!   `each`（`for v in a:each()`，只要值）；
//! * `first` / `last` / `join(sep)` / `__tostring`（`_SunArray(3)`）/ `__len`；
//! * `proxy()`：一个**不做检查**的视图——`view[k] = v` 直接 `rawset`（数组本身
//!   只允许改已有下标，新增必须 `push`），给「按下标批量灌值」的场合用。
//!
//! 回调统一收到 `(value, index, self)`，下标是 **1 基**；`slice` / `splice` /
//! `insert` / `remove` 也按 1 基算，负下标从末尾数（`-1` 是最后一个）。`shift` /
//! `unshift` / `insert` / `remove` / `splice` 是 `O(n)` 搬移，长数组上频繁用要自己换 deque。
//!
//! 三种字符串字面量：`"…"` / `'…'`（认转义）、`raw "…"` / `raw '…'`（原始串，`raw`
//! 是关键字，内容里的反斜杠原样保留）、`` `…` ``（模板串，原始版是 `raw` 加反引号）。
//! 两种原始串的规则一致：**反斜杠不参与转义**（`\n` 就是反斜杠加 `n`，`\\` 就是两个
//! 反斜杠），只有参与词法分组的「定界符序列」要还原——原始串里是 `\"` / `\'`，
//! 原始模板里是 `` \` `` / `\$`。所以 `` raw `a\\b` `` 的值也是 `a\\b`。
//! 模板在词法上被 `$…$`
//! 切成四段（见 [`crate::solve_str`]），降级成一串 `..`，插值一律过 `_G.tostring`
//! ——Lua 的 `..` 遇到 `nil` / 表会直接报错，模板的语义是把值写成文本（详见 [`lower`]）。
//! 插值用 `$` 而不用 `${…}` 是为了词法：文本段 token 必须以 `$` 这种「代码里不出现」
//! 的字符开头，否则内置 lexer 的最长匹配会把代码里的 `}` 吞进模板段。
//!
//! 同一个 `raw` 前缀还兼作「绕过元方法」的运算符修饰：`a raw == b`（`_G.rawequal`）、
//! `k raw in t`（`_G.rawget`）、`raw oneofnonnegativeintborderorstrlenof x`
//!（`_G.rawlen`）。`rawlen` 是 Lua 5.2 才有的标准函数，LuaJIT / 5.1 没有：
//! 目标没有它就加 `--no-rawlen`，降级改成 `#`（那两版的 `#` 对表本来就不看 `__len`，
//! 和 `rawlen` 等价）。**编译期决定，不注入任何运行时兜底**。
//!
//! 标签（`label L: while ...`，引用时写 `break L` / `continue L`）只服务于这两个跳转：
//! `break L` 落在构造**后面**，`continue L` 落在循环体**末尾**，都落成 `goto`
//! （`do` 块只能 `break`——它没有「下一轮」）。要穿出 `try` 的 `pcall` 闭包时，
//! 目标编号先存进 `{prefix}esc`，由那层 try 的收尾代码按编号派发（详见 [`lower`]）。
//!
//! [`emit`] 还做两件和"文件"有关的事（都只认 `path` 参数）：
//!
//! * 编译期错误带上 `path:行:列`；
//! * 在生成的 Lua 顶部注入运行时前言，并登记全局表 `_G._sun`（键是
//!   `debug.getinfo` 的 source 原文，值是 `path` + `transformLine`），
//!   运行时栈回溯里的行号可以就地翻译回 Sun 源码行。
//!
//! 注入可以关（[`Options::inject`]）：关掉之后产物是裸 Lua，四个全局
//! （`_SunArray` / `_SunIsof` / `_SunEnum` / `_sun`）由宿主提供，映射表照样带文件名。
//! `path` 为空时不注入任何东西——没有路径就没有 `_sun` 的键，登记段无从写起
//! （唯一例外是 [`Options::traceback`]：那个包装不依赖路径，照样包）。
//!
//! # 栈回溯（[`Options::traceback`]）
//!
//! 打开之后，产物**整个**被包进 `xpcall`：第 1 行以
//! `return _G._SunTrace(function(...)` 开头，文件末尾补 `end,{n=…,…}`。用户代码
//! 一行不动、也不缩进，所以行号、映射表、映射段都不受影响（仍只按注入的 1 行下移）。
//!
//! 未捕获的错误会打印完整栈回溯，坐标**全是 Sun 的**：
//!
//! ```text
//! lib/player.sun:42: attempt to index a nil value (field 'hp')
//! stack traceback:
//!         lib/player.sun:42: in function 'hurt'
//!         lib/game.sun:17: in function 'update'
//!         lib/game.sun:88: in main chunk
//! ```
//!
//! 这一路**不解析任何错误文本**：栈来自 `debug.getinfo(level, "Slnf")` 的结构化字段，
//! 坐标靠 `_sun[source].transformLine`，连「剥掉 Lua 自己加在消息前面的 `文件:行: `」
//! 都是拿同一层 debug 信息算出前缀再逐字节比。说明见 `ir/emit.rs` 里
//! `TRACEBACK_PRELUDE` 那段注释，Lua 源码在 `sun-lib/ir/runtime/traceback.lua`。
//!
//! 打完回溯后按**原错误值**重新抛出（`error(err, 0)`）：外层 `pcall` / LÖVE 的
//! `love.errorhandler` 收到的还是原来那个值，包装对调用者不可见。返回值和顶层
//! `...` 也原样透传，`require` 拿到的表和命令行参数都不变。
//!
//! **覆盖范围**是「装载并执行这一份产物」这条链：顶层代码，以及它同步调用到的
//! 一切（初始化、注册回调时立刻执行的代码……）。产物返回之后，宿主再回头调它
//! 导出的函数，已经不在这层 `xpcall` 里了——那时要不要回溯是宿主的事（LÖVE 有
//! 自己的错误屏，游戏循环里也可以自己包一层）。
//!
//! # 编译选项一览
//!
//! | 字段 | 默认 | 影响 | 关掉之后 |
//! | --- | --- | --- | --- |
//! | [`Options::var_attrs`] | 开 | `<const>` / `<close>` | `defer` 报错，`const` 退化成编译期检查 |
//! | [`Options::rawlen`] | 开 | `raw oneof…lenof x` → `rawlen(x)` | 降级成 `#x` |
//! | [`Options::inject`] | 开 | 产物自带运行时前言 | 裸 Lua，运行时由宿主提供 |
//! | [`Options::traceback`] | 关 | 整个产物包进 `xpcall`，未捕获错误打 Sun 行号的栈 | 本来就关：报错只有 Lua 行号 |

use std::fmt;

use crate::ast;
use crate::ir::{self, Span};

mod lower;
#[cfg(test)]
mod tests;

pub use lower::Lowerer;

/// 编译选项。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Options {
    /// 是否启用 Lua 5.4 的变量属性（`<const>` / `<close>`）。
    ///
    /// * 开（默认）：`const` → `local x <const>`，`defer` → `local x <close>`。
    /// * 关：`defer` 直接报错（没有替代品）；`const` 不发射属性，
    ///   退化成**编译期检查**——降级时记住哪些局部变量是 `const`，
    ///   后面再赋值就报错。给只支持 5.1/LuaJIT 的目标用。
    pub var_attrs: bool,
    /// 目标运行时有没有 `rawlen`（Lua **5.2** 才进标准库，5.1 / LuaJIT 没有）。
    ///
    /// * 开（默认）：`raw oneof… x` → `_G.rawlen(x)`；
    /// * 关（`--no-rawlen`）：降级成 `#x`。5.1 / LuaJIT 的 `#` 对表本来就不看
    ///   `__len`，和 `rawlen` 等价，所以不需要任何运行时兜底。
    ///
    /// 反过来，**5.2+ 上别关**：那几版的 `#` 会先看 `__len`（`_SunArray` 就带
    /// `__len`），和 `rawlen` 不是一回事。
    pub rawlen: bool,
    /// 是否把运行时前言注入产物最前面。
    ///
    /// 注入的是四段自包含代码：`_G._SunArray`（数组字面量与全部方法）、
    /// `_G._SunIsof`（`isof`）、`_G._SunEnum`（枚举基类）、`_G._sun`（行号登记表）。
    /// 它们**每份产物各带一份**，靠「已经存在就整段跳过」共存。
    ///
    /// * 开（默认）：产物单独就能跑，`require` 到哪个先就是哪个——不依赖宿主。
    /// * 关：产物是裸 Lua。`[1, 2]`、`isof`、`enum` 全都要求宿主**已经**提供那三个
    ///   全局，否则运行期 `attempt to index a nil value`；栈回溯里也只剩 Lua 行号，
    ///   没有 `_sun` 可翻译回 Sun 行。
    ///
    /// 什么时候该关：宿主集中提供运行时（`sun bundle` 只注入一份、LÖVE 工程自带
    /// `sun_runtime.lua`）、或者只想看看「剥掉前言之后代码长什么样」做对比。
    ///
    /// 注意：`path` 为空时**无论如何都不注入**——没有文件路径，`_sun` 的键无从谈起。
    /// 这个开关只对「有路径」的编译有意义。
    pub inject: bool,
    /// 是否把整个产物包进 `xpcall`，让未捕获的错误打一份 Sun 坐标的栈回溯。
    ///
    /// * 关（默认）：产物就是个普通 chunk，报错只有 Lua 自己的 `文件:行`。
    /// * 开：第 1 行变成 `return _G._SunTrace(function(...)`、文件末尾补
    ///   `end,{n=…,…}`（见 [`Options::inject`] 上面那段说明）。栈里的
    ///   `path:行` 全部来自 `_sun` 的翻译，Lua 那边的 `short_src:行` 只作兜底
    ///   （宿主自己的 Lua 代码、C 函数）。
    ///
    /// **默认关**的理由不是性能（一次 `xpcall` 而已），而是它改变「错误怎么出去」：
    /// 打开后每个未被接住的错误都会先往 stderr 打一段回溯，再按原值重新抛出。
    /// 这对开发期的 `sun run` 正是要的，对打包出去的产物则未必（LÖVE 有自己的
    /// 错误屏，CI 里也会重复一份）。所以由调用方按场景决定，编译器不替它选。
    ///
    /// 它需要 `_sun` 才能翻回 Sun 行：`path` 不为空时，即使 [`Options::inject`]
    /// 关着，也会单独注入那一段登记代码（只是往全局表里加条目，不是运行时前言）。
    /// `path` 为空时照样包，只是栈里显示 Lua 行号。
    ///
    /// 覆盖的是**这一份产物的执行**：顶层代码和它同步调到的一切。产物返回之后
    /// 宿主再调它导出的函数，就不经过这层 `xpcall` 了（见模块文档末尾那段说明）。
    pub traceback: bool,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            var_attrs: true,
            rawlen: true,
            inject: true,
            traceback: false,
        }
    }
}

impl Options {
    /// 关掉变量属性（Lua 5.4 之前的运行时不认 `<const>`/`<close>`）。
    pub fn without_var_attrs() -> Self {
        Options {
            var_attrs: false,
            ..Options::default()
        }
    }

    /// 关掉 `rawlen`（Lua 5.2 之前的运行时没有这个函数）。
    pub fn without_rawlen() -> Self {
        Options {
            rawlen: false,
            ..Options::default()
        }
    }

    /// 关掉运行时前言注入：产物是裸 Lua，`_SunArray` / `_SunIsof` / `_SunEnum`
    /// 与 `_sun` 登记表全由宿主提供。
    ///
    /// 和 `path` 为空不是一回事：`path` 空连「自己该叫什么文件」都不知道，
    /// 这个开关是**有**路径但不往代码里塞东西（映射表照样带文件名）。
    pub fn without_inject() -> Self {
        Options {
            inject: false,
            ..Options::default()
        }
    }

    /// 目标是最老的 Lua 5.1 / LuaJIT：变量属性和 `rawlen` 都没有。
    pub fn for_lua51() -> Self {
        Options {
            var_attrs: false,
            rawlen: false,
            ..Options::default()
        }
    }

    /// 打开栈回溯包装：未捕获的错误先打一份 Sun 坐标的栈，再按原值抛出。
    ///
    /// 开发期（`sun run`、`sun check --traceback`）该开；打包产物默认不开。
    /// 细节见 [`Options::traceback`]。
    pub fn with_traceback() -> Self {
        Options {
            traceback: true,
            ..Options::default()
        }
    }

    /// 只包回溯、不带运行时前言（宿主集中提供运行时的那种工程用）。
    pub fn traceback_only() -> Self {
        Options {
            inject: false,
            traceback: true,
            ..Options::default()
        }
    }
}

/// 一步到位：Sun 源码 → Lua 源码 + 映射表（默认选项）。
///
/// `path` 是 Sun 源文件路径：编译期报错会带上它（`path:行:列: 消息`），
/// 生成的 Lua 最前面还会注入运行时支持（`_G._SunArray` / `_G._SunIsof` /
/// `_G._SunEnum`），并往全局 `_G._sun` 里登记本文件
/// （键是 `debug.getinfo` 的 source 原文，值是 `path` / `transformLine`），供运行时回溯。
/// 全部注入都压在第 1 行，用户代码从第 2 行开始。
/// 传空串表示"没有文件"——不注入这些、报错也不带路径（测试/内存编译用；
/// 这时生成代码里引用的全局要由调用方自己提供）。
///
/// 有路径但又不想注入（宿主自带运行时），用 [`emit_with`] +
/// [`Options::without_inject`]：映射表照样带文件名，代码是裸的。
/// 想要带 Sun 行号的栈回溯，用 [`emit_with`] + [`Options::with_traceback`]。
pub fn emit(source: &str, path: &str) -> Result<ir::Output, Error> {
    emit_with(source, path, &Options::default())
}

/// 同 [`emit`]，但可以指定 [`Options`]。
///
/// 三件事由 [`Options`] 决定，互不牵连：
///
/// * [`Options::inject`]——要不要运行时前言（`_SunArray` 等 + `_sun` 登记）；
/// * [`Options::traceback`]——要不要把整个产物包进 `xpcall`（[`Options::inject`]
///   关着时也会单独登记 `_sun`，否则回溯翻不回 Sun 行）；
/// * [`Options::var_attrs`] / [`Options::rawlen`]——降级目标的能力。
///
/// `path` 为空时永远不登记 `_sun`（没有路径就没有键），运行时前言也不注入；
/// 只有 traceback 包装照做，那时栈里是 Lua 行号。
pub fn emit_with(source: &str, path: &str, opts: &Options) -> Result<ir::Output, Error> {
    let block = lower_with(source, opts).map_err(|e| e.with_path(path))?;
    let out = block.to_lua();
    Ok(out.inject(source, path, ir::Injection::new(opts.inject, opts.traceback)))
}

/// 只降级、不生成代码（想自己检查 IR 或再遍历一遍时用）。
pub fn lower(source: &str) -> Result<ir::Block, Error> {
    lower_with(source, &Options::default())
}

/// 同 [`lower`]，但可以指定 [`Options`]。
pub fn lower_with(source: &str, opts: &Options) -> Result<ir::Block, Error> {
    let sun = ast::parse(source)?;
    let prefix = internal_prefix(source);
    let mut lowerer = Lowerer::new(opts, prefix.clone());
    let mut block = lowerer.lower(&sun)?;
    // 用户可能拿 Lua 关键字当标识符（`let end = 1`），这里统一改名
    ir::rename_lua_keywords(&mut block, &prefix);
    Ok(block)
}

/// 生成代码里内部标识符用的前缀（逃逸标志、`pcall` 的两个返回值、import 临时名……）。
///
/// 挑一个**源码里没出现过**的：用户就算手写了 `__sun_internal_ret`，内部名也不会
/// 和它撞。候选都撞上是理论情况（源码里同时出现十种前缀），再退到带长度的那种。
fn internal_prefix(source: &str) -> String {
    let candidates = std::iter::once("__sun_internal_".to_string())
        .chain((2..10).map(|n| format!("__sun{n}_internal_")));
    for p in candidates {
        if !source.contains(&p) {
            return p;
        }
    }
    format!("__sun{}_internal_", source.len())
}

// ---------------------------------------------------------------------------
// 错误
// ---------------------------------------------------------------------------

/// 语义层的错误。
///
/// 两种来源：语法错误（[`ast::parse`] 那头冒出来的）和「语法合法但语义不成立」
/// （`break` 在循环外、`...` 不是最后一个形参……）。两者都带着字节 span，
/// 想变成 `file:line:col: msg` 就调 [`Error::render`]。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error {
    message: String,
    span: Span,
    /// Sun 源文件路径；由 [`emit`] 补上，`Error::new` 时不带。
    path: Option<String>,
}

impl Error {
    pub fn new(message: impl Into<String>, span: impl Into<Span>) -> Self {
        Error {
            message: message.into(),
            span: span.into(),
            path: None,
        }
    }

    /// 补上源文件路径，之后 [`Error::render`] 会输出 `path:行:列: 消息`。
    pub fn with_path(mut self, path: &str) -> Self {
        if !path.is_empty() {
            self.path = Some(path.to_string());
        }
        self
    }

    /// Sun 源文件路径（没有就是 `None`）。
    pub fn path(&self) -> Option<&str> {
        self.path.as_deref()
    }

    /// 错误文本（不含位置）。
    // bin 里只用到 [`Error::render`]，这两个 getter 是给调用方和测试用的。
    #[allow(dead_code)]
    pub fn message(&self) -> &str {
        &self.message
    }

    /// Sun 源文件里的字节区间。
    #[allow(dead_code)]
    pub fn span(&self) -> Span {
        self.span
    }

    /// `path:行:列: 消息`（没带路径时是 `行:列: 消息`，行列 1 基，列按字符算）。
    pub fn render(&self, source: &str) -> String {
        let (line, col) = line_col(source, self.span.start as usize);
        match &self.path {
            Some(path) => format!("{}:{}:{}: {}", path, line, col, self.message),
            None => format!("{}:{}: {}", line, col, self.message),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for Error {}

impl<'input> From<lalrpop_util::ParseError<usize, lalrpop_util::lexer::Token<'input>, &'static str>>
    for Error
{
    fn from(
        e: lalrpop_util::ParseError<usize, lalrpop_util::lexer::Token<'input>, &'static str>,
    ) -> Self {
        use lalrpop_util::ParseError;

        let (span, message) = match e {
            ParseError::InvalidToken { location } => (
                Span::new(location, location),
                "词法错误：无法识别的字符".to_string(),
            ),
            ParseError::UnrecognizedEof { location, expected } => (
                Span::new(location, location),
                format!("源码意外结束，期望 {}", expected_list(&expected)),
            ),
            ParseError::UnrecognizedToken {
                token: (start, token, end),
                expected,
            } => (
                Span::new(start, end),
                format!("意外的 `{}`，期望 {}", token, expected_list(&expected)),
            ),
            ParseError::ExtraToken {
                token: (start, token, end),
            } => (Span::new(start, end), format!("多余的 `{}`", token)),
            ParseError::User { error } => (Span::DUMMY, error.to_string()),
        };

        Error {
            message,
            span,
            path: None,
        }
    }
}

/// 把 LALRPOP 的期望列表收拾成人话（去重 + 截断 + 去引号）。
fn expected_list(expected: &[String]) -> String {
    let mut uniq: Vec<&str> = Vec::new();
    for e in expected {
        let t = e.trim_matches('"');
        if !uniq.contains(&t) {
            uniq.push(t);
        }
    }

    let shown: Vec<String> = uniq.iter().take(4).map(|e| format!("`{}`", e)).collect();

    if shown.is_empty() {
        "其它符号".to_string()
    } else if uniq.len() > shown.len() {
        format!("{} 等", shown.join("、"))
    } else {
        shown.join("、")
    }
}

/// 字节偏移 → 1 基 `(行, 列)`。
fn line_col(source: &str, byte: usize) -> (usize, usize) {
    let mut line = 1;
    let mut col = 1;
    for (i, ch) in source.char_indices() {
        if i >= byte {
            break;
        }
        if ch == '\n' {
            line += 1;
            col = 1;
        } else {
            col += 1;
        }
    }
    (line, col)
}
