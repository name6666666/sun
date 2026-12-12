//! 语言服务器的过渡入口：`cargo run --example lsp`。
//!
//! 正式入口是 `sun lsp`（CLI 正在重写）。在那之前，用这个 example 起同一个
//! 服务，编辑器与探针脚本都能直接指过来：
//!
//! ```text
//! cargo build --example lsp
//! # 之后把编辑器指向 target/debug/examples/lsp（Windows 上带 .exe）
//! ```
//!
//! example 是**独立 crate**，看不见 `sun-cli/main.rs` 的私有模块，所以下面用
//! `#[path]` 把那几个源文件按同名模块挂进本 crate。这样 `lsp/` 里写的
//! `crate::project::…` / `crate::lsp::…` 原样成立，一份代码两处编译，
//! **不需要为过渡期分叉**。代价只是 example 会再编一遍那几十个文件。
//!
//! 过渡期还可以给它一点工程信息，省得等清单解析：
//!
//! ```text
//! SUN_WORKSPACE=. SUN_MODULE_ROOTS=src,lib cargo run --example lsp
//! ```
//!
//! * `SUN_WORKSPACE`：工作区根，默认当前目录；
//! * `SUN_MODULE_ROOTS`：源码根列表，`,` 或 `;` 分隔（**不要**用 `:`——
//!   Windows 盘符里全是冒号）。给了就直接当 `[modules] roots` 用。
//!
//! 这两个环境变量是权宜之计，不是协议：清单的正式解析归构建系统。

#[path = "../sun-cli/project.rs"]
#[allow(dead_code)]
mod project;

#[path = "../sun-cli/lsp/mod.rs"]
mod lsp;

use std::path::PathBuf;
use std::sync::Arc;

use crate::lsp::{run_stdio, run_stdio_with};
use crate::project::{ModuleLayout, ModuleResolver};

#[tokio::main]
async fn main() {
    match layout_from_env() {
        Some(layout) => run_stdio_with(Arc::new(layout) as Arc<dyn ModuleResolver>).await,
        None => run_stdio().await,
    }
}

/// 环境变量给了源码根才建规则；什么都没给就返回 `None`，走默认的
/// 「当前文件目录 → 工作区根」猜法。
fn layout_from_env() -> Option<ModuleLayout> {
    let roots = std::env::var("SUN_MODULE_ROOTS").ok()?;
    let workspace = std::env::var_os("SUN_WORKSPACE")
        .map(PathBuf::from)
        .or_else(|| std::env::current_dir().ok());

    let mut layout = ModuleLayout::new();
    if let Some(workspace) = workspace {
        layout = layout.with_workspace(workspace);
    }
    let mut added = false;
    for root in roots.split([',', ';']) {
        let root = root.trim();
        if !root.is_empty() {
            layout = layout.with_root(root);
            added = true;
        }
    }
    added.then_some(layout)
}
