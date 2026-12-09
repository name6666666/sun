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

// ---------------------------------------------------------------------------
// Lua 关键字改名
// ---------------------------------------------------------------------------

/// 把和 Lua 关键字重名的**变量类**名字改成 `{prefix}kw_<原名>`。
///
/// Sun 允许 `let end = 1;`、`catch local`、`import a.b as then;`——这些在 Sun 里
/// 都是普通标识符，照搬就是非法的 `local end = 1`。只改「声明/引用」这一侧：
///
/// * 字段名（`obj.end`、`{end = 1}`）**不改**——它的键就是字符串 `"end"`，
///   由 [`emit`] 的 `is_dot_key` 自动写成 `obj["end"]` / `["end"] = 1`；
/// * 方法名同理（`obj:end()` 走 `obj["end"](obj)`）。
///
/// `prefix` 是源码里没出现过的内部前缀（见 [`crate::semantics`]），所以
/// `{prefix}kw_end` 不可能和用户自己的任何标识符重名。
pub fn rename_lua_keywords(block: &mut Block, prefix: &str) {
    kw_block(block, prefix);
}

fn kw_name(name: &mut Name, p: &str) {
    if is_lua_keyword(&name.text) {
        name.text = format!("{}kw_{}", p, name.text);
    }
}

fn kw_block(b: &mut Block, p: &str) {
    for s in &mut b.stmts {
        kw_stmt(s, p);
    }
}

fn kw_stmt(s: &mut Stmt, p: &str) {
    match &mut s.kind {
        StmtKind::Local { names, values } => {
            for n in names {
                kw_name(&mut n.name, p);
            }
            for v in values {
                kw_expr(v, p);
            }
        }
        StmtKind::Assign { targets, values } => {
            for t in targets {
                kw_expr(t, p);
            }
            for v in values {
                kw_expr(v, p);
            }
        }
        StmtKind::Call(e) => kw_expr(e, p),
        StmtKind::Do(b) => kw_block(b, p),
        StmtKind::While { cond, body } => {
            kw_expr(cond, p);
            kw_block(body, p);
        }
        StmtKind::Repeat { body, cond } => {
            kw_block(body, p);
            kw_expr(cond, p);
        }
        StmtKind::If { arms, else_block } => {
            for arm in arms {
                kw_expr(&mut arm.cond, p);
                kw_block(&mut arm.body, p);
            }
            if let Some(b) = else_block {
                kw_block(b, p);
            }
        }
        StmtKind::NumericFor {
            var,
            start,
            limit,
            step,
            body,
        } => {
            kw_name(var, p);
            kw_expr(start, p);
            kw_expr(limit, p);
            if let Some(s) = step {
                kw_expr(s, p);
            }
            kw_block(body, p);
        }
        StmtKind::GenericFor {
            names,
            exprs,
            body,
        } => {
            for n in names {
                kw_name(n, p);
            }
            for e in exprs {
                kw_expr(e, p);
            }
            kw_block(body, p);
        }
        StmtKind::FunctionDecl { name, body } => {
            // `function a.b:c()` 里的 `a` 是变量，`b` / `c` 是字段
            kw_name(&mut name.base, p);
            kw_func_body(body, p);
        }
        StmtKind::LocalFunction { name, body } => {
            kw_name(name, p);
            kw_func_body(body, p);
        }
        StmtKind::Return(values) => {
            for v in values {
                kw_expr(v, p);
            }
        }
        StmtKind::Goto(n) | StmtKind::Label(n) => kw_name(n, p),
        StmtKind::Break => {}
    }
}

fn kw_expr(e: &mut Expr, p: &str) {
    match &mut e.kind {
        ExprKind::Name(n) => {
            if is_lua_keyword(n) {
                *n = format!("{}kw_{}", p, n);
            }
        }
        ExprKind::Index { obj, key } => {
            kw_expr(obj, p);
            kw_expr(key, p);
        }
        ExprKind::Call { func, args } => {
            kw_expr(func, p);
            kw_args(args, p);
        }
        // 方法名是字段，不改
        ExprKind::Method { obj, args, .. } => {
            kw_expr(obj, p);
            kw_args(args, p);
        }
        ExprKind::Bin { lhs, rhs, .. } => {
            kw_expr(lhs, p);
            kw_expr(rhs, p);
        }
        ExprKind::Un { expr, .. } => kw_expr(expr, p),
        ExprKind::Table(fields) => {
            for f in fields {
                match &mut f.kind {
                    FieldKind::Pos(v) => kw_expr(v, p),
                    // 字段名是字符串键，不改
                    FieldKind::Named { value, .. } => kw_expr(value, p),
                    FieldKind::Computed { key, value } => {
                        kw_expr(key, p);
                        kw_expr(value, p);
                    }
                }
            }
        }
        ExprKind::Function(b) => kw_func_body(b, p),
        ExprKind::Paren(e) => kw_expr(e, p),
        ExprKind::Nil
        | ExprKind::True
        | ExprKind::False
        | ExprKind::Vararg
        | ExprKind::Number(_)
        | ExprKind::Str(_) => {}
    }
}

fn kw_args(a: &mut Args, p: &str) {
    match a {
        Args::Paren(xs) => {
            for x in xs {
                kw_expr(x, p);
            }
        }
        Args::Table(t) => kw_expr(t, p),
        Args::Str(_) => {}
    }
}

fn kw_func_body(b: &mut FuncBody, p: &str) {
    for param in &mut b.params {
        kw_name(&mut param.name, p);
    }
    kw_block(&mut b.body, p);
}
