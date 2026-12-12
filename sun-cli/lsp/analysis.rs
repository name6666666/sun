//! 文档仓库与一次分析的产物。
//!
//! 语言服务器的状态只有一件事：**哪些文档开着、它们现在的文本是什么**。文本进来
//! 就立刻解析一遍，把 [`Analysis`]（词法、作用域索引、语法树）和文本文档一起
//! 存进 [`DocumentStore`]；之后所有请求都复用这份分析，直到下一次 `didChange`。
//!
//! 加这层缓存是因为请求频率远高于编辑频率：敲一个字符触发一次 `didChange`，但
//! 染色、补全、hover、诊断可能连着来四五次，每次都从头 `lalrpop` 一遍纯属浪费。
//!
//! 并发上 `tower-lsp` 会同时处理多个请求，所以仓库内部是 `RwLock`；对外只给
//! 「克隆一份快照」这一种接口——拿到的 [`Doc`] 全是 `Arc`，克隆很便宜，也不会
//! 在读的时候被写者卡住。

use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use lsp_types::{Diagnostic, DiagnosticSeverity, Url};

use crate::lsp::lexer::{self, Token};
use crate::lsp::symbols::{self, Index};
use crate::lsp::text::LineIndex;
use sun::ast;
use sun::semantics;

/// 语法/语义错误。诊断要用，光标功能也要知道「这份源码还没写完」。
#[derive(Debug, Clone)]
pub struct Issue {
    pub message: String,
    pub span: (usize, usize),
}

/// 一次分析的全部中间产物。
#[derive(Debug, Clone)]
pub struct Analysis {
    pub lines: LineIndex,
    pub toks: Vec<Token>,
    pub index: Index,
    pub block: Option<ast::BlockNode>,
    /// 解析失败时的那个错误（成功就是 `None`）
    pub issue: Option<Issue>,
}

/// 解析一份源码。**不会失败**：语法错就退化成「只有 token、没有语法树」。
pub fn analyze(src: &str) -> Analysis {
    let lines = LineIndex::new(src);
    let toks = lexer::scan(src);
    match ast::parse(src) {
        Ok(block) => {
            let index = symbols::build(src, &block);
            Analysis {
                lines,
                toks,
                index,
                block: Some(block),
                issue: None,
            }
        }
        Err(e) => {
            let e: semantics::Error = e.into();
            let span = e.span();
            Analysis {
                lines,
                toks,
                index: Index::default(),
                block: None,
                issue: Some(Issue {
                    message: e.message().to_string(),
                    span: (span.start as usize, span.end as usize),
                }),
            }
        }
    }
}

/// 诊断列表（空 = 没问题）。
///
/// 语法过了还不够，`break` 在循环外、`...` 不是最后一个形参这类错误只有降级层知道，
/// 所以再跑一遍 [`semantics::lower_with`]。它比解析便宜，而且只在这里跑——
/// 其它请求（补全、跳转……）不关心语义错误。
pub fn diagnostics(src: &str, analysis: &Analysis) -> Vec<Diagnostic> {
    if let Some(issue) = &analysis.issue {
        return vec![diagnostic(src, analysis, issue)];
    }
    match semantics::lower_with(src, &semantics::Options::default()) {
        Ok(_) => Vec::new(),
        Err(e) => {
            let span = e.span();
            let issue = Issue {
                message: e.message().to_string(),
                span: (span.start as usize, span.end as usize),
            };
            vec![diagnostic(src, analysis, &issue)]
        }
    }
}

fn diagnostic(src: &str, analysis: &Analysis, issue: &Issue) -> Diagnostic {
    Diagnostic {
        range: analysis.lines.range(src, issue.span),
        severity: Some(DiagnosticSeverity::ERROR),
        source: Some("sun".to_string()),
        message: issue.message.clone(),
        ..Default::default()
    }
}

/// 给「光标所在处」用的容错分析。
///
/// 补全几乎总是发生在**源码还没写完**的时候：`obj.`、半截 `let x = `、一行光秃秃的
/// `al`。这些都会让 LALRPOP 直接报错，而一旦没有语法树，作用域也就没了——用户
/// 反而在最需要补全的时候拿不到任何候选。
///
/// 解决办法是把「光标那行」和「语法错误那行」整行换成等长空格再解析一次：
/// 字节长度不变，所以所有 span 仍指回原文件；代价只是那两行上的声明暂时看不见
/// （正在敲的那行本来也没写完）。
///
/// 语法本来就过的话直接借用文档里那份，不重新解析。
pub fn for_cursor<'a>(src: &str, doc: &'a Analysis, at: usize) -> std::borrow::Cow<'a, Analysis> {
    if doc.issue.is_none() {
        return std::borrow::Cow::Borrowed(doc);
    }

    let lines = &doc.lines;
    let cursor_line = lines.position(src, at.min(src.len())).line;
    // 先只抹掉光标那行：大多数「正在敲」的状态这样就够了（`al`、`obj.`……）
    if let Some(masked) = masks_ok(src, lines, &[cursor_line]) {
        return std::borrow::Cow::Owned(relabel(doc, masked));
    }
    // 还不行就把语法错误那行也抹掉再试一次
    if let Some(issue) = &doc.issue {
        let error_line = lines.position(src, issue.span.0.min(src.len())).line;
        if error_line != cursor_line {
            if let Some(masked) = masks_ok(src, lines, &[cursor_line, error_line]) {
                return std::borrow::Cow::Owned(relabel(doc, masked));
            }
        }
    }
    std::borrow::Cow::Borrowed(doc)
}

/// 把若干整行换成等长空格后重新解析；成功就返回新的（带语法树的）分析。
fn masks_ok(src: &str, lines: &LineIndex, rows: &[u32]) -> Option<Analysis> {
    let mut masked = src.as_bytes().to_vec();
    for line in rows {
        mask_line(&mut masked, src, lines, *line);
    }
    // 掩码后仍是合法 UTF-8：只把整行换成了 ASCII 空格
    let masked = String::from_utf8(masked).ok()?;
    let block = ast::parse(&masked).ok()?;
    let index = symbols::build(&masked, &block);
    Some(Analysis {
        lines: lines.clone(),
        toks: lexer::scan(src),
        index,
        block: Some(block),
        issue: None,
    })
}

/// 掩码版分析：作用域和语法树用掩码结果，但对外保留原来的错误（诊断还要用）。
fn relabel(original: &Analysis, mut masked: Analysis) -> Analysis {
    masked.issue = original.issue.clone();
    masked
}

/// 把一整行（不含换行）替换成空格，长度不变。
fn mask_line(masked: &mut [u8], src: &str, lines: &LineIndex, line: u32) {
    let start = lines.line_start(line).min(src.len());
    let end = (start + lines.line_text(src, line).len()).min(masked.len());
    if start < end {
        masked[start..end].fill(b' ');
    }
}

/// 一份打开的文档，连同它在上一次编辑后的分析结果。
///
/// 全是 `Arc`：`didChange` 之后旧快照还能被正在跑的请求安全用着。
#[derive(Debug, Clone)]
pub struct Doc {
    pub text: Arc<str>,
    pub version: i32,
    pub analysis: Arc<Analysis>,
}

impl Doc {
    fn new(text: String, version: i32) -> Self {
        let analysis = Arc::new(analyze(&text));
        Doc {
            text: Arc::from(text),
            version,
            analysis,
        }
    }
}

/// 打开着的文档集合。
#[derive(Debug, Default)]
pub struct DocumentStore {
    docs: RwLock<HashMap<Url, Doc>>,
}

impl DocumentStore {
    /// 打开/覆盖一个文档，返回新建的分析快照。
    pub fn open(&self, uri: Url, text: String, version: i32) -> Doc {
        let doc = Doc::new(text, version);
        self.docs
            .write()
            .expect("文档表锁被毒化")
            .insert(uri, doc.clone());
        doc
    }

    /// 整份替换文本（`full` 同步）。文档没开过时按「打开」处理——
    /// 有些客户端会跳过 `didOpen`，容忍一下比报错好。
    pub fn change(&self, uri: &Url, text: String, version: i32) -> Doc {
        self.open(uri.clone(), text, version)
    }

    pub fn close(&self, uri: &Url) {
        self.docs.write().expect("文档表锁被毒化").remove(uri);
    }

    pub fn get(&self, uri: &Url) -> Option<Doc> {
        self.docs.read().expect("文档表锁被毒化").get(uri).cloned()
    }
}
