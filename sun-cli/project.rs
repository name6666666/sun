//! 此模块由AI负责
//! 工程级：`import a.b` 该落到哪个文件。
//!
//! 这里**只定义怎么问**（[`ModuleResolver`]）**和两种答法**：
//!
//! * [`RequirePath`]：工程的真实规则。`import a.b` 编出来就是 `require("a.b")`，
//!   所以「`a.b` 是哪个文件」由 `project.sun` 里的 `requirePaths`（`package.path`
//!   那一串模板）回答——构建系统和语言服务器读的是同一份。
//! * [`ModuleLayout`]：没有清单时的朴素猜法（目录 × 模板）。只在单文件工程、
//!   或服务起在工程目录外面时用到。
//!
//! 这一层本身**不读任何配置文件**：谁起构建/起服务，谁把清单读成规则，
//! 再把同一个实例递过来。
//!
//! 为什么值得单独抽一层：早先 `sun build` 按输入目录找模块，编辑器按
//! 「当前文件目录 + 工作区根」找，于是 `src/game/main.sun` 里的
//! `import framework.core.app` **编得过、Ctrl+Click 却点不进去**。两套规则都"对"，
//! 只是不一样。规则只有一份之后，这种不一致从设计上就不成立。

use std::path::{Path, PathBuf};

/// 工程清单的文件名。放这里是为了「谁提 Sun.toml 都取同一个常量」，
/// 免得一处写 `Sun.toml`、一处写 `sun.toml`，在大小写不敏感的盘上还能跑、
/// 到 Linux 上就找不到。
pub const MANIFEST_FILE: &str = "Sun.toml";

/// 模块名 → 候选文件路径（按优先级从高到低）。
///
/// 实现者要保证 `Send + Sync`：语言服务器可能在异步任务里查。
pub trait ModuleResolver: Send + Sync {
    /// `from` 是发起 `import` 的那个文件（解析规则可能需要它，比如「相对当前目录」）；
    /// `module` 是点分模块名，`"framework.core.app"`。
    ///
    /// 返回**所有**可能的位置，按优先级排列；第一个存在的文件算命中。
    /// 返回空表示这个模块名本身就非法（空名、`..` 之类）。
    fn candidates(&self, from: &Path, module: &str) -> Vec<PathBuf>;

    /// 反向：这个文件对应哪个模块名（补全、反向查找用）。不知道就返回 `None`。
    ///
    /// 现在还没有调用方（补全只正着查），但规则的另一半必须和正查放在一起：
    /// 两个方向各写一份，迟早会出现「查得到却认不出来」。
    #[allow(dead_code)]
    fn module_name(&self, path: &Path) -> Option<String> {
        let _ = path;
        None
    }
}

/// 任何 `Fn(&Path, &str) -> Vec<PathBuf>` 都能当解析器用，
/// 不想为一次性规则写一个 struct 时够用。
impl<F> ModuleResolver for F
where
    F: Fn(&Path, &str) -> Vec<PathBuf> + Send + Sync,
{
    fn candidates(&self, from: &Path, module: &str) -> Vec<PathBuf> {
        self(from, module)
    }
}

/// 「源码根 × 路径模板」形式的解析规则。
///
/// 两种模式，二选一：
///
/// * **有根**（[`ModuleLayout::with_root`] 过）：只按 `roots × patterns` 找。
///   配置了根的工程里，模块位置是确定的，不该再去猜「当前文件旁边」——
///   猜出来的位置编译时根本不会试，等于允许「点得进去但编不过」。
/// * **无根**（默认）：退回最朴素的猜法——当前文件所在目录、工作区根，
///   各试一遍模板。给没有清单的小工程/单文件用。
///
/// 模板里 `{module}` 换成模块名的路径形式（`a.b` → `a/b`）。
#[derive(Clone, Debug)]
pub struct ModuleLayout {
    workspace: Option<PathBuf>,
    roots: Vec<PathBuf>,
    patterns: Vec<String>,
}

impl Default for ModuleLayout {
    fn default() -> Self {
        ModuleLayout {
            workspace: None,
            roots: Vec::new(),
            patterns: default_patterns(),
        }
    }
}

/// 默认模板：先找 Sun 源码，再找手写的 Lua 模块。
///
/// `.lua` 不是凑数：宿主工程的模块系统里常常混着手写 Lua（`src/util/json.lua`），
/// `import util.json` 落到它上面是合法的。
fn default_patterns() -> Vec<String> {
    vec!["{module}.sun".to_string(), "{module}.lua".to_string()]
}

// 这一组构造器只有测试和 `examples/lsp` 在用（正式的 `sun lsp` 走 `RequirePath`），
// 但仍属于 resolver 的公开面：删掉它们等于把「换一套规则」的能力也删了。
#[allow(dead_code)]
impl ModuleLayout {
    pub fn new() -> Self {
        Self::default()
    }

    /// 工作区根：相对路径的 `roots` 按它展开，无根模式下也是兜底查找目录。
    pub fn with_workspace(mut self, dir: impl Into<PathBuf>) -> Self {
        self.workspace = Some(dir.into());
        self
    }

    /// 加一个源码根（可重复，顺序就是查找顺序）。
    pub fn with_root(mut self, dir: impl Into<PathBuf>) -> Self {
        self.roots.push(dir.into());
        self
    }

    /// 批量加源码根。
    pub fn with_roots<I, P>(mut self, dirs: I) -> Self
    where
        I: IntoIterator<Item = P>,
        P: Into<PathBuf>,
    {
        self.roots.extend(dirs.into_iter().map(Into::into));
        self
    }

    /// 换掉模板表（默认是 `{module}.sun` / `{module}.lua`）。
    pub fn with_patterns<I, S>(mut self, patterns: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.patterns = patterns.into_iter().map(Into::into).collect();
        self
    }

    /// 在当前模板表后面追加一个。
    pub fn with_pattern(mut self, pattern: impl Into<String>) -> Self {
        self.patterns.push(pattern.into());
        self
    }

    pub fn workspace(&self) -> Option<&Path> {
        self.workspace.as_deref()
    }

    pub fn roots(&self) -> &[PathBuf] {
        &self.roots
    }

    pub fn patterns(&self) -> &[String] {
        &self.patterns
    }

    pub fn has_roots(&self) -> bool {
        !self.roots.is_empty()
    }

    /// 查找目录表：配置了根就只用根，否则用「当前文件目录 + 工作区根」。
    fn dirs(&self, from: &Path) -> Vec<PathBuf> {
        if !self.roots.is_empty() {
            return self
                .roots
                .iter()
                .map(|r| match &self.workspace {
                    Some(ws) if r.is_relative() => ws.join(r),
                    _ => r.clone(),
                })
                .collect();
        }

        let mut out = Vec::new();
        if let Some(dir) = from.parent() {
            out.push(dir.to_path_buf());
        }
        if let Some(ws) = &self.workspace {
            if !out.contains(ws) {
                out.push(ws.clone());
            }
        }
        out
    }
}

impl ModuleResolver for ModuleLayout {
    fn candidates(&self, from: &Path, module: &str) -> Vec<PathBuf> {
        let Some(rel) = module_rel(module) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for dir in self.dirs(from) {
            for pattern in &self.patterns {
                out.push(dir.join(pattern.replace("{module}", &rel)));
            }
        }
        out
    }

    fn module_name(&self, path: &Path) -> Option<String> {
        for dir in self.dirs(path) {
            let Ok(rel) = path.strip_prefix(&dir) else {
                continue;
            };
            let mut parts: Vec<String> = Vec::new();
            for part in rel.components() {
                parts.push(part.as_os_str().to_string_lossy().into_owned());
            }
            // 最后一段去掉扩展名（`.sun` / `.lua` 都认，本函数不挑目标）
            if let Some(last) = parts.last_mut() {
                if let Some(stem) = Path::new(&*last).file_stem() {
                    *last = stem.to_string_lossy().into_owned();
                } else {
                    continue;
                }
            }
            if parts.is_empty() {
                continue;
            }
            return Some(parts.join("."));
        }
        None
    }
}

/// `package.path` 形式的模块解析——**这个工程的模块系统就是 Lua 的 `require`**。
///
/// `import a.b` 编出来是 `require("a.b")`（`lower.rs` 的 `import_stmt`），所以
/// 「`a.b` 是哪个文件」这件事在运行时由 `package.path` 回答。`project.sun` 里的
/// `requirePaths` 正是这个字符串（默认就是 `package.path` 本身）：
///
/// ```text
/// ./?.lua;./?/init.lua;/usr/share/lua/5.4/?.lua
/// ```
///
/// 编辑器要「看懂 import」，只需要看懂这一串模板：
///
/// * `?` 换成模块名的路径形式（`a.b` → `a/b`）；
/// * **相对模板的基准是输入目录**（`project.sun` 的 `input`）。那正是产物里 Lua
///   的工作目录：构建保持路径关系，所以输入目录的 `a/b.sun` 和产物的 `a/b.lua`
///   是同一个模块名，只是前者能读、后者能跑。
/// * 每个模板都会多试一个 `.sun` 变体（`?.lua` → `?.sun`，`?/init.lua` →
///   `?/init.sun`），且**排在前面**：跳转要跳源码，不是产物。
///
/// 绝对模板（`/usr/share/lua/?.lua`、`C:\lua\?.lua`）原样使用。它们通常指向
/// 宿主环境的 Lua 库，那里只有 `.lua`，于是 `.sun` 变体自然落空——不用特判。
#[derive(Clone, Debug)]
pub struct RequirePath {
    dir: PathBuf,
    patterns: Vec<String>,
}

impl RequirePath {
    /// `dir` 是 Lua 侧的工作目录（工程的输入目录），`require_paths` 是
    /// `package.path` 那样的模板串。
    pub fn new(dir: impl Into<PathBuf>, require_paths: &str) -> Self {
        RequirePath {
            dir: dir.into(),
            patterns: parse_require_path(require_paths),
        }
    }

    /// 模块名 → 候选路径（不经 [`ModuleResolver`]，方便测试和调试）。
    pub fn paths_for(&self, module: &str) -> Vec<PathBuf> {
        let Some(rel) = module_rel(module) else {
            return Vec::new();
        };
        let mut out = Vec::with_capacity(self.patterns.len() * 2);
        for pattern in &self.patterns {
            let expanded = pattern.replace('?', &rel);
            // 绝对模板原样用；相对模板挂在输入目录下
            let path = if Path::new(&expanded).is_absolute() {
                PathBuf::from(&expanded)
            } else {
                self.dir.join(&expanded)
            };
            // 先试源码：`a/b.sun` 才是编辑器该跳的地方
            if path
                .extension()
                .map(|e| e.eq_ignore_ascii_case("lua"))
                .unwrap_or(false)
            {
                out.push(path.with_extension("sun"));
            }
            out.push(path);
        }
        out
    }
}

/// `package.path` 串 → 模板表。
///
/// 只做两件事：按 `;` 切、把开头的 `./` / `.\` 去掉（去掉之后「相对」的含义不变，
/// 因为基准目录本来就是输入目录；留着会在 join 之后多出一段没用的 `.`）。
fn parse_require_path(require_paths: &str) -> Vec<String> {
    require_paths
        .split(';')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(|p| {
            let stripped = p.strip_prefix("./").or_else(|| p.strip_prefix(".\\"));
            stripped.unwrap_or(p).to_string()
        })
        .collect()
}

impl ModuleResolver for RequirePath {
    fn candidates(&self, _from: &Path, module: &str) -> Vec<PathBuf> {
        // `_from` 用不上：`require` 不认「当前文件在哪」，只认 CWD + package.path。
        // 这正是它和 [`ModuleLayout`] 的根本区别——顺手也消掉了「同一份源码在不同
        // 目录下 import 到不同文件」这种谁都不想调试的问题。
        self.paths_for(module)
    }

    /// 反向：这个文件是哪个模块。
    ///
    /// 逐个模板试「去掉 `?` 的部分」：模板 `?.lua` 的固定前缀是 ``、后缀是 `.lua`，
    /// 于是 `dir/a/b.lua` 的模块名是 `a.b`。`.sun` 也算——模板写的是运行时的
    /// `.lua`，而编辑器手里的往往是同名的 `.sun`，不认它就等于反向全废。
    ///
    /// 一个路径能对上多个模板，这**本来就是 Lua 的歧义**：`a/b/init.lua` 既可以是
    /// 模块 `a.b.init`（`?.lua` 里 `?` 吃满三段），也可以是 `a.b`（`?/init.lua`）。
    /// 真跑起来两个都成立。这里取**固定后缀最长**的那个，也就是把 `/init.lua`
    /// 这类「更具体」的模板优先——`a/b/init.lua` 说它是 `a.b`，因为「目录式模块」
    /// 是写代码的人自己的意图，而 `a.b.init` 只是路径长得像。
    fn module_name(&self, path: &Path) -> Option<String> {
        let rel = path.strip_prefix(&self.dir).ok()?;
        let rel = rel.to_string_lossy().replace('\\', "/");
        let mut best: Option<(usize, String)> = None;
        for pattern in &self.patterns {
            let (prefix, suffix) = match pattern.split_once('?') {
                Some((prefix, suffix)) => (prefix, suffix),
                None => continue,
            };
            let (prefix, suffix) = (prefix.replace('\\', "/"), suffix.replace('\\', "/"));
            let Some(rest) = rel.strip_prefix(&prefix) else {
                continue;
            };
            // 模板后缀 + 它的 `.sun` 变体，各试一次；记下匹配到的后缀长度
            let hit = rest
                .strip_suffix(&suffix)
                .map(|body| (body, suffix.len()))
                .or_else(|| {
                    // `.lua` → `.sun`（`/init.lua` → `/init.sun`）
                    let alt = format!("{}.sun", suffix.strip_suffix(".lua")?);
                    let body = rest.strip_suffix(&alt)?;
                    Some((body, alt.len()))
                });
            let Some((body, len)) = hit else {
                continue;
            };
            // `?` 至少要顶掉一段名字，否则空模块名也会匹配上
            if body.is_empty() {
                continue;
            }
            if best.as_ref().map(|(best, _)| len > *best).unwrap_or(true) {
                best = Some((len, body.replace('/', ".")));
            }
        }
        best.map(|(_, module)| module)
    }
}


/// `a.b` → `a/b`；空名、空段、带 `/` 或 `..` 的都不认（返回 `None`）。
///
/// 认死「标识符用点连起来」这一种形状是故意的：`import` 的语法就是这样，
/// 放 `..` 进来只会把解析器引到工程外面去，属于安全边界而不是便利性。
fn module_rel(module: &str) -> Option<String> {
    let parts: Vec<&str> = module.split('.').collect();
    if parts
        .iter()
        .any(|p| p.is_empty() || !p.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '#'))
    {
        return None;
    }
    Some(parts.join("/"))
}

/// 候选里第一个真实存在的文件。
#[allow(dead_code)]
pub fn first_existing(candidates: &[PathBuf]) -> Option<&Path> {
    candidates
        .iter()
        .map(PathBuf::as_path)
        .find(|p| p.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 用了真实临时目录拼路径：Windows 上 `C:\` 与 `/` 混写最容易在
    /// `join` 之后才暴露，纯字符串断言看不出来。
    fn root(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join("sun-project-layout").join(name);
        std::fs::create_dir_all(dir.join("src/game")).unwrap();
        dir
    }

    #[test]
    fn roots_and_patterns_decide_the_order() {
        let ws = root("roots");
        let layout = ModuleLayout::new().with_workspace(&ws).with_root("src");
        let from = ws.join("src/game/main.sun");
        let paths = layout.candidates(&from, "framework.core.app");
        assert_eq!(
            paths,
            vec![
                ws.join("src/framework/core/app.sun"),
                ws.join("src/framework/core/app.lua"),
            ]
        );
    }

    /// 配了根就不再看「当前文件旁边」：那是编译时不会试的位置。
    #[test]
    fn with_roots_ignores_the_file_directory() {
        let ws = root("ignores");
        let layout = ModuleLayout::new().with_workspace(&ws).with_root("src");
        let paths = layout.candidates(&ws.join("src/game/main.sun"), "a.b");
        assert!(
            !paths.iter().any(|p| p.to_string_lossy().contains("src/game/a")),
            "{paths:?}"
        );
    }

    /// 没根时是最朴素的猜法：当前目录 → 工作区根，各试一遍模板。
    #[test]
    fn without_roots_falls_back_to_file_dir_then_workspace() {
        let ws = root("fallback");
        let layout = ModuleLayout::new().with_workspace(&ws);
        let paths = layout.candidates(&ws.join("src/game/main.sun"), "a.b");
        assert_eq!(
            paths,
            vec![
                ws.join("src/game/a/b.sun"),
                ws.join("src/game/a/b.lua"),
                ws.join("a/b.sun"),
                ws.join("a/b.lua"),
            ]
        );
    }

    /// 自定义模板（比如先找 `index.sun` 的目录式模块）不需要改结构体。
    #[test]
    fn patterns_are_configurable() {
        let ws = root("patterns");
        let layout = ModuleLayout::new()
            .with_workspace(&ws)
            .with_root("src")
            .with_patterns(["{module}/index.sun"]);
        assert_eq!(
            layout.candidates(&ws.join("main.sun"), "a.b"),
            vec![ws.join("src/a/b/index.sun")]
        );
    }

    #[test]
    fn module_name_is_the_inverse() {
        let ws = root("inverse");
        let layout = ModuleLayout::new().with_workspace(&ws).with_root("src");
        assert_eq!(
            layout.module_name(&ws.join("src/framework/core/app.sun")).as_deref(),
            Some("framework.core.app")
        );
        assert_eq!(layout.module_name(&ws.join("elsewhere/app.sun")), None);
    }

    /// 空名和 `..` 不能被拼成路径：`import ..` 会把查找带出工程。
    #[test]
    fn illegal_module_names_have_no_candidates() {
        let ws = root("illegal");
        let layout = ModuleLayout::new().with_workspace(&ws);
        assert!(layout.candidates(&ws.join("main.sun"), "").is_empty());
        assert!(layout.candidates(&ws.join("main.sun"), "...").is_empty());
        assert!(layout.candidates(&ws.join("main.sun"), "a/../../b").is_empty());
    }

    /// 闭包也能当解析器（一次性规则不用建 struct）。
    #[test]
    fn closures_are_resolvers() {
        let resolver = |_from: &Path, module: &str| vec![PathBuf::from(format!("/x/{module}.sun"))];
        assert_eq!(
            resolver.candidates(Path::new("/f.sun"), "a.b"),
            vec![PathBuf::from("/x/a.b.sun")]
        );
    }
}
