//! 跨文件跳转：`import a.b` 落到哪个文件。
//!
//! **规则只有一个来源**：谁起这个服务，谁把 [`ModuleResolver`] 递进来。
//! 构建系统读工程清单建规则，语言服务器只管用它——两边读同一份，
//! 「编得过、点不进去」这类不一致从设计上就不成立。
//!
//! 没递解析器时用 [`ModuleLayout`] 的默认行为（当前文件目录 → 工作区根，
//! 各试 `.sun` / `.lua`），够小工程和单文件用。
//!
//! 只认目标文件的**顶层声明**——跨文件的成员、嵌套作用域要等类型系统。
//!
//! URI 与路径的互转交给 [`Url::to_file_path`] / [`Url::from_file_path`]：手写
//! 百分号编解码是自找麻烦（Windows 盘符、中文目录、大小写都会踩）。

use lsp_types::{Location, Url};

use crate::lsp::analysis;
use crate::project::ModuleResolver;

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
            Some(name) => analysis
                .index
                .decls
                .iter()
                .find(|d| d.name == name && d.scope.0 == 0)
                .map(|d| d.name_span),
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
