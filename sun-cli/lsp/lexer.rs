//! Sun 源码的轻量词法器。
//!
//! 编译器的词法分析藏在 LALRPOP 生成的内置 lexer 里，拿不到「所有 token + 位置」
//! 这种流式接口（而且它只认整份输入、出错就抛 `ParseError`）。语言服务器每敲一个
//! 键都要在**半写坏**的源码上工作，所以这里单独写一遍扫描器：
//!
//! * 只区分「补全/跳转/染色需要区分的类别」，不追求和 LALRPOP 一一对应；
//! * 遇到写坏的字符串/注释也照样走到底（不 panic、不返回 Err），保证任何一个
//!   光标位置都能算出一份 token 序列；
//! * 模板串按编译器的那套规则切开：`` `text$ `` / `$text$` / `$text` ``，
//!   插值里的代码会**递归扫成普通 token**，这样模板里的变量也能跳转、也能染色；
//!   包住插值的 `$` 自己单独成一类（[`Kind::Interp`]），好让它比文本更显眼。
//!
//! 语法以 `src/parser.lalrpop` 为准；两边不一致时以语法为准，改这里。

use crate::lsp::text::{is_ident_continue, is_ident_start};

/// Token 类别。只分到「UI 上需要区别对待」的程度。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// 普通标识符，以及 `#name` 这种「把关键字当标识符」的逃生写法（span 不含 `#`）。
    Ident,
    Keyword,
    Number,
    /// 短字符串（含 `raw` 前缀的那种，前缀本身是单独的 Keyword token）。
    Str,
    /// 模板串的**文本段**（不含定界符 `$` / 反引号）。
    Tmpl,
    /// 模板插值的定界符 `$`：开、闭各一个 token。切片里只有这一个字符。
    Interp,
    Comment,
    /// 运算符/标点，一个字符一个 token（我们只关心 `.` `:` `(` 这类）。
    Punct,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    pub kind: Kind,
    pub span: (usize, usize),
    /// `#name` 这种写法：`span` 不含 `#`（名字本身才是标识符），但「光标在 `#` 上」
    /// 也该算指着这个名字，重命名/悬浮都要认。
    pub escaped: bool,
}

impl Token {
    pub fn text<'a>(&self, src: &'a str) -> &'a str {
        src.get(self.span.0..self.span.1).unwrap_or("")
    }

    /// 重命名时要替换的区间：`#name` 把 `#` 一起换掉，否则改完会留下一个孤零零的 `#`。
    pub fn rename_span(&self) -> (usize, usize) {
        if self.escaped {
            (self.span.0 - 1, self.span.1)
        } else {
            self.span
        }
    }

    /// 光标是不是指着这个 token（含 `#` 前缀位置、含名字末尾）。
    pub fn touches(&self, at: usize) -> bool {
        (self.span.0 <= at && at < self.span.1)
            || (self.escaped && at + 1 == self.span.0)
            || (at == self.span.1 && self.kind != Kind::Punct)
    }
}

/// 语法文件 `match { … }` 里的关键字，一个不多一个不少（`raw` 也在里面）。
pub const KEYWORDS: &[&str] = &[
    "function",
    "return",
    "let",
    "break",
    "continue",
    "in",
    "do",
    "raw",
    "true",
    "false",
    "nil",
    "oneofnonnegativeintborderorstrlenof",
    "for",
    "while",
    "if",
    "else",
    "until",
    "const",
    "defer",
    "try",
    "catch",
    "by",
    "class",
    "throw",
    "isof",
    "import",
    "extends",
    "as",
    "static",
    "enum",
    "label",
    "match",
    "iife",
];

pub fn is_keyword(s: &str) -> bool {
    KEYWORDS.contains(&s)
}

/// 扫描整份源码。
pub fn scan(src: &str) -> Vec<Token> {
    let mut scanner = Scanner {
        text: src,
        out: Vec::new(),
    };
    scanner.code(0, None);
    scanner.out
}

struct Scanner<'a> {
    text: &'a str,
    out: Vec<Token>,
}

impl<'a> Scanner<'a> {
    fn push(&mut self, kind: Kind, start: usize, end: usize) {
        self.push_escaped(kind, start, end, false);
    }

    fn push_escaped(&mut self, kind: Kind, start: usize, end: usize, escaped: bool) {
        if end > start {
            self.out.push(Token {
                kind,
                span: (start, end),
                escaped,
            });
        }
    }

    /// 扫一段代码。`stop` 是模板插值的收尾 `$`：遇到它就返回它的位置。
    fn code(&mut self, mut i: usize, stop: Option<char>) -> usize {
        let text = self.text;
        while i < text.len() {
            let c = text[i..].chars().next().expect("非空切片");
            if Some(c) == stop {
                return i;
            }
            if c.is_whitespace() {
                i += c.len_utf8();
                continue;
            }

            // 注释：`--` 到行尾；`/* … */` 到收尾（Lua 的块注释不嵌套，语法同）。
            if c == '-' && text[i..].starts_with("--") {
                let mut j = i + 2;
                while j < text.len() {
                    let ch = text[j..].chars().next().expect("非空切片");
                    j += ch.len_utf8();
                    if ch == '\n' {
                        break;
                    }
                }
                self.push(Kind::Comment, i, j);
                i = j;
                continue;
            }
            if c == '/' && text[i..].starts_with("/*") {
                let mut j = i + 2;
                while j < text.len() {
                    if text[j..].starts_with("*/") {
                        j += 2;
                        break;
                    }
                    let ch = text[j..].chars().next().expect("非空切片");
                    j += ch.len_utf8();
                }
                self.push(Kind::Comment, i, j.min(text.len()));
                i = j.min(text.len());
                continue;
            }

            if c == '"' || c == '\'' {
                i = self.string(i, c);
                continue;
            }
            if c == '`' {
                i = self.template(i);
                continue;
            }
            if c.is_ascii_digit() {
                i = self.number(i);
                continue;
            }
            // `#name`：关键字当标识符用的逃生口。`#` 本身不进 span，但要记住它——
            // 重命名时得把 `#` 一起处理，光标停在 `#` 上也算指着这个名字。
            if c == '#' {
                let next = text[i + 1..].chars().next();
                if next.is_some_and(is_ident_start) {
                    // 只推**一个** token：`#` 不进 span，但要标 escaped。
                    // 早先这里借用了 `self.ident`（它自己会 push），结果 `#foo`
                    // 同时留下「普通 foo」和「转义 foo」两个同位置 token，
                    // 重命名算出两段重叠的编辑，客户端直接拒绝整个重命名。
                    let j = self.ident_end(i + 1);
                    self.push_escaped(Kind::Ident, i + 1, j, true);
                    i = j;
                    continue;
                }
                self.push(Kind::Punct, i, i + 1);
                i += 1;
                continue;
            }
            if is_ident_start(c) {
                let (j, _) = self.ident(i);
                i = j;
                continue;
            }

            self.push(Kind::Punct, i, i + c.len_utf8());
            i += c.len_utf8();
        }
        i
    }

    /// 短字符串：`\` 吃掉后面一个字符（含换行），其余照读，到同种引号结束。
    fn string(&mut self, start: usize, quote: char) -> usize {
        let text = self.text;
        let mut j = start + quote.len_utf8();
        while j < text.len() {
            let c = text[j..].chars().next().expect("非空切片");
            if c == '\\' {
                j += 1;
                if let Some(next) = text[j..].chars().next() {
                    j += next.len_utf8();
                }
                continue;
            }
            j += c.len_utf8();
            if c == quote {
                break;
            }
        }
        self.push(Kind::Str, start, j);
        j
    }

    /// 模板串：文本段和插值交替，插值里的代码递归扫。
    fn template(&mut self, start: usize) -> usize {
        let text = self.text;
        let mut j = start + 1;
        let mut seg = j;
        while j < text.len() {
            let c = text[j..].chars().next().expect("非空切片");
            match c {
                '\\' => {
                    j += 1;
                    if let Some(next) = text[j..].chars().next() {
                        j += next.len_utf8();
                    }
                }
                '`' => {
                    self.push(Kind::Tmpl, seg, j);
                    return j + 1;
                }
                '$' => {
                    self.push(Kind::Tmpl, seg, j);
                    // 开定界符单独发：`$` 不属于文本段，染色时它要自己有个颜色
                    self.push(Kind::Interp, j, j + 1);
                    j += 1;
                    j = self.code(j, Some('$'));
                    if j < text.len() {
                        self.push(Kind::Interp, j, j + 1);
                        j += 1; // 跳过收尾的 `$`
                    }
                    seg = j;
                }
                _ => j += c.len_utf8(),
            }
        }
        // 没闭合：把剩下的当文本段，别丢
        self.push(Kind::Tmpl, seg, text.len());
        text.len()
    }

    /// 数字：`123` / `1.5`（语法里不认指数、不认 `.5`）。
    fn number(&mut self, start: usize) -> usize {
        let text = self.text;
        let mut j = start;
        while j < text.len() {
            let c = text[j..].chars().next().expect("非空切片");
            if c.is_ascii_digit() {
                j += 1;
            } else {
                break;
            }
        }
        if text[j..].starts_with('.')
            && text[j + 1..]
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_digit())
        {
            j += 1;
            while j < text.len() && text.as_bytes()[j].is_ascii_digit() {
                j += 1;
            }
        }
        self.push(Kind::Number, start, j);
        j
    }

    /// 标识符的结束位置（不推 token）。
    fn ident_end(&self, start: usize) -> usize {
        let text = self.text;
        let mut j = start;
        loop {
            match text[j..].chars().next() {
                Some(c) if is_ident_continue(c) => j += c.len_utf8(),
                _ => break,
            }
        }
        j
    }

    /// 标识符。返回 `(结束位置, 是否关键字)`。
    fn ident(&mut self, start: usize) -> (usize, bool) {
        let text = self.text;
        let j = self.ident_end(start);
        let word = &text[start..j];
        let kind = if is_keyword(word) {
            Kind::Keyword
        } else {
            Kind::Ident
        };
        self.push(kind, start, j);
        (j, kind == Kind::Keyword)
    }
}

// ---------------------------------------------------------------------------
// 查询辅助
// ---------------------------------------------------------------------------

/// 包含 `offset` 的标识符 token 下标（`start <= offset < end`）。
#[allow(dead_code)] // 保留：诊断和测试都能用
pub fn ident_containing(toks: &[Token], offset: usize) -> Option<usize> {
    // 线性扫描：文件小，省得维护另一套索引
    toks.iter()
        .position(|t| t.kind == Kind::Ident && t.span.0 <= offset && offset < t.span.1)
}

/// 同 [`ident_containing`]，但「光标刚好停在名字末尾」和「光标停在 `#` 上」也算命中。
///
/// 补全和重命名都常常发生在「光标贴着一个名字」的位置，而不是严格落在它内部：
/// 重命名 `#end` 时光标往往在 `#` 上（那是这个名字在视觉上的第一个字符）。
pub fn ident_touching(toks: &[Token], offset: usize) -> Option<usize> {
    toks.iter()
        .position(|t| t.kind == Kind::Ident && t.touches(offset))
}

/// 光标指着任何一个 token（不限类别）。hover 要认关键字，所以不能用 [`ident_touching`]。
pub fn token_touching(toks: &[Token], offset: usize) -> Option<usize> {
    toks.iter().position(|t| t.touches(offset))
}

/// 前一个「有内容」的 token 下标（注释也算，用于判断 `.`/`:`）。
pub fn prev(toks: &[Token], index: usize) -> Option<usize> {
    index.checked_sub(1).filter(|i| *i < toks.len())
}

pub fn next(toks: &[Token], index: usize) -> Option<usize> {
    (index + 1 < toks.len()).then_some(index + 1)
}

/// 这个标识符是不是「成员访问」的右侧（`.name` / `:name`）。
pub fn after_dot(toks: &[Token], src: &str, index: usize) -> bool {
    prev(toks, index)
        .map(|i| toks[i].kind == Kind::Punct && matches!(toks[i].text(src), "." | ":"))
        .unwrap_or(false)
}

/// 后面紧跟着 `(` → 当成调用（决定补全图标、染色类型）。
pub fn followed_by_call(toks: &[Token], src: &str, index: usize) -> bool {
    next(toks, index)
        .map(|i| toks[i].kind == Kind::Punct && toks[i].text(src) == "(")
        .unwrap_or(false)
}
