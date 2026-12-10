//! LSP 服务端：协议循环 + 各个请求的处理。
//!
//! 传输层是手写的（JSON-RPC over stdio，`Content-Length` 分帧）。没有引
//! `tower-lsp`/tokio：这是单客户端、请求都是纯计算的场景，同步循环足够，
//! 还省掉一整棵 async 依赖树。代价是协议字段要自己拼——所以这里只实现
//! 我们真正声明的能力，别的请求一律回 `Method not found`。
//!
//! 同步策略是 **full**（`change: 1`）：每次 `didChange` 都给整份文本。
//! Sun 源文件都很小，重解析比维护增量 diff 便宜得多，也不会出现「增量没对齐」
//! 这类最难查的 bug。

use std::collections::HashMap;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use sun::ast;
use crate::lexer::{self, Kind, Token};
use crate::symbols::{self, CompletionKind, Decl, DeclKind, Index};
use crate::text::{LineIndex, Pos};
use crate::tokens;
use sun::semantics;

// ---------------------------------------------------------------------------
// 文档与分析结果
// ---------------------------------------------------------------------------

pub struct Document {
    pub text: String,
    pub version: i64,
}

/// 一次分析的全部中间产物。请求进来就重算一份，不做缓存——
/// 缓存要处理 didChange 失效、跨文件失效，收益还抵不上这点解析时间。
pub struct Analysis {
    pub lines: LineIndex,
    pub toks: Vec<Token>,
    pub index: Index,
    pub block: Option<ast::BlockNode>,
    /// `(消息, span)`：语法错误优先，只是用来出诊断
    pub error: Option<(String, (usize, usize))>,
}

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
                error: None,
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
                error: Some((e.message().to_string(), (span.start as usize, span.end as usize))),
            }
        }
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
pub fn analyze_for(src: &str, at: usize) -> Analysis {
    let analysis = analyze(src);
    if analysis.error.is_none() {
        return analysis;
    }

    let lines = LineIndex::new(src);
    let cursor_line = lines.position(src, at.min(src.len())).line;
    // 先只抹掉光标那行：大多数「正在敲」的状态这样就够了（`al`、`obj.`……）
    if let Some(masked) = masks_ok(src, &lines, &[cursor_line]) {
        return relabel(analysis, masked);
    }
    // 还不行就把语法错误那行也抹掉再试一次
    if let Some((_, span)) = &analysis.error {
        let error_line = lines.position(src, span.0.min(src.len())).line;
        if error_line != cursor_line {
            if let Some(masked) = masks_ok(src, &lines, &[cursor_line, error_line]) {
                return relabel(analysis, masked);
            }
        }
    }
    analysis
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
        lines: LineIndex::new(src),
        toks: lexer::scan(src),
        index,
        block: Some(block),
        error: None,
    })
}

/// 掩码版分析：token 和语法树用掩码结果，但对外保留原来的语法错误（诊断还要用）。
fn relabel(mut original: Analysis, masked: Analysis) -> Analysis {
    original.index = masked.index;
    original.block = masked.block;
    original
}

/// 把一整行（不含换行）替换成空格，长度不变。
fn mask_line(masked: &mut [u8], src: &str, lines: &LineIndex, line: u32) {
    let start = lines.line_start(line).min(src.len());
    let end = (start + lines.line_text(src, line).len()).min(masked.len());
    if start < end {
        masked[start..end].fill(b' ');
    }
}

// ---------------------------------------------------------------------------
// 服务端状态
// ---------------------------------------------------------------------------

pub struct Server {
    docs: HashMap<String, Document>,
    root: Option<PathBuf>,
    /// 收到过 `shutdown`（决定 `exit` 的退出码）
    shutdown: bool,
}

impl Default for Server {
    fn default() -> Self {
        Server {
            docs: HashMap::new(),
            root: None,
            shutdown: false,
        }
    }
}

/// 跑 stdio 循环，返回进程退出码（协议要求：`exit` 前没 `shutdown` 就是 1）。
pub fn run() -> i32 {
    let stdin = io::stdin();
    let mut reader = io::BufReader::new(stdin.lock());
    let stdout = io::stdout();
    let mut writer = stdout.lock();
    let mut server = Server::default();

    loop {
        match read_message(&mut reader) {
            Ok(Some(msg)) => {
                let (exit, outgoing) = server.handle(msg);
                for msg in outgoing {
                    if write_message(&mut writer, &msg).is_err() {
                        return 1;
                    }
                }
                if exit {
                    return if server.shutdown { 0 } else { 1 };
                }
            }
            // 客户端关管道 = 结束
            Ok(None) => return if server.shutdown { 0 } else { 1 },
            Err(e) => {
                eprintln!("sun-lsp-server: 读消息失败：{e}");
                return 1;
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 分帧
// ---------------------------------------------------------------------------

fn read_message(reader: &mut impl BufRead) -> io::Result<Option<Value>> {
    let mut len: Option<usize> = None;
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line)?;
        if n == 0 {
            return Ok(None); // EOF
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            if len.is_some() {
                break;
            }
            continue; // 协议头之间的空行（不该有，容忍）
        }
        if let Some(value) = trimmed.strip_prefix("Content-Length:") {
            len = value.trim().parse::<usize>().ok();
        }
        // `Content-Type` 之类忽略
    }
    let len = len.ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "缺少 Content-Length"))?;
    let mut buf = vec![0u8; len];
    reader.read_exact(&mut buf)?;
    let value = serde_json::from_slice(&buf)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    Ok(Some(value))
}

fn write_message(writer: &mut impl Write, msg: &Value) -> io::Result<()> {
    let body = serde_json::to_vec(msg)?;
    write!(writer, "Content-Length: {}\r\n\r\n", body.len())?;
    writer.write_all(&body)?;
    writer.flush()
}

// ---------------------------------------------------------------------------
// 分发
// ---------------------------------------------------------------------------

impl Server {
    /// 处理一条消息，返回 `(是否退出, 要发出去的消息)`。
    pub fn handle(&mut self, msg: Value) -> (bool, Vec<Value>) {
        let id = msg.get("id").cloned();
        let method = msg
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let params = msg.get("params").cloned().unwrap_or(Value::Null);
        let mut out = Vec::new();

        if method == "exit" {
            return (true, out);
        }

        // 有 id 的是请求，必须回一个 result/error
        if let Some(id) = id {
            let result = match method.as_str() {
                "initialize" => Ok(self.initialize(&params)),
                "shutdown" => {
                    self.shutdown = true;
                    Ok(Value::Null)
                }
                "textDocument/completion" => self.completion(&params),
                "textDocument/definition" => self.definition(&params),
                "textDocument/references" => self.references(&params),
                "textDocument/prepareRename" => self.prepare_rename(&params),
                "textDocument/rename" => self.rename(&params),
                "textDocument/documentSymbol" => self.document_symbol(&params),
                "textDocument/hover" => self.hover(&params),
                "textDocument/semanticTokens/full" => self.semantic_tokens(&params),
                // 客户端可能会问一些我们没声明的能力，别报错吓人
                "initialized" | "$/cancelRequest" | "workspace/symbol" => Ok(Value::Null),
                other => Err(format!("不支持的方法：{other}")),
            };
            out.push(match result {
                Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
                Err(message) => json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": {"code": -32603, "message": message},
                }),
            });
            return (false, out);
        }

        match method.as_str() {
            "initialized" | "textDocument/didSave" | "$/cancelRequest" => {}
            "textDocument/didOpen" => out.extend(self.did_open(&params)),
            "textDocument/didChange" => out.extend(self.did_change(&params)),
            "textDocument/didClose" => out.extend(self.did_close(&params)),
            _ => {}
        }
        (false, out)
    }

    fn initialize(&mut self, params: &Value) -> Value {
        let root = params
            .get("rootUri")
            .and_then(Value::as_str)
            .and_then(uri_to_path)
            .or_else(|| {
                params
                    .get("rootPath")
                    .and_then(Value::as_str)
                    .map(PathBuf::from)
            })
            .or_else(|| {
                params
                    .get("workspaceFolders")
                    .and_then(Value::as_array)
                    .and_then(|folders| folders.first())
                    .and_then(|f| f.get("uri"))
                    .and_then(Value::as_str)
                    .and_then(uri_to_path)
            });
        self.root = root;

        json!({
            "capabilities": {
                // full 同步：change = 1
                "textDocumentSync": {"openClose": true, "change": 1, "save": false},
                "completionProvider": {"triggerCharacters": [".", ":"], "resolveProvider": false},
                "definitionProvider": true,
                "referencesProvider": true,
                "renameProvider": {"prepareProvider": true},
                "documentSymbolProvider": true,
                "hoverProvider": true,
                "semanticTokensProvider": {
                    "legend": {"tokenTypes": tokens::LEGEND, "tokenModifiers": []},
                    "full": true
                }
            },
            "serverInfo": {"name": "sun-lsp-server", "version": env!("CARGO_PKG_VERSION")}
        })
    }

    fn did_open(&mut self, params: &Value) -> Vec<Value> {
        let Some(uri) = params["textDocument"]["uri"].as_str() else {
            return Vec::new();
        };
        let text = params["textDocument"]["text"]
            .as_str()
            .unwrap_or("")
            .to_string();
        let version = params["textDocument"]["version"].as_i64().unwrap_or(0);
        self.docs.insert(uri.to_string(), Document { text, version });
        vec![self.diagnostics_message(uri)]
    }

    fn did_change(&mut self, params: &Value) -> Vec<Value> {
        let Some(uri) = params["textDocument"]["uri"].as_str().map(str::to_string) else {
            return Vec::new();
        };
        let version = params["textDocument"]["version"].as_i64().unwrap_or(0);
        // full 同步：只认最后一个 change 的完整文本
        let Some(text) = params["contentChanges"]
            .as_array()
            .and_then(|changes| changes.last())
            .and_then(|change| change.get("text"))
            .and_then(Value::as_str)
        else {
            return Vec::new();
        };
        let text = text.to_string();
        match self.docs.get_mut(&uri) {
            Some(doc) => {
                doc.text = text;
                doc.version = version;
            }
            None => {
                self.docs.insert(uri.clone(), Document { text, version });
            }
        }
        vec![self.diagnostics_message(&uri)]
    }

    fn did_close(&mut self, params: &Value) -> Vec<Value> {
        let Some(uri) = params["textDocument"]["uri"].as_str() else {
            return Vec::new();
        };
        self.docs.remove(uri);
        // 清掉诊断，否则关掉的文件还挂着一堆红点
        vec![json!({
            "jsonrpc": "2.0",
            "method": "textDocument/publishDiagnostics",
            "params": {"uri": uri, "diagnostics": []},
        })]
    }

    fn diagnostics_message(&self, uri: &str) -> Value {
        let mut diagnostics = Vec::new();
        if let Some(doc) = self.docs.get(uri) {
            let analysis = analyze(&doc.text);
            if let Some((message, span)) = &analysis.error {
                diagnostics.push(self.diagnostic(&analysis, &doc.text, message, *span));
            } else if let Err(e) = semantics::lower_with(&doc.text, &semantics::Options::default())
            {
                let span = e.span();
                diagnostics.push(self.diagnostic(
                    &analysis,
                    &doc.text,
                    e.message(),
                    (span.start as usize, span.end as usize),
                ));
            }
        }
        json!({
            "jsonrpc": "2.0",
            "method": "textDocument/publishDiagnostics",
            "params": {"uri": uri, "diagnostics": diagnostics},
        })
    }

    fn diagnostic(
        &self,
        analysis: &Analysis,
        src: &str,
        message: &str,
        span: (usize, usize),
    ) -> Value {
        json!({
            "range": range_json(&analysis.lines, src, span),
            "severity": 1,
            "source": "sun",
            "message": message,
        })
    }

    // -----------------------------------------------------------------------
    // 各请求
    // -----------------------------------------------------------------------

    fn semantic_tokens(&self, params: &Value) -> Result<Value, String> {
        let (doc, analysis) = self.locate(params)?;
        let data = tokens::build(&doc.text, &analysis.toks, &analysis.index, &analysis.lines);
        Ok(json!({ "data": data }))
    }

    fn completion(&self, params: &Value) -> Result<Value, String> {
        let (doc, analysis, at) = self.locate_at(params)?;
        let src = &doc.text;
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
            .map(|i| {
                toks[i].kind == Kind::Punct && matches!(toks[i].text(src), "." | ":")
            })
            .unwrap_or(false);

        let prefix: String = typing
            .map(|i| src[toks[i].span.0..at].to_string())
            .unwrap_or_default();

        let mut items: Vec<Value> = Vec::new();
        let mut seen: Vec<String> = Vec::new();
        let mut push = |label: &str, kind: u32, detail: &str| {
            if !label.starts_with(&prefix) || seen.iter().any(|s| s == label) {
                return;
            }
            seen.push(label.to_string());
            items.push(json!({
                "label": label,
                "kind": kind,
                "detail": detail,
            }));
        };

        if member {
            // 接收者：`self` / 类名 / 其它表达式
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
                let kind = match decl.kind {
                    DeclKind::Method => 2,
                    DeclKind::Property => 10,
                    _ => 20,
                };
                push(&decl.name, kind, &decl.detail());
            }
            return Ok(Value::Array(items));
        }

        for decl in index.visible(at) {
            if decl.implicit {
                continue;
            }
            push(
                &decl.name,
                completion_kind_of(decl.kind),
                &decl.detail(),
            );
        }
        for builtin in symbols::BUILTINS {
            push(
                builtin.name,
                match builtin.kind {
                    CompletionKind::Function => 3,
                    CompletionKind::Module => 9,
                    _ => 6,
                },
                builtin.detail,
            );
        }
        for keyword in lexer::KEYWORDS {
            push(keyword, 14, "关键字");
        }

        Ok(Value::Array(items))
    }

    fn definition(&self, params: &Value) -> Result<Value, String> {
        let (doc, analysis, at) = self.locate_at(params)?;
        let src = &doc.text;
        let Some(i) = lexer::ident_touching(&analysis.toks, at) else {
            return Ok(Value::Null);
        };
        let token = &analysis.toks[i];
        let name = token.text(src);
        let uri = uri_of(params);

        let decl = if lexer::after_dot(&analysis.toks, src, i) {
            analysis.index.resolve_member(name, token.span.0)
        } else {
            analysis.index.resolve(name, token.span.0)
        };
        let Some(decl) = decl else {
            return Ok(Value::Null);
        };

        // import 进来的名字：优先跳到那个文件里的定义
        if let Some(origin) = &decl.origin {
            if let Some(location) = self.module_location(&uri, origin, Some(name)) {
                return Ok(location);
            }
        }

        Ok(location_json(
            &uri,
            &analysis.lines,
            src,
            decl.name_span,
        ))
    }

    fn references(&self, params: &Value) -> Result<Value, String> {
        let (doc, analysis, at) = self.locate_at(params)?;
        let src = &doc.text;
        let Some(i) = lexer::ident_touching(&analysis.toks, at) else {
            return Ok(json!([]));
        };
        let name = analysis.toks[i].text(src);

        let decl = if lexer::after_dot(&analysis.toks, src, i) {
            analysis.index.resolve_member(name, analysis.toks[i].span.0)
        } else {
            analysis.index.resolve(name, analysis.toks[i].span.0)
        };
        let Some(decl) = decl else {
            return Ok(json!([]));
        };

        let uri = uri_of(params);
        let include_decl = params["context"]["includeDeclaration"]
            .as_bool()
            .unwrap_or(true);
        let spans = analysis
            .index
            .occurrences(decl, &analysis.toks, src)
            .into_iter()
            .filter(|span| include_decl || *span != decl.name_span);
        Ok(Value::Array(
            spans
                .map(|span| location_json(&uri, &analysis.lines, src, span))
                .collect(),
        ))
    }

    fn prepare_rename(&self, params: &Value) -> Result<Value, String> {
        let (doc, analysis, at) = self.locate_at(params)?;
        let src = &doc.text;
        let Some(i) = lexer::ident_touching(&analysis.toks, at) else {
            return Err("这里不是标识符，没法重命名".to_string());
        };
        let token = &analysis.toks[i];
        let name = token.text(src);

        let decl = if lexer::after_dot(&analysis.toks, src, i) {
            analysis.index.resolve_member(name, token.span.0)
        } else {
            analysis.index.resolve(name, token.span.0)
        };
        let Some(decl) = decl else {
            return Err(format!("`{name}` 没有对应的声明（可能是 Lua 全局），没法重命名"));
        };
        if decl.implicit {
            return Err("`self` 是方法体里隐式提供的参数，不能重命名".to_string());
        }

        Ok(json!({
            "range": range_json(&analysis.lines, src, decl.name_span),
            "placeholder": name,
        }))
    }

    fn rename(&self, params: &Value) -> Result<Value, String> {
        let (doc, analysis, at) = self.locate_at(params)?;
        let src = &doc.text;
        let new_name = params["newName"].as_str().unwrap_or("");
        if !is_valid_name(new_name) {
            return Err(format!("`{new_name}` 不是合法的 Sun 标识符"));
        }

        let Some(i) = lexer::ident_touching(&analysis.toks, at) else {
            return Err("这里不是标识符，没法重命名".to_string());
        };
        let token = &analysis.toks[i];
        let name = token.text(src);
        let decl = if lexer::after_dot(&analysis.toks, src, i) {
            analysis.index.resolve_member(name, token.span.0)
        } else {
            analysis.index.resolve(name, token.span.0)
        };
        let Some(decl) = decl else {
            return Err(format!("`{name}` 没有对应的声明（可能是 Lua 全局），没法重命名"));
        };
        if decl.implicit {
            return Err("`self` 是方法体里隐式提供的参数，不能重命名".to_string());
        }

        let uri = uri_of(params);
        let edits: Vec<Value> = analysis
            .index
            .occurrences(decl, &analysis.toks, src)
            .into_iter()
            .map(|span| {
                json!({
                    "range": range_json(&analysis.lines, src, span),
                    "newText": new_name,
                })
            })
            .collect();

        if edits.is_empty() {
            return Err(format!("没找到 `{name}` 的出现位置"));
        }
        Ok(json!({ "changes": { uri: edits } }))
    }

    fn document_symbol(&self, params: &Value) -> Result<Value, String> {
        let (doc, analysis) = self.locate(params)?;
        let Some(block) = &analysis.block else {
            return Ok(json!([]));
        };
        let uri = uri_of(params);
        let _ = &uri;
        let symbols = symbols::outline(block);
        Ok(Value::Array(
            symbols
                .iter()
                .map(|s| self.symbol_json(s, &analysis.lines, &doc.text))
                .collect(),
        ))
    }

    fn symbol_json(&self, symbol: &symbols::Symbol, lines: &LineIndex, src: &str) -> Value {
        let children: Vec<Value> = symbol
            .children
            .iter()
            .map(|child| self.symbol_json(child, lines, src))
            .collect();
        json!({
            "name": symbol.name,
            "kind": symbol_kind(symbol.kind),
            "range": range_json(lines, src, symbol.span),
            "selectionRange": range_json(lines, src, symbol.selection),
            "children": children,
        })
    }

    fn hover(&self, params: &Value) -> Result<Value, String> {
        let (doc, analysis, at) = self.locate_at(params)?;
        let src = &doc.text;
        let Some(i) = lexer::ident_touching(&analysis.toks, at) else {
            return Ok(Value::Null);
        };
        let token = &analysis.toks[i];
        let name = token.text(src);
        let decl = if lexer::after_dot(&analysis.toks, src, i) {
            analysis.index.resolve_member(name, token.span.0)
        } else {
            analysis.index.resolve(name, token.span.0)
        };
        let Some(decl) = decl else {
            return Ok(Value::Null);
        };

        let origin = match &decl.origin {
            Some(module) => format!("\n\n来自 `import {module}`"),
            None => String::new(),
        };
        let value = format!("```sun\n{}\n```{}", decl.detail(), origin);
        Ok(json!({
            "contents": {"kind": "markdown", "value": value},
            "range": range_json(&analysis.lines, src, token.span),
        }))
    }

    // -----------------------------------------------------------------------
    // 小工具
    // -----------------------------------------------------------------------

    /// 取出文档 + 分析结果。每个请求都重算，保证和当前文本一致。
    fn locate(&self, params: &Value) -> Result<(&Document, Analysis), String> {
        let uri = uri_of(params);
        let doc = self
            .docs
            .get(&uri)
            .ok_or_else(|| format!("文档没有打开：{uri}"))?;
        let analysis = analyze(&doc.text);
        Ok((doc, analysis))
    }

    /// 同 [`Server::locate`]，顺带算出光标偏移，并把分析换成容错版本。
    fn locate_at(&self, params: &Value) -> Result<(&Document, Analysis, usize), String> {
        let uri = uri_of(params);
        let doc = self
            .docs
            .get(&uri)
            .ok_or_else(|| format!("文档没有打开：{uri}"))?;
        let lines = LineIndex::new(&doc.text);
        let at = self.offset(params, &doc.text, &lines)?;
        let analysis = analyze_for(&doc.text, at);
        Ok((doc, analysis, at))
    }

    fn offset(&self, params: &Value, src: &str, lines: &LineIndex) -> Result<usize, String> {
        let pos = Pos::new(
            params["position"]["line"].as_u64().unwrap_or(0) as u32,
            params["position"]["character"].as_u64().unwrap_or(0) as u32,
        );
        Ok(lines.offset(src, pos))
    }

    /// `import` 的名字 → 那个文件里的位置。
    ///
    /// 模块名按 Lua 的 `require` 习惯映射成路径（`a.b` → `a/b.sun`），相对当前
    /// 文件所在目录找；找不到再试工作区根目录。**只认单文件内的顶层声明**——
    /// 跨文件的成员/嵌套作用域要等类型系统。
    fn module_location(&self, uri: &str, module: &str, name: Option<&str>) -> Option<Value> {
        let base = uri_to_path(uri).and_then(|p| p.parent().map(Path::to_path_buf));
        let candidates = module_candidates(module);
        let mut roots: Vec<PathBuf> = Vec::new();
        if let Some(base) = base {
            roots.push(base);
        }
        if let Some(root) = &self.root {
            roots.push(root.clone());
        }

        for root in roots {
            for rel in &candidates {
                let path = root.join(rel);
                let Ok(text) = std::fs::read_to_string(&path) else {
                    continue;
                };
                let target_uri = path_to_uri(&path);
                let analysis = analyze(&text);
                let span = match name {
                    // 模块别名本身：跳到文件开头
                    None => Some((0, 0)),
                    Some(name) => analysis
                        .index
                        .decls
                        .iter()
                        .find(|d| d.name == name && d.scope.0 == 0)
                        .map(|d| d.name_span),
                };
                if let Some(span) = span {
                    return Some(location_json(&target_uri, &analysis.lines, &text, span));
                }
            }
        }
        None
    }
}

// ---------------------------------------------------------------------------
// JSON / 路径小工具
// ---------------------------------------------------------------------------

fn uri_of(params: &Value) -> String {
    params["textDocument"]["uri"]
        .as_str()
        .unwrap_or("")
        .to_string()
}

fn range_json(lines: &LineIndex, src: &str, span: (usize, usize)) -> Value {
    let (start, end) = lines.range(src, span);
    json!({
        "start": {"line": start.line, "character": start.character},
        "end": {"line": end.line, "character": end.character},
    })
}

fn location_json(uri: &str, lines: &LineIndex, src: &str, span: (usize, usize)) -> Value {
    json!({ "uri": uri, "range": range_json(lines, src, span) })
}

fn completion_kind_of(kind: DeclKind) -> u32 {
    match kind {
        DeclKind::Function => 3,
        DeclKind::Method => 2,
        DeclKind::Variable | DeclKind::Constant => 6,
        DeclKind::Parameter => 6,
        DeclKind::Class => 7,
        DeclKind::Enum => 13,
        DeclKind::EnumMember => 20,
        DeclKind::Property => 10,
        DeclKind::Module => 9,
        DeclKind::Label => 6,
    }
}

fn symbol_kind(kind: DeclKind) -> u32 {
    match kind {
        DeclKind::Function => 12,
        DeclKind::Method => 6,
        DeclKind::Variable | DeclKind::Parameter | DeclKind::Label => 13,
        DeclKind::Constant => 14,
        DeclKind::Class => 5,
        DeclKind::Enum => 10,
        DeclKind::EnumMember => 22,
        DeclKind::Property => 7,
        DeclKind::Module => 2,
    }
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

/// `a.b` → `a/b.sun`；同时给出「整个名字当文件名」的备选。
fn module_candidates(module: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut rel = PathBuf::new();
    let mut first = true;
    for part in module.split('.') {
        if part.is_empty() {
            continue;
        }
        if !first {
            rel.push("");
        } else {
            first = false;
        }
        rel.push(part);
    }
    if !rel.as_os_str().is_empty() {
        out.push(rel.with_extension("sun"));
        out.push(rel.with_extension("lua"));
    }
    out
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = &s[i + 1..i + 3];
            if let Ok(byte) = u8::from_str_radix(hex, 16) {
                out.push(byte);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        let keep = b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~' | b'/' | b':');
        if keep {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// `file://` URI → 本地路径。Windows 上要把 `/C:/x` 还原成 `C:/x`。
pub(crate) fn uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    // file:///C:/x → rest = /C:/x；file://host/share → 不处理（本地用不到）
    let decoded = percent_decode(rest);
    let trimmed = if cfg!(windows) {
        let bytes = decoded.as_bytes();
        if bytes.len() >= 3 && bytes[0] == b'/' && bytes[2] == b':' {
            &decoded[1..]
        } else {
            decoded.as_str()
        }
    } else {
        decoded.as_str()
    };
    Some(PathBuf::from(trimmed.replace('\\', "/")))
}

pub(crate) fn path_to_uri(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    let text = if text.starts_with('/') {
        text
    } else {
        format!("/{text}")
    };
    format!("file://{}", percent_encode(&text))
}
