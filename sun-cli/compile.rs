//! 面向调用方的编译门面：**目标运行时 + 一次编译**。
//!
//! [`semantics`] 是降级流水线本身（吃源码、吐 Lua），这一层只把「调用方真正要
//! 关心的两件事」摆出来：**编给哪个 Lua**、**源码从哪来**。CLI 的 `sun build`、
//! `sun check`、编辑器保存时的即时诊断，都该走这里而不是各自去拼 [`Options`]。
//!
//! ```no_run
//! use crate::compile::{Compiler, Target};
//!
//! let compiler = Compiler::for_target(Target::Lua51);   // LÖVE / LuaJIT
//! let out = compiler.emit("let x = 1;\n", "main.sun").unwrap();
//! println!("{}", out.code);
//! ```
//!
//! 为什么 `Target` 值得单独一个类型：`Options` 的两个开关（变量属性、`rawlen`）
//! 是**能力**，而用户脑子里想的是**版本**。中间少一层，就会出现「想编给 5.1 却
//! 只关了 `var_attrs`、`rawlen` 忘了关」这种错——生成出来的代码在 LuaJIT 上
//! 直接 `attempt to call a nil value`。

use std::fmt;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use sun::ir::{self, Output};
use sun::semantics::{self, Error, Options};

/// 生成代码要跑的 Lua。
///
/// 版本差异只落在 [`Options`] 上（这个编译器不做按版本分叉的语法降级），
/// 但把版本显式叫出来能让「我要编给谁」这件事在调用点上就写清楚。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Target {
    /// Lua 5.1 / LuaJIT：没有变量属性、没有 `rawlen`。
    ///
    /// 注意「LuaJIT」不是一个版本：标准 LuaJIT 2.1 开了 `LUA52COMPAT` 才有
    /// 位运算，LÖVE 内置的那份**没有**——所以 `bitwise` 这种事 `Target` 也答不了，
    /// 得由调用方按宿主再查一遍。
    Lua51,
    /// Lua 5.2：有 `rawlen`，没有 `<const>` / `<close>`。
    Lua52,
    /// Lua 5.3：同 5.2（变量属性是 5.4 才有的）。
    Lua53,
    /// Lua 5.4：全开。
    #[default]
    Lua54,
}

impl Target {
    /// 全部取值，按版本从老到新。CLI 的 `--help` 和补全都用它。
    pub const ALL: [Target; 4] = [Target::Lua51, Target::Lua52, Target::Lua53, Target::Lua54];

    /// 规范名（`lua51` … `lua54`），写进构建指纹、命令行参数都用这个。
    pub fn as_str(self) -> &'static str {
        match self {
            Target::Lua51 => "lua51",
            Target::Lua52 => "lua52",
            Target::Lua53 => "lua53",
            Target::Lua54 => "lua54",
        }
    }

    /// 宽松解析：`lua51` / `lua5.1` / `5.1` / `luajit` 都认，大小写不敏感。
    pub fn parse(s: &str) -> Option<Target> {
        let s = s.trim().to_ascii_lowercase();
        match s.as_str() {
            "lua51" | "lua5.1" | "5.1" | "luajit" | "love" => Some(Target::Lua51),
            "lua52" | "lua5.2" | "5.2" => Some(Target::Lua52),
            "lua53" | "lua5.3" | "5.3" => Some(Target::Lua53),
            "lua54" | "lua5.4" | "5.4" | "lua" => Some(Target::Lua54),
            _ => None,
        }
    }

    /// 这个目标对应的降级能力。
    pub fn options(self) -> Options {
        match self {
            Target::Lua51 => Options::for_lua51(),
            Target::Lua52 | Target::Lua53 => Options::without_var_attrs(),
            Target::Lua54 => Options::default(),
        }
    }

    /// 有没有 `<const>` / `<close>`（Lua 5.4 起）。
    pub fn has_var_attrs(self) -> bool {
        self.options().var_attrs
    }

    /// 标准库里有没有 `rawlen`（Lua 5.2 起）。
    pub fn has_rawlen(self) -> bool {
        self.options().rawlen
    }
}

impl fmt::Display for Target {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Target {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Target::parse(s).ok_or_else(|| {
            let all = Target::ALL.map(|t| t.as_str()).join(" / ");
            format!("未知的目标 `{s}`（可选：{all}）")
        })
    }
}

/// 一台「按某个目标编译」的编译器。
///
/// 无状态，`Clone` 起来很便宜；每次 `emit` 都从源码重新走一遍管线。
#[derive(Clone, Copy, Debug, Default)]
pub struct Compiler {
    target: Target,
    options: Options,
}

impl Compiler {
    /// Lua 5.4（全开）。
    pub fn new() -> Self {
        Self::for_target(Target::default())
    }

    /// 按目标版本建，两个开关由 [`Target::options`] 填。
    pub fn for_target(target: Target) -> Self {
        Compiler {
            target,
            options: target.options(),
        }
    }

    /// 手工覆盖开关（比如「5.4 但不要变量属性」，宿主用别的转译器时可能这么干）。
    ///
    /// 只影响生成代码，不改 [`Compiler::target`]——`target` 是「打算跑在哪」，
    /// `options` 是「实际发射什么」，两者在极端情况下可以不一致。
    pub fn with_options(mut self, options: Options) -> Self {
        self.options = options;
        self
    }

    /// 是否把运行时前言（`_SunArray` / `_SunIsof` / `_SunEnum` / `_sun`）注入产物。
    ///
    /// 默认真；关掉之后产物是裸 Lua，那三个全局与 `_sun` 登记表全得由宿主提供。
    /// 什么时候关：宿主集中提供运行时（打包时只注入一份、LÖVE 工程自带
    /// `sun_runtime.lua`）。单独一个开关而不并进 [`Target`]，是因为它和
    /// 「编给哪个 Lua」没关系：同一个 5.1 目标，既可自带前言也可裸着。
    pub fn with_injection(mut self, inject: bool) -> Self {
        self.options.inject = inject;
        self
    }

    /// 是否把整个产物包进 `xpcall`，让未捕获的错误打一份 Sun 坐标的栈回溯。
    ///
    /// 默认关：它改变「错误怎么出去」（先打 stderr，再按原值重抛）。`sun run`
    /// 这类开发期命令值得开，`sun build` 出来的产物默认不必。细节见
    /// [`Options::traceback`]。
    pub fn with_traceback(mut self, traceback: bool) -> Self {
        self.options.traceback = traceback;
        self
    }

    pub fn target(&self) -> Target {
        self.target
    }

    pub fn options(&self) -> Options {
        self.options
    }

    /// 只降级、不生成代码（想自己遍历 IR 时用）。
    pub fn lower(&self, source: &str) -> Result<ir::Block, Error> {
        semantics::lower_with(source, &self.options)
    }

    /// 只检查能不能编译（语法 + 语义），不产出代码。
    ///
    /// 编辑器的「保存时检查」、`sun check` 用它；比 [`Compiler::emit`] 省掉
    /// 生成与映射表，但**错误完全相同**——两者走的是同一条降级路径。
    pub fn check(&self, source: &str) -> Result<(), Error> {
        self.lower(source).map(|_| ())
    }

    /// 源码 → Lua + 映射表。
    ///
    /// `path` 是 Sun 源文件路径：报错会带 `path:行:列`，生成代码最前面还会注入
    /// 运行时（`_SunArray` / `_SunIsof` / `_SunEnum` / `_sun` 登记表）。
    /// 传空串表示「内存里编译」——不注入、报错不带路径（测试用；这时生成代码里
    /// 引用的全局要由调用方自己提供）。
    pub fn emit(&self, source: &str, path: &str) -> Result<Output, Error> {
        semantics::emit_with(source, path, &self.options)
    }

    /// 读文件 → 编译。路径同时用于报错与映射登记。
    ///
    /// 读文件失败和编译失败合成一个错误类型：调用方（构建系统、watch 模式）
    /// 通常只想「打一行日志、继续下一个文件」，不该被两种错误类型逼着写两遍分支。
    pub fn emit_file(&self, path: &Path) -> Result<Output, FileError> {
        let source = std::fs::read_to_string(path).map_err(|source| FileError::Read {
            path: path.to_path_buf(),
            source,
        })?;
        self.emit(&source, &path.to_string_lossy())
            .map_err(FileError::Compile)
    }

    /// 读文件 → 只检查。
    pub fn check_file(&self, path: &Path) -> Result<(), FileError> {
        let source = std::fs::read_to_string(path).map_err(|source| FileError::Read {
            path: path.to_path_buf(),
            source,
        })?;
        self.check(&source).map_err(FileError::Compile)
    }
}

/// 读文件 + 编译这两步的错误。
#[derive(Debug)]
pub enum FileError {
    /// 文件读不出来（不存在、没权限、不是 UTF-8）。
    Read {
        path: PathBuf,
        source: std::io::Error,
    },
    /// 读到了，但编译不过。
    Compile(Error),
}

impl FileError {
    /// 一行能直接打的文本：读文件错误带路径，编译错误已经是 `path:行:列: 消息`。
    pub fn render(&self) -> String {
        match self {
            FileError::Read { path, source } => format!("{}: {source}", path.display()),
            FileError::Compile(e) => e.to_string(),
        }
    }
}

impl fmt::Display for FileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FileError::Read { path, source } => write!(f, "{}: {source}", path.display()),
            FileError::Compile(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for FileError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            FileError::Read { source, .. } => Some(source),
            FileError::Compile(e) => Some(e),
        }
    }
}

impl From<Error> for FileError {
    fn from(e: Error) -> Self {
        FileError::Compile(e)
    }
}

// ---------------------------------------------------------------------------
// 一步到位的快捷方式
// ---------------------------------------------------------------------------

/// Lua 5.4，源码 → Lua（等价于 `Compiler::new().emit(...)`）。
pub fn compile(source: &str, path: &str) -> Result<Output, Error> {
    Compiler::new().emit(source, path)
}

/// 按目标版本编译，报错带 `path:行:列`。
pub fn compile_for(target: Target, source: &str, path: &str) -> Result<Output, Error> {
    Compiler::for_target(target).emit(source, path)
}

/// 编译一个文件（Lua 5.4）。
pub fn compile_file(path: &Path) -> Result<Output, FileError> {
    Compiler::new().emit_file(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targets_map_to_the_right_switches() {
        assert!(!Target::Lua51.has_var_attrs() && !Target::Lua51.has_rawlen());
        assert!(!Target::Lua52.has_var_attrs() && Target::Lua52.has_rawlen());
        assert!(!Target::Lua53.has_var_attrs() && Target::Lua53.has_rawlen());
        assert!(Target::Lua54.has_var_attrs() && Target::Lua54.has_rawlen());
    }

    /// 宽松解析要认人话里真会出现的写法（命令行、编辑器设置里都是这些）。
    #[test]
    fn target_names_parse_loosely() {
        for s in ["lua51", "Lua5.1", "5.1", "luajit", "LOVE"] {
            assert_eq!(Target::parse(s), Some(Target::Lua51), "{s}");
        }
        assert_eq!(Target::parse("5.2"), Some(Target::Lua52));
        assert_eq!(Target::parse("lua53"), Some(Target::Lua53));
        assert_eq!(Target::parse("5.4"), Some(Target::Lua54));
        assert_eq!(Target::parse("lua60"), None);

        // `FromStr` 的错误信息要能直接给用户看
        let err = "lua60".parse::<Target>().unwrap_err();
        assert!(err.contains("lua60") && err.contains("lua51"), "{err}");
    }

    /// 5.1 与 5.4 的产物必须真的不一样：`const` 一个走编译期检查，一个发属性。
    #[test]
    fn lua51_and_lua54_emit_differently() {
        let src = "const a = 1;\nlet b = a;\n";
        let old = Compiler::for_target(Target::Lua51).emit(src, "t.sun").unwrap();
        let new = Compiler::for_target(Target::Lua54).emit(src, "t.sun").unwrap();
        assert!(!old.code.contains("<const>"), "{}", old.code);
        assert!(new.code.contains("<const>"), "{}", new.code);
    }

    /// `check` 与 `emit` 必须报同一个错（同一条降级路径，不该有分歧）。
    #[test]
    fn check_reports_the_same_error_as_emit() {
        let src = "break;\n";
        let a = Compiler::new().check(src).unwrap_err();
        let b = Compiler::new().emit(src, "t.sun").unwrap_err();
        assert_eq!(a.message(), b.message());
        assert_eq!(a.span(), b.span());
    }

    /// 读不到文件时错误里要有路径——watch 模式靠这句话告诉用户是哪个文件。
    #[test]
    fn missing_file_error_carries_the_path() {
        let path = PathBuf::from("definitely/not/here.sun");
        let err = compile_file(&path).unwrap_err();
        assert!(err.render().contains("here.sun"), "{}", err.render());
    }
}
