//! `Sun.toml`：工程清单。
//!
//! 一个目录里有 `Sun.toml`，它就是一个 **Sun 工程**：`sun build` 认它，语言服务器
//! 也认它。两份消费者读的是**同一份解析结果**（[`Manifest`]），所以「编译时找得到的
//! 模块」和「编辑器里点得进去的模块」不可能对不上——这正是之前两边各写一套查找
//! 规则时早晚会踩的坑。
//!
//! ```toml
//! [package]
//! name = "sun-runner"
//! version = "0.1.0"
//! entry = "main.sun"
//!
//! [build]
//! src = "src"          # 输入根
//! out = "game"         # 输出根：src/a/b.sun -> game/a/b.lua
//! target = "lua51"     # lua51 | lua52 | lua53 | lua54
//! map = false          # 顺手写 .map.json
//! keep = ["conf.lua"]  # out 里手写、--clean 不许删的东西
//!
//! [modules]
//! roots = ["src"]      # import 的查找根（相对工程根），按顺序试
//! pattern = "{module}.sun"
//! require = "{module}.lua"
//! host = ["love"]        # 宿主提供的命名空间（含子模块）
//! ```
//!
//! 设计取向：
//!
//! * **缺字段就用默认值**，不因为少写一行就拒绝构建——配置文件的意义是少打字，
//!   不是让人先读完一篇规范；
//! * **不认识的字段只警告不报错**（[`Manifest::warnings`]）：新旧编译器读同一份
//!   清单时，报错会把人挡在门外，警告则能提示「这行现在没用」；
//! * **会毁数据的值直接拒绝**：`out` 和 `src` 相同、或 `out` 是 `src` 的祖先时
//!   报错（`--clean` 会删 `out` 里的文件），`pattern` 里没有 `{module}` 也报错
//!   （否则每个模块都指向同一个文件）。
//!
//! 模块名到文件的映射（[`Modules::find`]）就是 Sun 的 `import a.b` 的全部语义：
//! 把 `a.b` 换成分隔符、套进 `pattern`、拼到每个 `roots` 下面。运行时的
//! `require("a.b")` 用 `require` 那条规则在输出根下做同样的事——两条规则分开写，
//! 是为了让 `src/` 和 `out/` 的目录结构**不必**相同（比如输出要扁平化时）。

use std::path::{Path, PathBuf};

use crate::semantics;

/// 清单文件名。找工程时认这个名字，没得商量（和 `Cargo.toml` 同样的定位）。
pub const FILE_NAME: &str = "Sun.toml";

/// 一份解析好的工程清单。
#[derive(Debug, Clone)]
pub struct Manifest {
    /// `Sun.toml` 所在目录。清单里所有相对路径都相对它。
    pub root: PathBuf,
    pub package: Package,
    pub build: Build,
    pub modules: Modules,
    /// 解析过程中攒下的「能继续、但你八成想改」的问题。
    warnings: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct Package {
    pub name: String,
    pub version: String,
    /// 入口文件（相对 `build.src`）。只用于提示「编译完跑哪个」，不参与编译决策。
    pub entry: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Build {
    /// 输入根（相对 `root`）。
    pub src: PathBuf,
    /// 输出根（相对 `root`）。
    pub out: PathBuf,
    pub target: Target,
    /// 是否顺手写 `.map.json`。
    pub map: bool,
    /// `--clean` 时不许删的相对路径（`out` 里手写的东西，比如 `conf.lua`）。
    pub keep: Vec<String>,
}

/// 目标 Lua 版本。决定变量属性与 `rawlen` 两开关（见 [`semantics::Options`]）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Lua51,
    Lua52,
    Lua53,
    Lua54,
}

impl Target {
    pub fn parse(s: &str) -> Option<Target> {
        match s.trim().to_ascii_lowercase().as_str() {
            "lua51" | "lua5.1" | "luajit" | "5.1" | "jit" => Some(Target::Lua51),
            "lua52" | "lua5.2" | "5.2" => Some(Target::Lua52),
            "lua53" | "lua5.3" | "5.3" => Some(Target::Lua53),
            "lua54" | "lua5.4" | "5.4" | "lua" => Some(Target::Lua54),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Target::Lua51 => "lua51",
            Target::Lua52 => "lua52",
            Target::Lua53 => "lua53",
            Target::Lua54 => "lua54",
        }
    }

    /// 这个目标能用的 Lua 特性 → 编译选项。
    ///
    /// `rawlen` 是 5.2 才进标准库的，所以 5.1 单独一档；变量属性（`<const>` /
    /// `<close>`）是 5.4 的，5.1–5.3 一律关。
    pub fn options(self) -> semantics::Options {
        match self {
            Target::Lua51 => semantics::Options::for_lua51(),
            Target::Lua52 => semantics::Options::without_var_attrs(),
            Target::Lua53 => semantics::Options::without_var_attrs(),
            Target::Lua54 => semantics::Options::default(),
        }
    }
}

/// 模块解析规则：`build` 用它找输入，LSP 用它跳转，运行时 `require` 用 `require` 那条。
#[derive(Debug, Clone)]
pub struct Modules {
    /// 查找根（相对 `root`），按顺序试。
    pub roots: Vec<PathBuf>,
    /// `{module}` 换成 `a/b` 之后的源码文件名模板。
    pub pattern: String,
    /// 运行时 `require` 的展开模板（相对输出根）。
    pub require: String,
    /// 宿主或第三方提供的模块：找不到同名文件也不算错（支持 `love.*` 这种前缀）。
    pub host: Vec<String>,
}

impl Modules {
    /// 模块名 → 源码文件（按 `roots` × `pattern` 找，返回第一个存在的）。
    pub fn find(&self, root: &Path, module: &str) -> Option<PathBuf> {
        let rel = module_rel(module)?;
        for dir in &self.roots {
            let candidate = root.join(dir).join(self.pattern.replace("{module}", &rel));
            if candidate.is_file() {
                return Some(candidate);
            }
        }
        None
    }

    /// 模块名 → 运行时 `require` 会去找的路径（相对输出根），不管存不存在。
    pub fn require_path(&self, module: &str) -> Option<String> {
        let rel = module_rel(module)?;
        Some(self.require.replace("{module}", &rel))
    }

    /// 这个模块是不是「宿主/第三方提供，不用落到 `src` 里」。
    ///
    /// 一个条目覆盖**它自己和它的子模块**（`love` 覆盖 `love.graphics`）——模块名
    /// 天生是层级命名空间，逐段比较，所以 `lovefoo` 不会被 `love` 误伤。
    /// 想写得更显眼可以加 `.*` 后缀，语义一样（`love` 与 `love.*` 等价）。
    pub fn is_host(&self, module: &str) -> bool {
        self.host.iter().any(|rule| {
            let prefix = rule.strip_suffix(".*").unwrap_or(rule.as_str());
            module == prefix || module.starts_with(&format!("{prefix}."))
        })
    }
}

/// `a.b.c` → `a/b/c`（`/` 是清单里的分隔符；Windows 上 `PathBuf::join` 也认）。
fn module_rel(module: &str) -> Option<String> {
    let parts: Vec<&str> = module.split('.').filter(|p| !p.is_empty()).collect();
    if parts.is_empty() {
        return None;
    }
    Some(parts.join("/"))
}

impl Manifest {
    /// 从 `start` 开始向上找 `Sun.toml`，返回它的路径。
    ///
    /// 向上找是刻意的：在 `src/game/` 里跑 `sun build` 也该找到工程根，
    /// 不然每个子目录都得写一遍路径。
    pub fn find(start: &Path) -> Option<PathBuf> {
        let mut dir = if start.is_dir() {
            Some(start.to_path_buf())
        } else {
            start.parent().map(Path::to_path_buf)
        };
        while let Some(d) = dir {
            let candidate = d.join(FILE_NAME);
            if candidate.is_file() {
                return Some(candidate);
            }
            dir = d.parent().map(Path::to_path_buf);
        }
        None
    }

    /// 读并解析一份清单。`path` 是 `Sun.toml` 本身，不是目录。
    pub fn load(path: &Path) -> Result<Manifest, String> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| format!("sun: {}: 无法读取清单：{e}", path.display()))?;
        let root = path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        Manifest::parse(&text, root).map_err(|e| format!("sun: {}: {e}", path.display()))
    }

    /// 从内存文本解析（`root` 是清单所在目录）。测试和语言服务器都走这里。
    pub fn parse(text: &str, root: PathBuf) -> Result<Manifest, String> {
        let table: toml::Value = toml::from_str(text)
            .map_err(|e| format!("Sun.toml 语法错误：{e}"))?;

        let mut warnings = Vec::new();

        let package_table = section(&table, "package");
        let build_table = section(&table, "build");
        let modules_table = section(&table, "modules");

        warn_unknown(&package_table, "package", &["name", "version", "entry"], &mut warnings);
        warn_unknown(
            &build_table,
            "build",
            &["src", "out", "target", "map", "keep"],
            &mut warnings,
        );
        warn_unknown(
            &modules_table,
            "modules",
            &["roots", "pattern", "require", "host"],
            &mut warnings,
        );
        warn_unknown(&table, "（顶层）", &["package", "build", "modules"], &mut warnings);

        let name = str_at(&package_table, "name")
            .map(str::to_string)
            .unwrap_or_else(|| dir_name(&root));
        let version = str_at(&package_table, "version").unwrap_or("0.1.0").to_string();
        let entry = str_at(&package_table, "entry").map(str::to_string);

        let src = PathBuf::from(str_at(&build_table, "src").unwrap_or("src"));
        let out = PathBuf::from(str_at(&build_table, "out").unwrap_or("out"));

        let target = match str_at(&build_table, "target") {
            None => Target::Lua51,
            Some(s) => Target::parse(s).ok_or_else(|| {
                format!(
                    "[build] target = \"{s}\" 不认识；可选 lua51 / lua52 / lua53 / lua54"
                )
            })?,
        };
        if str_at(&build_table, "target").is_none() {
            warnings.push(
                "[build] 没写 target，按 lua51（LuaJIT / LÖVE）编译；目标更高就显式写上，\
                 `const` / `defer` 才能用"
                    .to_string(),
            );
        }

        let map = bool_at(&build_table, "map").unwrap_or(false);
        let keep = arr_at(&build_table, "keep")
            .map(|xs| {
                xs.iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();

        // 输出目录和源码目录重叠 = `--clean` 会删源码。这种值不接受「小心一点」，
        // 直接拒绝。
        check_dirs(&src, &out)?;

        let roots = match arr_at(&modules_table, "roots") {
            Some(xs) => xs
                .iter()
                .filter_map(|v| v.as_str().map(PathBuf::from))
                .collect::<Vec<_>>(),
            None => vec![src.clone()],
        };
        if roots.is_empty() {
            return Err("[modules] roots 是空的：一个 import 都找不到".to_string());
        }

        let pattern = str_at(&modules_table, "pattern").unwrap_or("{module}.sun").to_string();
        if !pattern.contains("{module}") {
            return Err(format!(
                "[modules] pattern = \"{pattern}\" 里没有 {{module}}，所有模块都会指向同一个文件"
            ));
        }
        let require = str_at(&modules_table, "require").unwrap_or("{module}.lua").to_string();
        if !require.contains("{module}") {
            return Err(format!(
                "[modules] require = \"{require}\" 里没有 {{module}}，运行时所有的 require 都会指向同一个文件"
            ));
        }
        let host = arr_at(&modules_table, "host")
            .map(|xs| {
                xs.iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();

        Ok(Manifest {
            root,
            package: Package {
                name,
                version,
                entry,
            },
            build: Build {
                src,
                out,
                target,
                map,
                keep,
            },
            modules: Modules {
                roots,
                pattern,
                require,
                host,
            },
            warnings,
        })
    }

    /// 工程名（`Sun.toml` 里没写 `[package] name` 时取目录名）。
    pub fn name(&self) -> &str {
        &self.package.name
    }

    /// 解析过程中的警告（不认识的字段、按默认值兜住的项）。
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    pub fn src_dir(&self) -> PathBuf {
        self.root.join(&self.build.src)
    }

    pub fn out_dir(&self) -> PathBuf {
        self.root.join(&self.build.out)
    }

    /// 入口文件的绝对路径（写了 `[package] entry` 且文件存在时）。
    pub fn entry_path(&self) -> Option<PathBuf> {
        let entry = self.package.entry.as_ref()?;
        let path = self.src_dir().join(entry);
        path.is_file().then_some(path)
    }
}

/// 取一个子表；不存在时给空表（后面所有 `*_at` 都能照常工作）。
fn section(table: &toml::Value, key: &str) -> toml::Value {
    match table.get(key) {
        Some(v @ toml::Value::Table(_)) => v.clone(),
        _ => toml::Value::Table(toml::Table::new()),
    }
}

fn str_at<'a>(table: &'a toml::Value, key: &str) -> Option<&'a str> {
    table.get(key).and_then(toml::Value::as_str)
}

fn bool_at(table: &toml::Value, key: &str) -> Option<bool> {
    table.get(key).and_then(toml::Value::as_bool)
}

fn arr_at<'a>(table: &'a toml::Value, key: &str) -> Option<&'a Vec<toml::Value>> {
    table.get(key).and_then(toml::Value::as_array)
}

/// 不认识的键 → 警告（不是错误：旧编译器读新清单要能跑）。
fn warn_unknown(table: &toml::Value, label: &str, known: &[&str], out: &mut Vec<String>) {
    let Some(map) = table.as_table() else {
        return;
    };
    for key in map.keys() {
        if !known.contains(&key.as_str()) {
            out.push(format!("[{label}] 里的 `{key}` 不认识，已忽略"));
        }
    }
}

fn dir_name(root: &Path) -> String {
    root.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "sun-app".to_string())
}

/// `out` 不能等于 `src`，也不能是 `src` 的祖先。
///
/// 比较用「规范化后的相对路径」：`./out` 和 `out` 是同一个目录，
/// 只看字符串会漏。
fn check_dirs(src: &Path, out: &Path) -> Result<(), String> {
    let norm = |p: &Path| -> Vec<String> {
        p.components()
            .filter_map(|c| match c {
                std::path::Component::CurDir => None,
                other => Some(other.as_os_str().to_string_lossy().into_owned()),
            })
            .collect()
    };
    let s = norm(src);
    let o = norm(out);
    if s == o {
        return Err(format!(
            "[build] out = \"{}\" 和 src 是同一个目录：--clean 会把源码删掉",
            out.display()
        ));
    }
    if !s.is_empty() && s.len() < o.len() && o[..s.len()] == s[..] {
        return Err(format!(
            "[build] out = \"{}\" 在 src = \"{}\" 里面：--clean 会删到源码",
            out.display(),
            src.display()
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Manifest {
        Manifest::parse(text, PathBuf::from("/p")).expect("清单应当解析成功")
    }

    #[test]
    fn empty_manifest_uses_defaults() {
        let m = parse("");
        assert_eq!(m.build.src, PathBuf::from("src"));
        assert_eq!(m.build.out, PathBuf::from("out"));
        assert_eq!(m.build.target, Target::Lua51);
        assert_eq!(m.modules.roots, vec![PathBuf::from("src")]);
        assert_eq!(m.modules.pattern, "{module}.sun");
        assert_eq!(m.package.name, "p");
        // target 没写要提醒一句
        assert!(m.warnings().iter().any(|w| w.contains("target")));
    }

    #[test]
    fn full_manifest() {
        let m = parse(
            r#"
[package]
name = "demo"
version = "1.2.3"
entry = "main.sun"

[build]
src = "src"
out = "game"
target = "lua54"
map = true
keep = ["conf.lua"]

[modules]
roots = ["src", "vendor"]
pattern = "{module}.sun"
require = "{module}.lua"
host = ["love"]
"#,
        );
        assert_eq!(m.package.name, "demo");
        assert_eq!(m.build.target, Target::Lua54);
        assert!(m.build.map);
        assert_eq!(m.modules.roots.len(), 2);
        assert!(m.warnings().is_empty(), "{:?}", m.warnings());
    }

    #[test]
    fn module_name_becomes_a_path() {
        let m = parse("[modules]\nroots = [\"src\"]\n");
        assert_eq!(
            m.modules.require_path("a.b.c").as_deref(),
            Some("a/b/c.lua")
        );
        assert_eq!(m.modules.require_path(""), None);
    }

    #[test]
    fn host_rules_match_by_segment() {
        let m = parse("[modules]\nhost = [\"love\", \"socket.*\"]\n");
        assert!(m.modules.is_host("love"));
        assert!(m.modules.is_host("love.graphics"));
        assert!(m.modules.is_host("socket"));
        assert!(m.modules.is_host("socket.core"));
        assert!(!m.modules.is_host("lovefoo"));
        assert!(!m.modules.is_host("socketx.core"));
    }

    #[test]
    fn out_must_not_equal_or_wrap_src() {
        assert!(Manifest::parse("[build]\nsrc = \"a\"\nout = \"a\"\n", PathBuf::from("/p")).is_err());
        assert!(
            Manifest::parse("[build]\nsrc = \"a\"\nout = \"a/b\"\n", PathBuf::from("/p")).is_err()
        );
        // 反过来（out 在 src 外面）是正常的
        assert!(Manifest::parse("[build]\nsrc = \"a/b\"\nout = \"a\"\n", PathBuf::from("/p")).is_ok());
    }

    #[test]
    fn pattern_needs_a_placeholder() {
        assert!(
            Manifest::parse("[modules]\npattern = \"mod.sun\"\n", PathBuf::from("/p")).is_err()
        );
        assert!(
            Manifest::parse("[modules]\nrequire = \"mod.lua\"\n", PathBuf::from("/p")).is_err()
        );
    }

    #[test]
    fn unknown_keys_only_warn() {
        let m = parse("[build]\nsrc = \"s\"\nout = \"o\"\nfuture-thing = 1\n");
        assert!(m.warnings().iter().any(|w| w.contains("future-thing")));
    }

    #[test]
    fn target_aliases() {
        assert_eq!(Target::parse("luajit"), Some(Target::Lua51));
        assert_eq!(Target::parse("5.3"), Some(Target::Lua53));
        assert_eq!(Target::parse("Lua5.4"), Some(Target::Lua54));
        assert_eq!(Target::parse("luau"), None);
    }
}
