//! Lua 目标语法的节点定义。
//!
//! 只覆盖「Sun 能生成出来的 Lua」这个子集：Lua 5.4 的语句/表达式全集里，
//! `goto`/`label` 也留着（`continue` 要靠它们展开）。
//!
//! 结构上刻意和 LALRPOP 那头解耦：这里没有「语法糖」，一切都是 Lua 的
//! 规范形式，比如 `f{a}` 用 [`Args::Table`] 表达、`a.b` 用
//! [`ExprKind::Index`] + 字符串 key 表达，由 printer 决定输出 `.b` 还是 `["b"]`。

use super::Span;

// ---------------------------------------------------------------------------
// 名字
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub struct Name {
    pub text: String,
    pub span: Span,
}

impl Name {
    pub fn new(text: impl Into<String>, span: Span) -> Self {
        Name {
            text: text.into(),
            span,
        }
    }
}

// ---------------------------------------------------------------------------
// 块
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Block {
    pub stmts: Vec<Stmt>,
    pub span: Span,
}

impl Block {
    pub fn new(stmts: Vec<Stmt>, span: Span) -> Self {
        Block { stmts, span }
    }

    pub fn is_empty(&self) -> bool {
        self.stmts.is_empty()
    }

    /// 生成 Lua 源码 + 映射表。
    pub fn to_lua(&self) -> super::Output {
        super::generate(self)
    }
}

// ---------------------------------------------------------------------------
// 语句
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub struct Stmt {
    pub kind: StmtKind,
    pub span: Span,
}

impl Stmt {
    pub fn new(kind: StmtKind, span: Span) -> Self {
        Stmt { kind, span }
    }

    pub fn local(names: Vec<LocalName>, values: Vec<Expr>, span: Span) -> Self {
        Stmt::new(StmtKind::Local { names, values }, span)
    }

    pub fn assign(targets: Vec<Expr>, values: Vec<Expr>, span: Span) -> Self {
        Stmt::new(StmtKind::Assign { targets, values }, span)
    }

    pub fn call(expr: Expr, span: Span) -> Self {
        Stmt::new(StmtKind::Call(expr), span)
    }

    pub fn ret(values: Vec<Expr>, span: Span) -> Self {
        Stmt::new(StmtKind::Return(values), span)
    }

    pub fn brk(span: Span) -> Self {
        Stmt::new(StmtKind::Break, span)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum StmtKind {
    /// `local a, b <const> = 1, 2`
    Local {
        names: Vec<LocalName>,
        values: Vec<Expr>,
    },
    /// `a, b.c = 1, 2`（`targets` 只能是 [`ExprKind::Name`] / [`ExprKind::Index`]）
    Assign {
        targets: Vec<Expr>,
        values: Vec<Expr>,
    },
    /// `f(x)` / `obj:m()`，作为语句只能长这样
    Call(Expr),
    /// `do ... end`
    Do(Block),
    /// `while c do ... end`
    While {
        cond: Expr,
        body: Block,
    },
    /// `repeat ... until c`
    Repeat {
        body: Block,
        cond: Expr,
    },
    /// `if c then ... elseif c then ... else ... end`（`arms` 至少一条）
    If {
        arms: Vec<Arm>,
        else_block: Option<Block>,
    },
    /// `for i = a, b[, c] do ... end`
    NumericFor {
        var: Name,
        start: Expr,
        limit: Expr,
        step: Option<Expr>,
        body: Block,
    },
    /// `for a, b in ... do ... end`
    GenericFor {
        names: Vec<Name>,
        exprs: Vec<Expr>,
        body: Block,
    },
    /// `function a.b:c(...) ... end`
    FunctionDecl {
        name: FuncName,
        body: FuncBody,
    },
    /// `local function f(...) ... end`
    LocalFunction {
        name: Name,
        body: FuncBody,
    },
    /// `return a, b`
    Return(Vec<Expr>),
    Break,
    Goto(Name),
    Label(Name),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Arm {
    pub cond: Expr,
    pub body: Block,
    pub span: Span,
}

/// `local` 后面的一个名字，可能带 `<const>` / `<close>`。
#[derive(Clone, Debug, PartialEq)]
pub struct LocalName {
    pub name: Name,
    pub attr: Option<Attrib>,
    pub span: Span,
}

impl LocalName {
    pub fn plain(name: Name) -> Self {
        LocalName {
            span: name.span,
            name,
            attr: None,
        }
    }

    pub fn with(name: Name, attr: Attrib) -> Self {
        LocalName {
            span: name.span,
            name,
            attr: Some(attr),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Attrib {
    /// `<const>`
    Const,
    /// `<close>`
    Close,
}

/// `function a.b.c:m()` 里的 `a.b.c:m`
#[derive(Clone, Debug, PartialEq)]
pub struct FuncName {
    pub base: Name,
    pub fields: Vec<Name>,
    pub method: Option<Name>,
    pub span: Span,
}

impl FuncName {
    pub fn simple(name: Name) -> Self {
        FuncName {
            span: name.span,
            base: name,
            fields: Vec::new(),
            method: None,
        }
    }
}

// ---------------------------------------------------------------------------
// 函数
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub struct FuncBody {
    pub params: Vec<Param>,
    /// 是否有 `...` 形参（Sun 的 `...: T` 也算）
    pub vararg: bool,
    pub body: Block,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Param {
    pub name: Name,
    pub span: Span,
}

impl Param {
    pub fn new(name: Name) -> Self {
        Param {
            span: name.span,
            name,
        }
    }
}

// ---------------------------------------------------------------------------
// 表达式
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub struct Expr {
    pub kind: ExprKind,
    pub span: Span,
}

impl Expr {
    pub fn new(kind: ExprKind, span: Span) -> Self {
        Expr { kind, span }
    }

    pub fn nil(span: Span) -> Self {
        Expr::new(ExprKind::Nil, span)
    }

    pub fn boolean(v: bool, span: Span) -> Self {
        Expr::new(if v { ExprKind::True } else { ExprKind::False }, span)
    }

    pub fn name(text: impl Into<String>, span: Span) -> Self {
        Expr::new(ExprKind::Name(text.into()), span)
    }

    pub fn int(v: i64, span: Span) -> Self {
        Expr::new(ExprKind::Number(Number::Int(v)), span)
    }

    pub fn float(v: f64, span: Span) -> Self {
        Expr::new(ExprKind::Number(Number::Float(v)), span)
    }

    /// 原样输出数字字面量（保留 `0xff`、`1e10`、`.5` 的写法）。
    pub fn raw_number(text: impl Into<String>, span: Span) -> Self {
        Expr::new(ExprKind::Number(Number::Raw(text.into())), span)
    }

    pub fn string(text: impl Into<String>, span: Span) -> Self {
        Expr::new(ExprKind::Str(text.into()), span)
    }

    pub fn vararg(span: Span) -> Self {
        Expr::new(ExprKind::Vararg, span)
    }

    /// `(expr)`——把多返回值截成一个（`f(g())` 会摊开，`f((g()))` 不会）。
    pub fn paren(expr: Expr, span: Span) -> Self {
        Expr::new(ExprKind::Paren(Box::new(expr)), span)
    }

    pub fn bin(op: BinOp, lhs: Expr, rhs: Expr, span: Span) -> Self {
        Expr::new(
            ExprKind::Bin {
                op,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
            },
            span,
        )
    }

    pub fn un(op: UnOp, expr: Expr, span: Span) -> Self {
        Expr::new(
            ExprKind::Un {
                op,
                expr: Box::new(expr),
            },
            span,
        )
    }

    pub fn index(obj: Expr, key: Expr, span: Span) -> Self {
        Expr::new(
            ExprKind::Index {
                obj: Box::new(obj),
                key: Box::new(key),
            },
            span,
        )
    }

    /// `a.b` 的糖：key 是字符串字面量，printer 自己决定写 `.b` 还是 `["b"]`。
    pub fn dot(obj: Expr, field: impl Into<String>, span: Span) -> Self {
        Expr::index(obj, Expr::string(field, span), span)
    }

    pub fn call(func: Expr, args: Args, span: Span) -> Self {
        Expr::new(
            ExprKind::Call {
                func: Box::new(func),
                args,
            },
            span,
        )
    }

    pub fn method(obj: Expr, name: Name, args: Args, span: Span) -> Self {
        Expr::new(
            ExprKind::Method {
                obj: Box::new(obj),
                name,
                args,
            },
            span,
        )
    }

    pub fn table(fields: Vec<Field>, span: Span) -> Self {
        Expr::new(ExprKind::Table(fields), span)
    }

    pub fn function(body: FuncBody, span: Span) -> Self {
        Expr::new(ExprKind::Function(Box::new(body)), span)
    }

    /// 能否作为赋值目标（Lua 的左值只有 `Name` 和 `Index`）。
    pub fn is_assignable(&self) -> bool {
        matches!(
            self.kind,
            ExprKind::Name(_) | ExprKind::Index { .. }
        )
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum ExprKind {
    Nil,
    True,
    False,
    Vararg,
    Number(Number),
    Str(String),
    Name(String),
    /// `obj[key]` / `obj.key`（key 是 [`ExprKind::Str`] 时 printer 优先写点号）
    Index {
        obj: Box<Expr>,
        key: Box<Expr>,
    },
    /// `func(args)`
    Call {
        func: Box<Expr>,
        args: Args,
    },
    /// `obj:name(args)`
    Method {
        obj: Box<Expr>,
        name: Name,
        args: Args,
    },
    Bin {
        op: BinOp,
        lhs: Box<Expr>,
        rhs: Box<Expr>,
    },
    Un {
        op: UnOp,
        expr: Box<Expr>,
    },
    /// `{ ... }`
    Table(Vec<Field>),
    /// `function(...) ... end`
    Function(Box<FuncBody>),
    /// `(expr)`：语义上唯一的作用是把**多返回值截成一个**。
    ///
    /// Lua 里 `f(g())` 会把 `g` 的返回值全部摊成实参，`throw f()` 若直接写成
    /// `error(f())`，`f` 的第二个返回值会被当成 `level`——所以这类实参要加括号。
    Paren(Box<Expr>),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Number {
    Int(i64),
    Float(f64),
    /// 源码原样
    Raw(String),
}

/// 调用实参，对应 Lua 的三种调用写法。
#[derive(Clone, Debug, PartialEq)]
pub enum Args {
    /// `f(a, b)`、`f()`
    Paren(Vec<Expr>),
    /// `f{...}`
    Table(Box<Expr>),
    /// `f"..."` / `f'...'`
    Str(String),
}

impl Args {
    pub fn empty() -> Self {
        Args::Paren(Vec::new())
    }

    pub fn list(xs: Vec<Expr>) -> Self {
        Args::Paren(xs)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Field {
    pub kind: FieldKind,
    pub span: Span,
}

impl Field {
    pub fn pos(value: Expr) -> Self {
        Field {
            span: value.span,
            kind: FieldKind::Pos(value),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum FieldKind {
    /// `{ 1, 2 }`
    Pos(Expr),
    /// `{ k = v }`
    Named { name: Name, value: Expr },
    /// `{ [k] = v }`
    Computed { key: Expr, value: Expr },
}

// ---------------------------------------------------------------------------
// 运算符
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BinOp {
    // 逻辑
    Or,
    And,
    // 比较
    Lt,
    Gt,
    Le,
    Ge,
    Eq,
    Ne,
    // 位运算
    BOr,
    BXor,
    BAnd,
    Shl,
    Shr,
    // 算术 / 其它
    Concat,
    Add,
    Sub,
    Mul,
    Div,
    IDiv,
    Mod,
    Pow,
}

impl BinOp {
    /// Lua 5.4 优先级，数字越大绑得越紧（`or` = 1 最低，`^` = 12 最高）。
    pub fn prec(self) -> u8 {
        match self {
            BinOp::Or => 1,
            BinOp::And => 2,
            BinOp::Lt | BinOp::Gt | BinOp::Le | BinOp::Ge | BinOp::Eq | BinOp::Ne => 3,
            BinOp::BOr => 4,
            BinOp::BXor => 5,
            BinOp::BAnd => 6,
            BinOp::Shl | BinOp::Shr => 7,
            BinOp::Concat => 8,
            BinOp::Add | BinOp::Sub => 9,
            BinOp::Mul | BinOp::Div | BinOp::IDiv | BinOp::Mod => 10,
            BinOp::Pow => 12,
        }
    }

    /// `..` 和 `^` 右结合，其余左结合。
    pub fn right_assoc(self) -> bool {
        matches!(self, BinOp::Concat | BinOp::Pow)
    }

    pub fn symbol(self) -> &'static str {
        match self {
            BinOp::Or => "or",
            BinOp::And => "and",
            BinOp::Lt => "<",
            BinOp::Gt => ">",
            BinOp::Le => "<=",
            BinOp::Ge => ">=",
            BinOp::Eq => "==",
            BinOp::Ne => "~=",
            BinOp::BOr => "|",
            BinOp::BXor => "~",
            BinOp::BAnd => "&",
            BinOp::Shl => "<<",
            BinOp::Shr => ">>",
            BinOp::Concat => "..",
            BinOp::Add => "+",
            BinOp::Sub => "-",
            BinOp::Mul => "*",
            BinOp::Div => "/",
            BinOp::IDiv => "//",
            BinOp::Mod => "%",
            BinOp::Pow => "^",
        }
    }
}

/// 一元运算符的优先级（比 `^` 低一级，所以 `-x^2` 是 `-(x^2)`）。
pub const UNARY_PREC: u8 = 11;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnOp {
    /// `-x`
    Neg,
    /// `not x`
    Not,
    /// `#x`
    Len,
    /// `~x`
    BNot,
}

impl UnOp {
    pub fn symbol(self) -> &'static str {
        match self {
            UnOp::Neg => "-",
            UnOp::Not => "not",
            UnOp::Len => "#",
            UnOp::BNot => "~",
        }
    }
}

/// Lua 的保留字。
///
/// Sun 的关键字表和它不是一套：`end` / `local` / `then` / `repeat` / `elseif` /
/// `and` / `or` / `not` / `goto` 在 Sun 里都是合法标识符，落到 Lua 就不能直接写。
/// 变量类名字要改名，字段类名字要写成 `["end"]`（见 [`crate::ir::is_dot_key`]）。
pub fn is_lua_keyword(s: &str) -> bool {
    matches!(
        s,
        "and"
            | "break"
            | "do"
            | "else"
            | "elseif"
            | "end"
            | "false"
            | "for"
            | "function"
            | "goto"
            | "if"
            | "in"
            | "local"
            | "nil"
            | "not"
            | "or"
            | "repeat"
            | "return"
            | "then"
            | "true"
            | "until"
            | "while"
    )
}
