//! 符号索引与作用域解析。
//!
//! 语言服务器不做完整类型推导（那是下一阶段），但「这个名字指的是哪个声明」
//! 必须答对：跳转、重命名、补全都建立在它上面。Sun 的作用域规则很朴素——
//! **一个块就是一层作用域**，`let` / 形参 / 循环变量 / `catch e` / 类成员
//! 各自落在某个块里。所以索引只需要一组「声明 + 它可见的字节区间」：
//!
//! * 变量类声明（`let`、形参、循环变量、标签、import 名）进 [`Index::decls`]，
//!   按「作用域最小、且声明在光标之前」优先解析，天然实现就近遮蔽；
//! * 类成员（方法、字段、枚举项）进 [`Index::members`]，**不参与**裸名字解析
//!   （Sun 里成员只能通过 `.` / `:` 访问），只在成员位置和类体内参与。
//!
//! 声明的位置用 `name_span`（标识符本身的字节区间），作用域用 `scope`。
//! 两者都不做 pretty print，重命名时直接把 `name_span` 换掉即可。

use crate::lsp::lexer::{Kind, Token, after_dot};
use sun::ast::{self, BlockNode, Member, Top};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeclKind {
    Function,
    Method,
    Variable,
    Constant,
    Parameter,
    Class,
    Enum,
    EnumMember,
    Property,
    Module,
    Label,
}

impl DeclKind {
    /// 给 hover / 补全用的短标签，也是重命名时判断能不能改的依据。
    pub fn keyword(self) -> &'static str {
        match self {
            DeclKind::Function => "function",
            DeclKind::Method => "method",
            DeclKind::Variable => "var",
            DeclKind::Constant => "const",
            DeclKind::Parameter => "param",
            DeclKind::Class => "class",
            DeclKind::Enum => "enum",
            DeclKind::EnumMember => "enum member",
            DeclKind::Property => "attr",
            DeclKind::Module => "import",
            DeclKind::Label => "label",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Decl {
    pub name: String,
    pub kind: DeclKind,
    /// 标识符本身的字节区间（不含 `#`、不含 `let`）。
    pub name_span: (usize, usize),
    /// 整个声明的字节区间（函数体、类体都算）。hover 从这里切「定义头」。
    /// 只有在拿得到更完整的节点区间时才会比 `name_span` 大。
    pub decl_span: (usize, usize),
    /// 声明头部的源码（`function update(dt) {`、`let hp = 1`……）。
    ///
    /// 在 [`build`] 里从源码切出来存好，hover / 补全直接显示它——用户看到的
    /// 就是「这个符号在源码里怎么写的」，而不是服务器自己拼的一行假签名。
    pub signature: String,
    /// 这个声明可见的字节区间（通常是它所在的块）。
    pub scope: (usize, usize),
    /// 只有这个声明要显示的「定义头」区间（比 [`Decl::decl_span`] 更窄）。
    ///
    /// `let b, c = 2, 3` 里每个名字各自的头是 `c = 3`；`import m -> clamp`
    /// 里 `clamp` 的头就是它自己。`None` 时按 [`decl_span`](Decl::decl_span) 切。
    pub head_span: Option<(usize, usize)>,
    /// 定义头是「名字 = 值」这种要从两处拼起来的形状时，值单独记一段。
    ///
    /// `let a, b = 1, 2` 里 `b` 的值在源码中隔着 `, 1, `，直接切 `b … 2` 会把
    /// 邻居一起带上（看着像 `b = 1, 2`）；这里把它拼成老老实实的 `b = 2`。
    pub head_value: Option<(usize, usize)>,
    /// 紧挨在声明上面的文档注释（`---` 开头），悬浮时显示。
    pub doc: Option<String>,
    /// 成员声明所属的类/枚举名（变量类声明是 `None`）。
    pub owner: Option<String>,
    /// `import` 进来的东西记一下模块名，跳转要跨文件用。
    pub origin: Option<String>,
    /// 编译器隐式提供、源码里没有对应 token 的声明（方法的 `self`）。
    pub implicit: bool,
}

impl Decl {
    fn new(name: &str, kind: DeclKind, name_span: (usize, usize), scope: (usize, usize)) -> Self {
        Decl {
            name: name.to_string(),
            kind,
            name_span,
            decl_span: name_span,
            signature: String::new(),
            scope,
            head_span: None,
            head_value: None,
            doc: None,
            owner: None,
            origin: None,
            implicit: false,
        }
    }

    /// 补上「整个声明」的范围，[`build`] 据此切声明头部。
    fn at(mut self, span: (usize, usize)) -> Self {
        self.decl_span = span;
        self
    }

    /// 指定这个声明自己的「定义头」范围（多名字 `let`、`import` 的单项用）。
    fn head(mut self, span: (usize, usize)) -> Self {
        self.head_span = Some(span);
        self
    }

    /// 定义头要从「名字」和「值」两处拼（`let a, b = 1, 2` 里的 `b`）。
    fn with_value(mut self, span: (usize, usize)) -> Self {
        self.head_value = Some(span);
        self
    }

    /// hover / 补全里显示的「一行签名」。
    ///
    /// 优先用源码里的原样写法（[`Decl::signature`]）；切不出东西时（循环变量、
    /// `catch` 绑定这种没头没尾的声明）退回到「类别 + 名字」。
    pub fn detail(&self) -> String {
        if !self.signature.is_empty() {
            return self.signature.clone();
        }
        match self.kind {
            DeclKind::EnumMember => {
                format!("{}.{}", self.owner.as_deref().unwrap_or("enum"), self.name)
            }
            DeclKind::Module => format!("import {}", self.name),
            _ => format!("{} {}", self.kind.keyword(), self.name),
        }
    }
}

/// 文件里所有声明的集合。
#[derive(Debug, Clone, Default)]
pub struct Index {
    pub decls: Vec<Decl>,
    pub members: Vec<Decl>,
}

/// 从语法树建索引。`src` 用来切每个声明的「定义头」（[`Decl::signature`]）。
pub fn build(src: &str, block: &BlockNode) -> Index {
    let mut index = Index::default();
    walk_block(block, (0, src.len()), &mut index);
    index.fill_signatures(src);
    index.fill_docs(src);
    index
}

/// 从源码里切出「这个符号是怎么写出来的」。
///
/// 函数/类/枚举切到开头的 `{`（含），其余切到 `;`（不含）；切不出有意义的东西
/// 就留空，让 [`Decl::detail`] 退回「类别 + 名字」。
///
/// 压掉换行和连续空白：hover 里一行太长会被编辑器折行，多行签名挤成一行反而更好读。
fn declaration_head(src: &str, decl: &Decl) -> String {
    if decl.implicit {
        return format!("self: {}", decl.owner.as_deref().unwrap_or("class"));
    }
    let one_line = |span: (usize, usize)| {
        let text = &src[span.0.min(src.len())..span.1.min(src.len())];
        text.split_whitespace().collect::<Vec<_>>().join(" ")
    };
    // `let a, b = 1, 2` 的后几个名字：源码里隔着 `, 1, `，只能拼
    if let Some(value) = decl.head_value {
        return format!("{} = {}", decl.name, one_line(value));
    }
    // 有更窄的头就只用它，不再按 `;` / `{` 截
    if let Some(span) = decl.head_span {
        let head = one_line(span);
        return if head.is_empty() || head == decl.name || head == format!("#{}", decl.name) {
            String::new()
        } else {
            head
        };
    }
    let end = decl.decl_span.1.min(src.len());
    let start = decl.decl_span.0.min(end);
    let text = &src[start..end];
    let block = matches!(
        decl.kind,
        DeclKind::Function | DeclKind::Method | DeclKind::Class | DeclKind::Enum
    );
    let stop = match decl.kind {
        DeclKind::Label => text.find(':'),
        _ if block => text.find('{').map(|i| i + 1),
        _ => text.find(';'),
    };
    let head = stop.map(|i| &text[..i]).unwrap_or(text);
    let head = head.split_whitespace().collect::<Vec<_>>().join(" ");
    if head.is_empty() || head == decl.name || head == format!("#{}", decl.name) {
        String::new()
    } else {
        head
    }
}

/// 紧挨在 `start` 所在行**上面**的连续 `---` 文档注释。
///
/// 规矩和别的语言一样：一行一条、必须紧贴声明（空行或普通 `--` 注释都会断开），
/// `---` 后面的内容就是正文；`----` 这种装饰线不算。多行按原顺序拼起来。
fn doc_above(src: &str, start: usize) -> Option<String> {
    let start = start.min(src.len());
    let line_start = src[..start].rfind('\n').map(|i| i + 1).unwrap_or(0);
    // 声明在第一行：上面没有东西可挂
    if line_start == 0 {
        return None;
    }

    let mut lines: Vec<&str> = Vec::new();
    let mut cursor = line_start; // 当前行的行首；每轮往上退一行
    loop {
        let nl = cursor - 1; // 上一行结尾的换行符
        let prev_start = src[..nl].rfind('\n').map(|i| i + 1).unwrap_or(0);
        let text = src[prev_start..nl].trim();
        let Some(rest) = text.strip_prefix("---") else {
            break;
        };
        // `----` / `---` 后面紧跟 `-` 的是装饰线，不当作文档
        if rest.starts_with('-') {
            break;
        }
        lines.push(rest.trim());
        cursor = prev_start;
        if prev_start == 0 {
            break;
        }
    }

    if lines.is_empty() {
        return None;
    }
    lines.reverse();
    let doc = lines.join("\n");
    let doc = doc.trim();
    (!doc.is_empty()).then(|| doc.to_string())
}

fn walk_block(block: &BlockNode, scope: (usize, usize), index: &mut Index) {
    for top in &block.node {
        walk_top(top, scope, index);
    }
}

fn walk_top(top: &ast::TopNode, scope: (usize, usize), index: &mut Index) {
    match &top.node {
        Top::Function {
            decorators,
            name,
            args,
            body,
            ..
        } => {
            index
                .decls
                .push(Decl::new(&name.node, DeclKind::Function, name.span, scope).at(top.span));
            for d in decorators {
                walk_expr(d, index);
            }
            // 返回类型只是提示：类型系统还没实现，里面没有要索引的名字
            walk_args(args, body.span, index);
            walk_block(body, body.span, index);
        }
        Top::Let { vars, values } => {
            for (i, (attr, name, _type)) in vars.iter().enumerate() {
                // `let f = function() { … }` 绑的就是一个函数：按函数染，补全图标也才对
                let is_fn = values
                    .as_ref()
                    .and_then(|vs| vs.get(i))
                    .is_some_and(is_function);
                let kind = match (is_fn, attr.is_some()) {
                    (true, _) => DeclKind::Function,
                    (false, true) => DeclKind::Constant,
                    (false, false) => DeclKind::Variable,
                };
                let mut decl = Decl::new(&name.node, kind, name.span, scope).at(top.span);
                // `let b, c = 2, 3`：整条语句当 `c` 的定义头会看不懂，只留自己那一段。
                // 第一个名字能整段切（`b = 2`）；后面几个在源码里隔着 `, 2, `，
                // 直接把值单独记下来拼成 `c = 3`。
                if vars.len() > 1 {
                    if let Some(v) = values.as_ref().and_then(|vs| vs.get(i)) {
                        decl = if i == 0 {
                            decl.head((name.span.0, v.span.1))
                        } else {
                            decl.with_value(v.span)
                        };
                    }
                }
                index.decls.push(decl);
            }
            if let Some(vs) = values {
                for v in vs {
                    walk_expr(v, index);
                }
            }
        }
        Top::Class {
            decorators,
            name,
            extends,
            members,
        } => {
            let span = top.span;
            index
                .decls
                .push(Decl::new(&name.node, DeclKind::Class, name.span, scope).at(span));
            for d in decorators {
                walk_expr(d, index);
            }
            if let Some(parent) = extends {
                walk_expr(parent, index);
            }
            for member in members {
                walk_member(member, &name.node, span, index);
            }
        }
        Top::Enum { name, members } => {
            let span = top.span;
            index
                .decls
                .push(Decl::new(&name.node, DeclKind::Enum, name.span, scope).at(span));
            for (member, _) in members {
                let mut decl = Decl::new(&member.node, DeclKind::EnumMember, member.span, span);
                decl.owner = Some(name.node.clone());
                index.members.push(decl);
            }
        }
        Top::For {
            var,
            start,
            end,
            step,
            body,
            ..
        } => {
            // 定义头只切到变量名：`for i = 0 -> 10 {` 显示成 `for i` 就够了
            index.decls.push(
                Decl::new(&var.node, DeclKind::Variable, var.span, body.span)
                    .at((top.span.0, var.span.1)),
            );
            walk_expr(start, index);
            walk_expr(end, index);
            if let Some(s) = step {
                walk_expr(s, index);
            }
            walk_block(body, body.span, index);
        }
        Top::ForIn {
            vars, values, body, ..
        } => {
            for (var, _) in vars {
                index.decls.push(
                    Decl::new(&var.node, DeclKind::Variable, var.span, body.span)
                        .at((top.span.0, var.span.1)),
                );
            }
            for v in values {
                walk_expr(v, index);
            }
            walk_block(body, body.span, index);
        }
        Top::While { label, cond, body } | Top::RepeatUntil { label, body, cond } => {
            if let Some(label) = label {
                index.decls.push(
                    Decl::new(&label.node, DeclKind::Label, label.span, body.span).at(top.span),
                );
            }
            walk_expr(cond, index);
            walk_block(body, body.span, index);
        }
        Top::Block { label, body } => {
            if let Some(label) = label {
                index.decls.push(
                    Decl::new(&label.node, DeclKind::Label, label.span, body.span).at(top.span),
                );
            }
            walk_block(body, body.span, index);
        }
        // `if` / `else if` / `else <任意嫁接>`：`else` 后面挂的东西也要照常索引
        Top::If {
            cond,
            body,
            r#else,
        } => {
            walk_expr(cond, index);
            walk_block(body, body.span, index);
            if let Some(next) = r#else {
                walk_top(next, top.span, index);
            }
        }
        Top::Try {
            try_body,
            catch,
            by,
            catch_body,
        } => {
            walk_block(try_body, try_body.span, index);
            if let Some(by) = by {
                walk_expr(by, index);
            }
            index.decls.push(Decl::new(
                &catch.node,
                DeclKind::Variable,
                catch.span,
                catch_body.span,
            ));
            walk_block(catch_body, catch_body.span, index);
        }
        Top::Import { path, r#as, items } => {
            let module = path
                .iter()
                .map(|n| n.node.as_str())
                .collect::<Vec<_>>()
                .join(".");
            match items {
                None => {
                    let bind = r#as.as_ref().or_else(|| path.last()).expect("路径非空");
                    let mut decl =
                        Decl::new(&bind.node, DeclKind::Module, bind.span, scope).at(top.span);
                    decl.origin = Some(module);
                    index.decls.push(decl);
                }
                Some(items) => {
                    if let Some(alias) = r#as {
                        let mut decl = Decl::new(&alias.node, DeclKind::Module, alias.span, scope)
                            .at(top.span);
                        decl.origin = Some(module.clone());
                        index.decls.push(decl);
                    }
                    for (name, alias) in items {
                        let bind = alias.as_ref().unwrap_or(name);
                        // 取出来的东西可能是函数也可能是表，用 Variable 更保守。
                        // 定义头只框这一项（`x as y`），别把整条 import 当成它的签名。
                        let mut decl = Decl::new(&bind.node, DeclKind::Variable, bind.span, scope)
                            .at(top.span)
                            .head((name.span.0, bind.span.1));
                        decl.origin = Some(module.clone());
                        index.decls.push(decl);
                    }
                }
            }
        }
        // 这些语句不引入名字，但表达式里可能藏着匿名函数（`love.load = function(){}`）
        Top::Assign {
            targets, values, ..
        } => {
            for t in targets {
                if let ast::AssignTarget::Index { target, index: i } = &t.node {
                    walk_expr(target, index);
                    walk_expr(i, index);
                }
            }
            for v in values {
                walk_expr(v, index);
            }
        }
        Top::Return { values } => {
            for v in values {
                walk_expr(v, index);
            }
        }
        Top::Call { target, args } => {
            walk_expr(target, index);
            for a in args {
                walk_expr(a, index);
            }
        }
        Top::MethodCall { target, args, .. } => {
            walk_expr(target, index);
            for a in args {
                walk_expr(a, index);
            }
        }
        Top::Throw { value, offset } => {
            walk_expr(value, index);
            if let Some(o) = offset {
                walk_expr(o, index);
            }
        }
        Top::Break(_) | Top::Continue(_) => {}
        // `match` 分支：模式里的表达式（`== 右侧`、计算键）在外层求值，
        // 绑定的名字属于**那个分支**的块——作用域就是分支体的 span。
        Top::Match {
            target,
            branches,
            r#else,
        } => {
            walk_expr(target, index);
            for (pattern, guard, body) in branches {
                // 守卫在外层语法位置，但语义上要能看见模式绑定的名字，
                // 所以它和分支体一起被降级进绑定所在的那层作用域。
                walk_pattern(pattern, index);
                if let Some(guard) = guard {
                    walk_expr(guard, index);
                }
                let branch_span = body.span;
                for (name, name_span) in pattern_names(pattern) {
                    // 绑定的作用域要**从模式开始**：名字本身写在模式里，
                    // 光标停在 `{ a }` 的 `a` 上时也得解析到这条声明。
                    let scope = (pattern.span.0, branch_span.1.max(pattern.span.1));
                    index.decls.push(
                        Decl::new(name, DeclKind::Variable, name_span, scope).at(top.span),
                    );
                }
                walk_block(body, branch_span, index);
            }
            if let Some(next) = r#else {
                walk_top(next, top.span, index);
            }
        }
        // `match by`：分支值是普通表达式、没有模式绑定；`else` 同样是嫁接来的语句。
        Top::MatchBy {
            target,
            by,
            branches,
            r#else,
        } => {
            if let Some(target) = target {
                walk_expr(target, index);
            }
            walk_expr(by, index);
            for (value, guard, body) in branches {
                walk_expr(value, index);
                if let Some(guard) = guard {
                    walk_expr(guard, index);
                }
                walk_block(body, body.span, index);
            }
            if let Some(next) = r#else {
                walk_top(next, top.span, index);
            }
        }
    }
}

/// 一个模式里绑定了哪些名字 + 名字自身的位置。
///
/// 表模式取 `=` / 简写右侧那列，数组模式取全部，变量模式就是它自己
/// （`Pattern::Var` 存的是裸字符串，位置只能取模式的 span——它正好就是标识符）。
fn pattern_names(pattern: &ast::PatternNode) -> Vec<(&str, (usize, usize))> {
    match &pattern.node {
        ast::Pattern::Table(fields) => fields
            .iter()
            .map(|(_, name)| (name.node.as_str(), name.span))
            .collect(),
        ast::Pattern::Array(names) => names
            .iter()
            .map(|name| (name.node.as_str(), name.span))
            .collect(),
        ast::Pattern::Var(name) => vec![(name.as_str(), pattern.span)],
        ast::Pattern::Eq(_) | ast::Pattern::RawEq(_) | ast::Pattern::Isof(_) => Vec::new(),
    }
}

/// 遍历模式里**就地求值**的表达式。
///
/// `Pattern::Eq(Expr)` 之类存的是裸表达式，没有节点外壳，补一个模式的 span
/// 才能交给 [`walk_expr`]。
fn walk_pattern(pattern: &ast::PatternNode, index: &mut Index) {
    match &pattern.node {
        ast::Pattern::Eq(e) | ast::Pattern::RawEq(e) | ast::Pattern::Isof(e) => walk_expr(
            &ast::Node {
                node: e.clone(),
                span: pattern.span,
            },
            index,
        ),
        ast::Pattern::Table(fields) => {
            for (key, _) in fields {
                walk_expr(key, index);
            }
        }
        // 数组模式和变量模式只有名字，没有要遍历的表达式
        ast::Pattern::Array(_) | ast::Pattern::Var(_) => {}
    }
}

/// 遍历一个表达式，把藏在里面的声明收进索引：匿名函数的形参、嵌套函数体。
///
/// 不做类型推导，只需要「哪儿还能出现新名字」——只有函数表达式会引入名字。
fn walk_expr(e: &ast::ExprNode, index: &mut Index) {
    match &e.node {
        ast::Expr::Function { args, body, .. } => {
            walk_args(args, body.span, index);
            walk_block(body, body.span, index);
        }
        ast::Expr::Table(fields) => {
            for (k, v) in fields {
                walk_expr(k, index);
                walk_expr(v, index);
            }
        }
        ast::Expr::Array(items) => {
            for item in items {
                walk_expr(item, index);
            }
        }
        ast::Expr::BNot(a)
        | ast::Expr::Not(a)
        | ast::Expr::Len(a)
        | ast::Expr::RawLen(a)
        | ast::Expr::Neg(a) => walk_expr(a, index),
        ast::Expr::TwoUnitOp { lhs, rhs, .. } => {
            walk_expr(lhs, index);
            walk_expr(rhs, index);
        }
        ast::Expr::Index { target, index: i } => {
            walk_expr(target, index);
            walk_expr(i, index);
        }
        ast::Expr::Call { target, args } => {
            walk_expr(target, index);
            for a in args {
                walk_expr(a, index);
            }
        }
        ast::Expr::MethodCall { target, args, .. } => {
            walk_expr(target, index);
            for a in args {
                walk_expr(a, index);
            }
        }
        // `obj:meth` 里的 `obj` 可能藏着匿名函数，方法名只是字符串
        ast::Expr::Bind { target, .. } => walk_expr(target, index),
        // `iife { … }`：块里是普通语句，等价于一层函数体，照常遍历
        ast::Expr::Iife(body) => walk_block(body, body.span, index),
        ast::Expr::IfExpr {
            cond,
            then,
            otherwise,
        } => {
            walk_expr(cond, index);
            walk_expr(then, index);
            walk_expr(otherwise, index);
        }
        ast::Expr::Tmpl { former, .. } => {
            for (_, x) in former {
                walk_expr(x, index);
            }
        }
        ast::Expr::Number(_)
        | ast::Expr::String(_)
        | ast::Expr::Boolean(_)
        | ast::Expr::Nil
        | ast::Expr::Var(_)
        | ast::Expr::Vararg
        | ast::Expr::Err(_) => {}
    }
}

fn is_function(e: &ast::ExprNode) -> bool {
    matches!(e.node, ast::Expr::Function { .. })
}

fn walk_member(
    member: &ast::MemberNode,
    class: &str,
    class_span: (usize, usize),
    index: &mut Index,
) {
    match &member.node {
        Member::Method {
            decorators,
            is_static,
            name,
            args,
            body,
            ..
        } => {
            let mut decl =
                Decl::new(&name.node, DeclKind::Method, name.span, class_span).at(member.span);
            decl.owner = Some(class.to_string());
            index.members.push(decl);

            for d in decorators {
                walk_expr(d, index);
            }
            walk_args(args, body.span, index);
            // 方法体里能直接写 `self`（Lua 的隐式首参），静态方法除外
            if !*is_static {
                let mut imp = Decl::new("self", DeclKind::Parameter, name.span, body.span);
                imp.owner = Some(class.to_string());
                imp.implicit = true;
                index.decls.push(imp);
            }
            walk_block(body, body.span, index);
        }
        Member::Attr { var, value, .. } => {
            let mut decl =
                Decl::new(&var.node, DeclKind::Property, var.span, class_span).at(member.span);
            decl.owner = Some(class.to_string());
            index.members.push(decl);
            if let Some(v) = value {
                walk_expr(v, index);
            }
        }
    }
}

fn walk_args(args: &[ast::ArgNode], body_span: (usize, usize), index: &mut Index) {
    for arg in args {
        if let ast::Arg::Normal { name, .. } = &arg.node {
            index.decls.push(
                Decl::new(&name.node, DeclKind::Parameter, name.span, body_span).at(arg.span),
            );
        }
    }
}

impl Index {
    /// 给每条声明切出「定义头」。解析完一次就定下来，hover 不用每次再切。
    fn fill_signatures(&mut self, src: &str) {
        for decl in self.decls.iter_mut().chain(self.members.iter_mut()) {
            decl.signature = declaration_head(src, decl);
        }
    }

    /// 收取紧挨在声明上面的 `---` 文档注释。
    fn fill_docs(&mut self, src: &str) {
        for decl in self.decls.iter_mut().chain(self.members.iter_mut()) {
            if decl.implicit {
                continue;
            }
            decl.doc = doc_above(src, decl.decl_span.0);
        }
    }

    /// 声明本身（按标识符区间精确匹配）。染色时要区分「定义处」和「使用处」。
    ///
    /// 跳过 `implicit` 的声明：方法体里的 `self` 没有对应的源码 token，它的
    /// `name_span` 借用的是方法名（跳转 `self` 要落到方法名上）。不跳过的话，
    /// 方法名会先撞上这条隐式声明，被染成形参。
    pub fn by_span(&self, span: (usize, usize)) -> Option<&Decl> {
        self.members
            .iter()
            .chain(self.decls.iter())
            .find(|d| !d.implicit && d.name_span == span)
    }

    /// 裸名字解析：作用域包含 `at`、且名字相同的声明里取最内层的。
    ///
    /// 同一层内优先取「声明位置在 `at` 之前」的那个；只有前向引用（函数互相递归）
    /// 时才退到后面那个。这就是 `let x = 1; { let x = 2; print(x); }` 能取到 2、
    /// 而 `function f() { return g(); } function g() {}` 也能取到 `g` 的原因。
    pub fn resolve(&self, name: &str, at: usize) -> Option<&Decl> {
        self.decls
            .iter()
            .filter(|d| d.name == name && d.scope.0 <= at && at < d.scope.1)
            .min_by_key(|d| rank(d, at))
    }

    /// 成员解析：`.name` / `:name` 右侧用。优先当前类（光标在类体里）的成员。
    pub fn resolve_member(&self, name: &str, at: usize) -> Option<&Decl> {
        let candidates: Vec<&Decl> = self.members.iter().filter(|d| d.name == name).collect();
        if candidates.is_empty() {
            return None;
        }
        // 光标落在哪个类体里？那个类的成员优先
        let home = self.members.iter().find_map(|d| {
            d.owner.as_deref().and_then(|owner| {
                let span = self.class_span(owner)?;
                (span.0 <= at && at < span.1).then_some(owner)
            })
        });
        if let Some(home) = home {
            if let Some(d) = candidates.iter().find(|d| d.owner.as_deref() == Some(home)) {
                return Some(d);
            }
        }
        candidates.first().copied()
    }

    pub fn class_span(&self, name: &str) -> Option<(usize, usize)> {
        self.members
            .iter()
            .find(|d| d.owner.as_deref() == Some(name))
            .map(|d| d.scope)
    }

    /// 光标处「看得见」的变量类声明，每个名字只留最内层的那个。
    ///
    /// 补全用它出候选；`self` 这种隐式声明也在里面（但不出现在重命名里）。
    pub fn visible(&self, at: usize) -> Vec<&Decl> {
        let mut names: Vec<&str> = Vec::new();
        let mut out: Vec<&Decl> = Vec::new();
        for d in &self.decls {
            if !(d.scope.0 <= at && at < d.scope.1) {
                continue;
            }
            match names.iter().position(|n| *n == d.name) {
                Some(i) => {
                    if rank(d, at) < rank(out[i], at) {
                        out[i] = d;
                    }
                }
                None => {
                    names.push(&d.name);
                    out.push(d);
                }
            }
        }
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out
    }

    /// 光标在哪个类的范围内（没有就是 `None`）。补全 `self.` 时用来收窄成员。
    pub fn enclosing_class(&self, at: usize) -> Option<String> {
        let mut best: Option<(usize, &str)> = None;
        for d in &self.members {
            let Some(owner) = d.owner.as_deref() else {
                continue;
            };
            let Some(span) = self.class_span(owner) else {
                continue;
            };
            if span.0 <= at && at < span.1 {
                let size = span.1 - span.0;
                if best.map(|(s, _)| size < s).unwrap_or(true) {
                    best = Some((size, owner));
                }
            }
        }
        best.map(|(_, owner)| owner.to_string())
    }

    /// 同一个声明在文件里的所有出现位置（含定义处），供重命名/引用使用。
    ///
    /// 变量的判定交给 [`Index::resolve`]——同名不同声明（遮蔽、不同作用域）不会
    /// 被一起改掉。成员只能按「类体范围内、且前面是 `.`/`:`」找：跨文件的
    /// `obj.xxx` 需要类型推导，这里先不做。
    ///
    /// 区间用 [`Token::rename_span`]：`#end` 这种写法把 `#` 一起框进去，否则改名
    /// 之后会剩下一个没有名字的 `#`。
    pub fn occurrences(&self, target: &Decl, toks: &[Token], src: &str) -> Vec<(usize, usize)> {
        let declared = toks
            .iter()
            .find(|t| t.kind == Kind::Ident && t.span == target.name_span)
            .map(|t| t.rename_span())
            .unwrap_or(target.name_span);
        let mut spans = vec![declared];
        match target.owner.as_deref() {
            Some(owner) => {
                let class = self.class_span(owner).unwrap_or((0, usize::MAX));
                for (i, t) in toks.iter().enumerate() {
                    if t.kind != Kind::Ident || t.text(src) != target.name {
                        continue;
                    }
                    if !(class.0 <= t.span.0 && t.span.0 < class.1) {
                        continue;
                    }
                    if !after_dot(toks, src, i) {
                        continue;
                    }
                    spans.push(t.rename_span());
                }
            }
            None => {
                for t in toks {
                    if t.kind != Kind::Ident || t.text(src) != target.name {
                        continue;
                    }
                    if self.resolve(&target.name, t.span.0).map(|d| d.name_span)
                        == Some(target.name_span)
                    {
                        spans.push(t.rename_span());
                    }
                }
            }
        }
        spans.sort();
        spans.dedup();
        spans
    }
}

/// 排序键：作用域越小越优先；同层「已声明」优先于「前向引用」。
fn rank(d: &Decl, at: usize) -> (usize, u8, usize) {
    let size = d.scope.1.saturating_sub(d.scope.0);
    if d.name_span.0 <= at {
        (size, 0, usize::MAX - d.name_span.0)
    } else {
        (size, 1, d.name_span.0)
    }
}

// ---------------------------------------------------------------------------
// 大纲（documentSymbol）
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct Symbol {
    pub name: String,
    pub kind: DeclKind,
    /// 整个声明（函数体、类体都算）的范围。
    pub span: (usize, usize),
    /// 名字本身的范围（编辑器「选中符号」时用）。
    pub selection: (usize, usize),
    pub children: Vec<Symbol>,
}

pub fn outline(block: &BlockNode) -> Vec<Symbol> {
    let mut out = Vec::new();
    for top in &block.node {
        outline_top(top, &mut out);
    }
    out
}

fn outline_top(top: &ast::TopNode, out: &mut Vec<Symbol>) {
    match &top.node {
        Top::Function { name, body, .. } => out.push(Symbol {
            name: name.node.clone(),
            kind: DeclKind::Function,
            span: top.span,
            selection: name.span,
            children: outline(body),
        }),
        Top::Class { name, members, .. } => {
            let mut children = Vec::new();
            for member in members {
                match &member.node {
                    Member::Method { name, body, .. } => children.push(Symbol {
                        name: name.node.clone(),
                        kind: DeclKind::Method,
                        span: member.span,
                        selection: name.span,
                        children: outline(body),
                    }),
                    Member::Attr { var, .. } => children.push(Symbol {
                        name: var.node.clone(),
                        kind: DeclKind::Property,
                        span: member.span,
                        selection: var.span,
                        children: Vec::new(),
                    }),
                }
            }
            out.push(Symbol {
                name: name.node.clone(),
                kind: DeclKind::Class,
                span: top.span,
                selection: name.span,
                children,
            });
        }
        Top::Enum { name, members } => out.push(Symbol {
            name: name.node.clone(),
            kind: DeclKind::Enum,
            span: top.span,
            selection: name.span,
            children: members
                .iter()
                .map(|(member, _)| Symbol {
                    name: member.node.clone(),
                    kind: DeclKind::EnumMember,
                    span: member.span,
                    selection: member.span,
                    children: Vec::new(),
                })
                .collect(),
        }),
        Top::Let { vars, values } => {
            for (i, (_, name, _)) in vars.iter().enumerate() {
                // 和大纲/染色保持一致：绑到函数字面量上的名字就是函数
                let is_fn = values
                    .as_ref()
                    .and_then(|vs| vs.get(i))
                    .is_some_and(is_function);
                out.push(Symbol {
                    name: name.node.clone(),
                    kind: if is_fn {
                        DeclKind::Function
                    } else {
                        DeclKind::Variable
                    },
                    span: top.span,
                    selection: name.span,
                    children: Vec::new(),
                });
            }
        }
        _ => {}
    }
}

// ---------------------------------------------------------------------------
// 补全候选
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)] // 有些类别只有内置表用得上
pub enum CompletionKind {
    Method,
    Function,
    Property,
    Variable,
    Constant,
    Class,
    Enum,
    EnumMember,
    Module,
    Keyword,
    Parameter,
}

pub struct Builtin {
    pub name: &'static str,
    pub kind: CompletionKind,
    pub detail: &'static str,
}

/// 按名字查全局（Lua 标准库 + 编译器注入的 `_sun` / `_SunArray` / `_SunEnum`）。
pub fn builtin(name: &str) -> Option<&'static Builtin> {
    BUILTINS.iter().find(|b| b.name == name)
}

/// 全局环境里给的东西。前半是 Lua 标准库（不缺类型系统，先给个固定表——
/// 补全 `pri` 能出 `print` 就够用了），最后几条是**编译器自己注入**的全局。
pub const BUILTINS: &[Builtin] = &[
    Builtin {
        name: "print",
        kind: CompletionKind::Function,
        detail: "function print(...)",
    },
    Builtin {
        name: "type",
        kind: CompletionKind::Function,
        detail: "function type(v)",
    },
    Builtin {
        name: "tostring",
        kind: CompletionKind::Function,
        detail: "function tostring(v)",
    },
    Builtin {
        name: "tonumber",
        kind: CompletionKind::Function,
        detail: "function tonumber(v)",
    },
    Builtin {
        name: "pairs",
        kind: CompletionKind::Function,
        detail: "function pairs(t)",
    },
    Builtin {
        name: "ipairs",
        kind: CompletionKind::Function,
        detail: "function ipairs(t)",
    },
    Builtin {
        name: "next",
        kind: CompletionKind::Function,
        detail: "function next(t, k)",
    },
    Builtin {
        name: "select",
        kind: CompletionKind::Function,
        detail: "function select(n, ...)",
    },
    Builtin {
        name: "error",
        kind: CompletionKind::Function,
        detail: "function error(msg)",
    },
    Builtin {
        name: "assert",
        kind: CompletionKind::Function,
        detail: "function assert(v, msg)",
    },
    Builtin {
        name: "pcall",
        kind: CompletionKind::Function,
        detail: "function pcall(f, ...)",
    },
    Builtin {
        name: "xpcall",
        kind: CompletionKind::Function,
        detail: "function xpcall(f, h, ...)",
    },
    Builtin {
        name: "rawget",
        kind: CompletionKind::Function,
        detail: "function rawget(t, k)",
    },
    Builtin {
        name: "rawset",
        kind: CompletionKind::Function,
        detail: "function rawset(t, k, v)",
    },
    Builtin {
        name: "rawequal",
        kind: CompletionKind::Function,
        detail: "function rawequal(a, b)",
    },
    Builtin {
        name: "rawlen",
        kind: CompletionKind::Function,
        detail: "function rawlen(v)  5.2+",
    },
    Builtin {
        name: "setmetatable",
        kind: CompletionKind::Function,
        detail: "function setmetatable(t, mt)",
    },
    Builtin {
        name: "getmetatable",
        kind: CompletionKind::Function,
        detail: "function getmetatable(t)",
    },
    Builtin {
        name: "require",
        kind: CompletionKind::Function,
        detail: "function require(name)",
    },
    Builtin {
        name: "load",
        kind: CompletionKind::Function,
        detail: "function load(chunk)",
    },
    Builtin {
        name: "loadfile",
        kind: CompletionKind::Function,
        detail: "function loadfile(path)",
    },
    Builtin {
        name: "dofile",
        kind: CompletionKind::Function,
        detail: "function dofile(path)",
    },
    Builtin {
        name: "unpack",
        kind: CompletionKind::Function,
        detail: "function unpack(t)  5.1",
    },
    Builtin {
        name: "collectgarbage",
        kind: CompletionKind::Function,
        detail: "function collectgarbage(opt)",
    },
    Builtin {
        name: "math",
        kind: CompletionKind::Module,
        detail: "table math",
    },
    Builtin {
        name: "string",
        kind: CompletionKind::Module,
        detail: "table string",
    },
    Builtin {
        name: "table",
        kind: CompletionKind::Module,
        detail: "table table",
    },
    Builtin {
        name: "io",
        kind: CompletionKind::Module,
        detail: "table io",
    },
    Builtin {
        name: "os",
        kind: CompletionKind::Module,
        detail: "table os",
    },
    Builtin {
        name: "coroutine",
        kind: CompletionKind::Module,
        detail: "table coroutine",
    },
    Builtin {
        name: "utf8",
        kind: CompletionKind::Module,
        detail: "table utf8  5.3+",
    },
    Builtin {
        name: "debug",
        kind: CompletionKind::Module,
        detail: "table debug",
    },
    Builtin {
        name: "package",
        kind: CompletionKind::Module,
        detail: "table package",
    },
    Builtin {
        name: "_G",
        kind: CompletionKind::Variable,
        detail: "table _G",
    },
    Builtin {
        name: "_VERSION",
        kind: CompletionKind::Constant,
        detail: "string _VERSION  — 运行时版本（如 \"Lua 5.4\"）",
    },
    Builtin {
        name: "_sun",
        kind: CompletionKind::Variable,
        detail: "table _sun  — 行号映射（编译器注入）",
    },
    Builtin {
        name: "_SunArray",
        kind: CompletionKind::Class,
        detail: "class _SunArray  — 数组字面量的元表（编译器注入）",
    },
    Builtin {
        name: "_SunIsof",
        kind: CompletionKind::Function,
        detail: "function _SunIsof(value, cls)  — isof 的实现（编译器注入）",
    },
    Builtin {
        name: "_SunEnum",
        kind: CompletionKind::Class,
        detail: "class _SunEnum  — 所有 enum 的基类（编译器注入）",
    },
];
