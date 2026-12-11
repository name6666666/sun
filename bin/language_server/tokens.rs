//! 语义高亮（`textDocument/semanticTokens/full`）。
//!
//! 只发「parser 知道、TextMate 语法猜不到」的东西：关键字、字符串/模板、注释、
//! 数字，以及最要紧的——每个标识符到底是变量、形参、函数、类、还是成员。
//! 标点/运算符不发，交给编辑器自己的配色。
//!
//! 协议上有两条硬约束：
//!
//! 1. 一个 token **不能跨行**（跨行的注释/长字符串要按行切开）；
//! 2. `length` 和 `startChar` 都按 **UTF-16 码元**算（见 [`crate::text`]）。
//!
//! 输出直接用 [`SemanticToken`]：`lsp_types` 自己会在序列化时摊平成
//! 「每 5 个数一组」的 `data` 数组，不用手拼。

use lsp_types::{SemanticToken, SemanticTokenModifier, SemanticTokenType, SemanticTokensLegend};

use crate::lexer::{Kind, Token, after_dot, followed_by_call};
use crate::symbols::{self, CompletionKind, DeclKind, Index};
use crate::text::{LineIndex, utf16_len};

/// token 类型表。下标就是协议里的 `tokenType`，**改动只能往后追加**，
/// 不然客户端缓存的 legend 和我们发出去的数字会对不上。
pub const TOKEN_TYPES: &[SemanticTokenType] = &[
    SemanticTokenType::NAMESPACE,
    SemanticTokenType::CLASS,
    SemanticTokenType::ENUM,
    SemanticTokenType::ENUM_MEMBER,
    SemanticTokenType::FUNCTION,
    SemanticTokenType::METHOD,
    SemanticTokenType::VARIABLE,
    SemanticTokenType::PARAMETER,
    SemanticTokenType::PROPERTY,
    SemanticTokenType::KEYWORD,
    SemanticTokenType::STRING,
    SemanticTokenType::NUMBER,
    SemanticTokenType::COMMENT,
    SemanticTokenType::OPERATOR,
];

/// 注册给客户端的 legend（`initialize` 里报，之后不能再变）。
pub fn legend() -> SemanticTokensLegend {
    SemanticTokensLegend {
        token_types: TOKEN_TYPES.to_vec(),
        token_modifiers: Vec::<SemanticTokenModifier>::new(),
    }
}

fn type_of(kind: DeclKind) -> u32 {
    match kind {
        DeclKind::Module => 0,
        DeclKind::Class => 1,
        DeclKind::Enum => 2,
        DeclKind::EnumMember => 3,
        DeclKind::Function => 4,
        DeclKind::Method => 5,
        DeclKind::Variable | DeclKind::Constant | DeclKind::Label => 6,
        DeclKind::Parameter => 7,
        DeclKind::Property => 8,
    }
}

const T_NAMESPACE: u32 = 0;
const T_CLASS: u32 = 1;
const T_ENUM: u32 = 2;
const T_ENUM_MEMBER: u32 = 3;
const T_FUNCTION: u32 = 4;
const T_METHOD: u32 = 5;
const T_VARIABLE: u32 = 6;
const T_PARAMETER: u32 = 7;
const T_PROPERTY: u32 = 8;
const T_KEYWORD: u32 = 9;
const T_STRING: u32 = 10;
const T_NUMBER: u32 = 11;
const T_COMMENT: u32 = 12;

/// 模板插值的 `$` 用哪个类型：借关键字的颜色。
///
/// LSP 没有「定界符」这一档。`OPERATOR` 看着更贴切，但不少主题（包括 VS Code 的
/// 浅色主题）没给它单独配色，会退回默认前景色——等于白染；关键字是任何主题都会配
/// 的类型，而 `$` 本来就是语法标记，借它的颜色最稳、也最显眼。
const T_INTERP: u32 = T_KEYWORD;

/// 生成一份文档的全部 token（已经做过 delta 编码）。
pub fn build(src: &str, toks: &[Token], index: &Index, lines: &LineIndex) -> Vec<SemanticToken> {
    let mut flat: Vec<(u32, u32, u32, u32)> = Vec::new();

    for (i, t) in toks.iter().enumerate() {
        let ty = match t.kind {
            Kind::Punct => continue,
            Kind::Keyword => T_KEYWORD,
            Kind::Str | Kind::Tmpl => T_STRING,
            Kind::Interp => T_INTERP,
            Kind::Number => T_NUMBER,
            Kind::Comment => T_COMMENT,
            Kind::Ident => classify(src, toks, index, i),
        };

        // 跨行的 token 按行切开；单行 token 只会走一轮
        for (start, end) in per_line(src, t.span, lines) {
            let pos = lines.position(src, start);
            let len = utf16_len(&src[start..end]);
            if len == 0 {
                continue;
            }
            flat.push((pos.line, pos.character, len, ty));
        }
    }

    flat.sort_by_key(|(line, ch, _, _)| (*line, *ch));

    let mut data = Vec::with_capacity(flat.len());
    let mut last_line = 0u32;
    let mut last_char = 0u32;
    for (line, ch, length, token_type) in flat {
        let delta_line = line - last_line;
        let delta_start = if delta_line == 0 { ch - last_char } else { ch };
        data.push(SemanticToken {
            delta_line,
            delta_start,
            length,
            token_type,
            token_modifiers_bitset: 0,
        });
        last_line = line;
        last_char = ch;
    }
    data
}

/// 标识符是「什么」。顺序很重要：定义处 > 成员位置 > 作用域解析 > 兜底。
fn classify(src: &str, toks: &[Token], index: &Index, i: usize) -> u32 {
    let t = &toks[i];
    let name = t.text(src);

    if let Some(decl) = index.by_span(t.span) {
        return type_of(decl.kind);
    }
    if after_dot(toks, src, i) {
        return match index.resolve_member(name, t.span.0) {
            Some(decl) => type_of(decl.kind),
            // 没有对应声明（外部 Lua 对象）就按「方法 / 属性」猜
            None if followed_by_call(toks, src, i) => T_METHOD,
            None => T_PROPERTY,
        };
    }
    if let Some(decl) = index.resolve(name, t.span.0) {
        return type_of(decl.kind);
    }
    // 全局：Lua 标准库 + 编译器注入的 `_sun` / `_SunArray` / `_SunEnum`。它们在源码里没有声明，
    // 但补全/悬浮都认，染色也得跟上——`_SunArray` 该是类色，不是一片变量色。
    if let Some(builtin) = symbols::builtin(name) {
        return builtin_type(builtin.kind);
    }
    // 认不出来的标识符：后面紧跟 `(` 就按函数染——`print(...)`、`require(...)`、
    // 别的文件里 import 进来的函数都落这一档，至少让人一眼看出「这是个调用」。
    // 其余（`love`、`math` 这类外部表、拼错的名字）按变量处理，别乱猜成函数。
    if followed_by_call(toks, src, i) {
        T_FUNCTION
    } else {
        T_VARIABLE
    }
}

/// 标准库/注入全局的类别 → 染色类型。
fn builtin_type(kind: CompletionKind) -> u32 {
    match kind {
        CompletionKind::Method => T_METHOD,
        CompletionKind::Function => T_FUNCTION,
        CompletionKind::Property => T_PROPERTY,
        CompletionKind::Variable | CompletionKind::Constant => T_VARIABLE,
        CompletionKind::Class => T_CLASS,
        CompletionKind::Enum => T_ENUM,
        CompletionKind::EnumMember => T_ENUM_MEMBER,
        CompletionKind::Module => T_NAMESPACE,
        CompletionKind::Keyword => T_KEYWORD,
        CompletionKind::Parameter => T_PARAMETER,
    }
}

/// 把一个字节区间切成「每行一段」。LSP 不允许 token 跨行。
fn per_line(src: &str, span: (usize, usize), lines: &LineIndex) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut cur = span.0;
    let end = span.1.min(src.len());
    while cur < end {
        let line = lines.position(src, cur).line;
        let line_start = lines.line_start(line);
        let line_end = line_start + lines.line_text(src, line).len();
        if cur >= line_end {
            // 起点落在换行符上（`\r` / `\n`）：跳到下一行，别把换行算进 token
            if line + 1 >= lines.line_count() {
                break;
            }
            cur = lines.line_start(line + 1);
            continue;
        }
        let seg_end = end.min(line_end);
        out.push((cur, seg_end));
        cur = seg_end;
    }
    out
}
