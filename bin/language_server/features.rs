//! 各个 LSP 请求的**实现**（与协议无关）。
//!
//! 这一层只接收「分析结果 + 源码 + 字节偏移」，返回 `lsp_types` 的结果类型；
//! `server.rs` 负责把 HTTP 风格的参数拆出来、把错误翻成 JSON-RPC 错误码。
//! 这样拆的好处是测试可以直接调这些函数，不用起一个假客户端。
//!
//! 索引本身的规则（作用域、遮蔽、成员归属）在 [`crate::symbols`] 里，这里只做
//! 「查什么、怎么表现成 LSP 结构」。

use std::collections::HashMap;
use std::path::Path;

use lsp_types::{
    CompletionItem, CompletionItemKind, CompletionTextEdit, DocumentSymbol,
    GotoDefinitionResponse, Hover, HoverContents, Location, MarkupContent, MarkupKind,
    PrepareRenameResponse, SemanticTokens, SemanticTokensLegend, SymbolKind, TextEdit, Url,
    WorkspaceEdit,
};

use crate::analysis::Analysis;
use crate::docs;
use crate::imports;
use crate::lexer::{self, Kind};
use crate::symbols::{self, CompletionKind, Decl, DeclKind};
use crate::text::LineIndex;
use crate::tokens;

// ---------------------------------------------------------------------------
// 染色
// ---------------------------------------------------------------------------

pub fn legend() -> SemanticTokensLegend {
    tokens::legend()
}

/// 整份文档的语义 token。
pub fn semantic_tokens(analysis: &Analysis, src: &str) -> SemanticTokens {
    SemanticTokens {
        result_id: None,
        data: tokens::build(src, &analysis.toks, &analysis.index, &analysis.lines),
    }
}

// ---------------------------------------------------------------------------
// 补全
// ---------------------------------------------------------------------------

/// 光标处的补全候选。
///
/// 三种情况：成员位置（`.` / `:` 之后）、裸名字（作用域可见 + Lua 标准库 + 关键字）。
pub fn completion(analysis: &Analysis, src: &str, at: usize) -> Vec<CompletionItem> {
    let toks = &analysis.toks;
    let index = &analysis.index;

    // 注释里只补文档注释符号（`--` → `---`），别把标识符候选倒进来
    if let Some(items) = doc_comment_completion(analysis, src, at) {
        return items;
    }

    // 光标前面那个 token 是 `.` / `:` 就走成员补全。注意要先跳过「正在敲的
    // 半截标识符」：`obj.h|` 里紧挨着光标的是 `h`，再往前才是 `.`。
    let typing = toks
        .iter()
        .position(|t| t.kind == Kind::Ident && t.span.0 < at && at <= t.span.1);
    let before = match typing {
        Some(i) => i.checked_sub(1),
        None => toks.iter().rposition(|t| t.span.1 <= at),
    };
    let member = before
        .map(|i| toks[i].kind == Kind::Punct && matches!(toks[i].text(src), "." | ":"))
        .unwrap_or(false);

    let prefix: String = typing
        .map(|i| src[toks[i].span.0..at].to_string())
        .unwrap_or_default();

    let mut items: Vec<CompletionItem> = Vec::new();

    if member {
        let receiver = before
            .and_then(|i| i.checked_sub(1))
            .map(|i| toks[i].text(src))
            .unwrap_or("");
        let owner = if receiver == "self" || receiver == "this" {
            index.enclosing_class(at)
        } else if index.class_span(receiver).is_some() {
            Some(receiver.to_string())
        } else {
            None
        };

        let mut candidates: Vec<&Decl> = index
            .members
            .iter()
            .filter(|d| match &owner {
                Some(owner) => d.owner.as_deref() == Some(owner.as_str()),
                None => true,
            })
            .collect();
        candidates.sort_by(|a, b| a.name.cmp(&b.name));
        for decl in candidates {
            items.push(CompletionItem {
                label: decl.name.clone(),
                kind: Some(completion_kind(decl.kind)),
                detail: Some(decl.detail()),
                ..Default::default()
            });
        }
        return refine(items, &prefix);
    }

    for decl in index.visible(at) {
        if decl.implicit {
            continue;
        }
        items.push(CompletionItem {
            label: decl.name.clone(),
            kind: Some(completion_kind(decl.kind)),
            detail: Some(decl.detail()),
            ..Default::default()
        });
    }
    for builtin in symbols::BUILTINS {
        items.push(CompletionItem {
            label: builtin.name.to_string(),
            kind: Some(match builtin.kind {
                CompletionKind::Function => CompletionItemKind::FUNCTION,
                CompletionKind::Method => CompletionItemKind::METHOD,
                CompletionKind::Property => CompletionItemKind::PROPERTY,
                CompletionKind::Class => CompletionItemKind::CLASS,
                CompletionKind::Enum => CompletionItemKind::ENUM,
                CompletionKind::EnumMember => CompletionItemKind::ENUM_MEMBER,
                CompletionKind::Module => CompletionItemKind::MODULE,
                CompletionKind::Constant => CompletionItemKind::CONSTANT,
                _ => CompletionItemKind::VARIABLE,
            }),
            detail: Some(builtin.detail.to_string()),
            ..Default::default()
        });
    }
    for keyword in lexer::KEYWORDS {
        items.push(CompletionItem {
            label: keyword.to_string(),
            kind: Some(CompletionItemKind::KEYWORD),
            ..Default::default()
        });
    }

    refine(items, &prefix)
}

/// 光标在注释里时的补全。
///
/// 只认一种情况：行首刚敲完 `--`（还没写内容）——给一条 `---` 的候选，选中后
/// 把这两个横线换成 `--- `，正文写上去就是文档注释，悬浮在符号上能看到。
/// 其它注释位置返回空表：注释里不该冒出变量名。
///
/// 返回 `None` 表示「光标不在注释里」，交给正常补全。
fn doc_comment_completion(
    analysis: &Analysis,
    src: &str,
    at: usize,
) -> Option<Vec<CompletionItem>> {
    let toks = &analysis.toks;
    let comment = toks
        .iter()
        .find(|t| t.kind == Kind::Comment && t.span.0 < at && at <= t.span.1)?;

    // 只认行首的 `--`：前面除了空白不能有别的东西
    let line_start = src[..comment.span.0]
        .rfind('\n')
        .map(|i| i + 1)
        .unwrap_or(0);
    if !src[line_start..comment.span.0].trim().is_empty() {
        return Some(Vec::new());
    }
    // 刚敲完两个横线才提示；已经写了 `---` 或正文就不用再补
    if &src[comment.span.0..at] != "--" {
        return Some(Vec::new());
    }

    Some(vec![CompletionItem {
        label: "---".to_string(),
        kind: Some(CompletionItemKind::SNIPPET),
        detail: Some("文档注释：紧贴在声明上面，悬浮符号时显示".to_string()),
        filter_text: Some("--".to_string()),
        text_edit: Some(CompletionTextEdit::Edit(TextEdit {
            range: analysis.lines.range(src, (comment.span.0, at)),
            new_text: "--- ".to_string(),
        })),
        ..Default::default()
    }])
}

/// 按前缀过滤 + 去重：同名只留先出现的那个（局部变量 > 标准库 > 关键字）。
fn refine(items: Vec<CompletionItem>, prefix: &str) -> Vec<CompletionItem> {
    let mut out: Vec<CompletionItem> = Vec::with_capacity(items.len());
    for item in items {
        if !item.label.starts_with(prefix) {
            continue;
        }
        if out.iter().any(|i| i.label == item.label) {
            continue;
        }
        out.push(item);
    }
    out
}

fn completion_kind(kind: DeclKind) -> CompletionItemKind {
    match kind {
        DeclKind::Function => CompletionItemKind::FUNCTION,
        DeclKind::Method => CompletionItemKind::METHOD,
        DeclKind::Variable => CompletionItemKind::VARIABLE,
        DeclKind::Constant => CompletionItemKind::CONSTANT,
        DeclKind::Parameter => CompletionItemKind::VARIABLE,
        DeclKind::Class => CompletionItemKind::CLASS,
        DeclKind::Enum => CompletionItemKind::ENUM,
        DeclKind::EnumMember => CompletionItemKind::ENUM_MEMBER,
        DeclKind::Property => CompletionItemKind::PROPERTY,
        DeclKind::Module => CompletionItemKind::MODULE,
        DeclKind::Label => CompletionItemKind::VARIABLE,
    }
}

// ---------------------------------------------------------------------------
// 跳转 / 引用 / 重命名
// ---------------------------------------------------------------------------

/// 名字在光标处指向哪个声明。成员位置（`.x` / `:x`）查成员表，其余查作用域。
fn decl_at<'a>(
    analysis: &'a Analysis,
    src: &str,
    at: usize,
) -> Option<(&'a Decl, &'a lexer::Token)> {
    let i = lexer::ident_touching(&analysis.toks, at)?;
    let decl = decl_for(analysis, src, i)?;
    Some((decl, &analysis.toks[i]))
}

/// 第 `i` 个（标识符）token 指向哪个声明。
fn decl_for<'a>(analysis: &'a Analysis, src: &str, i: usize) -> Option<&'a Decl> {
    let token = &analysis.toks[i];
    // 先认「这就是某条声明本身」：类字段、枚举成员这些名字不在作用域链里，
    // 只有精确的 span 能把它们认出来（不然悬浮在 `hp = 1` 上一片空白）。
    if let Some(decl) = analysis.index.by_span(token.span) {
        return Some(decl);
    }
    let name = token.text(src);
    if lexer::after_dot(&analysis.toks, src, i) {
        analysis.index.resolve_member(name, token.span.0)
    } else {
        analysis.index.resolve(name, token.span.0)
    }
}

pub fn definition(
    analysis: &Analysis,
    src: &str,
    at: usize,
    uri: &Url,
    root: Option<&Path>,
) -> Option<GotoDefinitionResponse> {
    let (decl, _) = decl_at(analysis, src, at)?;
    // import 进来的名字：优先跳到那个文件里的定义
    if let Some(module) = &decl.origin {
        if let Some(location) = imports::module_location(uri, module, Some(&decl.name), root) {
            return Some(GotoDefinitionResponse::Scalar(location));
        }
    }
    Some(GotoDefinitionResponse::Scalar(analysis.lines.location(
        uri,
        src,
        decl.name_span,
    )))
}

pub fn references(
    analysis: &Analysis,
    src: &str,
    at: usize,
    uri: &Url,
    include_declaration: bool,
) -> Vec<Location> {
    let Some((decl, _)) = decl_at(analysis, src, at) else {
        return Vec::new();
    };
    analysis
        .index
        .occurrences(decl, &analysis.toks, src)
        .into_iter()
        .filter(|span| include_declaration || *span != decl.name_span)
        .map(|span| analysis.lines.location(uri, src, span))
        .collect()
}

/// 能不能改、改的是哪一段。返回 `Err(人话)` 给客户端弹提示。
///
/// 返回的 range **必须是光标底下那个 token**，不能是定义处：客户端会检查
/// 「给你的范围里得包含光标位置」，拿定义处的范围回它，在引用处重命名就会被
/// 直接判为无效（只能回定义处改）。
pub fn prepare_rename(
    analysis: &Analysis,
    src: &str,
    at: usize,
) -> Result<PrepareRenameResponse, String> {
    let Some(i) = lexer::ident_touching(&analysis.toks, at) else {
        return Err("这里不是标识符，没法重命名".to_string());
    };
    let token = &analysis.toks[i];
    let name = token.text(src);
    let Some(decl) = decl_for(analysis, src, i) else {
        return Err(format!(
            "`{name}` 没有对应的声明（可能是 Lua 全局或编译器注入的名字），没法重命名"
        ));
    };
    if decl.implicit {
        return Err("`self` 是方法体里隐式提供的参数，不能重命名".to_string());
    }
    Ok(PrepareRenameResponse::RangeWithPlaceholder {
        range: analysis.lines.range(src, token.rename_span()),
        placeholder: name.to_string(),
    })
}

pub fn rename(
    analysis: &Analysis,
    src: &str,
    at: usize,
    new_name: &str,
    uri: &Url,
) -> Result<WorkspaceEdit, String> {
    // 允许用户顺手把 `#` 一起打进来（那是它在源码里的样子），但存下来的名字不带它
    let new_name = new_name.trim_start_matches('#');
    if !is_valid_name(new_name) {
        return Err(format!("`{new_name}` 不是合法的 Sun 标识符"));
    }
    let Some(i) = lexer::ident_touching(&analysis.toks, at) else {
        return Err("这里不是标识符，没法重命名".to_string());
    };
    let name = analysis.toks[i].text(src);
    let Some(decl) = decl_for(analysis, src, i) else {
        return Err(format!(
            "`{name}` 没有对应的声明（可能是 Lua 全局或编译器注入的名字），没法重命名"
        ));
    };
    if decl.implicit {
        return Err("`self` 是方法体里隐式提供的参数，不能重命名".to_string());
    }

    // 出现位置的区间已经按 `rename_span` 处理过（`#if` 会把 `#` 一起框进去），
    // 所以这里统一写裸名字就行。
    let edits: Vec<TextEdit> = analysis
        .index
        .occurrences(decl, &analysis.toks, src)
        .into_iter()
        .map(|span| TextEdit {
            range: analysis.lines.range(src, span),
            new_text: new_name.to_string(),
        })
        .collect();
    if edits.is_empty() {
        return Err(format!("没找到 `{name}` 的出现位置"));
    }

    let mut changes = HashMap::new();
    changes.insert(uri.clone(), edits);
    Ok(WorkspaceEdit {
        changes: Some(changes),
        ..Default::default()
    })
}

/// 新的名字必须是「裸标识符」：不能是关键字（那会直接改坏语法），
/// 也不能带 `#`（`#` 只在读关键字当标识符时才需要）。
fn is_valid_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    crate::text::is_ident_start(first)
        && chars.all(crate::text::is_ident_continue)
        && !lexer::is_keyword(name)
}

// ---------------------------------------------------------------------------
// 大纲 / hover
// ---------------------------------------------------------------------------

pub fn document_symbols(analysis: &Analysis, src: &str) -> Vec<DocumentSymbol> {
    let Some(block) = &analysis.block else {
        return Vec::new();
    };
    symbols::outline(block)
        .iter()
        .map(|s| symbol_json(s, &analysis.lines, src))
        .collect()
}

#[allow(deprecated)] // DocumentSymbol.deprecated 字段已废弃但结构体还要求填
fn symbol_json(symbol: &symbols::Symbol, lines: &LineIndex, src: &str) -> DocumentSymbol {
    DocumentSymbol {
        name: symbol.name.clone(),
        detail: None,
        kind: symbol_kind(symbol.kind),
        tags: None,
        deprecated: None,
        range: lines.range(src, symbol.span),
        selection_range: lines.range(src, symbol.selection),
        children: if symbol.children.is_empty() {
            None
        } else {
            Some(
                symbol
                    .children
                    .iter()
                    .map(|child| symbol_json(child, lines, src))
                    .collect(),
            )
        },
    }
}

fn symbol_kind(kind: DeclKind) -> SymbolKind {
    match kind {
        DeclKind::Function => SymbolKind::FUNCTION,
        DeclKind::Method => SymbolKind::METHOD,
        DeclKind::Variable | DeclKind::Parameter | DeclKind::Label => SymbolKind::VARIABLE,
        DeclKind::Constant => SymbolKind::CONSTANT,
        DeclKind::Class => SymbolKind::CLASS,
        DeclKind::Enum => SymbolKind::ENUM,
        DeclKind::EnumMember => SymbolKind::ENUM_MEMBER,
        DeclKind::Property => SymbolKind::FIELD,
        DeclKind::Module => SymbolKind::MODULE,
    }
}

/// 悬浮提示。三种来源，按「离用户最近」的顺序找：
///
/// 1. 光标底下是**关键字** → 关键字文档（语法骨架 + 说明 + 示例）；
/// 2. 是标识符、且能解析到本地声明 → **源码里的定义头**（`function update(dt) {`），
///    再补上是哪一类、属于哪个类、来自哪个模块；
/// 3. 解析不到声明 → 编译器注入的全局（`_sun` / `_SunArray` / `_SunEnum`）或 Lua 标准库；
///    还不中就看它是不是 `#关键字` 那种逃生写法，把关键字的说明给出来。
pub fn hover(analysis: &Analysis, src: &str, at: usize) -> Option<Hover> {
    let i = lexer::token_touching(&analysis.toks, at)?;
    let token = &analysis.toks[i];
    let (markdown, span) = match token.kind {
        Kind::Keyword => (
            keyword_markdown(docs::keyword(token.text(src))?),
            token.span,
        ),
        Kind::Ident => ident_hover(analysis, src, i)?,
        _ => return None,
    };
    Some(Hover {
        contents: HoverContents::Markup(MarkupContent {
            kind: MarkupKind::Markdown,
            value: markdown,
        }),
        range: Some(analysis.lines.range(src, span)),
    })
}

/// 标识符的悬浮：`(markdown, 高亮区间)`。
fn ident_hover(analysis: &Analysis, src: &str, i: usize) -> Option<(String, (usize, usize))> {
    let token = &analysis.toks[i];
    let name = token.text(src);

    if let Some(decl) = decl_for(analysis, src, i) {
        return Some((decl_markdown(decl, token.escaped), token.span));
    }
    if let Some(builtin) = symbols::builtin(name) {
        // 有专门文档的（`_sun` / `_SunArray` / `_SunEnum`）连同说明一起给；其余（Lua 标准库）
        // 只有一行签名——它们的用法在 Lua 手册里，这里不重复编一遍。
        let out = match docs::global(name) {
            Some(global) => format!(
                "{}\n\n{}\n\n{}\n\n*编译器注入的全局：源码里没有声明，但生成的 Lua 一定有*",
                fenced(global.signature),
                global.body,
                fenced(global.example)
            ),
            None => fenced(builtin.detail),
        };
        return Some((out, token.span));
    }
    // `#if` 这种写法：名字本身是关键字，但这里是当标识符用的
    if let Some(keyword) = docs::keyword(name) {
        let mut out = keyword_markdown(keyword);
        if token.escaped {
            out.push_str("\n\n---\n`#` 前缀：让关键字可以当标识符用（这里是名字，不是语句）。");
        }
        return Some((out, token.span));
    }
    None
}

/// 本地声明的悬浮：定义头的源码 + 文档注释 + 归属信息。
fn decl_markdown(decl: &Decl, escaped: bool) -> String {
    let mut out = fenced(&decl.detail());

    // 紧贴在声明上面的 `---` 文档注释，原样放进来（允许用户写 markdown）
    if let Some(doc) = &decl.doc {
        out.push_str("\n\n");
        out.push_str(doc);
    }

    let mut facts: Vec<String> = vec![format!("`{}`", decl.kind.keyword())];
    if let Some(owner) = &decl.owner {
        facts.push(format!("属于 `{owner}`"));
    }
    if let Some(module) = &decl.origin {
        facts.push(format!("来自模块 `{module}`"));
    }
    out.push_str("\n\n");
    out.push_str(&facts.join(" · "));
    if escaped {
        out.push_str("\n\n`#` 前缀：转义写法，`#` 后面的名字按普通标识符算（用来避开关键字，如 `#if`；生成的 Lua 里不带 `#`）。");
    }
    out
}

/// 关键字文档：标题 + 说明 + 写法 + 示例（示例走 `sun` 代码块，客户端会给它染色）。
fn keyword_markdown(keyword: &docs::Keyword) -> String {
    let mut out = format!(
        "### `{}` — {}\n\n{}\n\n**写法**：`{}`",
        keyword.name, keyword.title, keyword.body, keyword.syntax
    );
    if !keyword.example.is_empty() {
        out.push_str("\n\n");
        out.push_str(&fenced(keyword.example));
    }
    out
}

/// 包成 `sun` 代码块。文档里的代码和编辑器里的代码用同一套染色。
fn fenced(code: &str) -> String {
    format!("```sun\n{}\n```", code.trim_end())
}
