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
    CompletionItem, CompletionItemKind, DocumentSymbol, GotoDefinitionResponse, Hover,
    HoverContents, Location, MarkupContent, MarkupKind, PrepareRenameResponse, SemanticTokens,
    SemanticTokensLegend, SymbolKind, TextEdit, Url, WorkspaceEdit,
};

use crate::analysis::Analysis;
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
                CompletionKind::Module => CompletionItemKind::MODULE,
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
fn decl_at<'a>(analysis: &'a Analysis, src: &str, at: usize) -> Option<(&'a Decl, &'a lexer::Token)> {
    let i = lexer::ident_touching(&analysis.toks, at)?;
    let token = &analysis.toks[i];
    let name = token.text(src);
    let decl = if lexer::after_dot(&analysis.toks, src, i) {
        analysis.index.resolve_member(name, token.span.0)
    } else {
        analysis.index.resolve(name, token.span.0)
    };
    decl.map(|d| (d, token))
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
    Some(GotoDefinitionResponse::Scalar(
        analysis.lines.location(uri, src, decl.name_span),
    ))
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
pub fn prepare_rename(analysis: &Analysis, src: &str, at: usize) -> Result<PrepareRenameResponse, String> {
    let Some(i) = lexer::ident_touching(&analysis.toks, at) else {
        return Err("这里不是标识符，没法重命名".to_string());
    };
    let token = &analysis.toks[i];
    let name = token.text(src);
    let Some((decl, _)) = decl_at(analysis, src, at) else {
        return Err(format!("`{name}` 没有对应的声明（可能是 Lua 全局），没法重命名"));
    };
    if decl.implicit {
        return Err("`self` 是方法体里隐式提供的参数，不能重命名".to_string());
    }
    Ok(PrepareRenameResponse::RangeWithPlaceholder {
        range: analysis.lines.range(src, decl.name_span),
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
    if !is_valid_name(new_name) {
        return Err(format!("`{new_name}` 不是合法的 Sun 标识符"));
    }
    let Some(i) = lexer::ident_touching(&analysis.toks, at) else {
        return Err("这里不是标识符，没法重命名".to_string());
    };
    let name = analysis.toks[i].text(src);
    let Some((decl, _)) = decl_at(analysis, src, at) else {
        return Err(format!("`{name}` 没有对应的声明（可能是 Lua 全局），没法重命名"));
    };
    if decl.implicit {
        return Err("`self` 是方法体里隐式提供的参数，不能重命名".to_string());
    }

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

pub fn hover(analysis: &Analysis, src: &str, at: usize) -> Option<Hover> {
    let (decl, token) = decl_at(analysis, src, at)?;
    let origin = match &decl.origin {
        Some(module) => format!("\n\n来自 `import {module}`"),
        None => String::new(),
    };
    Some(Hover {
        contents: HoverContents::Markup(MarkupContent {
            kind: MarkupKind::Markdown,
            value: format!("```sun\n{}\n```{}", decl.detail(), origin),
        }),
        range: Some(analysis.lines.range(src, token.span)),
    })
}
