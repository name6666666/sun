//! 真正的降级逻辑：逐个节点把 Sun AST 翻译成 Lua IR。
//!
//! 几条贯穿全局的约定：
//!
//! * **类型标注一律丢掉**（`let x: T`、`-> T`、`a: T`）——Lua 没有类型。
//! * **语法糖就地展开**：`[...]` → `{...}`、`!` → `not`、`lenof` → `#`、
//!   `**` → `^`、`//` → `//`、`&&` → `and`、`+=` → `x = x + ...`。
//! * **装饰器变成重绑定**：`@a @b function f` → `local function f ... end`
//!   外加逆序的 `f = b(f)`、`f = a(f)`（离函数最近的先套，同 Python）。
//!   一条 Sun 语句因此可能对应多条 Lua 语句。
//! * **括号不在这里加**：IR 里没有 `Paren` 节点，printer 按 Lua 优先级表补。
//!   Sun 的优先级和 Lua 不完全一样（`..` 在 Sun 里和 `+` 同级、`&&`/`||` 同级），
//!   但因为 IR 保住了**树形**，printer 该加括号的地方自己会加，语义不会跑偏。
//! * **`continue` 用 `goto` 展开**：循环体里出现过 `continue` 才在末尾补
//!   `::__continueN::`，标签名带序号，不会和用户标识符撞。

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

/// 覆盖两个 span 的最小边界（复合赋值、表字段这类合成节点用）。
fn union(a: ir::Span, b: ir::Span) -> ir::Span {
    ir::Span::new(
        a.start.min(b.start) as usize,
        a.end.max(b.end) as usize,
    )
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
    /// 循环嵌套深度（`break` 必须在循环里）
    loop_depth: usize,
    /// 每层循环的 `continue` 落点
    continue_stack: Vec<ir::Name>,
    /// 每层循环是否真的用到了 `continue`（没用到就不插标签）
    continue_used: Vec<bool>,
    /// `__continueN` 的计数器
    label_counter: usize,
    /// 当前函数是不是可变参数（`...` 是否可用）——三元表达式要靠它决定闭包形态
    vararg_ok: bool,
}

impl Lowerer {
    pub fn new(opts: &Options) -> Self {
        Lowerer {
            opts: *opts,
            scopes: Vec::new(),
            loop_depth: 0,
            continue_stack: Vec::new(),
            continue_used: Vec::new(),
            label_counter: 0,
            vararg_ok: false,
        }
    }

    pub fn lower(&mut self, block: &ast::BlockNode) -> Result<ir::Block, Error> {
        self.block(block)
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

            ast::Top::Assign { targets, op, values } => {
                self.assign(targets, &op.node, values, span)?
            }

            ast::Top::Return { values } => ir::Stmt::ret(self.exprs(values)?, span),

            ast::Top::Break => {
                if self.loop_depth == 0 {
                    return Err(Error::new("`break` 只能出现在循环里", span));
                }
                ir::Stmt::brk(span)
            }

            ast::Top::Continue => {
                let label = self.continue_label(span)?;
                ir::Stmt::new(ir::StmtKind::Goto(label), span)
            }

            ast::Top::Block(body) => {
                // `do { ... }` 自己就是一层作用域
                let inner = self.scoped_block(body, span, &[])?;
                ir::Stmt::new(ir::StmtKind::Do(inner), span)
            }

            ast::Top::If { chain, r#else } => {
                let mut arms = Vec::with_capacity(chain.len());
                for (cond, body) in chain {
                    arms.push(ir::Arm {
                        cond: self.expr(cond)?,
                        body: self.block(body)?,
                        span: sp(cond.span),
                    });
                }
                let else_block = match r#else {
                    Some(b) => Some(self.block(b)?),
                    None => None,
                };
                ir::Stmt::new(ir::StmtKind::If { arms, else_block }, span)
            }

            ast::Top::While { cond, body } => {
                let cond = self.expr(cond)?;
                let body = self.loop_body(body, &[])?;
                ir::Stmt::new(ir::StmtKind::While { cond, body }, span)
            }

            ast::Top::RepeatUntil { body, cond } => {
                let body = self.loop_body(body, &[])?;
                let cond = self.expr(cond)?;
                ir::Stmt::new(ir::StmtKind::Repeat { body, cond }, span)
            }

            ast::Top::ForIn { vars, values, body } => {
                let names: Vec<ir::Name> = vars.iter().map(|(n, _ty)| name_of(n)).collect();
                let exprs = self.exprs(values)?;
                // 循环变量遮蔽外层同名 `const`，自己可以赋值
                let body = self.loop_body(body, &names)?;
                ir::Stmt::new(ir::StmtKind::GenericFor { names, exprs, body }, span)
            }

            ast::Top::For {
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
                let body = self.loop_body(body, std::slice::from_ref(&var))?;
                ir::Stmt::new(
                    ir::StmtKind::NumericFor {
                        var,
                        start,
                        limit,
                        step,
                        body,
                    },
                    span,
                )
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
        };

        Ok(vec![stmt])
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
        let mut out = Vec::with_capacity(decorators.len());
        for dec in decorators.iter().rev() {
            let dec_span = sp(dec.span);
            let func = self.expr(dec)?;
            let target = ir::Expr::name(name.node.clone(), sp(name.span));
            let call = ir::Expr::call(func, ir::Args::list(vec![target.clone()]), dec_span);
            out.push(ir::Stmt::assign(
                vec![target],
                vec![call],
                union(dec_span, sp(name.span)),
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

    /// 取当前循环的 `continue` 落点，并标记「这层循环用到了 continue」。
    fn continue_label(&mut self, span: ir::Span) -> Result<ir::Name, Error> {
        match (self.continue_stack.last(), self.continue_used.last_mut()) {
            (Some(label), Some(used)) => {
                *used = true;
                Ok(label.clone())
            }
            _ => Err(Error::new("`continue` 只能出现在循环里", span)),
        }
    }

    // -----------------------------------------------------------------
    // 函数
    // -----------------------------------------------------------------

    fn func_body(
        &mut self,
        args: &[ast::ArgNode],
        body: &ast::BlockNode,
    ) -> Result<ir::FuncBody, Error> {
        let mut params = Vec::with_capacity(args.len());
        let mut vararg = false;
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
        self.scopes.pop();
        self.vararg_ok = outer_vararg;

        Ok(ir::FuncBody {
            params,
            vararg,
            span: body.span,
            body,
        })
    }

    /// 函数体是 `break` / `continue` 的边界：里面的跳转不能落到外层循环上。
    fn function_block(&mut self, body: &ast::BlockNode) -> Result<ir::Block, Error> {
        let labels = std::mem::take(&mut self.continue_stack);
        let used = std::mem::take(&mut self.continue_used);
        let depth = std::mem::replace(&mut self.loop_depth, 0);

        let result = self.block(body);

        self.continue_stack = labels;
        self.continue_used = used;
        self.loop_depth = depth;

        result
    }

    /// 循环体：登记 continue 落点，最后按需补标签。
    ///
    /// `vars` 是这层循环引入的变量（`for i` / `for k, v in`），它们在新作用域里
    /// 登记成非 `const`，免得把外层的同名 `const` 误判进来。
    fn loop_body(&mut self, body: &ast::BlockNode, vars: &[ir::Name]) -> Result<ir::Block, Error> {
        let label = ir::Name::new(format!("__continue{}", self.label_counter), ir::Span::DUMMY);
        self.label_counter += 1;

        self.continue_stack.push(label.clone());
        self.continue_used.push(false);
        self.loop_depth += 1;

        let names: Vec<&str> = vars.iter().map(|n| n.text.as_str()).collect();
        let result = self.block_named(body, &names);

        let used = self.continue_used.pop().unwrap_or(false);
        self.continue_stack.pop();
        self.loop_depth -= 1;

        let mut block = result?;
        if used {
            // 标签必须是块里最后一条语句，才能「跳到循环末尾」而不进入局部变量作用域
            block
                .stmts
                .push(ir::Stmt::new(ir::StmtKind::Label(label), ir::Span::DUMMY));
        }
        Ok(block)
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
                let mut fields = Vec::with_capacity(items.len());
                for item in items {
                    fields.push(ir::Field::pos(self.expr(item)?));
                }
                ir::Expr::table(fields, span)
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

            // `then if cond else otherwise`：Lua 没有三元运算符，展开成立即调用的闭包
            ast::Expr::IfExpr {
                cond,
                then,
                otherwise,
            } => self.ternary(cond, then, otherwise, span)?,
        };

        Ok(lowered)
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
            arms: vec![ir::Arm {
                cond,
                body,
                span,
            }],
            else_block: None,
        },
        span,
    )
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
        // `in` 要在 expr() 里单独展开成 `t[x] ~= nil`，没有一对一的 Lua 运算符
        S::In => unreachable!("`in` 由 expr() 单独降级，不走 binop"),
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
    match &expr.node {
        ast::Expr::Vararg => true,
        ast::Expr::Number(_)
        | ast::Expr::String(_)
        | ast::Expr::Boolean(_)
        | ast::Expr::Nil
        | ast::Expr::Var(_) => false,
        // 嵌套函数自己的 `...` 由它自己负责
        ast::Expr::Function { .. } => false,
        ast::Expr::BNot(e) | ast::Expr::Not(e) | ast::Expr::Len(e) | ast::Expr::Neg(e) => {
            uses_vararg(e)
        }
        ast::Expr::TwoUnitOp { lhs, rhs, .. } => uses_vararg(lhs) || uses_vararg(rhs),
        ast::Expr::Index { target, index } => uses_vararg(target) || uses_vararg(index),
        ast::Expr::Call { target, args } | ast::Expr::MethodCall { target, args, .. } => {
            uses_vararg(target) || args.iter().any(uses_vararg)
        }
        ast::Expr::Array(items) => items.iter().any(uses_vararg),
        ast::Expr::Table(pairs) => pairs
            .iter()
            .any(|(k, v)| uses_vararg(k) || uses_vararg(v)),
        ast::Expr::IfExpr {
            cond,
            then,
            otherwise,
        } => uses_vararg(cond) || uses_vararg(then) || uses_vararg(otherwise),
    }
}
