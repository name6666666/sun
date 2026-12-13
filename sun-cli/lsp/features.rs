//! 各个 LSP 请求的**实现**（与协议无关）。
//!
//! 这一层只接收「分析结果 + 源码 + 字节偏移」，返回 `lsp_types` 的结果类型；
//! `server.rs` 负责把 HTTP 风格的参数拆出来、把错误翻成 JSON-RPC 错误码。
//! 这样拆的好处是测试可以直接调这些函数，不用起一个假客户端。
//!
//! 索引本身的规则（作用域、遮蔽、成员归属）在 [`crate::lsp::symbols`] 里，这里只做
//! 「查什么、怎么表现成 LSP 结构」。

use std::collections::HashMap;

use lsp_types::{
    CompletionItem, CompletionItemKind, CompletionTextEdit, DocumentSymbol, Documentation,
    GotoDefinitionResponse, Hover, HoverContents, Location, MarkupContent, MarkupKind,
    PrepareRenameResponse, SemanticTokens, SemanticTokensLegend, SymbolKind, TextEdit, Url,
    WorkspaceEdit,
};

use crate::lsp::analysis::Analysis;
use crate::lsp::docs;
use crate::lsp::imports;
use crate::lsp::lexer::{self, Kind};
use crate::lsp::symbols::{self, CompletionKind, Decl, DeclKind};
use crate::lsp::text::LineIndex;
use crate::lsp::tokens;
use crate::project::ModuleResolver;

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

/// 另一个文件里的声明 → 补全项。
///
/// 签名（`detail`）也是从**那个文件**的源码切出来的，所以悬停/列表里看到的是
/// 那边真实的写法，不是这台服务器拼出来的假原型。
fn module_items(found: Vec<Decl>) -> Vec<CompletionItem> {
    let mut items: Vec<CompletionItem> = found
        .iter()
        .map(|decl| CompletionItem {
            label: decl.name.clone(),
            kind: Some(completion_kind(decl.kind)),
            detail: Some(decl.detail()),
            ..Default::default()
        })
        .collect();
    items.sort_by(|a, b| a.label.cmp(&b.label));
    items
}

/// 补全时要用的跨文件信息。
///
/// 没有它也能补：只是「成员」只能看本文件里的类，`import` 进来的东西后面敲 `.`
/// 一片空白。有了它，`import a.b; b.` 和 `import a.b -> Star; Star.` 的候选来自
/// 目标文件——这正是「语言服务器理解模块系统」和「跳得进文件」的区别。
pub struct Imports<'a> {
    /// 当前文档，用来算 `import` 是**从哪个文件**发起（解析规则可能需要）。
    pub uri: &'a Url,
    /// 模块解析规则，和 `sun build` 用的是同一份。
    pub resolver: &'a dyn ModuleResolver,
}

/// 光标处的补全候选。
///
/// 三种情况：成员位置（`.` / `:` 之后）、裸名字（作用域可见 + Lua 标准库 + 关键字）。
pub fn completion(
    analysis: &Analysis,
    src: &str,
    at: usize,
    imports: Option<Imports<'_>>,
) -> Vec<CompletionItem> {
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
        let receiver_at = before.and_then(|i| i.checked_sub(1));
        let receiver = receiver_at.map(|i| toks[i].text(src)).unwrap_or("");

        // 跨文件：接收者是 `import` 进来的东西，成员在**别的文件**里。
        // `import a.b;` → `b.` 要的是模块顶层；`import a.b -> Star;` → `Star.`
        // 要的是那个类的成员。这一支要排在「本文件成员」前面：本文件里既没有
        // 那个模块也没有那个类，落下去只会把无关的名字全列出来。
        if let (Some(ctx), Some(i)) = (imports, receiver_at) {
            if receiver != "self" && receiver != "this" {
                if let Some(decl) = index.resolve(receiver, toks[i].span.0) {
                    if let Some(module) = &decl.origin {
                        let inner = if decl.kind == DeclKind::Module {
                            None
                        } else {
                            Some(decl.name.as_str())
                        };
                        let found =
                            imports::module_members(ctx.uri, module, inner, ctx.resolver);
                        return refine(module_items(found), &prefix);
                    }
                }
            }
        }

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
    resolver: &dyn ModuleResolver,
) -> Option<GotoDefinitionResponse> {
    let (decl, _) = decl_at(analysis, src, at)?;
    // import 进来的名字：优先跳到那个文件里的定义。找法完全交给 `resolver`，
    // 这样「点得进去」和「编得过」是同一套规则。
    if let Some(module) = &decl.origin {
        // `import a.b;` 绑的是**模块本身**（`a.b` 这个名字在目标文件里根本不存在），
        // 所以跳文件开头；`import a.b -> Star` 绑的是导出项，跳那一项。
        let inner = if decl.kind == DeclKind::Module {
            None
        } else {
            Some(decl.name.as_str())
        };
        if let Some(location) = imports::module_location(uri, module, inner, resolver) {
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
    crate::lsp::text::is_ident_start(first)
        && chars.all(crate::lsp::text::is_ident_continue)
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

// ---------------------------------------------------------------------------
// Sun.toml
// ---------------------------------------------------------------------------

/// `Sun.toml` 里的一个键：名字 + 一段说明 + 可选的取值提示。
struct TomlKey {
    name: &'static str,
    /// 悬停/补全右侧显示的说明。
    doc: &'static str,
    /// 值位置直接推荐的候选（`target` 的四个版本、`map` 的两个布尔）。
    values: &'static [&'static str],
}

/// 顶层能出现的三个分节。
const TOML_SECTIONS: &[(&str, &str)] = &[
    ("[package]", "工程名、版本、入口文件"),
    ("[build]", "编什么、编到哪、编给哪个 Lua"),
    ("[modules]", "模块名到文件/路径的映射，`sun build` 和编辑器共用"),
];

const TOML_PACKAGE_KEYS: &[TomlKey] = &[
    TomlKey {
        name: "name",
        doc: "工程名。只用于提示和报错前缀，可以省略（省略时取目录名）。",
        values: &[],
    },
    TomlKey {
        name: "version",
        doc: "版本号。目前只是记着，不参与编译。",
        values: &[],
    },
    TomlKey {
        name: "entry",
        doc: "入口文件（相对 `[build] src`），比如 `\"main.sun\"`。只用于「编完跑哪个」的提示。",
        values: &[],
    },
];

const TOML_BUILD_KEYS: &[TomlKey] = &[
    TomlKey {
        name: "src",
        doc: "输入根目录（相对 Sun.toml）。递归收集 `*.sun`，相对路径原样镜像到 `out`。",
        values: &[],
    },
    TomlKey {
        name: "out",
        doc: "输出根目录（相对 Sun.toml）：`src/a/b.sun` → `<out>/a/b.lua`。不能和 `src` 重叠。",
        values: &[],
    },
    TomlKey {
        name: "target",
        doc: "目标 Lua 版本，决定变量属性（`<const>`/`<close>`）和 `rawlen` 能不能用。\n\n\
              `lua51` 是 LÖVE 11 / LuaJIT 的默认值。",
        values: &["lua51", "lua52", "lua53", "lua54"],
    },
    TomlKey {
        name: "map",
        doc: "是否同时写 `.map.json`（Lua 行号 ↔ Sun 行列）。调试器/报错翻译要用。",
        values: &["true", "false"],
    },
    TomlKey {
        name: "keep",
        doc: "`out` 里手写的文件（比如 `conf.lua`）。`--clean` 认这个白名单，不许删。",
        values: &[],
    },
];

const TOML_MODULES_KEYS: &[TomlKey] = &[
    TomlKey {
        name: "roots",
        doc: "`import a.b` 的查找根（相对 Sun.toml），按顺序试。默认是 `[build] src`。",
        values: &[],
    },
    TomlKey {
        name: "pattern",
        doc: "源码文件名模板，`{module}` 换成分隔路径的模块名：`a.b` → `a/b`。默认 `\"{module}.sun\"`。",
        values: &["\"{module}.sun\""],
    },
    TomlKey {
        name: "require",
        doc: "运行时 `require` 的展开模板（相对输出根），决定 Lua 侧怎么找同名模块。默认 `\"{module}.lua\"`。",
        values: &["\"{module}.lua\""],
    },
    TomlKey {
        name: "host",
        doc: "宿主/第三方提供的模块，找不到同名文件也不算错。一个条目覆盖它自己和子模块：\n\n\
              `host = [\"love\"]` 同时放行 `love` 和 `love.graphics`。",
        values: &[],
    },
];

/// `Sun.toml` 的补全：分节名、分节里的键、`target` / `map` 的取值。
///
/// 语法高亮交给扩展里注册的 TOML 语法；这里只回答「这个位置能写什么」——
/// 键名和取值都是本编译器定义的，没有任何通用的 TOML schema 知道它们。
pub fn toml_completion(src: &str, at: usize) -> Vec<CompletionItem> {
    let at = at.min(src.len());
    let line_start = src[..at].rfind('\n').map_or(0, |i| i + 1);
    let line = &src[line_start..at];

    // 光标所在的分节：向上找最近一个 `[xxx]` 行。
    let section = src[..line_start]
        .lines()
        .rev()
        .find_map(|l| {
            let l = l.trim();
            l.strip_prefix('[')
                .and_then(|r| r.split(']').next())
                .map(str::to_string)
        })
        .unwrap_or_default();

    // 光标前有 `=` 就是值位置（`target = "lu|` → 值位置）。
    let value_at = line.find('=');
    let keys = match section.as_str() {
        "package" => TOML_PACKAGE_KEYS,
        "build" => TOML_BUILD_KEYS,
        "modules" => TOML_MODULES_KEYS,
        _ => &[],
    };

    match value_at {
        Some(eq) => {
            // 值位置：只推荐这一个键自己声明的取值
            let key = line[..eq].trim();
            let prefix = line[eq + 1..].trim_start().trim_start_matches('"');
            let mut items = Vec::new();
            for k in keys.iter().filter(|k| k.name == key) {
                for v in k.values {
                    items.push(CompletionItem {
                        label: v.to_string(),
                        kind: Some(CompletionItemKind::ENUM_MEMBER),
                        detail: Some(format!("[build] {key}")),
                        insert_text: Some(v.to_string()),
                        ..Default::default()
                    });
                }
            }
            refine(items, prefix)
        }
        None => {
            // 键位置：要么还在打字（`tar|`），要么刚要开始一行（空行/缩进）
            let prefix = line.trim();
            if section.is_empty() {
                // 顶层：给三个分节头。写了一半的 `[bu|` 也要能配到 `[build]`，
                // 所以过滤前先把已经敲进去的 `[` 摘掉（`refine` 按整串前缀比）。
                let prefix = prefix.trim_start_matches('[');
                return TOML_SECTIONS
                    .iter()
                    .filter(|(label, _)| label.trim_start_matches('[').starts_with(prefix))
                    .map(|(label, doc)| CompletionItem {
                        label: label.to_string(),
                        kind: Some(CompletionItemKind::MODULE),
                        detail: Some(doc.to_string()),
                        insert_text: Some(label.to_string()),
                        ..Default::default()
                    })
                    .collect();
            }

            let items: Vec<CompletionItem> = keys
                .iter()
                .map(|k| CompletionItem {
                    label: k.name.to_string(),
                    kind: Some(CompletionItemKind::PROPERTY),
                    detail: Some(format!("[{section}]")),
                    documentation: Some(Documentation::MarkupContent(MarkupContent {
                        kind: MarkupKind::Markdown,
                        value: k.doc.to_string(),
                    })),
                    insert_text: Some(match k.values.first() {
                        Some(v) if *v == "true" || *v == "false" => format!("{} = ", k.name),
                        Some(v) if v.starts_with('"') => format!("{} = {}", k.name, v),
                        _ => format!("{} = ", k.name),
                    }),
                    ..Default::default()
                })
                .collect();
            refine(items, prefix)
        }
    }
}
