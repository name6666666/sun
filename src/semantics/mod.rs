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

use std::fmt;

use crate::ast;
use crate::ir::{self, Span};

mod lower;
#[cfg(test)]
mod tests;

pub use lower::Lowerer;

/// 一步到位：Sun 源码 → Lua 源码 + 映射表。
pub fn emit(source: &str) -> Result<ir::Output, Error> {
    Ok(lower(source)?.to_lua())
}

/// 只降级、不生成代码（想自己检查 IR 或再遍历一遍时用）。
pub fn lower(source: &str) -> Result<ir::Block, Error> {
    let sun = ast::parse(source)?;
    Lowerer::new().lower(&sun)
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
}

impl Error {
    pub fn new(message: impl Into<String>, span: impl Into<Span>) -> Self {
        Error {
            message: message.into(),
            span: span.into(),
        }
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

    /// `12:5: 消息`（行列 1 基，列按字符算）。
    pub fn render(&self, source: &str) -> String {
        let (line, col) = line_col(source, self.span.start as usize);
        format!("{}:{}: {}", line, col, self.message)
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

        Error { message, span }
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
