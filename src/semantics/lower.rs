//! 真正的降级逻辑：逐个节点把 Sun AST 翻译成 Lua IR。
//!
//! 几条贯穿全局的约定：
//!
//! * **类型标注一律丢掉**（`let x: T`、`-> T`、`a: T`）——Lua 没有类型。
//! * **语法糖就地展开**：`!` → `not`、`oneofnonnegativeintborderorstrlenof` → `#`、
//!   `**` → `^`、`//` → `//`、`&&` → `and`、`+=` → `x = x + ...`、
//!   `[...]` → 0 基 + `_G._SunArray` 元表、模板字符串 → 一串 `..`
//!   （插值过 `_G.tostring`，见 [`Lowerer::template`]）。
//! * **`raw` 是「绕过元方法」前缀，一律落成 C 函数调用**：
//!   `a raw == b` → `_G.rawequal(a, b)`、`k raw in t` → `_G.rawget(t, k) ~= nil`、
//!   `raw oneof… x` → `_G.rawlen(x)`（目标没有 `rawlen` 就加 `--no-rawlen`，
//!   降级成 `#`；编译期就定死，不注入运行时兜底）。`raw "…"` / `` raw `…` `` 则是原始字符串，
//!   只走词法、不在这里处理。
//! * **装饰器变成重绑定**：`@a @b function f` → `local function f ... end`
//!   外加逆序的 `f = b(f)`、`f = a(f)`（离函数最近的先套，同 Python）。
//!   一条 Sun 语句因此可能对应多条 Lua 语句。
//! * **括号不在这里加**：IR 里没有 `Paren` 节点，printer 按 Lua 优先级表补。
//!   二元运算符的阶梯和 Lua 完全一致（`||` < `&&` < 比较 < `|` < `^` < `&` <
//!   `<<`/`>>` < `..` < `+`/`-` < `*`/`/`/`//`/`%`，`..` 右结合）；唯一保留的差异
//!   是 `**`——它左结合、且比一元 `-` 松（`-2 ** 2` 是 `(-2) ^ 2`），printer 按
//!   Lua 的 `^`（右结合、高于一元）补括号，语义不会跑偏。
//! * **`continue` / 带标签的跳转用 `goto` 展开**：每层循环、每个带标签的 `do` 块
//!   （源码写法 `label L: while ...` / `label L: do ...`，跳出时写 `break L;`、跨越
//!   到下一轮写 `continue L;`）都是一个跳转目标，各有两个落点——`break L` 落在构造
//!   **后面**，`continue L` 落在循环体**末尾**。落点标签按需生成（没人跳过来就不插），
//!   名字带编号不会和用户标识符撞。
//! * **`try` 的受保护块进闭包**：`pcall`/`xpcall` 只吃函数，所以 `try { ... }`
//!   的块被包成 `function() end`。闭包会把 `return` / `break` / `continue` 截住，
//!   于是 `return` 改成「存表 + 置标志 + `return`」，`break` / `continue` 改成
//!   「把**目标编号**塞进 `{prefix}esc` + `return`」，由 try 语句后面的收尾代码
//!   按编号派发（标志是每个函数一份的局部变量，派发前清零）。
//!   **catch 块不进闭包**：它内联在 `if not ok then ... end` 里，跳转和抛错都是
//!   原生行为，和 JS 的 catch 块一致。

use std::collections::HashMap;

use super::{Error, Options};
use crate::ast;
use crate::ir;

fn sp(s: (usize, usize)) -> ir::Span {
    ir::Span::new(s.0, s.1)
}

fn name_of(n: &ast::StringNode) -> ir::Name {
    ir::Name::new(n.node.clone(), sp(n.span))
}

/// `_G.<name>`——生成代码里访问 Lua 全局函数一律走 `_G`。
///
/// 用户完全可以声明一个同名的局部变量（`let error = ...`、`let require = ...`、
/// `let pcall = ...`），裸写 `error(...)` / `require(...)` 就会调到用户那个东西上。
/// `_G` 本身在**局部作用域之外**，只要用户没显式改写 `_G`，拿到的就是真正的全局函数。
fn global(name: &str, span: ir::Span) -> ir::Expr {
    ir::Expr::dot(ir::Expr::name("_G", span), name, span)
}

/// 覆盖两个 span 的最小边界（复合赋值、表字段这类合成节点用）。
fn union(a: ir::Span, b: ir::Span) -> ir::Span {
    ir::Span::new(a.start.min(b.start) as usize, a.end.max(b.end) as usize)
}

/// 模板字符串的文本段入列：**空的跳过**。
///
/// 模板被 `$…$` 切开后，开头/结尾/相邻插值之间都可能留下空段
/// （`` `$a$$b$` `` 中间那段是空串），拼进 `..` 里只会多出 `"" ..`。
fn push_text(pieces: &mut Vec<ir::Expr>, text: &ast::StringNode) {
    if !text.node.is_empty() {
        pieces.push(ir::Expr::string(text.node.clone(), sp(text.span)));
    }
}

/// `try` 的块被 pcall 包成闭包以后，`return` / `break` / `continue` 都不能直接写
/// （闭包会把它们截住），只能「置标志 + `return`」，由 try 语句后面的收尾代码接管。
///
/// 这两个标志是**每个函数一份**的局部变量：逃逸一次就会中断控制流，所以同一个函数
/// 里所有 try 共用一组合并没问题，嵌套函数各有一份（内层同名声明自然遮蔽外层）。
#[derive(Clone, Default)]
struct Escapes {
    /// 装返回值的表 `{n = 个数, v1, v2, ...}`
    ret: Option<ir::Name>,
    /// 跳转目标的编号（0 表示没有跳转）。
    ///
    /// `break` / `continue` 的目标可以有很多个（每层循环、每个带标签的块各一个），
    /// 所以不能像 `ret` 那样一个布尔就够——这里存的是 [`Frame`] 分配的编号，
    /// try 的收尾代码按编号 `goto` 到对应落点。
    esc: Option<ir::Name>,
}

/// 一层可以当跳转目标的构造：循环，或者带标签的 `do` 块。
///
/// Sun 的标签（`label L:`）只服务于 `break L` / `continue L`，所以每层只需要两个落点：
/// `break L` 落在构造**后面**，`continue L` 落在循环体**末尾**。两个落点都按需生成
/// （没人跳过来就不插，生成代码保持干净）。
struct Frame {
    /// 是不是循环。`do` 块只能 `break`，不能 `continue`。
    is_loop: bool,
    /// 源码里 `label L:` 写的标签名（`label` 后面那个；不带标签的循环这里是 `None`）
    name: Option<String>,
    /// 建这层时的 try 闭包深度：跳到这里要穿过几层 `pcall` 闭包
    boundary: usize,
    /// `break` 的落点（构造之后）
    done: ir::Name,
    /// `continue` 的落点（循环体末尾）
    cont: ir::Name,
    /// `done` 在 `{prefix}esc` 里的编号
    done_id: usize,
    /// `cont` 在 `{prefix}esc` 里的编号
    cont_id: usize,
    /// 有没有人 `break` 到这儿（没有就不插标签）
    done_used: bool,
    /// 有没有人 `continue` 到这儿
    cont_used: bool,
}

/// `break` 与 `continue` 的差别只在这几处：报错文案、落点、能不能用在 `do` 块上。
#[derive(Clone, Copy, PartialEq)]
enum JumpKind {
    Break,
    Continue,
}

impl JumpKind {
    fn verb(self) -> &'static str {
        match self {
            JumpKind::Break => "break",
            JumpKind::Continue => "continue",
        }
    }
}

/// Sun AST → Lua IR。
pub struct Lowerer {
    /// 编译选项。`var_attrs` 决定 `const` / `defer` 怎么落。
    opts: Options,
    /// 作用域栈：名字 → 是不是 `const`。
    ///
    /// 只登记声明过的局部变量（含形参、循环变量），查不到就是全局/未知，
    /// 赋值一律放行——`const` 检查只关心「看得见的那次声明」。
    scopes: Vec<HashMap<String, bool>>,
    /// 当前能当跳转目标的构造栈（内层在末尾）
    frames: Vec<Frame>,
    /// [`Frame`] 的编号计数器（全文件唯一，跨函数也不复用）
    frame_counter: usize,
    /// 当前嵌在几层 try 闭包里（每次进 try 体 +1）。跳转目标的 `boundary`
    /// 和它相等，说明目标就在本层、可以直接 `goto`；否则得靠 `esc` 逃出去。
    boundary_depth: usize,
    /// 本次 try 体里记下的跳转目标编号（收尾时按它生成派发链）
    escaped: Vec<usize>,
    /// 当前函数是不是可变参数（`...` 是否可用）——三元表达式要靠它决定闭包形态
    vararg_ok: bool,
    /// 逃逸标志栈：每个函数体一层
    escapes: Vec<Escapes>,
    /// `import ... -> a, b` 用的临时变量计数器（`…import1` …）
    import_counter: usize,
    /// `class` 用的计数器：每个类各拿一个号，派生类引父类的临时局部
    /// （`{prefix}super1`、`{prefix}parent1`）不会互相覆盖
    class_counter: usize,
    /// `match` 用的计数器：每个 `match` 各拿一个号，保存目标的内部局部
    /// （`{prefix}match1`）不会和外层嵌套的另一个 `match` 撞上
    match_counter: usize,
    /// 内部标识符前缀（`__sun_internal_` 之类）。
    ///
    /// 由 [`crate::semantics::internal_prefix`] 在降级前按源码挑一个**源码里没出现过**
    /// 的：用户哪怕写了个 `__sun_internal_ret`，也不会和逃逸标志撞上。
    prefix: String,
}

impl Lowerer {
    pub fn new(opts: &Options, prefix: String) -> Self {
        Lowerer {
            opts: *opts,
            scopes: Vec::new(),
            frames: Vec::new(),
            frame_counter: 0,
            boundary_depth: 0,
            escaped: Vec::new(),
            vararg_ok: false,
            escapes: Vec::new(),
            import_counter: 0,
            class_counter: 0,
            match_counter: 0,
            prefix,
        }
    }

    pub fn lower(&mut self, block: &ast::BlockNode) -> Result<ir::Block, Error> {
        // 顶层 chunk 也是一个函数：try 里的 `return` 要能落到它身上
        self.escapes.push(Escapes::default());
        let lowered = self.block(block);
        let escapes = self.escapes.pop().unwrap_or_default();
        let mut block = lowered?;
        prepend_escape_locals(&mut block, &escapes);
        Ok(block)
    }

    // -----------------------------------------------------------------
    // 作用域（只服务于 `const` 的编译期检查）
    // -----------------------------------------------------------------

    /// 向上找最近一次声明；`None` 表示没声明过（全局/未知）。
    fn constness(&self, name: &str) -> Option<bool> {
        self.scopes
            .iter()
            .rev()
            .find_map(|scope| scope.get(name).copied())
    }

    /// 在当前作用域登记一批局部变量。
    fn declare_all<'a>(&mut self, names: impl IntoIterator<Item = (&'a str, bool)>) {
        if let Some(scope) = self.scopes.last_mut() {
            for (name, is_const) in names {
                scope.insert(name.to_string(), is_const);
            }
        }
    }

    // -----------------------------------------------------------------
    // 块
    // -----------------------------------------------------------------

    /// 降级一个块，同时开一层新作用域。
    fn block(&mut self, block: &ast::BlockNode) -> Result<ir::Block, Error> {
        self.scoped_block(&block.node, sp(block.span), &[])
    }

    /// 同 [`Lowerer::block`]，额外把几个名字当成非 `const` 的局部变量登记进来
    /// （形参、循环变量——它们遮蔽外层的 `const`，但自己可以随便赋值）。
    fn block_named(
        &mut self,
        block: &ast::BlockNode,
        predeclared: &[&str],
    ) -> Result<ir::Block, Error> {
        self.scoped_block(&block.node, sp(block.span), predeclared)
    }

    /// 开一层新作用域，降级一批语句，再收掉作用域。
    fn scoped_block(
        &mut self,
        tops: &[ast::TopNode],
        span: ir::Span,
        predeclared: &[&str],
    ) -> Result<ir::Block, Error> {
        self.scopes.push(HashMap::new());
        self.declare_all(predeclared.iter().map(|name| (*name, false)));

        let stmts = self.stmts(tops);

        self.scopes.pop();
        Ok(ir::Block::new(stmts?, span))
    }

    fn stmts(&mut self, tops: &[ast::TopNode]) -> Result<Vec<ir::Stmt>, Error> {
        let mut out = Vec::with_capacity(tops.len());
        for top in tops {
            out.extend(self.top(top)?);
        }
        Ok(out)
    }

    // -----------------------------------------------------------------
    // 语句
    // -----------------------------------------------------------------

    /// 一条 Sun 语句 → 一条或几条 Lua 语句。
    ///
    /// 只有带装饰器的函数声明会变成多条（定义 + 若干次重绑定），其余都是 1:1。
    fn top(&mut self, top: &ast::TopNode) -> Result<Vec<ir::Stmt>, Error> {
        let span = sp(top.span);

        let stmt = match &top.node {
            // 函数声明一律是**局部函数**（等价 Lua 的 `local function`）：
            // 不污染 `_G`，且 `local function f` 在 Lua 里先绑定名字再执行函数体，
            // 所以 `function f() { f(); }` 这样的递归天然可用。
            ast::Top::Function {
                decorators,
                name,
                args,
                body,
                ..
            } => {
                // `local function f` 同样是一次声明：它遮蔽外层同名 `const`，
                // 自己不是常量（否则 `let const f = 1; function f() {} f = 2;` 会误报）。
                self.declare_all([(name.node.as_str(), false)]);
                let mut out = vec![ir::Stmt::new(
                    ir::StmtKind::LocalFunction {
                        name: name_of(name),
                        body: self.func_body(args, body)?,
                    },
                    span,
                )];
                out.extend(self.decorators(decorators, name)?);
                return Ok(out);
            }

            ast::Top::Class {
                decorators,
                name,
                extends,
                members,
            } => {
                // 类和函数声明一样是一次声明：遮蔽外层同名 `const`，自己不是常量
                // （装饰器就会把它重新赋值一次）。
                self.declare_all([(name.node.as_str(), false)]);
                let mut out = self.class_stmt(span, name, extends.as_ref(), members)?;
                out.extend(self.decorators(decorators, name)?);
                return Ok(out);
            }

            ast::Top::Enum { name, members } => {
                // 枚举和类一样是一次声明：遮蔽外层同名 `const`，自己不是常量
                // （生成出来的就是一张类表，用户可以继续往上加成员）。
                self.declare_all([(name.node.as_str(), false)]);
                return self.enum_stmt(span, name, members);
            }

            ast::Top::Let { vars, values } => {
                let mut names = Vec::with_capacity(vars.len());
                let mut declared = Vec::with_capacity(vars.len());

                for (attr, name, _ty) in vars {
                    let mut is_const = false;
                    let attrib = match attr.as_ref() {
                        None => None,
                        Some(a) => match a.node {
                            // `const`：属性开着就发 `<const>`，关掉就只剩编译期检查
                            // （下面 declare_all 登记的 is_const）。
                            ast::Attr::Const => {
                                is_const = true;
                                self.opts.var_attrs.then_some(ir::Attrib::Const)
                            }
                            // `defer` 靠 Lua 5.4 的 `<close>` 实现，没有替代品，
                            // 属性关掉就只能报错。
                            ast::Attr::Defer => {
                                if !self.opts.var_attrs {
                                    return Err(Error::new(
                                        "变量属性特性已关闭，`defer` 不可用（`const` 会退化成编译期检查）",
                                        sp(a.span),
                                    ));
                                }
                                // `<close>` 要有东西可关；`let defer f;` 只剩 nil，
                                // Lua 会在装载时报「non-closable value」，不如这里说清楚。
                                if values.is_none() {
                                    return Err(Error::new(
                                        format!(
                                            "`defer` 变量 `{}` 必须在声明时给一个值，否则没有东西可以关闭",
                                            name.node
                                        ),
                                        sp(name.span),
                                    ));
                                }
                                Some(ir::Attrib::Close)
                            }
                        },
                    };

                    names.push(ir::LocalName {
                        span: sp(name.span),
                        name: name_of(name),
                        attr: attrib,
                    });
                    declared.push((name.node.as_str(), is_const));
                }

                // `let x;` 只声明不初始化：Lua 里就是 `local x`（值为 nil）
                let values = match values {
                    Some(values) => self.exprs(values)?,
                    None => Vec::new(),
                };
                // `local x = x` 的右值看的是外层 `x`，所以登记放在降值之后。
                self.declare_all(declared);
                ir::Stmt::local(names, values, span)
            }

            ast::Top::Assign {
                targets,
                op,
                values,
            } => self.assign(targets, &op.node, values, span)?,

            ast::Top::Throw { value, offset } => {
                // 一律走 `_G.error`：用户完全可以声明一个同名的局部 `error`
                // （`let error = ...`），那样直接写 `error(v)` 就调错人了。
                //
                // 偏移**原样**传下去、不替用户加减层数：`error` 的 level 是运行时
                // 栈层级，而编译器注入的 `pcall` 闭包是词法确定的、用户函数里抛出的
                // 又可能是动态栈，这个账算不平（`-> k` 写多大由用户自己负责）。
                // 不写偏移时 `error(v)` 的默认 level 1 天然指向 throw 自己那行，
                // 反而是最准的。
                // `throw` 只抛**一个**值。`f()` / `...` 直接当实参会摊成多个，
                // 第二个就被 `error` 当成了 level——所以这类先加括号截断。
                let mut value = self.expr(value)?;
                if is_multi_value(&value) {
                    value = ir::Expr::paren(value, span);
                }
                let mut args = vec![value];
                if let Some(o) = offset {
                    args.push(self.expr(o)?);
                }
                let error = global("error", span);
                ir::Stmt::call(ir::Expr::call(error, ir::Args::list(args), span), span)
            }

            ast::Top::Return { values } => {
                // 在 try 闭包里 `return` 只能退回闭包本身，所以改成「存表 + return」，
                // 由 try 语句后面的收尾代码真正返回（多返回值靠表里的 `n` 记个数）。
                if self.boundary_depth == 0 {
                    ir::Stmt::ret(self.exprs(values)?, span)
                } else {
                    let values = self.exprs(values)?;
                    let flag = self.ret_flag(span);
                    return Ok(vec![
                        set_flag(flag, packed_return(values, span), span),
                        ir::Stmt::ret(Vec::new(), span),
                    ]);
                }
            }

            // `break` / `continue` 都可能带标签：先找到目标构造，再决定怎么跳
            ast::Top::Break(label) => {
                let frame = self.resolve_jump(label.as_ref(), JumpKind::Break, span)?;
                return Ok(self.jump(frame, JumpKind::Break, span));
            }

            ast::Top::Continue(label) => {
                let frame = self.resolve_jump(label.as_ref(), JumpKind::Continue, span)?;
                return Ok(self.jump(frame, JumpKind::Continue, span));
            }

            ast::Top::Block { label, body } => {
                // `do { ... }` 自己就是一层作用域
                let Some(label) = label else {
                    let inner = self.scoped_block(&body.node, span, &[])?;
                    return Ok(vec![ir::Stmt::new(ir::StmtKind::Do(inner), span)]);
                };
                // 带标签的块：`break 标签` 落在块后面（`continue 标签` 不行，见 `resolve_jump`）
                let index = self.push_frame(Some(label), false, span);
                let inner = self.scoped_block(&body.node, span, &[]);
                let frame = self.pop_frame(index);
                let stmt = ir::Stmt::new(ir::StmtKind::Do(inner?), span);
                return Ok(with_done_label(vec![stmt], &frame, span));
            }

            ast::Top::If { .. } => {
                let (arms, else_block) = self.else_chain(top, None)?;
                ir::Stmt::new(ir::StmtKind::If { arms, else_block }, span)
            }

            ast::Top::While { label, cond, body } => {
                let cond = self.expr(cond)?;
                let (body, frame) = self.loop_body(label.as_ref(), body, &[])?;
                let stmt = ir::Stmt::new(ir::StmtKind::While { cond, body }, span);
                return Ok(with_done_label(vec![stmt], &frame, span));
            }

            ast::Top::RepeatUntil { label, body, cond } => {
                let (body, frame) = self.loop_body(label.as_ref(), body, &[])?;
                let cond = self.expr(cond)?;
                let stmt = ir::Stmt::new(ir::StmtKind::Repeat { body, cond }, span);
                return Ok(with_done_label(vec![stmt], &frame, span));
            }

            ast::Top::ForIn {
                label,
                vars,
                values,
                body,
            } => {
                let names: Vec<ir::Name> = vars.iter().map(|(n, _ty)| name_of(n)).collect();
                let exprs = self.exprs(values)?;
                // 循环变量遮蔽外层同名 `const`，自己可以赋值
                let (body, frame) = self.loop_body(label.as_ref(), body, &names)?;
                let stmt = ir::Stmt::new(ir::StmtKind::GenericFor { names, exprs, body }, span);
                return Ok(with_done_label(vec![stmt], &frame, span));
            }

            ast::Top::For {
                label,
                var,
                start,
                end,
                step,
                body,
            } => {
                let start = self.expr(start)?;
                let limit = self.expr(end)?;
                let step = match step {
                    Some(s) => Some(self.expr(s)?),
                    None => None,
                };
                let var = name_of(var);
                let (body, frame) =
                    self.loop_body(label.as_ref(), body, std::slice::from_ref(&var))?;
                let stmt = ir::Stmt::new(
                    ir::StmtKind::NumericFor {
                        var,
                        start,
                        limit,
                        step,
                        body,
                    },
                    span,
                );
                return Ok(with_done_label(vec![stmt], &frame, span));
            }

            ast::Top::Call { target, args } => {
                let func = self.expr(target)?;
                let args = ir::Args::Paren(self.exprs(args)?);
                ir::Stmt::call(ir::Expr::call(func, args, span), span)
            }

            ast::Top::MethodCall { target, name, args } => {
                let obj = self.expr(target)?;
                let args = ir::Args::Paren(self.exprs(args)?);
                ir::Stmt::call(ir::Expr::method(obj, name_of(name), args, span), span)
            }

            ast::Top::Import { path, r#as, items } => {
                return self.import_stmt(span, path, r#as.as_ref(), items.as_ref());
            }

            ast::Top::Try {
                try_body,
                catch,
                by,
                catch_body,
            } => {
                return self.try_stmt(span, try_body, catch, by.as_ref(), catch_body);
            }

            ast::Top::Match {
                target,
                branches,
                r#else,
            } => {
                return self.match_stmt(span, target, branches, r#else.as_deref());
            }

            ast::Top::MatchBy {
                target,
                by,
                branches,
                r#else,
            } => {
                return self.match_by_stmt(span, target, by, branches, r#else.as_deref());
            }
        };

        Ok(vec![stmt])
    }

    /// `if` / `else if` / `else <任意 `else` 后面能挂的东西>` 摊平成**一条** Lua `if`。
    ///
    /// 逐层往上收链头：`else if` 变成 `elseif`，而不是生成 `else` 里再套一层 `if`
    /// （`else { if … }` 那种形状读起来差、缩进也白多一层）。链尾不是 `if` 时
    /// （`else match …`、`else { … }`）就是这条 `if` 的 `else` 块。
    ///
    /// `guard` 是 `match … else …` 用的前置条件（「还没匹配」）。有守卫时**每一臂**
    /// ——包括最后的兜底——都得挂上它，这样整条链仍然只有一层 `if`；不挂的话兜底
    /// 就得写成 `else`，而 `else` 是无条件执行的，会跑进「已经匹配过」的情况。
    fn else_chain(
        &mut self,
        node: &ast::TopNode,
        guard: Option<ir::Expr>,
    ) -> Result<(Vec<ir::Arm>, Option<ir::Block>), Error> {
        let mut arms: Vec<ir::Arm> = Vec::new();
        let mut cur = node;
        loop {
            let ast::Top::If {
                cond,
                body,
                r#else,
            } = &cur.node
            else {
                let tail = self.else_tail(cur)?;
                return Ok(match guard {
                    Some(g) => {
                        let span = sp(cur.span);
                        arms.push(ir::Arm {
                            cond: g,
                            body: tail,
                            span,
                        });
                        (arms, None)
                    }
                    None => (arms, Some(tail)),
                });
            };

            let cond_span = sp(cond.span);
            let mut cond_expr = self.expr(cond)?;
            if let Some(g) = &guard {
                cond_expr = ir::Expr::bin(ir::BinOp::And, g.clone(), cond_expr, cond_span);
            }
            arms.push(ir::Arm {
                cond: cond_expr,
                body: self.block(body)?,
                span: cond_span,
            });

            match r#else {
                Some(next) => cur = next,
                None => return Ok((arms, None)),
            }
        }
    }

    /// 链尾（`else` 后面那个不是 `if` 的东西）当成一块语句。
    ///
    /// 裸块 `else { … }` 直接用自己的块，不额外包一层 `do`；`else match …` 这种
    /// 只能把它的语句（`match` 自己会带 `do`）放进 `else` 里。
    fn else_tail(&mut self, node: &ast::TopNode) -> Result<ir::Block, Error> {
        if let ast::Top::Block { label: None, body } = &node.node {
            return self.block(body);
        }
        let stmts = self.top(node)?;
        Ok(ir::Block::new(stmts, sp(node.span)))
    }

    /// 一条分支都没有的 `match`：没有 `else` 就整条语句消失（目标、函数都不求值）；
    /// 有 `else` 就必然「一条都没中」，`else` 无条件执行——直接展开，连
    /// 「已匹配」标志都不用发。
    fn empty_match(&mut self, r#else: Option<&ast::TopNode>) -> Result<Vec<ir::Stmt>, Error> {
        match r#else {
            None => Ok(Vec::new()),
            Some(node) => Ok(self.else_tail(node)?.stmts),
        }
    }

    /// 装饰器：`@a @b function f() {}` → 定义之后再逆序重绑定。
    ///
    /// 顺序和 Python 一致——离函数最近的那个先套：`f = b(f); f = a(f)`。
    /// 不走 `local f = dec(function ... end)` 是因为那样函数体里的 `f` 看不见自己
    /// （递归断掉），而 `local function` + 重新赋值两全。
    ///
    /// 每次重绑定都单算一条语句、span 取「装饰器 … 函数名」的并集，所以报错定位
    /// 会落回到那行 `@dec` 上。
    fn decorators(
        &mut self,
        decorators: &[ast::ExprNode],
        name: &ast::StringNode,
    ) -> Result<Vec<ir::Stmt>, Error> {
        let target = ir::Expr::name(name.node.clone(), sp(name.span));
        self.decorators_on(target, decorators, sp(name.span))
    }

    /// 同 [`Self::decorators`]，但目标可以是任意左值——类成员的装饰器套在
    /// `Class.m` 上（`Class.m = dec(Class.m)`），不是裸名字。
    fn decorators_on(
        &mut self,
        target: ir::Expr,
        decorators: &[ast::ExprNode],
        span: ir::Span,
    ) -> Result<Vec<ir::Stmt>, Error> {
        let mut out = Vec::with_capacity(decorators.len());
        for dec in decorators.iter().rev() {
            let dec_span = sp(dec.span);
            let func = self.expr(dec)?;
            let call = ir::Expr::call(func, ir::Args::list(vec![target.clone()]), dec_span);
            out.push(ir::Stmt::assign(
                vec![target.clone()],
                vec![call],
                union(dec_span, span),
            ));
        }
        Ok(out)
    }

    // -----------------------------------------------------------------
    // class
    // -----------------------------------------------------------------

    /// `class Name [extends S] { ... }` —— 类就是一个普通 Lua 表 + 元表。
    ///
    /// `class Child extends Test { static a = 0; b = 2; static foo(x) {} }` 生成：
    ///
    /// ```lua
    /// local Child
    /// Child = {}
    /// Child.__index = Child                 -- 实例找方法走这里
    /// local _super1 = Test                  -- extends 只求值一次
    /// _G.setmetatable(Child, _super1)       -- 静态成员沿父类继承（靠 Test.__index = Test）
    /// local _parent1 = _super1._attrs       -- 父类的实例字段初始化器（可能没有）
    /// Child._attrs = function(self)
    ///     if _parent1 ~= nil then _parent1(self) end
    ///     self.b = 2
    /// end
    /// Child.new = function(...)
    ///     local self = _G.setmetatable({}, Child)
    ///     Child._attrs(self)
    ///     if self.init ~= nil then self:init(...) end
    ///     return self
    /// end
    /// Child.a = 0
    /// Child.foo = function(x) end           -- static：不补隐式 self
    /// ```
    ///
    /// 几处刻意的选择：
    ///
    /// * `local Child` 与 `Child = {}` **分两句**。写成表格原样的
    ///   `local Child = { new = function() ... Child ... end }` 时，字面量里那个
    ///   `Child` 会绑到**外层**同名变量（Lua 的局部变量从声明语句**之后**才可见），
    ///   `new` 里的 `Child` 就成 nil 了。先声明、再填内容，类体里所有函数捕获的
    ///   都是这个局部。
    /// * **实例方法补隐式 `self` 形参**：`init(a)` 落成 `function(self, a)`，正好
    ///   对上 `self:init(a)`（即 `self.init(self, a)`）这套调用约定；`static` 不补。
    /// * **实例字段放进 `_attrs`**：每个实例都重新求值，所以挂在构造路径上；派生类
    ///   先调父类的 `_attrs`，字段的继承顺序才对（父类的先、自己的后）。
    /// * **`new` 一定 `return self`**：`init` 的返回值丢掉（和 JS 的构造语义一致）；
    ///   漏掉这一句构造出来就是 nil。
    /// * 静态字段/方法按源码顺序赋值：静态初值因此能引用前面已定义的静态成员，
    ///   也能沿元表取到父类的。
    fn class_stmt(
        &mut self,
        span: ir::Span,
        name: &ast::StringNode,
        extends: Option<&ast::ExprNode>,
        members: &[ast::MemberNode],
    ) -> Result<Vec<ir::Stmt>, Error> {
        let cls = name_of(name);
        let cls_span = sp(name.span);
        let class_ref = || ir::Expr::name(cls.text.clone(), cls_span);

        let mut out = vec![
            // 先把名字声明出来：下面所有函数体都要把它当 upvalue 捕获
            ir::Stmt::local(vec![ir::LocalName::plain(cls.clone())], Vec::new(), span),
            ir::Stmt::assign(
                vec![class_ref()],
                vec![ir::Expr::table(Vec::new(), span)],
                span,
            ),
            // 实例索引回类表：`inst.foo` 才找得到方法；
            // 同时它也是「子类沿父类找静态成员」能成立的那一环。
            set_field(class_ref(), "__index", class_ref(), span),
        ];

        // 每个类一个号：`_superN` / `_parentN` 不会和别的类撞
        let id = self.class_counter;
        self.class_counter += 1;

        // extends：只求值一次（元表和字段链都用这个局部，不能写两遍表达式）
        let super_name = match extends {
            None => None,
            Some(e) => {
                let sup = ir::Name::new(format!("{}super{}", self.prefix, id), sp(e.span));
                let value = self.expr(e)?;
                out.push(ir::Stmt::local(
                    vec![ir::LocalName::plain(sup.clone())],
                    vec![value],
                    sp(e.span),
                ));
                let sup_ref = ir::Expr::name(sup.text.clone(), sp(e.span));
                out.push(ir::Stmt::call(
                    ir::Expr::call(
                        global("setmetatable", span),
                        ir::Args::list(vec![class_ref(), sup_ref]),
                        span,
                    ),
                    span,
                ));
                Some(sup)
            }
        };

        // 实例字段：父类的初始化器先跑，再按源码顺序跑自己的
        let self_name = ir::Name::new("self", span);
        let self_ref = || ir::Expr::name("self", span);
        let attrs = self.internal("attrs", span);
        let mut attrs_body = Vec::new();
        if let Some(sup) = &super_name {
            let parent = ir::Name::new(format!("{}parent{}", self.prefix, id), span);
            out.push(ir::Stmt::local(
                vec![ir::LocalName::plain(parent.clone())],
                vec![ir::Expr::dot(
                    ir::Expr::name(sup.text.clone(), sup.span),
                    attrs.text.as_str(),
                    span,
                )],
                span,
            ));
            let parent_ref = ir::Expr::name(parent.text.clone(), span);
            // 父类可能不是 Sun 编译出来的（外部 Lua 类表），没有 `_attrs`
            let cond = ir::Expr::bin(ir::BinOp::Ne, parent_ref.clone(), ir::Expr::nil(span), span);
            let call = ir::Stmt::call(
                ir::Expr::call(parent_ref, ir::Args::list(vec![self_ref()]), span),
                span,
            );
            attrs_body.push(if_block(cond, ir::Block::new(vec![call], span), span));
        }
        for m in members {
            let ast::Member::Attr {
                is_static,
                var,
                value,
                ..
            } = &m.node
            else {
                continue;
            };
            if *is_static {
                continue;
            }
            let value = match value {
                None => ir::Expr::nil(span),
                Some(v) => {
                    if uses_vararg(v) {
                        return Err(Error::new(
                            format!(
                                "实例字段 `{}` 的初始值在新实例创建时求值，那里没有可变参数 `...`",
                                var.node
                            ),
                            sp(v.span),
                        ));
                    }
                    self.expr(v)?
                }
            };
            attrs_body.push(set_field(self_ref(), &var.node, value, sp(m.span)));
        }
        // 每个类都带一个 `_attrs`（空的也生成），`new` 里就能无条件地调
        out.push(set_field(
            class_ref(),
            attrs.text.as_str(),
            ir::Expr::function(
                ir::FuncBody {
                    params: vec![ir::Param::new(self_name.clone())],
                    vararg: false,
                    span,
                    body: ir::Block::new(attrs_body, span),
                },
                span,
            ),
            span,
        ));

        // new：造实例 → 跑字段 → 有 init 就调 → 返回 self
        let new_body = {
            let mut stmts = vec![
                ir::Stmt::local(
                    vec![ir::LocalName::plain(self_name.clone())],
                    vec![ir::Expr::call(
                        global("setmetatable", span),
                        ir::Args::list(vec![ir::Expr::table(Vec::new(), span), class_ref()]),
                        span,
                    )],
                    span,
                ),
                ir::Stmt::call(
                    ir::Expr::call(
                        ir::Expr::dot(class_ref(), attrs.text.as_str(), span),
                        ir::Args::list(vec![self_ref()]),
                        span,
                    ),
                    span,
                ),
            ];
            let cond = ir::Expr::bin(
                ir::BinOp::Ne,
                ir::Expr::dot(self_ref(), "init", span),
                ir::Expr::nil(span),
                span,
            );
            // `self:init(...)`：`...` 就是构造时收到的实参，原样交给 init
            let init_call = ir::Stmt::call(
                ir::Expr::method(
                    self_ref(),
                    ir::Name::new("init", span),
                    ir::Args::list(vec![ir::Expr::vararg(span)]),
                    span,
                ),
                span,
            );
            stmts.push(if_block(cond, ir::Block::new(vec![init_call], span), span));
            stmts.push(ir::Stmt::ret(vec![self_ref()], span));
            ir::FuncBody {
                params: Vec::new(),
                vararg: true,
                span,
                body: ir::Block::new(stmts, span),
            }
        };
        out.push(set_field(
            class_ref(),
            "new",
            ir::Expr::function(new_body, span),
            span,
        ));

        // 成员按源码顺序落：静态字段的初值能看见前面已定义的成员
        for m in members {
            match &m.node {
                ast::Member::Method {
                    decorators,
                    is_static,
                    name: mname,
                    args,
                    body,
                    ..
                } => {
                    check_member_name(mname)?;
                    let implicit = if *is_static {
                        None
                    } else {
                        Some(self_name.clone())
                    };
                    let fb = self.func_body_with(args, body, implicit)?;
                    let target = ir::Expr::dot(class_ref(), mname.node.clone(), sp(mname.span));
                    out.push(ir::Stmt::assign(
                        vec![target.clone()],
                        vec![ir::Expr::function(fb, sp(m.span))],
                        sp(m.span),
                    ));
                    out.extend(self.decorators_on(target, decorators, sp(m.span))?);
                }
                ast::Member::Attr {
                    is_static,
                    var,
                    value,
                    ..
                } => {
                    if !*is_static {
                        continue; // 实例字段已经在 `_attrs` 里了
                    }
                    check_member_name(var)?;
                    if let Some(v) = value {
                        let v = self.expr(v)?;
                        out.push(set_field(class_ref(), &var.node, v, sp(m.span)));
                    }
                }
            }
        }

        Ok(out)
    }

    /// `enum Name { A, B = 2, C }` —— 一个继承 `_SunEnum` 的类，每个成员是它的一个实例：
    ///
    /// ```lua
    /// local Name = {}                       -- 类骨架和 class 完全一样
    /// Name.__index = Name
    /// Name.__sun_internal_attrs = function(self) end   -- 实例字段初始化器
    /// Name.new = function(...) … end
    /// setmetatable(Name, _G._SunEnum)       -- 继承基类
    /// Name._sunEnumType = "Name"            -- 供 __tostring 拼 "Name.A"
    /// Name.__tostring = _G._SunEnum.__tostring
    /// Name.A = Name.new(0)                  -- 成员是实例
    /// Name[Name.A] = "A"                    -- 反查：实例 → 名字
    /// Name.B = Name.new(2)
    /// Name[Name.B] = "B"
    /// ```
    ///
    /// 也就是和这段 Sun 等价（`_SunEnum` 是注入的基类）：
    ///
    /// ```sun
    /// class Name extends _SunEnum {}
    /// Name.A = Name.new(0);
    /// Name[Name.A] = "A";
    /// ```
    ///
    /// `init(number)` / `value()` / `name()` / `__tostring` 只有基类那一份，
    /// 源码在 `src/ir/runtime/enum.lua`。每个枚举多出来的只有三件：挂基类、
    /// 记自己的类型名、把 `__tostring` 复制到类表上（元方法不沿 `__index` 继承）。
    ///
    /// 为什么摊成类：成员于是和普通实例一模一样——`Name.A isof Name` 成立、
    /// `match 值 { isof Name { … } }` 直接能用、`Name.A:value()` 拿到序号、
    /// `tostring(Name.A)` 得到 `"Name.A"`。序号也存在成员自己身上
    /// （`_sunEnumNumber`），不靠「成员位置」去数。
    ///
    /// 几处刻意的选择：
    ///
    /// * **隐式的值在编译期算好**。第一个成员是 0，之后每个隐式成员是「上一个成员
    ///   的值 + 1」——显式值会重置这个序列（`B = 2` 后面的 `C` 就是 3）。
    ///   在运行期算就得让 `Name.new` 的前一个成员可见，多绕一圈没意义。
    /// * **序号保持整数/浮点的区别**：`A = 1.5` 后面的成员是 `2.5` 而不是 `2`，
    ///   打印出来也带 `.0`。
    /// * **不提供 `__eq`**：同值的两个成员是不同实例，两个枚举之间也不该判等。
    ///   比较仍是「同一个成员」才算相等。
    /// * 成员名不能是 `new` / `init` / `value` / `name` / `__index` / `__tostring` /
    ///   `_sunEnumType`——它们都是类表上的入口，占了就会把构造、取值或打印搞坏，
    ///   编译期直接报错。（实例字段初始化器带内部前缀，成员名撞不上，不在此列。）
    fn enum_stmt(
        &mut self,
        span: ir::Span,
        name: &ast::StringNode,
        members: &[(ast::StringNode, Option<ast::StringNode>)],
    ) -> Result<Vec<ir::Stmt>, Error> {
        // 先铺类骨架（`__index` / `_attrs` / `new`），后面再补方法、成员。
        // 复用 `class_stmt` 是刻意的：枚举和 class 必须是同一套元表形状，
        // 否则 `isof`（沿 `getmetatable` 链上溯）和 `match` 的 `isof` 模式就认不出来。
        let mut out = self.class_stmt(span, name, None, &[])?;
        let cls = name_of(name);
        let cls_span = sp(name.span);
        let class = || ir::Expr::name(cls.text.clone(), cls_span);

        // 继承基类：`setmetatable(名字, _G._SunEnum)`。
        // `init` / `value` / `name` / `__tostring` 都只有基类那一份
        // （`src/ir/runtime/enum.lua`，编译期压成一行注入），每个枚举不再各生成一套。
        out.push(ir::Stmt::call(
            ir::Expr::call(
                global("setmetatable", span),
                ir::Args::list(vec![class(), global("_SunEnum", span)]),
                span,
            ),
            span,
        ));

        // `_tostring` 要拼出 `名字.成员`，先把自己叫什么记在类表上。
        out.push(set_field(
            class(),
            ENUM_TYPE_FIELD,
            ir::Expr::string(name.node.as_str(), cls_span),
            cls_span,
        ));

        // 元方法**不沿 `__index` 继承**：Lua 查元方法只读元表的原始字段
        // （`luaT_gettmbyobj` 走 rawget），基类上的 `__tostring` 不会被看见，
        // 所以显式挂一份到类表上——函数体仍是基类那个。
        out.push(set_field(
            class(),
            "__tostring",
            ir::Expr::dot(global("_SunEnum", span), "__tostring", span),
            cls_span,
        ));

        let mut seen: Vec<&str> = Vec::new();
        let mut prev: Option<EnumValue> = None;

        for (member, explicit) in members {
            if seen.contains(&member.node.as_str()) {
                return Err(Error::new(
                    format!("枚举 `{}` 里成员 `{}` 出现了两次", name.node, member.node),
                    sp(member.span),
                ));
            }
            seen.push(member.node.as_str());
            if ENUM_RESERVED.contains(&member.node.as_str()) {
                return Err(Error::new(
                    format!(
                        "`{}` 是枚举类表上的入口（`new` / `init` / `value` / `name` / `__index` / `__tostring` / `_sunEnumType`），不能当成员名",
                        member.node
                    ),
                    sp(member.span),
                ));
            }

            let value = match explicit {
                Some(num) => EnumValue::parse(&num.node, sp(num.span))?,
                None => match prev {
                    Some(p) => p.succ(sp(member.span))?,
                    None => EnumValue::Int(0),
                },
            };
            prev = Some(value);

            let member_span = sp(member.span);
            let member_ref = || ir::Expr::dot(class(), member.node.as_str(), member_span);

            // `Name.A = Name.new(0)`
            out.push(set_field(
                class(),
                member.node.as_str(),
                ir::Expr::call(
                    ir::Expr::dot(class(), "new", member_span),
                    ir::Args::list(vec![value.expr(member_span)]),
                    member_span,
                ),
                member_span,
            ));

            // `Name[Name.A] = "A"`——反查表，键是那个实例本身
            out.push(ir::Stmt::assign(
                vec![ir::Expr::index(class(), member_ref(), member_span)],
                vec![ir::Expr::string(member.node.as_str(), member_span)],
                member_span,
            ));
        }

        Ok(out)
    }

    /// 赋值：`=` 直通，`+=` 之类展开成 `目标 = 目标 op 值`。
    fn assign(
        &mut self,
        targets: &[ast::AssignTargetNode],
        op: &ast::AssignOp,
        values: &[ast::ExprNode],
        span: ir::Span,
    ) -> Result<ir::Stmt, Error> {
        let Some(bin) = assign_binop(op) else {
            // `=`
            let lhs = self.targets(targets)?;
            let rhs = self.exprs(values)?;
            return Ok(ir::Stmt::assign(lhs, rhs, span));
        };

        // `a, b += 1, 2` 逐个展开成 `a, b = a + 1, b + 2`：
        // Lua 先算完右边再赋值，所以语义和「各自就地加」一致。
        // 唯一的差别是下标被求值两次（`t[f()] += 1` 会调两次 `f`），
        // 真要修就得引入临时变量，先记着。
        if targets.len() != values.len() {
            return Err(Error::new(
                format!(
                    "复合赋值要求左右个数一致，现在是 {} 个目标和 {} 个值",
                    targets.len(),
                    values.len()
                ),
                span,
            ));
        }

        let mut lhs = Vec::with_capacity(targets.len());
        let mut rhs = Vec::with_capacity(values.len());

        for (target, value) in targets.iter().zip(values) {
            let target = self.target(target)?;
            let value = self.expr(value)?;
            let combined_span = union(target.span, value.span);
            let combined = ir::Expr::bin(bin, target.clone(), value, combined_span);
            lhs.push(target);
            rhs.push(combined);
        }

        Ok(ir::Stmt::assign(lhs, rhs, span))
    }

    fn targets(&mut self, targets: &[ast::AssignTargetNode]) -> Result<Vec<ir::Expr>, Error> {
        let mut out = Vec::with_capacity(targets.len());
        for t in targets {
            out.push(self.target(t)?);
        }
        Ok(out)
    }

    fn target(&mut self, target: &ast::AssignTargetNode) -> Result<ir::Expr, Error> {
        let span = sp(target.span);
        Ok(match &target.node {
            ast::AssignTarget::Var(name) => {
                // 属性开着时 Lua 的 `<const>` 也会拦，但这里的报错带 Sun 的行列，
                // 而且属性关掉时（`--no-var-attrs`）这是唯一的防线。
                if self.constness(name) == Some(true) {
                    return Err(Error::new(
                        format!("`{}` 是 `const` 变量，不能再赋值", name),
                        span,
                    ));
                }
                ir::Expr::name(name.clone(), span)
            }
            ast::AssignTarget::Index { target, index } => {
                ir::Expr::index(self.expr(target)?, self.expr(index)?, span)
            }
        })
    }

    // -----------------------------------------------------------------
    // 跳转：break / continue
    // -----------------------------------------------------------------

    /// 找 `break` / `continue` 的目标构造。
    ///
    /// 不带标签就取**最内层循环**（`do` 块不算）；带标签就按名字找，内层优先
    /// （和 Lua 的标签可见性一致：内层同名标签遮外层）。标签只能往前找外层——
    /// 跳出函数体一定找不到，因为 [`Lowerer::function_block`] 会把栈清空。
    fn resolve_jump(
        &self,
        label: Option<&ast::StringNode>,
        kind: JumpKind,
        span: ir::Span,
    ) -> Result<usize, Error> {
        let Some(label) = label else {
            let target = self.frames.iter().rposition(|f| f.is_loop);
            return target.ok_or_else(|| {
                // 有带标签的 `do` 块在，就顺手提示一句（不然只说「不在循环里」很费解）
                match self.frames.iter().rev().find(|f| f.name.is_some()) {
                    Some(f) if kind == JumpKind::Break => {
                        let name = f.name.as_deref().unwrap_or("");
                        Error::new(
                            format!(
                                "`break` 只能跳出循环；要跳出带标签的 `do` 块请写 `break {name}`"
                            ),
                            span,
                        )
                    }
                    // `continue` 走到这儿说明栈里根本没有循环（有循环的话上面的
                    // `rposition` 早就找到了）；此时旁边的标签只可能标在 `do` 块上，
                    // 提示 `continue 名` 反而是误导，所以只报「不在循环里」。
                    _ => Error::new(format!("`{}` 只能出现在循环里", kind.verb()), span),
                }
            });
        };

        match self
            .frames
            .iter()
            .rposition(|f| f.name.as_deref() == Some(label.node.as_str()))
        {
            // `do` 块没有「下一轮」：它的末尾就是块尾，continue 过去会直接跳过
            // 后面所有语句，和 break 没区别，不如直接报错让用户改成语义明确的 break
            Some(i) if kind == JumpKind::Continue && !self.frames[i].is_loop => {
                let name = &label.node;
                Err(Error::new(
                    format!(
                        "标签 `{name}` 标的是 `do` 块：只能 `break {name}`，不能 `continue {name}`（`do` 块没有下一轮）"
                    ),
                    sp(label.span),
                ))
            }
            Some(i) => Ok(i),
            None => {
                let (name, verb) = (label.node.as_str(), kind.verb());
                Err(Error::new(
                    format!(
                        "找不到标签 `{name}`：`{verb} {name}` 只能跳到外层同名标签上（标签在声明处写 `label {name}:`）"
                    ),
                    sp(label.span),
                ))
            }
        }
    }

    /// 把 `break` / `continue` 落成真正的跳转。
    ///
    /// 目标就在本层（没隔着 `pcall` 闭包）时直接写 `break` / `goto`；
    /// 中间隔着 try 闭包就只能「把编号塞进 `{prefix}esc` + `return`」，
    /// 由那层 try 的收尾代码按编号跳过去（见 [`Self::escape_tail`]）。
    fn jump(&mut self, frame: usize, kind: JumpKind, span: ir::Span) -> Vec<ir::Stmt> {
        let boundary = self.frames[frame].boundary;
        let local = boundary == self.boundary_depth;

        // 最内层循环的 break 用原生写法：最短，而且不用生成落点标签
        let innermost_loop = self.frames.iter().rposition(|f| f.is_loop);
        if local && kind == JumpKind::Break && innermost_loop == Some(frame) {
            return vec![ir::Stmt::brk(span)];
        }

        // 落点标签是按需生成的：先记下来，出了构造再决定插不插
        let (id, label) = match kind {
            JumpKind::Break => {
                self.frames[frame].done_used = true;
                (self.frames[frame].done_id, self.frames[frame].done.clone())
            }
            JumpKind::Continue => {
                self.frames[frame].cont_used = true;
                (self.frames[frame].cont_id, self.frames[frame].cont.clone())
            }
        };

        if local {
            return vec![ir::Stmt::new(ir::StmtKind::Goto(label), span)];
        }

        let esc = self.esc_var(span);
        self.escaped.push(id);
        vec![
            ir::Stmt::assign(
                vec![ir::Expr::name(esc.text, esc.span)],
                vec![ir::Expr::int(id as i64, span)],
                span,
            ),
            ir::Stmt::ret(Vec::new(), span),
        ]
    }

    /// 开一层可跳转的构造，返回它在栈里的下标（出构造时交给 [`Self::pop_frame`]）。
    fn push_frame(
        &mut self,
        name: Option<&ast::StringNode>,
        is_loop: bool,
        span: ir::Span,
    ) -> usize {
        let id = self.frame_counter;
        self.frame_counter += 1;
        // 两个落点各占一个编号：`esc` 里存的就是它们，收尾处靠编号选 `goto` 目标。
        // 编号从 1 开始——`{prefix}esc` 用 0 表示「没有跳转」，不能和落点重号。
        let done_id = id * 2 + 1;
        let cont_id = id * 2 + 2;
        let done = self.internal(&format!("done{}", id), span);
        let cont = self.internal(&format!("continue{}", id), span);

        self.frames.push(Frame {
            is_loop,
            name: name.map(|n| n.node.clone()),
            boundary: self.boundary_depth,
            done,
            cont,
            done_id,
            cont_id,
            done_used: false,
            cont_used: false,
        });
        self.frames.len() - 1
    }

    /// 收掉一层构造，把它的状态交回来（`done` / `cont` 用没用上由调用方决定）。
    fn pop_frame(&mut self, index: usize) -> Frame {
        debug_assert_eq!(index + 1, self.frames.len(), "跳转目标必须后进先出");
        self.frames.pop().expect("栈非空（刚 push 过）")
    }

    // -----------------------------------------------------------------
    // try / catch
    // -----------------------------------------------------------------

    /// `import a.b.c [as m] [-> x, y as z]`
    ///
    /// 模块名就是路径各段用 `.` 连起来（`a.b.c` → `require("a.b.c")`），交给运行时
    /// 的 `package.path` 决定落到哪个文件——Sun 不在编译期解析路径，和 Lua 的
    /// `require` 保持同一套规则，编译目录镜像也就自然对得上。
    ///
    /// ```lua
    /// import a.b.c;              -- local c = require("a.b.c")
    /// import a.b.c as m;         -- local m = require("a.b.c")
    /// import a.b.c -> x, y as z; -- local x, z = {prefix}import1.x, {prefix}import1.y
    /// ```
    ///
    /// `->` 后面的每一项都是模块表的字段：第一个名字是字段名，`as` 后面是本地名
    /// （没写 `as` 就同名）。用临时变量接住 `require` 的结果，避免每个字段都调一次
    /// `require`（虽然 `package.loaded` 有缓存，但模块返回 `nil` 时行为会不一样）。
    fn import_stmt(
        &mut self,
        span: ir::Span,
        path: &[ast::StringNode],
        alias: Option<&ast::StringNode>,
        items: Option<&Vec<(ast::StringNode, Option<ast::StringNode>)>>,
    ) -> Result<Vec<ir::Stmt>, Error> {
        let module = path
            .iter()
            .map(|n| n.node.as_str())
            .collect::<Vec<_>>()
            .join(".");
        let req = ir::Expr::call(
            global("require", span),
            ir::Args::list(vec![ir::Expr::string(module, span)]),
            span,
        );

        let Some(items) = items else {
            // 没有 `->`：绑到路径最后一段（`as` 给了名字就用 `as` 的）
            let bind = alias
                .unwrap_or_else(|| path.last().expect("`import` 的路径至少有一段（语法保证）"));
            self.declare_all([(bind.node.as_str(), false)]);
            return Ok(vec![ir::Stmt::local(
                vec![ir::LocalName::plain(name_of(bind))],
                vec![req],
                span,
            )]);
        };

        // 有 `->`：先把模块放进一个变量，再把各项一一取出来。
        // 写了 `as m` 就直接用 `m` 当那个变量，不再多造临时名。
        let holder = match alias {
            Some(a) => {
                self.declare_all([(a.node.as_str(), false)]);
                name_of(a)
            }
            None => {
                self.import_counter += 1;
                self.internal(&format!("import{}", self.import_counter), span)
            }
        };

        let mut out = vec![ir::Stmt::local(
            vec![ir::LocalName::plain(holder.clone())],
            vec![req],
            span,
        )];

        let mut names = Vec::with_capacity(items.len());
        let mut values = Vec::with_capacity(items.len());
        for (field, as_name) in items {
            let bind = as_name.as_ref().unwrap_or(field);
            self.declare_all([(bind.node.as_str(), false)]);
            names.push(ir::LocalName::plain(name_of(bind)));
            values.push(ir::Expr::dot(
                ir::Expr::name(holder.text.clone(), span),
                field.node.as_str(),
                span,
            ));
        }
        out.push(ir::Stmt::local(names, values, span));
        Ok(out)
    }

    /// `match 目标 { 模式 [ if 守卫 ] { … } … }`
    ///
    /// 降级成一条 `do` 包住的「目标求值一次 + 若干条独立 if」：
    ///
    /// ```lua
    /// do
    ///     local __match1 = <目标>
    ///     local __matched1 = false
    ///     if not __matched1 and <结构条件1> then
    ///         local a = …                 -- 模式绑定
    ///         if <守卫1> then
    ///             __matched1 = true
    ///             <分支体1>
    ///         end
    ///     end
    ///     if not __matched1 and <结构条件2> then …
    /// end
    /// ```
    ///
    /// 目标先存进内部局部、而不是内联进每个条件：目标只能求值一次
    /// （可能带副作用），`match f() { … }` 里 `f` 只该跑一趟。
    ///
    /// 为什么不是 `if … elseif` 链：守卫失败时语义要求**继续试下一条分支**，
    /// 而 elseif 链在结构条件成立的那一刻就定死了走哪一支。LuaJIT 是 5.1、
    /// 没有 `goto`，所以用「已匹配」标志 + 独立 if。标志在分支体之前置位，
    /// 分支体里的 `return` / `break` / `continue` 照旧是原生跳转（没包闭包）。
    ///
    /// 守卫在**绑定之后**求值，可以引用模式绑定的名字。
    ///
    /// 没有 `else`：兜底写变量模式 `x { … }`（想筛一层就加守卫）。
    /// 一条分支都没有（`match x { }`）时整条语句**什么也不生成**，连目标都不求值。
    fn match_stmt(
        &mut self,
        span: ir::Span,
        target: &ast::ExprNode,
        branches: &[(ast::PatternNode, Option<ast::ExprNode>, ast::BlockNode)],
        r#else: Option<&ast::TopNode>,
    ) -> Result<Vec<ir::Stmt>, Error> {
        let id = self.match_counter;
        self.match_counter += 1;
        let subject = self.internal(&format!("match{}", id), span);
        let matched = self.internal(&format!("matched{}", id), span);

        // 空的 `match x { }` 一条分支都不生成，于是整条语句**什么也不留下**
        // （目标也不求值）：多用于条件编译掉的分支表，`match` 本身不该因此报错。
        if branches.is_empty() {
            return self.empty_match(r#else);
        }

        // 「任意匹配」和 `else` 是冲突的：变量模式（不带守卫）无条件成立，
        // 它后面的一切——包括 `else`——都成了死代码。与其生成一段永远不跑的东西，
        // 不如直接说清楚（加个守卫它就重新有意义了）。
        if let Some(else_node) = r#else {
            for (pattern, guard, _) in branches {
                if guard.is_none() && matches!(pattern.node, ast::Pattern::Var(_)) {
                    return Err(Error::new(
                        "`else` 永远不会执行：上面有一处变量模式（`名字`）已经无条件匹配所有值。\
                         删掉 `else`，或者给那条分支加个守卫",
                        sp(else_node.span),
                    ));
                }
            }
        }

        // 目标在前，模式里的表达式（`==` 右侧、计算键）按源码顺序跟在后面。
        let value = self.expr(target)?;
        let scrutinee = ir::Expr::name(subject.text.clone(), span);
        let matched_name = || ir::Expr::name(matched.text.clone(), span);

        // `do` 里先放两件东西：目标、已匹配标志。
        let mut stmts = vec![
            ir::Stmt::local(vec![ir::LocalName::plain(subject)], vec![value], span),
            ir::Stmt::local(
                vec![ir::LocalName::plain(matched.clone())],
                vec![ir::Expr::boolean(false, span)],
                span,
            ),
        ];

        for (pattern, guard, body) in branches {
            let mut conds: Vec<ir::Expr> = Vec::new();
            let mut binds: Vec<(ir::Name, ir::Expr)> = Vec::new();
            self.pattern(pattern, &scrutinee, &mut conds, &mut binds)?;

            let branch_span = sp(body.span);
            // 同一个模式里绑两次同名（`{ a, b = a }`）是笔误：Python 也直接报错，
            // 否则生成出来的 `local a, a = …` 谁赢全靠 Lua 的赋值顺序，太隐蔽。
            for (i, (name, _)) in binds.iter().enumerate() {
                if binds[..i].iter().any(|(n, _)| n.text == name.text) {
                    return Err(Error::new(
                        format!("`{}` 在同一个模式里绑定了两次", name.text),
                        name.span,
                    ));
                }
            }

            // 守卫要能看见绑定，所以先开一层装着绑定名的编译期作用域，
            // 把守卫和分支体一起降级，再收掉。
            let names: Vec<&str> = binds.iter().map(|(n, _)| n.text.as_str()).collect();
            self.scopes.push(HashMap::new());
            self.declare_all(names.iter().map(|n| (*n, false)));
            let guard = match guard {
                Some(g) => Some(self.expr(g)?),
                None => None,
            };
            let body_block = self.block(body)?;
            self.scopes.pop();

            let mut branch_stmts: Vec<ir::Stmt> = Vec::new();
            if !binds.is_empty() {
                // 结构条件已经保证这些值拿得到（`rawget` 不是 nil / 变量模式恒真），
                // 这里只做取值绑定
                let locals = binds
                    .iter()
                    .map(|(n, _)| ir::LocalName::plain(n.clone()))
                    .collect();
                let values = binds.iter().map(|(_, v)| v.clone()).collect();
                branch_stmts.push(ir::Stmt::local(locals, values, branch_span));
            }
            let set_matched = ir::Stmt::assign(
                vec![matched_name()],
                vec![ir::Expr::boolean(true, branch_span)],
                branch_span,
            );

            match guard {
                // `local a = …; if 守卫 then 已匹配 = true; 分支体 end`
                Some(cond) => {
                    let mut then_stmts = vec![set_matched];
                    then_stmts.extend(body_block.stmts);
                    branch_stmts.push(ir::Stmt::new(
                        ir::StmtKind::If {
                            arms: vec![ir::Arm {
                                cond,
                                body: ir::Block::new(then_stmts, branch_span),
                                span: branch_span,
                            }],
                            else_block: None,
                        },
                        branch_span,
                    ));
                }
                // 没有守卫：`local a = …; 已匹配 = true; 分支体`
                None => {
                    branch_stmts.push(set_matched);
                    branch_stmts.extend(body_block.stmts);
                }
            }

            // 结构条件前面挂着 `not 已匹配`：前面已经有分支命中就整条跳过。
            let not_matched = ir::Expr::un(ir::UnOp::Not, matched_name(), branch_span);
            let structural = and_all(conds, branch_span);
            let cond = ir::Expr::bin(ir::BinOp::And, not_matched, structural, branch_span);

            stmts.push(ir::Stmt::new(
                ir::StmtKind::If {
                    arms: vec![ir::Arm {
                        cond,
                        body: ir::Block::new(branch_stmts, branch_span),
                        span: branch_span,
                    }],
                    else_block: None,
                },
                branch_span,
            ));
        }

        // `else`：一条都没命中才跑。「还没匹配」是它的守卫，而它自己也可能是一条
        // `if … else if … else` 链——照样摊平成一条 `if`，不往 `else` 里塞 `if`。
        if let Some(else_node) = r#else {
            let else_span = sp(else_node.span);
            let not_matched = ir::Expr::un(ir::UnOp::Not, matched_name(), else_span);
            let (arms, tail) = self.else_chain(else_node, Some(not_matched))?;
            stmts.push(ir::Stmt::new(
                ir::StmtKind::If {
                    arms,
                    else_block: tail,
                },
                else_span,
            ));
        }

        Ok(vec![ir::Stmt::new(
            ir::StmtKind::Do(ir::Block::new(stmts, span)),
            span,
        )])
    }

    /// `match 目标 by 函数 { 分支值 [if 守卫] { … } } else { … }` —— 判定交给
    /// 用户给的函数，而不是内置的模式。
    ///
    /// 分支上写的是**普通表达式**（不是模式、也不绑定名字）。逐条求值
    /// `函数(目标, 分支值)`，返回真就算命中；`else` 是一条都没命中时跑的兜底。
    ///
    /// 生成形状（`match` 那套「标志 + 独立 if」原样沿用）：
    ///
    /// ```lua
    /// do
    ///     local __match0 = 目标
    ///     local __by0 = 函数                 -- 只求值一次
    ///     local __matched0 = false
    ///     if not __matched0 and __by0(__match0, 分支值) then
    ///         __matched0 = true
    ///         分支体
    ///     end
    ///     if not __matched0 then else 体 end
    /// end
    /// ```
    ///
    /// 几处刻意的选择：
    ///
    /// * 参数顺序是 `(目标, 分支值)`，和 `目标 == 分支值` 的左右一致；
    /// * 分支值**懒求值**：前面的分支命中后，后面的表达式求都不求（`and` 短路）；
    /// * 守卫挂在同一个 `if` 上，函数返回真之后才求值；守卫失败继续试下一条；
    /// * `else` 是**内联**的，不是闭包——里面的 `return` / `break` / `continue`
    ///   都是原生行为。
    fn match_by_stmt(
        &mut self,
        span: ir::Span,
        target: &ast::ExprNode,
        by: &ast::ExprNode,
        branches: &[(ast::ExprNode, Option<ast::ExprNode>, ast::BlockNode)],
        r#else: Option<&ast::TopNode>,
    ) -> Result<Vec<ir::Stmt>, Error> {
        let id = self.match_counter;
        self.match_counter += 1;
        let subject = self.internal(&format!("match{}", id), span);
        let matcher = self.internal(&format!("by{}", id), span);
        let matched = self.internal(&format!("matched{}", id), span);

        // 没有分支：和空的 `match x { }` 一样处理——有 `else` 就直接展开它。
        if branches.is_empty() {
            return self.empty_match(r#else);
        }

        let subject_value = self.expr(target)?;
        let matcher_value = self.expr(by)?;
        let subject_text = subject.text.clone();
        let matcher_text = matcher.text.clone();
        let subject_ref = || ir::Expr::name(subject_text.clone(), span);
        let matcher_ref = || ir::Expr::name(matcher_text.clone(), span);
        let matched_ref = || ir::Expr::name(matched.text.clone(), span);

        let mut stmts = vec![
            ir::Stmt::local(
                vec![ir::LocalName::plain(subject)],
                vec![subject_value],
                span,
            ),
            ir::Stmt::local(
                vec![ir::LocalName::plain(matcher)],
                vec![matcher_value],
                span,
            ),
            ir::Stmt::local(
                vec![ir::LocalName::plain(matched.clone())],
                vec![ir::Expr::boolean(false, span)],
                span,
            ),
        ];

        for (value, guard, body) in branches {
            let branch_span = sp(body.span);
            let value = self.expr(value)?;
            let hit = ir::Expr::call(
                matcher_ref(),
                ir::Args::list(vec![subject_ref(), value]),
                branch_span,
            );
            let not_matched = ir::Expr::un(ir::UnOp::Not, matched_ref(), branch_span);
            let mut cond = ir::Expr::bin(ir::BinOp::And, not_matched, hit, branch_span);
            if let Some(g) = guard {
                let g = self.expr(g)?;
                cond = ir::Expr::bin(ir::BinOp::And, cond, g, branch_span);
            }

            let mut body_stmts = vec![ir::Stmt::assign(
                vec![matched_ref()],
                vec![ir::Expr::boolean(true, branch_span)],
                branch_span,
            )];
            body_stmts.extend(self.block(body)?.stmts);

            stmts.push(ir::Stmt::new(
                ir::StmtKind::If {
                    arms: vec![ir::Arm {
                        cond,
                        body: ir::Block::new(body_stmts, branch_span),
                        span: branch_span,
                    }],
                    else_block: None,
                },
                branch_span,
            ));
        }

        // `else`：同样是「没匹配」的守卫；里面的 `if … else if …` 也照旧摊平。
        if let Some(else_node) = r#else {
            let else_span = sp(else_node.span);
            let not_matched = ir::Expr::un(ir::UnOp::Not, matched_ref(), else_span);
            let (arms, tail) = self.else_chain(else_node, Some(not_matched))?;
            stmts.push(ir::Stmt::new(
                ir::StmtKind::If {
                    arms,
                    else_block: tail,
                },
                else_span,
            ));
        }

        Ok(vec![ir::Stmt::new(
            ir::StmtKind::Do(ir::Block::new(stmts, span)),
            span,
        )])
    }

    /// 一个模式 → 若干条件 + 若干绑定。
    ///
    /// 条件之间 `and` 起来，全部成立才算匹配。绑定值在条件里已经用 `rawget`
    /// 读过一次，分支体开头会再读一次——都是无副作用的下标读，
    /// 不值得为省这一次而引入临时变量（那会让生成代码难读得多）。
    fn pattern(
        &mut self,
        pattern: &ast::PatternNode,
        subject: &ir::Expr,
        conds: &mut Vec<ir::Expr>,
        binds: &mut Vec<(ir::Name, ir::Expr)>,
    ) -> Result<(), Error> {
        let span = sp(pattern.span);
        match &pattern.node {
            // `== 值`：普通相等（会触发 `__eq`）
            ast::Pattern::Eq(value) => {
                let rhs = self.expr(&pattern_node(value, pattern.span))?;
                conds.push(ir::Expr::bin(
                    ir::BinOp::Eq,
                    subject.clone(),
                    rhs,
                    span,
                ));
            }

            // `raw == 值`：`rawequal`，不看 `__eq`
            ast::Pattern::RawEq(value) => {
                let rhs = self.expr(&pattern_node(value, pattern.span))?;
                conds.push(ir::Expr::call(
                    global("rawequal", span),
                    ir::Args::list(vec![subject.clone(), rhs]),
                    span,
                ));
            }

            // `isof 类`：沿元表链上溯，和 `isof` 运算符共用 `_SunIsof`
            ast::Pattern::Isof(class) => {
                let cls = self.expr(&pattern_node(class, pattern.span))?;
                conds.push(ir::Expr::call(
                    global("_SunIsof", span),
                    ir::Args::list(vec![subject.clone(), cls]),
                    span,
                ));
            }

            // `{ 键 = 名, 名, [expr] = 名 }`：**子集匹配**。
            //
            // 只要求模式里的键都在、值不是 nil；目标里**多出来的键不影响匹配**，
            // 和 Python 的 mapping pattern 一致。读取走 `rawget`：判定的是
            // 「表里真有这个键」，不触发 `__index`——否则数组取 `arr.len`
            // 总能拿到方法，`{ len }` 会把所有数组都匹配上。
            ast::Pattern::Table(fields) => {
                conds.push(is_table(subject, span));
                for (key, name) in fields {
                    let key = self.expr(key)?;
                    let got = rawget(subject, key, span);
                    conds.push(ir::Expr::bin(
                        ir::BinOp::Ne,
                        got.clone(),
                        ir::Expr::nil(span),
                        span,
                    ));
                    binds.push((name_of(name), got));
                }
            }

            // `[a, b, c]`：只匹配 **_SunArray 实例**，按位置绑定前 n 个元素（0 基）。
            //
            // 判定用 `getmetatable(目标) == _G._SunArray`，而不是「是表 + 有 0..n 的键」：
            // 普通表 `{[0] = 1, [1] = 2}` 长得像，但它没有 `push` / `len` / `iter`，
            // 长度也不由 `__sun_len` 记账——放进来当下标用，只会在后面莫名地炸。
            // 空 `[]` 同样要求是 _SunArray；元素比模式多不影响匹配。
            ast::Pattern::Array(names) => {
                conds.push(is_sun_array(subject, span));
                for (i, name) in names.iter().enumerate() {
                    let got = rawget(subject, ir::Expr::int(i as i64, span), span);
                    conds.push(ir::Expr::bin(
                        ir::BinOp::Ne,
                        got.clone(),
                        ir::Expr::nil(span),
                        span,
                    ));
                    binds.push((name_of(name), got));
                }
            }

            // `名字`：**变量模式**——无条件匹配，把整个目标绑到这个新名字上。
            //
            // 没有 `else` 了，兜底就写它：`x -> { … }`。因为它是恒真的，
            // 放在最后才是兜底；放前面会把后面的分支全吃掉（按书写顺序取第一条）。
            // 想顺便筛一层就加守卫：`n if n > 0 -> { … }`。
            ast::Pattern::Var(name) => {
                conds.push(ir::Expr::boolean(true, span));
                binds.push((ir::Name::new(name.clone(), span), subject.clone()));
            }
        }
        Ok(())
    }

    /// `try { B } catch e [by h] { C }`。
    ///
    /// 展开只有三块：
    ///
    /// ```lua
    /// local {prefix}ok, {prefix}err = pcall(function() B end)   -- 有 by 就是 xpcall(fn, h)
    /// if not {prefix}ok then local e = {prefix}err; C end
    /// -- 收尾：把 B 里逃出去的 return / break / continue 落实
    /// ```
    ///
    /// **C 是内联的**（不在闭包里）：这样 catch 里的 `return` / `break` / `continue`
    /// 就是原生跳转，C 自己抛的错也原样冒上来（traceback 完整），行为和 JS 的
    /// catch 块一致；只有 B 因为必须进 `pcall` 才需要逃逸标志。
    fn try_stmt(
        &mut self,
        span: ir::Span,
        try_body: &ast::BlockNode,
        catch: &ast::StringNode,
        by: Option<&ast::ExprNode>,
        catch_body: &ast::BlockNode,
    ) -> Result<Vec<ir::Stmt>, Error> {
        let ok = self.internal("ok", span);
        let err = self.internal("err", span);

        // 1) 受保护的块
        let body_vararg = block_uses_vararg(try_body);
        let mark = self.escaped.len();
        let body = self.in_try_closure(body_vararg, span, |me| me.block(try_body))?;
        // 只收**体里**逃出去的目标：catch 是内联的，它自己的跳转本来就是原生的
        //（真要穿出外层闭包，它自己就 `return` 走了，轮不到这里的收尾）
        let ids: Vec<usize> = self.escaped[mark..].to_vec();
        let body_fn = closure_expr(body, body_vararg, sp(try_body.span));

        let mut args = vec![body_fn];
        if body_vararg {
            // 闭包要 `...`，就在调用处把本函数的 `...` 透传进去
            args.push(ir::Expr::vararg(span));
        }
        let callee = if by.is_some() { "xpcall" } else { "pcall" };
        if let Some(h) = by {
            // `by` 后面那个表达式就是 xpcall 的第二个参数（在处理现场求值）
            let handler = self.expr(h)?;
            args.insert(1, handler);
        }
        let call = ir::Expr::call(global(callee, span), ir::Args::list(args), span);

        let mut out = vec![ir::Stmt::local(
            vec![
                ir::LocalName::plain(ok.clone()),
                ir::LocalName::plain(err.clone()),
            ],
            vec![call],
            span,
        )];

        // 2) catch：`if not ok then local e = err; C end`
        let catch_code = self.catch_body_block(catch, catch_body, &err)?;
        let cond = ir::Expr::un(ir::UnOp::Not, ir::Expr::name(ok.text.clone(), span), span);
        out.push(if_block(cond, catch_code, span));

        // 3) 收尾：把逃出去的 `return` / `break` / `continue` 落实
        out.extend(self.escape_tail(span, &ids));
        Ok(out)
    }

    /// catch 块：`local e = {prefix}err` + 用户代码。`e` 在块内可赋值（不是常量）。
    fn catch_body_block(
        &mut self,
        catch: &ast::StringNode,
        body: &ast::BlockNode,
        err: &ir::Name,
    ) -> Result<ir::Block, Error> {
        let bind = ir::Stmt::local(
            vec![ir::LocalName::plain(name_of(catch))],
            vec![ir::Expr::name(err.text.clone(), sp(catch.span))],
            sp(catch.span),
        );
        let mut block = self.block_named(body, &[catch.node.as_str()])?;
        block.stmts.insert(0, bind);
        Ok(block)
    }

    /// 进入一层 try 闭包：登记边界、接管 `...`，结束后原样恢复。
    ///
    /// 边界只影响「`break` / `continue` / `return` 怎么生成」，循环深度等状态保持
    /// 不变——闭包在语义上是透明的，它只是运行时多一层函数调用。
    fn in_try_closure<T>(
        &mut self,
        vararg: bool,
        span: ir::Span,
        f: impl FnOnce(&mut Self) -> Result<T, Error>,
    ) -> Result<T, Error> {
        if vararg && !self.vararg_ok {
            return Err(Error::new(
                "`try` 的块里用到了 `...`，但外层函数不是可变参数",
                span,
            ));
        }
        self.boundary_depth += 1;
        let outer = std::mem::replace(&mut self.vararg_ok, vararg);
        let result = f(self);
        self.vararg_ok = outer;
        self.boundary_depth -= 1;
        result
    }

    /// 生成一个内部标识符：`{prefix}{base}`。
    fn internal(&self, base: &str, span: ir::Span) -> ir::Name {
        ir::Name::new(format!("{}{}", self.prefix, base), span)
    }

    /// 取（必要时新建）当前函数的逃逸标志变量。
    fn ret_flag(&mut self, span: ir::Span) -> ir::Name {
        let text = format!("{}ret", self.prefix);
        let esc = self.escapes.last_mut().expect("逃逸标志必须在函数层里分配");
        esc.ret
            .get_or_insert_with(|| ir::Name::new(text, span))
            .clone()
    }

    /// 取（必要时新建）当前函数的「跳转编号」变量（见 [`Escapes::esc`]）。
    fn esc_var(&mut self, span: ir::Span) -> ir::Name {
        let text = format!("{}esc", self.prefix);
        let esc = self.escapes.last_mut().expect("逃逸标志必须在函数层里分配");
        esc.esc
            .get_or_insert_with(|| ir::Name::new(text, span))
            .clone()
    }

    /// try 语句的收尾：把 `{prefix}ret` / `{prefix}esc` 变成真正的跳转。
    ///
    /// `ids` 是这个 try **体**里逃出去的跳转编号（见 [`Self::try_stmt`]）。
    ///
    /// 编号对不上任何「本层」的落点，说明目标还在更外层的闭包外面，于是只写
    /// `return` 把这一层送出去，由外面那层的收尾接着处理（逐层递归，最终落在
    /// 目标所在的层上）。
    fn escape_tail(&mut self, span: ir::Span, ids: &[usize]) -> Vec<ir::Stmt> {
        let mut out = Vec::new();
        let Some(escapes) = self.escapes.last().cloned() else {
            return out;
        };
        // 收尾代码此刻还在不在别的 try 闭包里（在的话「送出去」就是再 return 一层）
        let inner = self.boundary_depth > 0;
        let plain_return = || ir::Block::new(vec![ir::Stmt::ret(Vec::new(), span)], span);

        if let Some(flag) = escapes.ret {
            let cond = ir::Expr::name(flag.text.clone(), span);
            let body = if inner {
                plain_return()
            } else {
                // return (_G.table.unpack or _G.unpack)({prefix}ret, 1, {prefix}ret.n)
                // 5.1/LuaJIT 只有全局 `unpack`，5.3+ 只在 `table` 里，两个都试一下
                let unpack = ir::Expr::bin(
                    ir::BinOp::Or,
                    ir::Expr::dot(global("table", span), "unpack", span),
                    global("unpack", span),
                    span,
                );
                let args = ir::Args::list(vec![
                    ir::Expr::name(flag.text.clone(), span),
                    ir::Expr::int(1, span),
                    ir::Expr::dot(ir::Expr::name(flag.text.clone(), span), "n", span),
                ]);
                let call = ir::Expr::call(unpack, args, span);
                ir::Block::new(vec![ir::Stmt::ret(vec![call], span)], span)
            };
            out.push(if_block(cond, body, span));
        }

        if ids.is_empty() {
            return out;
        }

        // 编号 → 本层的落点。同一个编号可能出现多次（同一个 try 里跳了两次），去重。
        let mut arms: Vec<(usize, ir::Name)> = Vec::new();
        for &id in ids {
            if arms.iter().any(|(i, _)| *i == id) {
                continue;
            }
            for frame in &self.frames {
                if frame.boundary != self.boundary_depth {
                    continue;
                }
                if frame.done_id == id {
                    arms.push((id, frame.done.clone()));
                    break;
                }
                if frame.cont_id == id {
                    arms.push((id, frame.cont.clone()));
                    break;
                }
            }
        }

        let esc = self.esc_var(span);
        let not_zero = ir::Expr::bin(
            ir::BinOp::Ne,
            ir::Expr::name(esc.text.clone(), span),
            ir::Expr::int(0, span),
            span,
        );

        if arms.is_empty() {
            // 全都要穿到更外层去：送一层出去（本层没有可落的地方）
            if inner {
                out.push(if_block(not_zero, plain_return(), span));
            }
            return out;
        }

        let arms: Vec<ir::Arm> = arms
            .into_iter()
            .map(|(id, label)| ir::Arm {
                cond: ir::Expr::bin(
                    ir::BinOp::Eq,
                    ir::Expr::name(esc.text.clone(), span),
                    ir::Expr::int(id as i64, span),
                    span,
                ),
                body: ir::Block::new(
                    vec![
                        // 落实之前先清零：变量是「每个函数一份」的，残留下来会让下一轮
                        // 循环（或外层循环的下一次）刚进 try 就又被弹出去
                        ir::Stmt::assign(
                            vec![ir::Expr::name(esc.text.clone(), esc.span)],
                            vec![ir::Expr::int(0, span)],
                            span,
                        ),
                        ir::Stmt::new(ir::StmtKind::Goto(label), span),
                    ],
                    span,
                ),
                span,
            })
            .collect();

        // 还有目标在更外层：派发链兜不住就送出去
        let chain = ir::Stmt::new(
            ir::StmtKind::If {
                arms,
                else_block: inner.then(plain_return),
            },
            span,
        );
        out.push(if_block(not_zero, ir::Block::new(vec![chain], span), span));

        out
    }

    // -----------------------------------------------------------------
    // 函数
    // -----------------------------------------------------------------

    fn func_body(
        &mut self,
        args: &[ast::ArgNode],
        body: &ast::BlockNode,
    ) -> Result<ir::FuncBody, Error> {
        self.func_body_with(args, body, None)
    }

    /// 同 [`Self::func_body`]，但可以额外补一个**隐式形参**（类方法的 `self`）。
    ///
    /// 隐式形参永远排在最前：`init(a)` → `function(self, a)`，正好对上 Lua 的方法调用
    /// 约定（`self:init(a)` 就是 `self.init(self, a)`）。用户在括号里再写一个同名
    /// 形参会生成非法的 `function(self, self, ...)`，所以这里直接拦住。
    fn func_body_with(
        &mut self,
        args: &[ast::ArgNode],
        body: &ast::BlockNode,
        implicit: Option<ir::Name>,
    ) -> Result<ir::FuncBody, Error> {
        self.func_body_impl(args, body, implicit, false)
    }

    /// 无形参、但可能变参的闭包体（`iife` 用：块里用到 `...` 就得把 `...` 接进来）。
    fn func_body_extra(&mut self, body: &ast::BlockNode, vararg: bool) -> Result<ir::FuncBody, Error> {
        self.func_body_impl(&[], body, None, vararg)
    }

    fn func_body_impl(
        &mut self,
        args: &[ast::ArgNode],
        body: &ast::BlockNode,
        implicit: Option<ir::Name>,
        extra_vararg: bool,
    ) -> Result<ir::FuncBody, Error> {
        let mut params = Vec::with_capacity(args.len() + 1);
        if let Some(name) = &implicit {
            params.push(ir::Param::new(name.clone()));
        }
        // 有形参表时 `...` 由 `Arg::Vararg` 决定；`iife` 这类没有形参表的闭包
        // 用 `extra_vararg` 直接开口（块里用到 `...` 就必须开）。
        let mut vararg = extra_vararg;
        // 有默认值的形参：降级后要在函数体开头补 `if name == nil then name = 默认值 end`
        let mut defaults: Vec<(ir::Name, &ast::ExprNode, ir::Span)> = Vec::new();

        for (i, arg) in args.iter().enumerate() {
            match &arg.node {
                ast::Arg::Normal {
                    name,
                    optional,
                    default,
                    ..
                } => {
                    // 隐式 `self` 已经占了第一位，括号里再来一个就是两个同名形参
                    if let Some(implicit) = &implicit {
                        if name.node == implicit.text {
                            return Err(Error::new(
                                format!(
                                    "实例方法自带隐式形参 `{}`，不能在括号里再写一遍（不需要它的方法加 `static`）",
                                    implicit.text
                                ),
                                sp(arg.span),
                            ));
                        }
                    }
                    // `?`（可选）与 `= 默认值` 互斥：
                    // 前者表示"调用方可以不传，函数里自己判断 nil"，
                    // 后者表示"不传就自动填这个值"，同时写出来语义冲突。
                    if *optional && default.is_some() {
                        return Err(Error::new(
                            format!(
                                "参数 `{}` 不能同时是可选参数（`?`）又带默认值；二者只能选一个",
                                name.node
                            ),
                            sp(arg.span),
                        ));
                    }
                    let name = name_of(name);
                    if let Some(default) = default {
                        defaults.push((name.clone(), default, sp(arg.span)));
                    }
                    params.push(ir::Param::new(name));
                }
                ast::Arg::Vararg { .. } => {
                    // `...` 必须是最后一个，也顺便把 `f(..., ...)` 挡掉
                    if i + 1 != args.len() {
                        return Err(Error::new(
                            "`...` 只能出现一次，且必须是最后一个形参",
                            sp(arg.span),
                        ));
                    }
                    vararg = true;
                }
            }
        }

        // 函数体（和默认值表达式）都在这个函数的 `...` 作用域里
        let outer_vararg = std::mem::replace(&mut self.vararg_ok, vararg);
        // 形参是函数体的局部变量：遮蔽外层同名 `const`，自己可以赋值
        self.scopes.push(HashMap::new());
        self.declare_all(params.iter().map(|p| (p.name.text.as_str(), false)));
        // 逃逸标志按函数分层：内层函数里的 `return` 只归它自己
        self.escapes.push(Escapes::default());

        let mut body = self.function_block(body)?;

        if !defaults.is_empty() {
            let mut prologue = Vec::with_capacity(defaults.len());
            for (name, default, span) in defaults {
                let value = self.expr(default)?;
                prologue.push(default_guard(name, value, span));
            }
            prologue.append(&mut body.stmts);
            body.stmts = prologue;
        }
        let escapes = self.escapes.pop().unwrap_or_default();
        prepend_escape_locals(&mut body, &escapes);
        self.scopes.pop();
        self.vararg_ok = outer_vararg;

        Ok(ir::FuncBody {
            params,
            vararg,
            span: body.span,
            body,
        })
    }

    /// 函数体是 `break` / `continue` / `return` 的边界：里面的跳转不能落到外层
    /// 循环、也不能穿出这层函数（try 闭包同理，一并清空）。
    ///
    /// `escaped` 也要一起换掉：里面那些跳转编号属于这个函数自己的收尾，
    /// 不能让外层的 try 误以为它们是从自己体内逃出来的。
    fn function_block(&mut self, body: &ast::BlockNode) -> Result<ir::Block, Error> {
        let frames = std::mem::take(&mut self.frames);
        let boundary = std::mem::replace(&mut self.boundary_depth, 0);
        let escaped = std::mem::take(&mut self.escaped);

        let result = self.block(body);

        self.frames = frames;
        self.boundary_depth = boundary;
        self.escaped = escaped;

        result
    }

    /// 循环体：开一层跳转目标，降级 body，最后按需补 `continue` 落点。
    ///
    /// `vars` 是这层循环引入的变量（`for i` / `for k, v in`），它们在新作用域里
    /// 登记成非 `const`，免得把外层的同名 `const` 误判进来。
    ///
    /// 返回体本身和这层的 [`Frame`]：`break` 的落点在循环**外面**，
    /// 得由调用方在循环语句后面补（[`with_done_label`]）。
    fn loop_body(
        &mut self,
        label: Option<&ast::StringNode>,
        body: &ast::BlockNode,
        vars: &[ir::Name],
    ) -> Result<(ir::Block, Frame), Error> {
        let index = self.push_frame(label, true, sp(body.span));

        let names: Vec<&str> = vars.iter().map(|n| n.text.as_str()).collect();
        let result = self.block_named(body, &names);

        let frame = self.pop_frame(index);
        let mut block = result?;
        if frame.cont_used {
            // 标签必须是块里最后一条语句，才能「跳到循环末尾」而不进入局部变量作用域
            block.stmts.push(ir::Stmt::new(
                ir::StmtKind::Label(frame.cont.clone()),
                ir::Span::DUMMY,
            ));
        }
        Ok((block, frame))
    }

    // -----------------------------------------------------------------
    // 表达式
    // -----------------------------------------------------------------

    fn exprs(&mut self, exprs: &[ast::ExprNode]) -> Result<Vec<ir::Expr>, Error> {
        let mut out = Vec::with_capacity(exprs.len());
        for e in exprs {
            out.push(self.expr(e)?);
        }
        Ok(out)
    }

    fn expr(&mut self, expr: &ast::ExprNode) -> Result<ir::Expr, Error> {
        let span = sp(expr.span);

        let lowered = match &expr.node {
            ast::Expr::Number(text) => ir::Expr::raw_number(text.clone(), span),
            ast::Expr::String(text) => ir::Expr::string(text.clone(), span),
            ast::Expr::Boolean(v) => ir::Expr::boolean(*v, span),
            ast::Expr::Nil => ir::Expr::nil(span),
            ast::Expr::Vararg => ir::Expr::vararg(span),
            ast::Expr::Var(name) => ir::Expr::name(name.clone(), span),

            // Sun 的 `[1, 2]` 就是 Lua 的位置字段表
            ast::Expr::Array(items) => {
                // 数组字面量从 0 开始计数，并挂上全局 `_SunArray` 元表：
                //   `[a, b]` → `_G.setmetatable({[0] = a, [1] = b, __sun_len = 2}, _G._SunArray)`
                // `__sun_len` 是 _SunArray 的 `len()` / `push()` 用的长度（Lua 的 `#`
                // 对 0 基表不可靠）。`_G.` 前缀防止用户声明同名局部变量遮蔽。
                // （`_SunArray` 类无条件注入到每个编译产物的第 1 行，这里不用再登记。）
                let mut fields = Vec::with_capacity(items.len() + 1);
                for (i, item) in items.iter().enumerate() {
                    let value = self.expr(item)?;
                    let field_span = sp(item.span);
                    fields.push(ir::Field {
                        kind: ir::FieldKind::Computed {
                            key: ir::Expr::int(i as i64, field_span),
                            value,
                        },
                        span: field_span,
                    });
                }
                fields.push(ir::Field {
                    kind: ir::FieldKind::Named {
                        name: ir::Name::new("__sun_len", span),
                        value: ir::Expr::int(items.len() as i64, span),
                    },
                    span,
                });
                let table = ir::Expr::table(fields, span);
                ir::Expr::call(
                    global("setmetatable", span),
                    ir::Args::list(vec![table, global("_SunArray", span)]),
                    span,
                )
            }

            ast::Expr::Table(pairs) => {
                let mut fields = Vec::with_capacity(pairs.len());
                for (key, value) in pairs {
                    let field_span = union(sp(key.span), sp(value.span));
                    let value = self.expr(value)?;
                    let kind = match &key.node {
                        // `{k = v}`：解析器把 k 存成了字符串，别当成变量求值
                        ast::Expr::String(name) => ir::FieldKind::Named {
                            name: ir::Name::new(name.clone(), sp(key.span)),
                            value,
                        },
                        // `{[e] = v}`
                        _ => ir::FieldKind::Computed {
                            key: self.expr(key)?,
                            value,
                        },
                    };
                    fields.push(ir::Field {
                        kind,
                        span: field_span,
                    });
                }
                ir::Expr::table(fields, span)
            }

            ast::Expr::Function { args, body, .. } => {
                ir::Expr::function(self.func_body(args, body)?, span)
            }

            ast::Expr::Not(inner) => ir::Expr::un(ir::UnOp::Not, self.expr(inner)?, span),
            ast::Expr::Len(inner) => ir::Expr::un(ir::UnOp::Len, self.expr(inner)?, span),
            // `raw oneofnonnegativeintborderorstrlenof x` → `_G.rawlen(x)`：同样是
            // 「边界」，只是**不看元表**（绕开 `__len`）。`rawlen` 是 5.2 才有的标准
            // 函数，LuaJIT / 5.1 没有——那两版加 `--no-rawlen`，这里改成 `#x`
            // （它们的 `#` 对表本来就不看 `__len`，和 `rawlen` 等价）。
            // 走的是编译期开关，**不注入任何运行时兜底**（见 [`Options::rawlen`]）。
            ast::Expr::RawLen(inner) => {
                let value = self.expr(inner)?;
                if self.opts.rawlen {
                    ir::Expr::call(global("rawlen", span), ir::Args::Paren(vec![value]), span)
                } else {
                    ir::Expr::un(ir::UnOp::Len, value, span)
                }
            }
            ast::Expr::Neg(inner) => ir::Expr::un(ir::UnOp::Neg, self.expr(inner)?, span),
            ast::Expr::BNot(inner) => ir::Expr::un(ir::UnOp::BNot, self.expr(inner)?, span),

            ast::Expr::TwoUnitOp {
                lhs,
                op: ast::TwoUnitOp::In,
                rhs,
            } => {
                // `x in t` → `t[x] ~= nil`：Lua 里「在表里」就是「下标不是 nil」
                // （会触发 `__index`，和 `t[x]` 的读写语义保持一致）。
                // 代价：运行期先算 `t` 再算 `x`，和源码里的书写顺序相反；
                // 想保持顺序就得包成闭包，这里不值得。
                let item = self.expr(lhs)?;
                let table = self.expr(rhs)?;
                let index = ir::Expr::index(table, item, span);
                ir::Expr::bin(ir::BinOp::Ne, index, ir::Expr::nil(span), span)
            }

            // `raw a == b` → `_G.rawequal(a, b)`：比较原值，不看 `__eq`。
            // 求值顺序和 Lua 的 `rawequal(a, b)` 一致（先 a 后 b）。
            ast::Expr::TwoUnitOp {
                lhs,
                op: ast::TwoUnitOp::RawEq,
                rhs,
            } => {
                let left = self.expr(lhs)?;
                let right = self.expr(rhs)?;
                ir::Expr::call(
                    global("rawequal", span),
                    ir::Args::Paren(vec![left, right]),
                    span,
                )
            }

            // `raw a in t` → `_G.rawget(t, a) ~= nil`：和 `in` 同构，只是绕开
            // `__index`（`in` 会触发元方法，`raw in` 只看表里真有的键）。
            ast::Expr::TwoUnitOp {
                lhs,
                op: ast::TwoUnitOp::RawIn,
                rhs,
            } => {
                let key = self.expr(lhs)?;
                let table = self.expr(rhs)?;
                let value = ir::Expr::call(
                    global("rawget", span),
                    ir::Args::Paren(vec![table, key]),
                    span,
                );
                ir::Expr::bin(ir::BinOp::Ne, value, ir::Expr::nil(span), span)
            }

            // `a isof C` → `_G._SunIsof(a, C)`：从 `a` 的元表沿
            // `getmetatable` 链往上走，链上出现 `C` 就是 true。
            //
            // 链正好对上类的降级形状（见 [`Self::class_stmt`]）：实例的元表是类表
            // 本身，类表的元表是父类，所以子类实例对父类也成立，不需要另存祖先表。
            // 求值顺序和源码一致（先 `a` 后 `C`）；`C` 为 nil 时返回 false，不报错。
            ast::Expr::TwoUnitOp {
                lhs,
                op: ast::TwoUnitOp::Isof,
                rhs,
            } => {
                let value = self.expr(lhs)?;
                let class = self.expr(rhs)?;
                ir::Expr::call(
                    global("_SunIsof", span),
                    ir::Args::list(vec![value, class]),
                    span,
                )
            }

            ast::Expr::TwoUnitOp { lhs, op, rhs } => {
                ir::Expr::bin(binop(op), self.expr(lhs)?, self.expr(rhs)?, span)
            }

            ast::Expr::Index { target, index } => {
                ir::Expr::index(self.expr(target)?, self.expr(index)?, span)
            }

            ast::Expr::Call { target, args } => {
                let func = self.expr(target)?;
                let args = ir::Args::Paren(self.exprs(args)?);
                ir::Expr::call(func, args, span)
            }

            ast::Expr::MethodCall { target, name, args } => {
                let obj = self.expr(target)?;
                let args = ir::Args::Paren(self.exprs(args)?);
                ir::Expr::method(obj, name_of(name), args, span)
            }

            // `obj:名字`（不带括号）——把 `obj` 绑好的闭包。
            //
            // 目标是**求值一次**再捕获的：`make():hit`、`a[i]:hit` 的接收者不应该
            // 每次调用都重算。所以生成一个立即调用的包壳，把值放进参数里：
            //
            // (function(__t) return function(...) return __t:名字(...) end end)(obj)
            //
            // 内层是 `...` + `return`，多返回值原样透传；名字在调用时才查表，
            // 和方法调用 `obj:名字(...)` 的语义一致（之后换掉方法也认）。
            ast::Expr::Bind { target, name } => {
                let self_name = self.internal("bind", span);
                let self_ref = || ir::Expr::name(self_name.text.clone(), span);
                let method_call = ir::Expr::method(
                    self_ref(),
                    name_of(name),
                    ir::Args::list(vec![ir::Expr::vararg(span)]),
                    span,
                );
                let bound = ir::Expr::function(
                    ir::FuncBody {
                        params: Vec::new(),
                        vararg: true,
                        span,
                        body: ir::Block::new(vec![ir::Stmt::ret(vec![method_call], span)], span),
                    },
                    span,
                );
                let wrapper = ir::Expr::function(
                    ir::FuncBody {
                        params: vec![ir::Param::new(self_name)],
                        vararg: false,
                        span,
                        body: ir::Block::new(vec![ir::Stmt::ret(vec![bound], span)], span),
                    },
                    span,
                );
                ir::Expr::call(
                    wrapper,
                    ir::Args::list(vec![self.expr(target)?]),
                    span,
                )
            }

            // `then if cond else otherwise`：Lua 没有三元运算符，展开成立即调用的闭包
            ast::Expr::IfExpr {
                cond,
                then,
                otherwise,
            } => self.ternary(cond, then, otherwise, span)?,

            // `iife { … }`：立即调用的匿名函数，块的值就是它的返回值。
            //
            // 它不是「透明的块」：`return` 返回的是这个闭包（`let x = iife { return 1; }`
            // 才是它存在的理由），`break` / `continue` 也落不到外层循环——和
            // `function() { … }` 一样是函数边界，所以直接复用函数体那套边界处理。
            // 块里用到 `...` 时闭包变参、调用处把 `...` 透传，和三元表达式一致。
            ast::Expr::Iife(body) => {
                let vararg = block_uses_vararg(body);
                if vararg && !self.vararg_ok {
                    return Err(Error::new(
                        "`iife` 的块里用了 `...`，但外层函数不是可变参数",
                        span,
                    ));
                }
                let func = ir::Expr::function(self.func_body_extra(body, vararg)?, span);
                let args = if vararg {
                    ir::Args::list(vec![ir::Expr::vararg(span)])
                } else {
                    ir::Args::empty()
                };
                ir::Expr::call(func, args, span)
            }

            // 模板字符串：文本段 + 插值段拼成一串 `..`
            ast::Expr::Tmpl { former, last } => self.template(former, last, span)?,

            // 语法层唯一的「错误节点」：只在它自己没路可走时才被构造出来
            //（现在只有 `Concat` 的兜底分支会产它）。树里可以留错，编译器不该崩，
            // 所以这里照常报一条普通编译错误，位置就用节点自己的 span。
            ast::Expr::Err(message) => return Err(Error::new(message.clone(), span)),
        };

        Ok(lowered)
    }

    /// 模板字符串 → 右结合的一串 `..`。
    ///
    /// `former` 的每一对是「一段文本 + 紧跟其后的插值」，`last` 是收尾的文本段
    /// （`` `a$x$b` `` 是 `[("a", x)]` + `"b"`）。
    ///
    /// 文本段直接当字符串字面量；插值段一律过 `_G.tostring`——Lua 的 `..` 只认
    /// 字符串和数字，`nil` / 表 / 布尔会**直接报错**，而模板的语义是「把值写成文本」。
    /// 走 `_G` 而不是裸写 `tostring`：用户完全可以声明一个同名的局部变量。
    ///
    /// 空文本段直接丢掉（`` `a$x$` `` 的 `last` 就是空串，不需要 `.. ""`）；
    /// 丢完一个不剩（`` `` ``）就是空字符串字面量。
    fn template(
        &mut self,
        former: &[(ast::StringNode, ast::ExprNode)],
        last: &ast::StringNode,
        span: ir::Span,
    ) -> Result<ir::Expr, Error> {
        // 最多 `former.len() * 2 + 1` 段，实际会少（空文本被跳过）
        let mut pieces: Vec<ir::Expr> = Vec::with_capacity(former.len() * 2 + 1);
        for (text, interpolation) in former {
            push_text(&mut pieces, text);
            let value_span = sp(interpolation.span);
            let value = self.expr(interpolation)?;
            pieces.push(ir::Expr::call(
                global("tostring", value_span),
                ir::Args::Paren(vec![value]),
                value_span,
            ));
        }
        push_text(&mut pieces, last);

        let mut iter = pieces.into_iter().rev();
        let Some(mut acc) = iter.next() else {
            // 没有任何段落（`` `` ``，或只有空文本）：空串
            return Ok(ir::Expr::string(String::new(), span));
        };
        // `..` 在 Lua 里右结合，IR 也照着右结合建树，免得发射器补一堆括号
        for piece in iter {
            let piece_span = piece.span;
            acc = ir::Expr::bin(ir::BinOp::Concat, piece, acc, piece_span);
        }
        Ok(acc)
    }

    /// 三元表达式 → `(function() if cond then return A else return B end end)()`。
    ///
    /// 为什么不用 `(cond and A) or B`：A 为 `false` / `nil` 时会把 B 也算上，
    /// 静默算错。闭包是唯一"只求值一支、且值原样带出"的写法（代价是一次调用）。
    fn ternary(
        &mut self,
        cond: &ast::ExprNode,
        then: &ast::ExprNode,
        otherwise: &ast::ExprNode,
        span: ir::Span,
    ) -> Result<ir::Expr, Error> {
        let cond_span = sp(cond.span);
        let then_span = sp(then.span);
        let else_span = sp(otherwise.span);

        let cond = self.expr(cond)?;
        let then_value = self.expr(then)?;
        let else_value = self.expr(otherwise)?;

        // 分支里用到 `...` 时，闭包必须是可变参数，并在调用处把 `...` 透传进去，
        // 否则生成的 `function()` 里出现 `...` 是非法 Lua。
        let vararg = uses_vararg(then) || uses_vararg(otherwise);
        if vararg && !self.vararg_ok {
            return Err(Error::new(
                "三元表达式的值里不能使用 `...`（外层函数不是可变参数）",
                span,
            ));
        }

        let arm = ir::Arm {
            cond,
            body: ir::Block::new(vec![ir::Stmt::ret(vec![then_value], then_span)], then_span),
            span: union(cond_span, then_span),
        };
        let else_block =
            ir::Block::new(vec![ir::Stmt::ret(vec![else_value], else_span)], else_span);
        let if_stmt = ir::Stmt::new(
            ir::StmtKind::If {
                arms: vec![arm],
                else_block: Some(else_block),
            },
            span,
        );

        let func = ir::Expr::function(
            ir::FuncBody {
                params: Vec::new(),
                vararg,
                body: ir::Block::new(vec![if_stmt], span),
                span,
            },
            span,
        );
        let args = if vararg {
            ir::Args::list(vec![ir::Expr::vararg(span)])
        } else {
            ir::Args::empty()
        };
        Ok(ir::Expr::call(func, args, span))
    }
}

/// 默认值形参的前置守卫：`if x == nil then x = 默认值 end`。
///
/// 放在函数体最前面、按形参顺序生成，所以后面的默认值可以引用前面已经补好的参数。
fn default_guard(name: ir::Name, value: ir::Expr, span: ir::Span) -> ir::Stmt {
    let param = ir::Expr::name(name.text.clone(), name.span);
    let cond = ir::Expr::bin(
        ir::BinOp::Eq,
        ir::Expr::name(name.text, name.span),
        ir::Expr::nil(ir::Span::DUMMY),
        span,
    );

    let body = ir::Block::new(
        vec![ir::Stmt::assign(vec![param], vec![value], span)],
        ir::Span::DUMMY,
    );

    ir::Stmt::new(
        ir::StmtKind::If {
            arms: vec![ir::Arm { cond, body, span }],
            else_block: None,
        },
        span,
    )
}

/// `标志 = 值`，一句赋值。
fn set_flag(flag: ir::Name, value: ir::Expr, span: ir::Span) -> ir::Stmt {
    ir::Stmt::assign(
        vec![ir::Expr::name(flag.text, flag.span)],
        vec![value],
        span,
    )
}

/// `obj.field = value`（字段名是字符串，关键字会被 printer 写成 `obj["end"]`）。
fn set_field(obj: ir::Expr, field: &str, value: ir::Expr, span: ir::Span) -> ir::Stmt {
    ir::Stmt::assign(vec![ir::Expr::dot(obj, field, span)], vec![value], span)
}

/// 枚举类表上存「自己叫什么」的字段：`__tostring` 拿它拼 `名字.成员`。
///
/// （序号那个字段 `_sunEnumNumber` 只活在运行时基类 `runtime/enum.lua` 里，
/// 降级代码不直接碰它。）
const ENUM_TYPE_FIELD: &str = "_sunEnumType";

/// 枚举成员不能用的名字：`new` / `__index` 是类骨架、`init` / `value` / `name` /
/// `__tostring` 是基类给的入口、`_sunEnumType` 是枚举自己的类型名。占了就会把构造、
/// 取值或打印搞坏，编译期直接报错。
///
/// 实例字段初始化器那个字段不在列——它带 `__sun_internal_` 前缀，且编译器会挑一个
/// 源码里没出现过的前缀（见 `internal_prefix`），成员名撞不上。
const ENUM_RESERVED: [&str; 7] = [
    "new",
    "init",
    "value",
    "name",
    "__index",
    "__tostring",
    "_sunEnumType",
];

/// 枚举成员的值：编译期就算好的数字。
///
/// Sun 的数字字面量只有 `[0-9]+(\.[0-9]+)?` 两种形状（见 lexer 的 `NUMBER`），
/// 所以这里只有整数/浮点两条路，不用管十六进制和指数写法。
#[derive(Clone, Copy, Debug)]
enum EnumValue {
    Int(i64),
    Float(f64),
}

impl EnumValue {
    fn parse(text: &str, span: ir::Span) -> Result<Self, Error> {
        if text.contains('.') {
            text.parse::<f64>()
                .map(EnumValue::Float)
                .map_err(|_| Error::new(format!("枚举值 `{}` 不是合法的数字", text), span))
        } else {
            text.parse::<i64>()
                .map(EnumValue::Int)
                .map_err(|_| Error::new(format!("枚举值 `{}` 超出 64 位整数范围", text), span))
        }
    }

    /// 下一个隐式成员的值：整数加 1 保持整数，浮点加 1 保持浮点。
    fn succ(self, span: ir::Span) -> Result<Self, Error> {
        match self {
            EnumValue::Int(v) => v
                .checked_add(1)
                .map(EnumValue::Int)
                .ok_or_else(|| Error::new("枚举的隐式值超出 64 位整数范围", span)),
            EnumValue::Float(v) => Ok(EnumValue::Float(v + 1.0)),
        }
    }

    fn expr(self, span: ir::Span) -> ir::Expr {
        match self {
            EnumValue::Int(v) => ir::Expr::int(v, span),
            EnumValue::Float(v) => ir::Expr::float(v, span),
        }
    }
}

/// 类成员不能占用的两个名字：`new`（编译器生成的构造入口）和 `__index`
/// （类表到实例的索引链，占了它整个类的方法就都找不到了）。
fn check_member_name(name: &ast::StringNode) -> Result<(), Error> {
    match name.node.as_str() {
        "new" => Err(Error::new(
            "`new` 是编译器生成的构造入口，自定义初始化请写在 `init` 里",
            sp(name.span),
        )),
        "__index" => Err(Error::new(
            "`__index` 是类表到实例的索引链，不能当成员名（否则实例找不到方法）",
            sp(name.span),
        )),
        _ => Ok(()),
    }
}

/// 把 `return` 的一串值打包成一张表（`n` 记个数，尾部 `nil` 不丢）。
///
/// 单个值能数清楚时直接写字面量 `{n = 2, v1, v2}`；但**最后一个值是调用或 `...`**
/// 时它的展开是运行期才知道的（`return f()` 可能是 3 个值），字面量的 `n` 会算错、
/// 出口处 `unpack(t, 1, t.n)` 就会把多值截成一个。这种时候走 `table.pack`：
/// 它按实际个数记 `n`。5.1/LuaJIT 没有 `table.pack` 的场合用等价闭包顶上
/// （和 `escape_tail` 里 `table.unpack or unpack` 是同一个思路）。
fn packed_return(values: Vec<ir::Expr>, span: ir::Span) -> ir::Expr {
    if values.last().map_or(false, is_multi_value) {
        let pack = ir::Expr::bin(
            ir::BinOp::Or,
            ir::Expr::dot(global("table", span), "pack", span),
            ir::Expr::function(
                ir::FuncBody {
                    params: Vec::new(),
                    vararg: true,
                    body: ir::Block::new(
                        vec![ir::Stmt::ret(vec![pack_fallback(span)], span)],
                        span,
                    ),
                    span,
                },
                span,
            ),
            span,
        );
        return ir::Expr::call(pack, ir::Args::list(values), span);
    }

    let mut fields = Vec::with_capacity(values.len() + 1);
    fields.push(ir::Field {
        kind: ir::FieldKind::Named {
            name: ir::Name::new("n", span),
            value: ir::Expr::int(values.len() as i64, span),
        },
        span,
    });
    for v in values {
        fields.push(ir::Field::pos(v));
    }
    ir::Expr::table(fields, span)
}

/// `{n = select("#", ...), ...}`——`table.pack` 的手写等价物。
fn pack_fallback(span: ir::Span) -> ir::Expr {
    ir::Expr::table(
        vec![
            ir::Field {
                kind: ir::FieldKind::Named {
                    name: ir::Name::new("n", span),
                    value: ir::Expr::call(
                        global("select", span),
                        ir::Args::list(vec![ir::Expr::string("#", span), ir::Expr::vararg(span)]),
                        span,
                    ),
                },
                span,
            },
            ir::Field::pos(ir::Expr::vararg(span)),
        ],
        span,
    )
}

/// 这个表达式在「列表最后一位」时会不会展开成多个值（Lua 的规则：调用和 `...` 会）。
fn is_multi_value(e: &ir::Expr) -> bool {
    matches!(
        e.kind,
        ir::ExprKind::Call { .. } | ir::ExprKind::Method { .. } | ir::ExprKind::Vararg
    )
}

/// `if cond then body end`
fn if_block(cond: ir::Expr, body: ir::Block, span: ir::Span) -> ir::Stmt {
    ir::Stmt::new(
        ir::StmtKind::If {
            arms: vec![ir::Arm { cond, body, span }],
            else_block: None,
        },
        span,
    )
}

/// `function(...) body end`（`vararg` 决定要不要 `...`）
fn closure_expr(body: ir::Block, vararg: bool, span: ir::Span) -> ir::Expr {
    ir::Expr::function(
        ir::FuncBody {
            params: Vec::new(),
            vararg,
            body,
            span,
        },
        span,
    )
}

/// 把 `local {prefix}ret` / `local {prefix}brk` / `local {prefix}cont` 插到函数体最前面。
///
/// 声明必须在最前面：try 生成的闭包要先把它们当上值捕获，后面赋值才写得进去。
fn prepend_escape_locals(block: &mut ir::Block, esc: &Escapes) {
    let mut decls = Vec::new();
    if let Some(name) = &esc.ret {
        decls.push(ir::Stmt::local(
            vec![ir::LocalName::plain(name.clone())],
            Vec::new(),
            ir::Span::DUMMY,
        ));
    }
    if let Some(name) = &esc.esc {
        // 初值必须是 0：收尾处一律用 `esc ~= 0` 判断「有人逃出去了」，
        // 声明成 nil 的话这个条件恒为真。
        decls.push(ir::Stmt::local(
            vec![ir::LocalName::plain(name.clone())],
            vec![ir::Expr::int(0, ir::Span::DUMMY)],
            ir::Span::DUMMY,
        ));
    }
    if !decls.is_empty() {
        decls.append(&mut block.stmts);
        block.stmts = decls;
    }
}

/// 循环 / 带标签的块之后补 `break` 的落点（有人跳过来才插）。
///
/// 放在构造**外面**：`::done::` 之后的语句就是 `break` 之后的下一句，
/// 从构造里往外 `goto` 是合法的（只跳出作用域，不跳进去）。
fn with_done_label(mut stmts: Vec<ir::Stmt>, frame: &Frame, span: ir::Span) -> Vec<ir::Stmt> {
    if frame.done_used {
        stmts.push(ir::Stmt::new(ir::StmtKind::Label(frame.done.clone()), span));
    }
    stmts
}

/// 块里有没有用到 `...`（不进入嵌套函数的函数体）。
///
/// try 的块要被包进 `function()`，用到 `...` 就得生成 `function(...)` 并在调用处
/// 透传，否则生成的 Lua 是语法错误。
fn block_uses_vararg(block: &ast::BlockNode) -> bool {
    tops_use_vararg(&block.node)
}

/// [`block_uses_vararg`] 的切片版：`match` 的分支体是裸 `Vec<TopNode>`。
fn tops_use_vararg(tops: &[ast::TopNode]) -> bool {
    tops.iter().any(top_uses_vararg)
}

fn top_uses_vararg(top: &ast::TopNode) -> bool {
    match &top.node {
        // 嵌套函数自己的 `...` 归它自己
        ast::Top::Function { .. } => false,
        ast::Top::Let { values, .. } => values
            .as_ref()
            .map_or(false, |vs| vs.iter().any(uses_vararg)),
        ast::Top::Assign {
            targets, values, ..
        } => targets.iter().any(target_uses_vararg) || values.iter().any(uses_vararg),
        ast::Top::Return { values } => values.iter().any(uses_vararg),
        // `throw ...;` 在 try 体里同样要透传 `...`
        ast::Top::Throw { value, offset } => {
            uses_vararg(value) || offset.as_ref().map_or(false, uses_vararg)
        }
        // `import` 只有标识符，碰不到 `...`
        ast::Top::Import { .. } => false,
        ast::Top::Break(_) | ast::Top::Continue(_) => false,
        ast::Top::Block { body, .. } => block_uses_vararg(body),
        // `if` 的每一臂、以及 `else` 后面嫁接的东西（`else if` / `else match`）都就地求值
        ast::Top::If {
            cond,
            body,
            r#else,
        } => {
            uses_vararg(cond)
                || block_uses_vararg(body)
                || r#else.as_ref().map_or(false, |e| top_uses_vararg(e))
        }
        ast::Top::While { cond, body, .. } => uses_vararg(cond) || block_uses_vararg(body),
        ast::Top::RepeatUntil { body, cond, .. } => block_uses_vararg(body) || uses_vararg(cond),
        ast::Top::ForIn { values, body, .. } => {
            values.iter().any(uses_vararg) || block_uses_vararg(body)
        }
        ast::Top::For {
            start,
            end,
            step,
            body,
            ..
        } => {
            uses_vararg(start)
                || uses_vararg(end)
                || step.as_ref().map_or(false, uses_vararg)
                || block_uses_vararg(body)
        }
        ast::Top::Call { target, args } => uses_vararg(target) || args.iter().any(uses_vararg),
        ast::Top::MethodCall { target, args, .. } => {
            uses_vararg(target) || args.iter().any(uses_vararg)
        }
        ast::Top::Try {
            try_body,
            catch_body,
            ..
        } => {
            // 嵌套的 try 会自己再包一层闭包，但它也靠外层把 `...` 透传下来
            block_uses_vararg(try_body) || block_uses_vararg(catch_body)
        }
        // 类的方法体都是新函数，`...` 归它们自己。只有**就地求值**的部分要用外层的：
        // `extends` 表达式、静态字段初值、成员装饰器。实例字段的初值会被挪进
        // `_attrs(self)`（那里没有 `...`，降级时已经单独报错了）。
        ast::Top::Class {
            decorators,
            extends,
            members,
            ..
        } => {
            extends.as_ref().map_or(false, uses_vararg)
                || decorators.iter().any(uses_vararg)
                || members.iter().any(|m| match &m.node {
                    ast::Member::Attr {
                        is_static: true,
                        value: Some(v),
                        ..
                    } => uses_vararg(v),
                    ast::Member::Method { decorators, .. } => decorators.iter().any(uses_vararg),
                    _ => false,
                })
        }
        // `enum` 的成员只有名字和数字字面量，碰不到 `...`
        ast::Top::Enum { .. } => false,
        // `match` 就地求值：目标、模式里的表达式（`==` 右侧、计算键）都在外层；
        // 分支体是内联的（不包闭包），所以也要按外层算。
        // 守卫和分支体都是**内联**的（不包闭包），`...` 要按外层算；
        // 模式里的表达式（`==` 右侧、计算键）同样就地求值。
        ast::Top::Match {
            target,
            branches,
            r#else,
        } => {
            uses_vararg(target)
                || branches.iter().any(|(pattern, guard, body)| {
                    pattern_uses_vararg(pattern)
                        || guard.as_ref().map_or(false, uses_vararg)
                        || block_uses_vararg(body)
                })
                || r#else.as_ref().map_or(false, |e| top_uses_vararg(e))
        }
        // `match by` 的目标、比较函数、分支值、守卫、分支体、`else` 全在原位求值。
        ast::Top::MatchBy {
            target,
            by,
            branches,
            r#else,
        } => {
            uses_vararg(target)
                || uses_vararg(by)
                || branches.iter().any(|(value, guard, body)| {
                    uses_vararg(value)
                        || guard.as_ref().map_or(false, uses_vararg)
                        || block_uses_vararg(body)
                })
                || r#else.as_ref().map_or(false, |e| top_uses_vararg(e))
        }
    }
}

/// 模式里的表达式用不用 `...`（`{ 名 }` 这种纯绑定碰不到）。
fn pattern_uses_vararg(pattern: &ast::PatternNode) -> bool {
    match &pattern.node {
        ast::Pattern::Eq(e) | ast::Pattern::RawEq(e) | ast::Pattern::Isof(e) => {
            expr_uses_vararg(e)
        }
        ast::Pattern::Table(fields) => fields.iter().any(|(key, _)| uses_vararg(key)),
        // `[a, b]` 和变量模式 `x` 只有名字
        ast::Pattern::Array(_) | ast::Pattern::Var(_) => false,
    }
}

/// 模式里的表达式是裸 [`ast::Expr`]（`Pattern::Eq(Expr)` 之类，不带节点外壳），
/// 降级前补上模式自己的 span：报错定位落在模式上就够了。
fn pattern_node(value: &ast::Expr, span: (usize, usize)) -> ast::ExprNode {
    ast::Node {
        node: value.clone(),
        span,
    }
}

/// `_G.rawget(t, k)`——按「表里真有的键」取值，不触发 `__index`。
fn rawget(table: &ir::Expr, key: ir::Expr, span: ir::Span) -> ir::Expr {
    ir::Expr::call(
        global("rawget", span),
        ir::Args::list(vec![table.clone(), key]),
        span,
    )
}

/// `_G.type(x) == "table"`——给表/数组模式做前置守卫。
///
/// 没有这道守卫，`match 42 { {x} -> … }` 会直接崩在 `rawget(42, "x")` 上；
/// 有不匹配才是模式匹配该有的行为。
fn is_table(subject: &ir::Expr, span: ir::Span) -> ir::Expr {
    let ty = ir::Expr::call(global("type", span), ir::Args::list(vec![subject.clone()]), span);
    ir::Expr::bin(
        ir::BinOp::Eq,
        ty,
        ir::Expr::string("table", span),
        span,
    )
}

/// `_G.getmetatable(x) == _G._SunArray`——数组模式的守卫。
///
/// 数组字面量降级成 `setmetatable({ [0] = …, __sun_len = n }, _G._SunArray)`，
/// 所以「元表就是那个类表」正好等于「是数组」。`[]` 的语义也因此和表模式不同：
/// 表模式认所有表，数组模式只认 `_SunArray`。
///
/// `getmetatable` 对非表值不报错（返回该类型的元表或 nil），不需要额外 type 检查。
fn is_sun_array(subject: &ir::Expr, span: ir::Span) -> ir::Expr {
    let meta = ir::Expr::call(
        global("getmetatable", span),
        ir::Args::list(vec![subject.clone()]),
        span,
    );
    ir::Expr::bin(ir::BinOp::Eq, meta, global("_SunArray", span), span)
}

/// 把若干条件用 `and` 串起来（左结合，和 `a and b and c` 一致）。
///
/// 至少有一条——每个模式都会往里放东西（表/数组模式先放 `type` 守卫）。
fn and_all(mut conds: Vec<ir::Expr>, span: ir::Span) -> ir::Expr {
    let first = conds.remove(0);
    conds
        .into_iter()
        .fold(first, |acc, next| ir::Expr::bin(ir::BinOp::And, acc, next, span))
}

fn target_uses_vararg(target: &ast::AssignTargetNode) -> bool {
    match &target.node {
        ast::AssignTarget::Var(_) => false,
        ast::AssignTarget::Index { target, index } => uses_vararg(target) || uses_vararg(index),
    }
}

fn binop(op: &ast::TwoUnitOp) -> ir::BinOp {
    use ast::TwoUnitOp as S;
    use ir::BinOp as L;

    match op {
        S::Pow => L::Pow,
        S::Mul => L::Mul,
        S::Div => L::Div,
        S::FloorDiv => L::IDiv,
        S::Rem => L::Mod,
        S::Add => L::Add,
        S::Sub => L::Sub,
        S::Concat => L::Concat,
        S::LShift => L::Shl,
        S::RShift => L::Shr,
        S::BAnd => L::BAnd,
        S::BOr => L::BOr,
        S::BXor => L::BXor,
        S::GT => L::Gt,
        S::LT => L::Lt,
        S::GTE => L::Ge,
        S::LTE => L::Le,
        S::NE => L::Ne,
        S::Eq => L::Eq,
        S::And => L::And,
        S::Or => L::Or,
        // `in` / `raw in` / `raw ==` 都要在 expr() 里展开成别的形状
        // （`t[x] ~= nil` / `_G.rawget(t, x) ~= nil` / `_G.rawequal(a, b)`），
        // 没有一对一的 Lua 运算符，走不到这里。
        S::In => unreachable!("`in` 由 expr() 单独降级，不走 binop"),
        S::RawIn => unreachable!("`raw in` 由 expr() 单独降级成 _G.rawget，不走 binop"),
        S::RawEq => unreachable!("`raw ==` 由 expr() 单独降级成 _G.rawequal，不走 binop"),
        S::Isof => unreachable!("`isof` 由 expr() 单独降级成 _G._SunIsof，不走 binop"),
    }
}

fn assign_binop(op: &ast::AssignOp) -> Option<ir::BinOp> {
    use ast::AssignOp as S;

    Some(match op {
        S::Common => return None,
        S::Pow => ir::BinOp::Pow,
        S::Mul => ir::BinOp::Mul,
        S::Div => ir::BinOp::Div,
        S::FloorDiv => ir::BinOp::IDiv,
        S::Rem => ir::BinOp::Mod,
        S::Add => ir::BinOp::Add,
        S::Sub => ir::BinOp::Sub,
        S::Concat => ir::BinOp::Concat,
        S::LShift => ir::BinOp::Shl,
        S::RShift => ir::BinOp::Shr,
        S::BAnd => ir::BinOp::BAnd,
        S::BOr => ir::BinOp::BOr,
        S::BXor => ir::BinOp::BXor,
        S::And => ir::BinOp::And,
        S::Or => ir::BinOp::Or,
    })
}

/// 表达式里有没有用到 `...`（不进入匿名函数体：那里的 `...` 是它自己的）。
///
/// 只为一件事服务：三元表达式会展开成闭包，闭包得知道自己要不要 `...`。
fn uses_vararg(expr: &ast::ExprNode) -> bool {
    expr_uses_vararg(&expr.node)
}

/// 裸 [`ast::Expr`]（没有节点外壳）的版本。
///
/// `match` 的模式里存的就是裸表达式（`Pattern::Eq(Expr)` 之类），
/// 降级时没有 `ExprNode` 可传。
fn expr_uses_vararg(expr: &ast::Expr) -> bool {
    match expr {
        ast::Expr::Vararg => true,
        ast::Expr::Number(_)
        | ast::Expr::String(_)
        | ast::Expr::Boolean(_)
        | ast::Expr::Nil
        | ast::Expr::Var(_)
        // 错误节点没有子表达式；它自己的报错发生在 `expr()` 里
        | ast::Expr::Err(_) => false,
        // 嵌套函数自己的 `...` 由它自己负责
        ast::Expr::Function { .. } => false,
        ast::Expr::BNot(e) | ast::Expr::Not(e) | ast::Expr::Len(e) | ast::Expr::Neg(e) => {
            uses_vararg(e)
        }
        // `raw oneofnonnegativeintborderorstrlenof e` 降级成 `_G.rawlen(e)` / `#e`，同样只看 `e`
        ast::Expr::RawLen(e) => uses_vararg(e),
        ast::Expr::TwoUnitOp { lhs, rhs, .. } => uses_vararg(lhs) || uses_vararg(rhs),
        ast::Expr::Index { target, index } => uses_vararg(target) || uses_vararg(index),
        ast::Expr::Call { target, args } | ast::Expr::MethodCall { target, args, .. } => {
            uses_vararg(target) || args.iter().any(uses_vararg)
        }
        // `obj:meth` 只求值目标；生成的内层闭包自己带 `...`，不算外层的。
        ast::Expr::Bind { target, .. } => uses_vararg(target),
        // `iife` 是**函数边界**：块里的 `...` 归它自己（降级时会让闭包变参），
        // 不需要外层把它透传下来
        ast::Expr::Iife(_) => false,
        ast::Expr::Array(items) => items.iter().any(uses_vararg),
        ast::Expr::Table(pairs) => pairs
            .iter()
            .any(|(k, v)| uses_vararg(k) || uses_vararg(v)),
        ast::Expr::IfExpr {
            cond,
            then,
            otherwise,
        } => uses_vararg(cond) || uses_vararg(then) || uses_vararg(otherwise),
        // 模板的插值段是普通表达式；文本段里没有表达式
        ast::Expr::Tmpl { former, .. } => former.iter().any(|(_, e)| uses_vararg(e)),
    }
}
