//! 跨文件跳转：`import a.b` 落到哪个文件。
//!
//! **规则只有一个来源**：谁起这个服务，谁把 [`ModuleResolver`] 递进来。
//! 构建系统读工程清单建规则，语言服务器只管用它——两边读同一份，
//! 「编得过、点不进去」这类不一致从设计上就不成立。
//!
//! 没递解析器时用 [`ModuleLayout`] 的默认行为（当前文件目录 → 工作区根，
//! 各试 `.sun` / `.lua`），够小工程和单文件用。
//!
//! 只认目标文件**顶层**的东西——跨文件的类型推断要等类型系统。导出的判定顺序是：
//! 文件末尾有 `return { … }` 就只认那张表（Sun 里唯一的导出写法），没有就退回
//! 「顶层声明都算」。
//!
//! URI 与路径的互转交给 [`Url::to_file_path`] / [`Url::from_file_path`]：手写
//! 百分号编解码是自找麻烦（Windows 盘符、中文目录、大小写都会踩）。

use lsp_types::{Location, Url};
use sun::ast;

use crate::lsp::analysis;
use crate::lsp::symbols::{Decl, DeclKind};
use crate::project::ModuleResolver;

/// 一个模块「拿得出来」的名字。
///
/// `import a.b` 编成 `require("a.b")`，运行时拿到的是那个 chunk 的**返回值**。
/// 所以最先看的就是文件末尾的 `return { … }`：
///
/// ```text
/// function clamp(v, lo, hi) { … }   -- 降级成 local function，文件外看不见
/// return { clamp = clamp };          -- 这才是 a.b.clamp 的来源
/// ```
///
/// 表里的键是对外的名字、值是对内的局部量；两边对得上就把内部声明的签名搬过来
/// （`Decl::detail` 显示的是形参原文，不是猜的），对不上就只留个名字。
///
/// 末尾没有 `return` 表就退回「顶层声明都算」——那是 `import a.b` 想当然的形状。
/// 猜错也不伤：多列一个名字而已，编不过的问题不在这里。
fn exported(parsed: &analysis::Analysis) -> Vec<Decl> {
    let Some(fields) = returned_table(parsed) else {
        return parsed
            .index
            .decls
            .iter()
            .filter(|d| is_module_face(d))
            .cloned()
            .collect();
    };
    let mut out: Vec<Decl> = Vec::new();
    for (key, value) in fields {
        let Some(name) = key_name(key) else { continue };
        if out.iter().any(|d| d.name == name) {
            continue;
        }
        let mut decl = match &value.node {
            // `{ clamp = clamp }`：值就是个局部量，签名/注释/类别全都现成
            ast::Expr::Var(inner) => parsed
                .index
                .decls
                .iter()
                .find(|d| d.scope.0 == 0 && d.name == *inner)
                .cloned()
                .unwrap_or_else(|| bare(&name)),
            // `{ clamp = function(v) { … } }`：切不出名字，只记下导出名
            _ => bare(&name),
        };
        decl.name = name;
        out.push(decl);
    }
    out
}

/// 顶层声明里「像模块脸面」的那些（没有导出表时的近似）。
fn is_module_face(decl: &Decl) -> bool {
    // scope.0 == 0：顶层。局部量、形参、类成员都不是模块的脸面。
    decl.scope.0 == 0
        && !decl.implicit
        && !matches!(
            decl.kind,
            DeclKind::Parameter
                | DeclKind::Property
                | DeclKind::EnumMember
                | DeclKind::Label
        )
}

/// 文件末尾的导出表：`return { … }`。
///
/// 只看**最后一个**顶层语句。`return` 之后还有语句本来就不合法，而真正会给
/// 模块收尾的也只有那一条。
fn returned_table(
    parsed: &analysis::Analysis,
) -> Option<&Vec<(ast::ExprNode, ast::ExprNode)>> {
    let block = parsed.block.as_ref()?;
    let last = block.node.last()?;
    match &last.node {
        ast::Top::Return { values } if values.len() == 1 => match &values[0].node {
            ast::Expr::Table(fields) => Some(fields),
            _ => None,
        },
        _ => None,
    }
}

/// 表构造里的键 → 名字。`{ clamp = x }` 和 `{ "clamp" = x }` 都算。
fn key_name(key: &ast::ExprNode) -> Option<String> {
    match &key.node {
        ast::Expr::String(text) => Some(text.clone()),
        ast::Expr::Var(text) => Some(text.clone()),
        _ => None,
    }
}

/// 只知道名字、不知道它是什么的导出项。
fn bare(name: &str) -> Decl {
    Decl {
        name: name.to_string(),
        kind: DeclKind::Variable,
        // 位置全零：客户端据此跳不到哪去，但也不会跳错地方
        name_span: (0, 0),
        decl_span: (0, 0),
        signature: String::new(),
        scope: (0, 0),
        head_span: None,
        head_value: None,
        doc: None,
        owner: None,
        origin: None,
        implicit: false,
    }
}

/// 模块里能看见的名字。
///
/// * `member = None`：整个模块的导出（`import a.b; b.` 的候选）；
/// * `member = Some("Star")`：那个类/枚举的成员（`import a.b -> Star; Star.` 的候选）。
///   目标不是类时再往下跟一层 `import`（`a.b` 里又 `import c.d -> Star`）。
///
/// 找不到模块就返回空：**不要**退回「当前文件所有成员」——那会让 `Star.` 列出
/// 一堆跟它无关的名字，比什么都不给更坏。
pub fn module_members(
    uri: &Url,
    module: &str,
    member: Option<&str>,
    resolver: &dyn ModuleResolver,
) -> Vec<Decl> {
    let Ok(from) = uri.to_file_path() else {
        return Vec::new();
    };
    members_at(&from, module, member, resolver, 0)
}

fn members_at(
    from: &std::path::Path,
    module: &str,
    member: Option<&str>,
    resolver: &dyn ModuleResolver,
    depth: u8,
) -> Vec<Decl> {
    // 深度上限只为防 `a` import `b`、`b` 又 import `a` 这种环：真跑起来 Lua 的
    // `require` 会给出半初始化的模块，这里给个空列表更诚实。
    if depth > 2 {
        return Vec::new();
    }
    for path in resolver.candidates(from, module) {
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let analysis = analysis::analyze(&text);
        let faces = exported(&analysis);
        let Some(member) = member else {
            return faces;
        };
        let Some(face) = faces.iter().find(|d| d.name == member) else {
            return Vec::new();
        };
        // 类/枚举：成员表按**源码里的名字**索引，所以先把导出名翻回去
        // （`return { S = Star }` 里 `S.hp` 要的是 `Star` 的 `hp`）
        if matches!(face.kind, DeclKind::Class | DeclKind::Enum) {
            let owner = inner_name(&analysis, member).unwrap_or_else(|| member.to_string());
            return analysis
                .index
                .members
                .iter()
                .filter(|d| d.owner.as_deref() == Some(owner.as_str()))
                .cloned()
                .collect();
        }
        // 不是类，是「转手再导出」：跟着 `origin` 再走一层
        if let Some(next) = &face.origin {
            return members_at(&path, next, None, resolver, depth + 1);
        }
        return Vec::new();
    }
    Vec::new()
}

/// 导出名 → 源码里的名字（`{ S = Star }` 对 `S` 给 `Star`）。
fn inner_name(parsed: &analysis::Analysis, export: &str) -> Option<String> {
    let fields = returned_table(parsed)?;
    fields.iter().find_map(|(key, value)| {
        if key_name(key).as_deref() != Some(export) {
            return None;
        }
        match &value.node {
            ast::Expr::Var(inner) => Some(inner.clone()),
            _ => None,
        }
    })
}

/// `import` 进来的名字 → 目标文件里的位置。
///
/// * `name = Some("helper")` → 那个文件里顶层叫 `helper` 的声明；
/// * `name = None` → 文件开头（跳「模块本身」）。
pub fn module_location(
    uri: &Url,
    module: &str,
    name: Option<&str>,
    resolver: &dyn ModuleResolver,
) -> Option<Location> {
    // 相对 URL（untitled:、没存盘的 buffer）没有路径，跨文件解析无从谈起。
    let from = uri.to_file_path().ok()?;

    for path in resolver.candidates(&from, module) {
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Ok(target) = Url::from_file_path(&path) else {
            continue;
        };
        let analysis = analysis::analyze(&text);
        let span = match name {
            None => Some((0, 0)),
            Some(name) => {
                let top = |name: &str| {
                    analysis
                        .index
                        .decls
                        .iter()
                        .find(|d| d.name == name && d.scope.0 == 0)
                };
                // 先按对外的名字找；找不到再看导出表有没有改名
                // （`return { S = Star }` 里点 `S` 要跳到 `Star`）。
                let decl = top(name).or_else(|| {
                    let inner = inner_name(&analysis, name)?;
                    top(&inner)
                });
                decl.map(|d| d.name_span)
            }
        };
        if let Some(span) = span {
            return Some(analysis.lines.location(&target, &text, span));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::ModuleLayout;

    /// 用真实临时目录拼 URI：`file:///p/...` 在 Windows 上没有盘符，
    /// `to_file_path` 直接失败，测出来的行为和用户机器上不是一回事。
    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join("sun-lsp-imports").join(name);
        std::fs::create_dir_all(dir.join("src/game")).unwrap();
        dir
    }

    fn layout(root: &std::path::Path) -> ModuleLayout {
        ModuleLayout::new().with_workspace(root).with_root("src")
    }

    #[test]
    fn with_roots_uses_roots_and_patterns() {
        let root = scratch("with-roots");
        let layout = layout(&root);
        let from = root.join("src/game/main.sun");
        let paths = layout.candidates(&from, "framework.core.app");
        assert_eq!(paths[0], root.join("src/framework/core/app.sun"));
        assert!(
            paths.contains(&root.join("src/framework/core/app.lua")),
            "{paths:?}"
        );
    }

    /// 没有任何规则时退回朴素猜法：当前文件目录 → 工作区根，各试 `.sun` / `.lua`。
    #[test]
    fn without_roots_falls_back_to_file_dir_then_root() {
        let root = scratch("no-roots");
        let layout = ModuleLayout::new().with_workspace(&root);
        let from = root.join("src/game/main.sun");
        assert_eq!(
            layout.candidates(&from, "a.b"),
            vec![
                root.join("src/game/a/b.sun"),
                root.join("src/game/a/b.lua"),
                root.join("a/b.sun"),
                root.join("a/b.lua"),
            ]
        );
    }

    /// 配了根就**不再**看文件所在目录：那是编译时根本不会试的位置，
    /// 认它等于允许「点得进去但编不过」。
    #[test]
    fn with_roots_ignores_the_file_directory() {
        let root = scratch("ignores-dir");
        let layout = layout(&root);
        let from = root.join("src/game/main.sun");
        let paths = layout.candidates(&from, "a.b");
        assert!(
            !paths.iter().any(|p| p.to_string_lossy().contains("src/game/a")),
            "{paths:?}"
        );
    }

    #[test]
    fn empty_module_name_has_no_candidates() {
        let root = scratch("empty");
        let layout = layout(&root);
        let from = root.join("main.sun");
        assert!(layout.candidates(&from, "").is_empty());
        assert!(layout.candidates(&from, "..").is_empty());
    }
}
