//! 文本与位置换算。
//!
//! LSP 的 `Position` 是「行 + 字符偏移」，`character` 默认按 **UTF-16 码元**数算
//! （客户端可以在 `initialize` 里声明支持别的编码，但我们只承诺 utf-16，这是
//! 所有主流编辑器的默认）。Sun 源码里中文注释、中文模板串都很常见，所以这里
//! 不能拿字节数当列号：一个汉字是 3 字节 / 1 个 UTF-16 码元，一个 emoji 是
//! 4 字节 / 2 个码元。
//!
//! 类型直接用 `lsp_types` 的 [`Position`] / [`Range`] / [`Location`]，不另外定义
//! 一套再转换——协议结构体一多，两套类型互转会变成主要工作量。
//!
//! [`LineIndex`] 只存每行起始的字节位置，换算时再按行扫字符。文件都不大，
//! 这样比预先给每个字节建表省内存，也不会和「每次 didChange 都换整份文本」冲突。

use lsp_types::{Location, Position, Range, Url};

/// 一个字符串有多少个 UTF-16 码元（LSP 的列宽单位）。
pub fn utf16_len(s: &str) -> u32 {
    s.chars().map(|c| c.len_utf16() as u32).sum()
}

/// 行首字节位置表。
#[derive(Debug, Clone)]
pub struct LineIndex {
    starts: Vec<usize>,
}

impl LineIndex {
    pub fn new(text: &str) -> Self {
        let mut starts = vec![0usize];
        for (i, b) in text.bytes().enumerate() {
            if b == b'\n' {
                starts.push(i + 1);
            }
        }
        LineIndex { starts }
    }

    pub fn line_count(&self) -> u32 {
        self.starts.len() as u32
    }

    /// 第 `line` 行的起始字节（越界时钳到最后一行）。
    pub fn line_start(&self, line: u32) -> usize {
        self.starts
            .get(line as usize)
            .copied()
            .unwrap_or_else(|| *self.starts.last().unwrap_or(&0))
    }

    /// 第 `line` 行的内容（不含换行符，CRLF 的 `\r` 也去掉）。
    ///
    /// 语义高亮要把跨行的注释/字符串按行切开，这里用得很多。
    pub fn line_text<'a>(&self, text: &'a str, line: u32) -> &'a str {
        let start = self.line_start(line).min(text.len());
        let end = match self.starts.get(line as usize + 1) {
            Some(next) => next.saturating_sub(1).min(text.len()),
            None => text.len(),
        };
        if start > end {
            return "";
        }
        let slice = &text[start..end];
        slice.strip_suffix('\r').unwrap_or(slice)
    }

    /// 字节偏移 → 位置。偏移可以落在字符中间（会被钳到前一个边界）。
    pub fn position(&self, text: &str, offset: usize) -> Position {
        let offset = clamp_boundary(text, offset.min(text.len()));
        let line = match self.starts.binary_search(&offset) {
            Ok(i) => i,
            Err(0) => 0,
            Err(i) => i - 1,
        };
        let start = self.starts[line];
        Position {
            line: line as u32,
            character: utf16_len(&text[start..offset]),
        }
    }

    /// 位置 → 字节偏移。`character` 超出行尾时钳到行尾；落在代理对中间时向后取整。
    pub fn offset(&self, text: &str, pos: Position) -> usize {
        let start = self.line_start(pos.line).min(text.len());
        if pos.line >= self.line_count() {
            return text.len();
        }
        let line = self.line_text(text, pos.line);
        let mut units = 0u32;
        for (i, c) in line.char_indices() {
            if units >= pos.character {
                return start + i;
            }
            units += c.len_utf16() as u32;
        }
        start + line.len()
    }

    /// `(start, end)` 字节区间 → LSP 的 [`Range`]。
    pub fn range(&self, text: &str, span: (usize, usize)) -> Range {
        Range {
            start: self.position(text, span.0),
            end: self.position(text, span.1.max(span.0)),
        }
    }

    /// `(start, end)` 字节区间 → 带 uri 的 [`Location`]（跳转/引用都回这个）。
    pub fn location(&self, uri: &Url, text: &str, span: (usize, usize)) -> Location {
        Location {
            uri: uri.clone(),
            range: self.range(text, span),
        }
    }
}

/// 把偏移钳到字符边界上（`str` 切片不能从字符中间开始）。
pub fn clamp_boundary(text: &str, mut offset: usize) -> usize {
    while offset > 0 && !text.is_char_boundary(offset) {
        offset -= 1;
    }
    offset
}

/// 判断 `c` 能不能当标识符首字符（Sun 用的是 XID_Start 一类，这里用
/// 「字母或下划线」近似；`is_alphabetic` 已经覆盖中文）。
pub fn is_ident_start(c: char) -> bool {
    c == '_' || c.is_alphabetic()
}

pub fn is_ident_continue(c: char) -> bool {
    c == '_' || c.is_alphanumeric()
}
