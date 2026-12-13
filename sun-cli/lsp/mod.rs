//! 此模块及其子模块由AI负责
//! Sun 语言的语言服务器。
//!
//! 传输层用 [`tower_lsp`]（JSON-RPC 分帧、请求取消、能力协商、退出码都是它的活）。
//! 这是 **`sun` 二进制的一部分**，单独的进程都起不来：入口只有一个，
//! 由 CLI 的 `sun lsp` 子命令调 [`run_stdio`] / [`run_stdio_with`]。
//!
//! 客户端（VSCode、Neovim、Helix…）要的就是「一个进程 + stdio」：
//!
//! ```text
//! sun lsp                   # 从 stdin 读 JSON-RPC，往 stdout 写
//! ```
//!
//! CLI 还没重写完时，用同一份代码的过渡入口：
//!
//! ```text
//! cargo run --example lsp
//! ```
//!
//! 现在提供的能力（类型提示还没做）：
//!
//! * **染色** `textDocument/semanticTokens/full`：关键字、字符串/模板、注释、
//!   数字，以及每个标识符是变量 / 形参 / 函数 / 类 / 成员；
//! * **补全** `textDocument/completion`：作用域内可见的名字、类成员（`.` / `:`
//!   之后）、关键字、Lua 标准库；`import` 进来的东西还会去**目标文件**取候选
//!   （谁的导出表见 [`crate::lsp::imports`]）；
//! * **跳转** `textDocument/definition`：局部变量、形参、类/枚举、成员，以及
//!   跨文件的 `import`（规则由 [`crate::project::ModuleResolver`] 决定——
//!   `project.sun` 的 `requirePaths`，也就是 Lua 的 `package.path`）。规则是
//!   **跟着清单走的**：清单改了下一次请求就生效，不用重启服务器
//!   （见 [`crate::project::LiveRequirePath`]）；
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

// `run_stdio` 只剩过渡入口 `examples/lsp` 在用：正式的 `sun lsp` 一律走
// `run_stdio_with`（它要带上跟着清单走的解析规则）。
#[allow(unused_imports)]
pub use server::{run_stdio, run_stdio_with};

/// 服务端自报的名字（`initialize` 的 `serverInfo.name`）。
pub const SERVER_NAME: &str = "sun";
