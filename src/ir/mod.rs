//! 此模块及子模块由AI负责
//! Sun → Lua 目标代码 IR。
//!
//! 设计要点：**每个节点只多带一个 [`Span`]**，其余什么都不用管。
//! 生成 Lua 时，[`Emitter`] 在进入/离开每个节点时记录当时的 Lua 行列位置，
//! 于是一次遍历同时产出「Lua 源码」和「Sun span ↔ Lua 位置」的映射表，
//! 不需要事后再解析一遍生成结果。
//!
//! ```ignore
//! let blk = Block::new(vec![
//!     Stmt::local(
//!         vec![LocalName::plain(Name::new("x", Span::new(4, 5)))],
//!         vec![Expr::int(1, Span::new(8, 9))],
//!         Span::new(0, 10),
//!     ),
//! ], Span::new(0, 10));
//!
//! let out = blk.to_lua();
//! assert_eq!(out.code, "local x = 1\n");
//! ```
//!
//! 括号由目标语言的优先级表自动补（见 [`emit`]），IR 里不需要 `Paren` 节点。

// 语义层还没接进来，先允许这些构造器暂时没人调用。
#![allow(dead_code, unused_imports)]

mod ast;
mod emit;
mod map;

pub use ast::*;
pub use emit::{generate, Emitter, Output};
pub use map::{Mapping, Seg, SourceIndex};

/// Sun 源文件里的字节区间（左闭右开）。
///
/// 直接对应 `ast::Node<T>.span` 的 `(usize, usize)`。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Span {
    pub start: u32,
    pub end: u32,
}

impl Span {
    /// 不知道来源时用它：生成出来的节点（比如 `continue` 展开的 label）可以留空。
    pub const DUMMY: Span = Span { start: 0, end: 0 };

    pub const fn new(start: usize, end: usize) -> Self {
        Span {
            start: start as u32,
            end: end as u32,
        }
    }

    pub const fn is_dummy(self) -> bool {
        self.end <= self.start
    }

    pub const fn len(self) -> u32 {
        self.end.saturating_sub(self.start)
    }

    pub const fn contains(self, byte: u32) -> bool {
        self.start <= byte && byte < self.end
    }
}

impl From<(usize, usize)> for Span {
    fn from(v: (usize, usize)) -> Self {
        Span::new(v.0, v.1)
    }
}

impl From<Span> for (usize, usize) {
    fn from(s: Span) -> Self {
        (s.start as usize, s.end as usize)
    }
}

#[cfg(test)]
mod tests;
