//! 此模块（不包含子模块）由AI负责
//! `sun-lsp-server`：Sun 语言的语言服务器。
//!
//! 传输层用 [`tower_lsp`]（JSON-RPC 分帧、请求取消、能力协商、退出码都是它的活），
//! 客户端（VSCode、Neovim、Helix…）直接拉起这个可执行文件：
//!
//! ```text
//! sun-lsp-server            # 从 stdin 读 JSON-RPC，往 stdout 写
//! ```
//!
//! 现在提供的能力（类型提示还没做）：
//!
//! * **染色** `textDocument/semanticTokens/full`：关键字、字符串/模板、注释、
//!   数字，以及每个标识符是变量 / 形参 / 函数 / 类 / 成员；
//! * **补全** `textDocument/completion`：作用域内可见的名字、类成员（`.` / `:`
//!   之后）、关键字、Lua 标准库；
//! * **跳转** `textDocument/definition`：局部变量、形参、类/枚举、成员，以及
//!   跨文件的 `import`（按 `a.b` → `a/b.sun` 找）；
//! * **重构** `textDocument/rename` + `prepareRename`：按作用域改，同名遮蔽的
//!   变量不会被误改；`textDocument/references` 顺带给了；
//! * 诊断（`publishDiagnostics`）、大纲（`documentSymbol`）、hover。
//!
//! 模块划分：
//!
//! * `text` 位置换算（UTF-16 列号 ↔ 字节偏移）；
//! * `lexer` 容错词法（畸形源码也能扫完）；
//! * `symbols` 符号与作用域；
//! * `tokens` 语义高亮；
//! * `analysis` 文档仓库 + 一次分析的产物；
//! * `features` 各个请求的实现（纯函数，不碰协议）；
//! * `imports` 跨文件模块解析；
//! * `server` 协议层（`tower_lsp::LanguageServer`）。

mod analysis;
mod docs;
mod features;
mod imports;
mod lexer;
mod server;
mod symbols;
mod text;
mod tokens;

#[cfg(test)]
mod tests;

#[tokio::main]
async fn main() {
    server::run().await;
}
