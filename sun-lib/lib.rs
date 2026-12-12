//! Sun 源码 → Lua 代码。
//!
//! 这个库**只管一件事**：把 Sun 源码降级成能跑的 Lua。构建系统、命令行、
//! 语言服务器都在 `sun-cli/`（同一个二进制包里），不在这里——它们要的东西
//! 这里一个都不认识（不读 `Sun.toml`、不碰 stdio、不认 JSON-RPC）。
//!
//! 分层只有四层，从上到下：
//!
//! * [`semantics`] —— 语义层：Sun 语法树 → IR，顺带报全部的编译错误；
//! * [`ir`] —— IR → Lua 文本 + 位置映射表（`_SunArray` 等运行时也从这里注入）；
//! * [`ast`] —— 语法树；
//! * [`solve_str`] —— 词法（LALRPOP 语法在 `sun-lib/parser.lalrpop`）。
//!
//! 依赖方向单向：上层调下层，下层不认识上层。
//!
//! ```no_run
//! let out = sun::semantics::emit("let x = 1;\n", "main.sun").unwrap();
//! println!("{}", out.code);
//! ```

pub mod ast;
pub mod ir;
pub mod semantics;
pub mod solve_str;

/// crate 版本（`0.1.0`）。写进构建指纹和 `serverInfo.version` 用。
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
