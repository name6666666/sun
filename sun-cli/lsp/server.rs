//! LSP 服务端：`tower_lsp::LanguageServer` 的实现。
//!
//! 传输、JSON-RPC 分帧、`Content-Length`、请求取消、`shutdown`/`exit` 的退出码、
//! 能力协商全部由 `tower-lsp` 负责——这里只写「收到 `CompletionParams` 之后干什么」。
//! 每个回调都瘦成三行：取文档 → 调 [`crate::lsp::features`] → 返回。
//!
//! 同步策略是 **full**（`TextDocumentSyncKind::FULL`）：每次 `didChange` 都给整份
//! 文本。Sun 源文件都很小，重解析比维护增量 diff 便宜得多，也不会出现「增量没
//! 对齐」这类最难查的 bug。

use std::borrow::Cow;
use std::path::PathBuf;
use std::sync::{Arc, RwLock};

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

use crate::lsp::analysis::{self, Analysis, Doc, DocumentStore};
use crate::lsp::features;
use crate::project::{MANIFEST_FILE, ModuleLayout, ModuleResolver};

/// 一个客户端连接的完整状态。
pub struct Backend {
    /// 用来主动发通知（诊断、日志）——就是那条「服务端 → 客户端」的通道。
    client: Client,
    docs: DocumentStore,
    /// 工作区根目录：没递解析器时，跨文件跳转按「当前文件目录 + 这里」猜。
    root: RwLock<Option<PathBuf>>,
    /// 跨文件模块解析规则。由起服务的人递进来（`sun lsp` 递的是
    /// [`crate::project::LiveRequirePath`]：它自己盯着 `project.sun`，改了当场重建），
    /// 和 `sun build` 用的是同一份规则，编辑器和编译器不会再各说各话。
    ///
    /// 这里只管**持有**：要不要跟着清单热更新是实现者的事，服务端不掺和。
    resolver: RwLock<Option<Arc<dyn ModuleResolver>>>,
}

impl Backend {
    /// 只有默认规则：从工作区根按「当前文件目录 → 工作区根」猜。
    pub fn new(client: Client) -> Self {
        Backend {
            client,
            docs: DocumentStore::default(),
            root: RwLock::new(None),
            resolver: RwLock::new(None),
        }
    }

    /// 带上工程自己的模块解析规则（`Arc` 因为要跨请求共享）。
    pub fn with_resolver(client: Client, resolver: Arc<dyn ModuleResolver>) -> Self {
        let backend = Backend::new(client);
        *backend.resolver.write().expect("解析规则锁被毒化") = Some(resolver);
        backend
    }

    fn root(&self) -> Option<PathBuf> {
        self.root.read().expect("根目录锁被毒化").clone()
    }

    /// 本次请求用的解析规则。
    ///
    /// 递进来的解析器优先；没有就按当前工作区根建一份默认的（`ModuleLayout`
    /// 只是几个 `PathBuf`，每次建一份的代价可以忽略，跳转本来就不是热路径）。
    fn resolver(&self) -> Arc<dyn ModuleResolver> {
        if let Some(resolver) = self.resolver.read().expect("解析规则锁被毒化").clone() {
            return resolver;
        }
        let mut layout = ModuleLayout::new();
        if let Some(root) = self.root() {
            layout = layout.with_workspace(root);
        }
        Arc::new(layout)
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
        *self.root.write().expect("根目录锁被毒化") = root.clone();

        // 工作区根也交给解析规则：清单缺失时它要靠根兜底（见 `LiveRequirePath`）。
        // 没递解析器就什么都不用做——`resolver()` 每次都会用刚存下的根现建一份。
        if let Some(root) = &root {
            let resolver = self.resolver.read().expect("解析规则锁被毒化").clone();
            if let Some(resolver) = resolver {
                resolver.set_root(root);
            }
        }

        Ok(InitializeResult {
            capabilities: capabilities(),
            server_info: Some(ServerInfo {
                // 二进制入口由 `sun lsp` 提供，名字写死比 `env!("CARGO_BIN_NAME")`
                // 稳：这个模块已经编进 lib，不再是 bin 的一部分。
                name: crate::lsp::SERVER_NAME.to_string(),
                version: Some(sun::VERSION.to_string()),
            }),
        })
    }

    async fn initialized(&self, _: InitializedParams) {
        self.client
            .log_message(MessageType::INFO, "Sun 语言服务已就绪")
            .await;
    }

    async fn shutdown(&self) -> Result<()> {
        Ok(())
    }

    async fn did_open(&self, params: DidOpenTextDocumentParams) {
        let item = params.text_document;
        let doc = self.docs.open(item.uri.clone(), item.text, item.version);
        if is_manifest_uri(&item.uri) {
            // Sun.toml 是 TOML，不是 Sun 源码：别拿 Sun 的解析器去染它、
            // 也别为它推诊断。清单的语义归构建系统管。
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
        let items = features::completion(
            &cursor.analysis(),
            &cursor.doc.text,
            cursor.at,
            Some(features::Imports {
                uri: &pos.text_document.uri,
                resolver: &*self.resolver(),
            }),
        );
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
            &*self.resolver(),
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

/// 这个 URI 是不是工程清单。
///
/// 只比文件名：清单永远是 `<工程根>/Sun.toml`，比扩展名更准，也不会把
/// 某个恰好叫 `foo.toml` 的无关文件卷进来。
fn is_manifest_uri(uri: &Url) -> bool {
    uri.path().rsplit('/').next() == Some(MANIFEST_FILE)
}

/// 起一个 stdio 服务（客户端直接拉起进程，从 stdin 读 JSON-RPC）。
///
/// 跨文件跳转用默认规则：当前文件目录 → 工作区根。正式的 `sun lsp` 走
/// [`run_stdio_with`]——它要带上跟着 `project.sun` 走的规则；这个口子留给
/// 过渡入口 `examples/lsp`、以及没有清单的场合。
#[allow(dead_code)]
pub async fn run_stdio() {
    serve(None).await;
}

/// 同 [`run_stdio`]，但用工程自己的模块解析规则。
///
/// 这是给 `sun lsp` 用的口子：构建系统读清单（`[modules] roots` / `pattern`）
/// 构造一个 [`ModuleResolver`]，这里原样交给服务端——**规则只有一份**，
/// 「编得过」和「点得进去」于是不可能不一致。
pub async fn run_stdio_with(resolver: Arc<dyn ModuleResolver>) {
    serve(Some(resolver)).await;
}

async fn serve(resolver: Option<Arc<dyn ModuleResolver>>) {
    let stdin = tokio::io::stdin();
    let stdout = tokio::io::stdout();
    let (service, socket) = LspService::new(move |client| match resolver {
        Some(resolver) => Backend::with_resolver(client, resolver),
        None => Backend::new(client),
    });
    Server::new(stdin, stdout, socket).serve(service).await;
}
