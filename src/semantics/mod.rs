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
//! `enum` 也是一张普通表，只不过同时带正反两向：`{A = 0, [0] = "A"}`，
//! 隐式的值在编译期数好（详见 [`lower`]）。
//!
//! 数组字面量 `[...]` 是 **0 基**表，元表指向全局 `_SunArray`，长度记在 `__sun_len`
//! 上（Lua 的 `#` 只看数组部分，对 0 基表不可靠）：`[a, b]` 降级成
//! `_G.setmetatable({[0] = a, [1] = b, __sun_len = 2}, _G._SunArray)`。源码里出现过
//! 数组时，[`emit`] 会在文件开头注入 `_SunArray` 类，`_G._SunArray` 已经有值就整段跳过，
//! 不覆盖使用者自己的实现。注入代码见 `ir/emit.rs` 的 `array_helper`。
//!
//! `_SunArray` 的接口按 JS 数组设计（下标从 0 开始，越界返回 `nil` 而不是抛错）：
//!
//! * 长度：`len` / `isEmpty`；
//! * 增删：`push`（可变参数）/ `pop` / `shift` / `unshift` / `insert(i, v)` /
//!   `remove([i])` / `splice(start, deleteCount, …)` / `clear`；
//! * 取片段：`slice(from, to)` / `concat(…)` / `append(…)`（就地） / `copy` /
//!   `toTable`（转成 1 基普通表，方便交给 Lua 函数）；
//! * 查找：`indexOf` / `lastIndexOf` / `includes` / `find` / `findIndex`；
//! * 遍历与变换：`map` / `filter` / `reduce` / `forEach` / `some` / `every` /
//!   `reverse` / `sort([cmp])` / `fill` / `iter`（`for i, v in a:iter()`）；
//! * `first` / `last` / `join(sep)` / `__tostring`（`_SunArray(3)`）/ `__len`。
//!
//! 回调统一收到 `(value, index, self)`，下标是 **0 基**；`slice` / `splice` /
//! `insert` / `remove` 的负下标从末尾算（`-1` 是最后一个）。`shift` / `unshift` /
//! `insert` / `remove` / `splice` 是 `O(n)` 搬移，长数组上频繁用要自己换 deque。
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
//! * 在生成的 Lua 顶部登记全局表 `_G._sun`（键是 `debug.getinfo` 的 source 原文，
//!   值是 `path` + `transformLine`），运行时栈回溯里的行号可以就地翻译回 Sun 源码行。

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
}

impl Default for Options {
    fn default() -> Self {
        Options {
            var_attrs: true,
            rawlen: true,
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

    /// 目标是最老的 Lua 5.1 / LuaJIT：变量属性和 `rawlen` 都没有。
    pub fn for_lua51() -> Self {
        Options {
            var_attrs: false,
            rawlen: false,
        }
    }
}

/// 一步到位：Sun 源码 → Lua 源码 + 映射表（默认选项）。
///
/// `path` 是 Sun 源文件路径：编译期报错会带上它（`path:行:列: 消息`），
/// 生成的 Lua 顶部还会往全局 `_G._sun` 里登记本文件（键是 `debug.getinfo` 的 source
/// 原文，值是 `path` / `transformLine`），供运行时回溯使用。
/// 传空串表示"没有文件"——不注入 `_sun` 映射和 `_SunArray` 类、
/// 报错也不带路径（测试/内存编译用；这时生成代码里引用的这两个全局要由调用方自己提供）。
pub fn emit(source: &str, path: &str) -> Result<ir::Output, Error> {
    emit_with(source, path, &Options::default())
}

/// 同 [`emit`]，但可以指定 [`Options`]。
pub fn emit_with(source: &str, path: &str, opts: &Options) -> Result<ir::Output, Error> {
    let (block, needs) = lower_with_needs(source, opts).map_err(|e| e.with_path(path))?;
    Ok(block.to_lua().inject_position_map(source, path, needs))
}

/// 只降级、不生成代码（想自己检查 IR 或再遍历一遍时用）。
pub fn lower(source: &str) -> Result<ir::Block, Error> {
    lower_with(source, &Options::default())
}

/// 同 [`lower`]，但可以指定 [`Options`]。
pub fn lower_with(source: &str, opts: &Options) -> Result<ir::Block, Error> {
    lower_with_needs(source, opts).map(|(block, _)| block)
}

/// 生成代码需要哪些运行时支持：[`emit`] 据此决定在文件开头注入哪几段。
///
/// 只有真的用到时才注入——`_SunArray` 已经有 300 行，能不带就不带。
/// 原始取长度（`rawlen`）不在这里：它在降级时按 [`Options::rawlen`] 直接选
/// `_G.rawlen` 还是 `#`，不涉及任何运行时支持段。
#[derive(Clone, Copy, Default, Debug)]
pub struct Needs {
    /// 源码里有数组字面量 `[...]` → 注入全局 `_SunArray` 类。
    pub array: bool,
}

/// 同 [`lower_with`]，顺带把 [`Needs`] 交给调用方。
fn lower_with_needs(source: &str, opts: &Options) -> Result<(ir::Block, Needs), Error> {
    let sun = ast::parse(source)?;
    let prefix = internal_prefix(source);
    let mut lowerer = Lowerer::new(opts, prefix.clone());
    let mut block = lowerer.lower(&sun)?;
    // 用户可能拿 Lua 关键字当标识符（`let end = 1`），这里统一改名
    ir::rename_lua_keywords(&mut block, &prefix);
    Ok((
        block,
        Needs {
            array: lowerer.uses_array(),
        },
    ))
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
    fn from(e: lalrpop_util::ParseError<usize, lalrpop_util::lexer::Token<'input>, &'static str>) -> Self {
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

    let shown: Vec<String> = uniq
        .iter()
        .take(4)
        .map(|e| format!("`{}`", e))
        .collect();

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
