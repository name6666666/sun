//! 跨文件跳转：`import a.b` 落到哪个文件。
//!
//! Sun 的模块名按 Lua 的 `require` 习惯映射成路径（`a.b` → `a/b.sun`），**相对当前
//! 文件所在目录**找；找不到再试工作区根目录。只认目标文件的**顶层声明**——跨文件
//! 的成员、嵌套作用域要等类型系统。
//!
//! URI 与路径的互转交给 [`Url::to_file_path`] / [`Url::from_file_path`]：手写
//! 百分号编解码是自找麻烦（Windows 盘符、中文目录、大小写都会踩）。

use std::path::{Path, PathBuf};

use lsp_types::{Location, Url};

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
) -> Option<Location> {
    let base = uri.to_file_path().ok()?.parent().map(Path::to_path_buf);
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Some(base) = base {
        roots.push(base);
    }
    if let Some(root) = root {
        roots.push(root.to_path_buf());
    }

    for dir in roots {
        for rel in candidates(module) {
            let path = dir.join(rel);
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
    }
    None
}

/// `a.b` → `a/b.sun`，再备一个 `a/b.lua`（Sun 项目里 host 是 Lua 的情况）。
fn candidates(module: &str) -> Vec<PathBuf> {
    let rel: PathBuf = module
        .split('.')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .iter()
        .collect();
    if rel.as_os_str().is_empty() {
        return Vec::new();
    }
    vec![rel.with_extension("sun"), rel.with_extension("lua")]
}
