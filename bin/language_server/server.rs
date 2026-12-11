//! LSP 服务端：`tower_lsp::LanguageServer` 的实现。
//!
//! 传输、JSON-RPC 分帧、`Content-Length`、请求取消、`shutdown`/`exit` 的退出码、
//! 能力协商全部由 `tower-lsp` 负责——这里只写「收到 `CompletionParams` 之后干什么」。
//! 每个回调都瘦成三行：取文档 → 调 [`crate::features`] → 返回。
//!
//! 同步策略是 **full**（`TextDocumentSyncKind::FULL`）：每次 `didChange` 都给整份
//! 文本。Sun 源文件都很小，重解析比维护增量 diff 便宜得多，也不会出现「增量没
//! 对齐」这类最难查的 bug。

use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::sync::RwLock;

use lsp_types::{
    CompletionOptions, CompletionParams, CompletionResponse, DidChangeTextDocumentParams,
    DidCloseTextDocumentParams, DidOpenTextDocumentParams, DocumentSymbolParams,
    DocumentSymbolResponse, GotoDefinitionParams, GotoDefinitionResponse, Hover, HoverParams,
    HoverProviderCapability, InitializeParams, InitializeResult, InitializedParams, Location,
    MessageType, OneOf, Position, PrepareRenameResponse, ReferenceParams, RenameOptions,
    RenameParams, SemanticTokensFullOptions, SemanticTokensOptions, SemanticTokensParams,
    SemanticTokensResult, SemanticTokensServerCapabilities, ServerCapabilities, ServerInfo,
    TextDocumentPositionParams, TextDocumentSyncCapability, TextDocumentSyncKind,
    TextDocumentSyncOptions, TextDocumentSyncSaveOptions, Url, WorkDoneProgressOptions,
    WorkspaceEdit,
};
use tower_lsp::jsonrpc::{Error, Result};
use tower_lsp::{Client, LanguageServer, LspService, Server, async_trait};

use crate::analysis::{self, Analysis, Doc, DocumentStore};
use crate::features;
use sun::manifest::{Manifest, FILE_NAME};

/// 一个客户端连接的完整状态。
pub struct Backend {
    /// 用来主动发通知（诊断、日志）——就是那条「服务端 → 客户端」的通道。
    client: Client,
    docs: DocumentStore,
    /// 工作区根目录：没有 `Sun.toml` 时，跨文件跳转退到这里再找一遍。
    root: RwLock<Option<PathBuf>>,
    /// 工作区的 `Sun.toml`。有它时 `import` 的解析规则完全听它的——
    /// 和 `sun build` 读的是同一份，编辑器和编译器不会再各说各话。
    manifest: RwLock<Option<Manifest>>,
}

impl Backend {
    pub fn new(client: Client) -> Self {
        Backend {
            client,
            docs: DocumentStore::default(),
            root: RwLock::new(None),
            manifest: RwLock::new(None),
        }
    }

    fn root(&self) -> Option<PathBuf> {
        self.root.read().expect("根目录锁被毒化").clone()
    }

    fn manifest(&self) -> Option<Manifest> {
        self.manifest.read().expect("清单锁被毒化").clone()
    }

    /// 从 `dir` 向上找 `Sun.toml` 并读进来。读坏了就当没有：语言服务器不该因为
    /// 一份清单写错就整体失灵，`sun build` 会给出正经的报错。
    fn reload_manifest(&self, dir: &Path) {
        let loaded = Manifest::find(dir).and_then(|path| Manifest::load(&path).ok());
        *self.manifest.write().expect("清单锁被毒化") = loaded;
    }

    /// 取文档，并把光标所在的字节偏移算出来。
    fn doc_at(&self, uri: &Url, position: Position) -> Option<Cursor> {
        let doc = self.docs.get(uri)?;
        let at = doc.analysis.lines.offset(&doc.text, position);
        Some(Cursor { doc, at })
    }

    async fn publish(&self, uri: Url, doc: &Doc) {
        let diagnostics = analysis::diagnostics(&doc.text, &doc.analysis);
        self.client
            .publish_diagnostics(uri, diagnostics, Some(doc.version))
            .await;
    }
}

/// 一份文档 + 光标偏移。分析结果按需取（语法没坏就借文档里那份，不复制）。
struct Cursor {
    doc: Doc,
    at: usize,
}

impl Cursor {
    /// 光标处可用的分析：源码还没写完时，用「抹掉那一行」的容错版本。
    fn analysis(&self) -> Cow<'_, Analysis> {
        analysis::for_cursor(&self.doc.text, &self.doc.analysis, self.at)
    }
}

/// 服务端声明的能力。抽出来是为了能单测——`initialize` 只是包一层 `server_info`。
pub fn capabilities() -> ServerCapabilities {
    ServerCapabilities {
        text_document_sync: Some(TextDocumentSyncCapability::Options(
            TextDocumentSyncOptions {
                open_close: Some(true),
                change: Some(TextDocumentSyncKind::FULL),
                save: Some(TextDocumentSyncSaveOptions::Supported(false)),
                ..Default::default()
            },
        )),
        completion_provider: Some(CompletionOptions {
            trigger_characters: Some(vec![".".to_string(), ":".to_string()]),
            resolve_provider: Some(false),
            ..Default::default()
        }),
        definition_provider: Some(OneOf::Left(true)),
        references_provider: Some(OneOf::Left(true)),
        rename_provider: Some(OneOf::Right(RenameOptions {
            prepare_provider: Some(true),
            work_done_progress_options: WorkDoneProgressOptions::default(),
        })),
        document_symbol_provider: Some(OneOf::Left(true)),
        hover_provider: Some(HoverProviderCapability::Simple(true)),
        semantic_tokens_provider: Some(SemanticTokensServerCapabilities::SemanticTokensOptions(
            SemanticTokensOptions {
                work_done_progress_options: WorkDoneProgressOptions::default(),
                legend: features::legend(),
                range: Some(false),
                full: Some(SemanticTokensFullOptions::Bool(true)),
            },
        )),
        ..Default::default()
    }
}

#[async_trait]
impl LanguageServer for Backend {
    async fn initialize(&self, params: InitializeParams) -> Result<InitializeResult> {
        // `root_uri` 在 3.16 之后被 `workspace_folders` 取代，两个都认
        #[allow(deprecated)]
        let root = params
            .root_uri
            .as_ref()
            .and_then(|uri| uri.to_file_path().ok())
            .or_else(|| {
                params
                    .workspace_folders
                    .as_ref()
                    .and_then(|folders| folders.first())
                    .and_then(|folder| folder.uri.to_file_path().ok())
            });
        if let Some(dir) = &root {
            self.reload_manifest(dir);
        }
        *self.root.write().expect("根目录锁被毒化") = root;

        Ok(InitializeResult {
            capabilities: capabilities(),
            server_info: Some(ServerInfo {
                name: env!("CARGO_BIN_NAME").to_string(),
                version: Some(env!("CARGO_PKG_VERSION").to_string()),
            }),
        })
    }

    async fn initialized(&self, _: InitializedParams) {
        self.client
            .log_message(MessageType::INFO, "sun-lsp-server 已就绪")
            .await;
    }

    async fn shutdown(&self) -> Result<()> {
        Ok(())
    }

    async fn did_open(&self, params: DidOpenTextDocumentParams) {
        let item = params.text_document;
        let doc = self.docs.open(item.uri.clone(), item.text, item.version);
        if is_manifest_uri(&item.uri) {
            // 刚打开/刚改了 Sun.toml → 立刻重读，后面的跳转马上按新规则走
            if let Ok(path) = item.uri.to_file_path() {
                if let Some(dir) = path.parent() {
                    self.reload_manifest(dir);
                }
            }
            return;
        }
        self.publish(item.uri, &doc).await;
    }

    async fn did_change(&self, params: DidChangeTextDocumentParams) {
        let uri = params.text_document.uri;
        let version = params.text_document.version;
        // full 同步：只认最后一个 change 的完整文本
        let Some(change) = params.content_changes.into_iter().last() else {
            return;
        };
        let doc = self.docs.change(&uri, change.text, version);
        if is_manifest_uri(&uri) {
            if let Ok(path) = uri.to_file_path() {
                if let Some(dir) = path.parent() {
                    self.reload_manifest(dir);
                }
            }
            return;
        }
        self.publish(uri, &doc).await;
    }

    async fn did_close(&self, params: DidCloseTextDocumentParams) {
        let uri = params.text_document.uri;
        self.docs.close(&uri);
        // 清掉诊断，否则关掉的文件还挂着一堆红点
        self.client.publish_diagnostics(uri, Vec::new(), None).await;
    }

    async fn completion(&self, params: CompletionParams) -> Result<Option<CompletionResponse>> {
        let pos = params.text_document_position;
        let Some(cursor) = self.doc_at(&pos.text_document.uri, pos.position) else {
            return Ok(None);
        };
        // Sun.toml 不是 Sun 源码：键名和取值都是本编译器定义的，只能由这里补。
        if is_manifest_uri(&pos.text_document.uri) {
            let items = features::toml_completion(&cursor.doc.text, cursor.at);
            return Ok(Some(CompletionResponse::Array(items)));
        }
        let items = features::completion(&cursor.analysis(), &cursor.doc.text, cursor.at);
        Ok(Some(CompletionResponse::Array(items)))
    }

    async fn goto_definition(
        &self,
        params: GotoDefinitionParams,
    ) -> Result<Option<GotoDefinitionResponse>> {
        let pos = params.text_document_position_params;
        let Some(cursor) = self.doc_at(&pos.text_document.uri, pos.position) else {
            return Ok(None);
        };
        Ok(features::definition(
            &cursor.analysis(),
            &cursor.doc.text,
            cursor.at,
            &pos.text_document.uri,
            self.root().as_deref(),
            self.manifest().as_ref(),
        ))
    }

    async fn references(&self, params: ReferenceParams) -> Result<Option<Vec<Location>>> {
        let pos = params.text_document_position;
        let Some(cursor) = self.doc_at(&pos.text_document.uri, pos.position) else {
            return Ok(None);
        };
        Ok(Some(features::references(
            &cursor.analysis(),
            &cursor.doc.text,
            cursor.at,
            &pos.text_document.uri,
            params.context.include_declaration,
        )))
    }

    async fn prepare_rename(
        &self,
        params: TextDocumentPositionParams,
    ) -> Result<Option<PrepareRenameResponse>> {
        let Some(cursor) = self.doc_at(&params.text_document.uri, params.position) else {
            return Ok(None);
        };
        // InvalidParams：客户端会把 message 原样弹给用户（「这里没法重命名」）
        features::prepare_rename(&cursor.analysis(), &cursor.doc.text, cursor.at)
            .map(Some)
            .map_err(Error::invalid_params)
    }

    async fn rename(&self, params: RenameParams) -> Result<Option<WorkspaceEdit>> {
        let pos = params.text_document_position;
        let Some(cursor) = self.doc_at(&pos.text_document.uri, pos.position) else {
            return Ok(None);
        };
        features::rename(
            &cursor.analysis(),
            &cursor.doc.text,
            cursor.at,
            &params.new_name,
            &pos.text_document.uri,
        )
        .map(Some)
        .map_err(Error::invalid_params)
    }

    async fn document_symbol(
        &self,
        params: DocumentSymbolParams,
    ) -> Result<Option<DocumentSymbolResponse>> {
        let Some(doc) = self.docs.get(&params.text_document.uri) else {
            return Ok(None);
        };
        let symbols = features::document_symbols(&doc.analysis, &doc.text);
        Ok(Some(DocumentSymbolResponse::Nested(symbols)))
    }

    async fn hover(&self, params: HoverParams) -> Result<Option<Hover>> {
        let pos = params.text_document_position_params;
        let Some(cursor) = self.doc_at(&pos.text_document.uri, pos.position) else {
            return Ok(None);
        };
        Ok(features::hover(
            &cursor.analysis(),
            &cursor.doc.text,
            cursor.at,
        ))
    }

    async fn semantic_tokens_full(
        &self,
        params: SemanticTokensParams,
    ) -> Result<Option<SemanticTokensResult>> {
        let Some(doc) = self.docs.get(&params.text_document.uri) else {
            return Ok(None);
        };
        let tokens = features::semantic_tokens(&doc.analysis, &doc.text);
        Ok(Some(SemanticTokensResult::Tokens(tokens)))
    }
}

/// 这个 URI 是不是 `Sun.toml`。
///
/// 只比文件名：清单永远是 `<工程根>/Sun.toml`，比扩展名更准，也不会把
/// 某个恰好叫 `foo.toml` 的无关文件卷进来。
fn is_manifest_uri(uri: &Url) -> bool {
    uri.path().rsplit('/').next() == Some(FILE_NAME)
}

/// 起一个 stdio 服务（`main` 只调这个）。
pub async fn run() {
    let stdin = tokio::io::stdin();
    let stdout = tokio::io::stdout();
    let (service, socket) = LspService::new(Backend::new);
    Server::new(stdin, stdout, socket).serve(service).await;
}
