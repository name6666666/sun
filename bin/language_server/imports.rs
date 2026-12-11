//! 跨文件跳转：`import a.b` 落到哪个文件。
//!
//! **规则只有一个来源**：有 `Sun.toml` 就用它的 `[modules]`（`roots` × `pattern`），
//! 没有清单才退回旧行为（相对当前文件所在目录，再试工作区根目录，扩展名 `.sun` / `.lua`）。
//!
//! 这不是洁癖。之前 `sun build` 用 `[build] src` 找文件、编辑器用「当前目录 + 工作区根」
//! 找文件，两套规则在 `src/` 作为源码根的项目里必然对不上：`src/game/main.sun` 里写
//! `import framework.core.app`，编译时该找 `src/framework/core/app.sun`，而编辑器会去找
//! `src/game/framework/…` 和 `<工程根>/framework/…`，两个都不存在——于是「点不进去」，
//! 但明明能编译。现在两边读同一份 [`Manifest`]，这种不一致从设计上就不成立了。
//!
//! 只认目标文件的**顶层声明**——跨文件的成员、嵌套作用域要等类型系统。
//!
//! URI 与路径的互转交给 [`Url::to_file_path`] / [`Url::from_file_path`]：手写
//! 百分号编解码是自找麻烦（Windows 盘符、中文目录、大小写都会踩）。

use std::path::{Path, PathBuf};

use lsp_types::{Location, Url};
use sun::manifest::Manifest;

use crate::analysis;

/// `import` 进来的名字 → 目标文件里的位置。
///
/// * `name = Some("helper")` → 那个文件里顶层叫 `helper` 的声明；
/// * `name = None` → 文件开头（跳「模块本身」）。
pub fn module_location(
    uri: &Url,
    module: &str,
    name: Option<&str>,
    root: Option<&Path>,
    manifest: Option<&Manifest>,
) -> Option<Location> {
    for path in candidate_paths(uri, module, root, manifest) {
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

/// 按顺序列出这个模块可能落在哪些文件。
///
/// 有清单：`[modules] roots`（按书写顺序）× `pattern`，再补一条 `require` 的形状
/// （宿主的 Lua 模块，比如工程里存在 `src/util/json.lua`）。
/// 没清单：旧行为——当前文件目录、工作区根，各试 `.sun` / `.lua`。
fn candidate_paths(
    uri: &Url,
    module: &str,
    root: Option<&Path>,
    manifest: Option<&Manifest>,
) -> Vec<PathBuf> {
    let mut out = Vec::new();

    if let Some(manifest) = manifest {
        let rel = module.split('.').filter(|p| !p.is_empty()).collect::<Vec<_>>().join("/");
        if rel.is_empty() {
            return out;
        }
        for dir in &manifest.modules.roots {
            let base = manifest.root.join(dir);
            out.push(base.join(manifest.modules.pattern.replace("{module}", &rel)));
            out.push(base.join(manifest.modules.require.replace("{module}", &rel)));
        }
        return out;
    }

    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(base) = uri.to_file_path().ok().and_then(|p| p.parent().map(Path::to_path_buf)) {
        dirs.push(base);
    }
    if let Some(root) = root {
        dirs.push(root.to_path_buf());
    }

    let rel: PathBuf = module
        .split('.')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .iter()
        .collect();
    if rel.as_os_str().is_empty() {
        return out;
    }
    for dir in dirs {
        out.push(dir.join(&rel).with_extension("sun"));
        out.push(dir.join(&rel).with_extension("lua"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 用真实临时目录拼 URI：`file:///p/...` 在 Windows 上没有盘符，
    /// `to_file_path` 直接失败，测出来的行为和用户机器上不是一回事。
    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join("sun-lsp-imports").join(name);
        std::fs::create_dir_all(dir.join("src/game")).unwrap();
        dir
    }

    fn manifest(root: &Path) -> Manifest {
        Manifest::parse("[modules]\nroots = [\"src\"]\n", root.to_path_buf()).unwrap()
    }

    #[test]
    fn with_manifest_uses_roots_and_pattern() {
        let root = scratch("with-manifest");
        let m = manifest(&root);
        let uri = Url::from_file_path(root.join("src/game/main.sun")).unwrap();
        let paths = candidate_paths(&uri, "framework.core.app", None, Some(&m));
        assert_eq!(paths[0], root.join("src/framework/core/app.sun"));
        assert!(
            paths.contains(&root.join("src/framework/core/app.lua")),
            "{paths:?}"
        );
    }

    /// 没有清单时退回旧行为：当前文件目录 → 工作区根，各试 `.sun` / `.lua`。
    #[test]
    fn without_manifest_falls_back_to_file_dir_then_root() {
        let root = scratch("no-manifest");
        let uri = Url::from_file_path(root.join("src/game/main.sun")).unwrap();
        let paths = candidate_paths(&uri, "a.b", Some(&root), None);
        assert_eq!(
            paths,
            vec![
                root.join("src/game/a/b.sun"),
                root.join("src/game/a/b.lua"),
                root.join("a/b.sun"),
                root.join("a/b.lua"),
            ]
        );
    }

    /// 有清单时**不再**看文件所在目录：那是编译时根本不会试的位置，
    /// 认它等于允许「点得进去但编不过」。
    #[test]
    fn with_manifest_ignores_the_file_directory() {
        let root = scratch("manifest-ignores-dir");
        let m = manifest(&root);
        let uri = Url::from_file_path(root.join("src/game/main.sun")).unwrap();
        let paths = candidate_paths(&uri, "a.b", Some(&root), Some(&m));
        assert!(
            !paths.iter().any(|p| p.to_string_lossy().contains("src/game/a")),
            "{paths:?}"
        );
    }

    #[test]
    fn empty_module_name_has_no_candidates() {
        let root = scratch("empty");
        let uri = Url::from_file_path(root.join("main.sun")).unwrap();
        assert!(candidate_paths(&uri, "", None, Some(&manifest(&root))).is_empty());
        assert!(candidate_paths(&uri, "..", None, Some(&manifest(&root))).is_empty());
    }
}
