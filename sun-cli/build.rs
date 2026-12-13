//! 此模块由AI负责
//! `sun build`：把输入目录**整棵**搬到输出目录。
//!
//! 规则只有三条：
//!
//! 1. 输入目录里**保持路径关系**地复刻到输出目录；
//! 2. 扩展名是 `.sun` 的编译成同名 `.lua`；
//! 3. 其余的一字节不改，直接拷贝（图片、音频、手写的 `.lua`、`conf.ini`……）。
//!
//! 第 3 条是「纯 Lua 产物」这个设计的一半：**运行时不认识 Sun**，所以产物目录必须
//! 自己就是完整可跑的东西。构建系统不做筛选、不做收集清单，用户往里放什么就出什么，
//! 只是 `.sun` 会在路上被翻译一遍。
//!
//! # 编译选项怎么分
//!
//! `var_attrs` / `rawlen` / `traceback` 是**给所有 `.sun` 文件**的：它们是语言语义
//! 与运行时的选择，同一份工程里不该一半这个样、一半那个样。
//!
//! `inject` 只给 **entry** 那一个文件（`project.sun` 里的 `entry`）。理由是注入的
//! 四段全局（`_SunArray` / `_SunIsof` / `_SunEnum` / `_sun`）是**进程级**的单例，
//! 而且全部写着「已存在就跳过」——第一个装载的文件说了算。既然是它说了算，那注入
//! 就该只由它带进来；其余文件各带一份，除了把第 1 行撑得更长，一个字节都不起作用。
//!
//! 例外是 `traceback`：非 entry 文件**仍然要**登记 `_sun`（不是整段运行时前言），
//! 因为回溯要靠它把 Lua 行号翻回 Sun 行号——回溯的栈里本来就有别人的帧。
//!
//! # 映射文件
//!
//! `map = true` 时，每个编译出来的 `.lua` 旁边再落一个同名 `.sunmap`
//! （JSON：`file` + `segments`，带 Sun 侧 1 基行列）。跟着产物走，不另建目录：
//! 两者是同一件事的两个视角，分开放迟早会不同步。

use std::fs;
use std::path::{Path, PathBuf};

use sun::semantics::{Options, emit_with};

use crate::parse_config::ProjectConfig;

/// 目标文件扩展名：`.sun` → `.lua`。
const SOURCE_EXT: &str = "sun";
/// 编译产物的扩展名。
const TARGET_EXT: &str = "lua";
/// 映射文件的扩展名（只有 `map = true` 才有）。
const MAP_EXT: &str = "sunmap";

/// 一次构建的结果。
///
/// 编译错误**不中止**构建：一个文件坏了，别的文件照样编——否则改一个拼写错要看
/// 十几遍同一个「第一处错误」，或者反过来「修好一处又冒出下一处」。全部跑完再一起报。
#[derive(Debug, Default)]
pub struct Report {
    /// 编译成功的 `.sun` 文件数。
    pub compiled: usize,
    /// 原样拷贝的文件数。
    pub copied: usize,
    /// 写出的 `.sunmap` 数（`map = false` 时是 0）。
    pub maps: usize,
    /// 失败的文件（`路径: 行: 列: 消息`），空表示全过了。
    pub errors: Vec<String>,
    /// `entry` 点到的那个文件有没有出现在输入目录里。
    ///
    /// `false` 意味着**没有文件带注入**：产物的第一行是用户代码，数组字面量
    /// 一跑就撞上 `_G._SunArray == nil`。构建本身没出错（每个文件都编过了），
    /// 但跑起来必炸，所以单独留个口子给 CLI 报警。
    pub entry_found: bool,
}

impl Report {
    pub fn failed(&self) -> bool {
        !self.errors.is_empty()
    }
}

/// 按配置构建一次。
///
/// 返回 `Err` 的只有「连目录都没法处理」这类致命错（输入不存在、输出建不出来）；
/// 单个文件编译失败进 [`Report::errors`]。
pub fn build(config: &ProjectConfig) -> Result<Report, String> {
    let input = PathBuf::from(&config.input);
    let output = PathBuf::from(&config.output);

    if !input.is_dir() {
        return Err(format!(
            "输入目录 {} 不存在或不是目录。",
            input.display()
        ));
    }
    if absolute(&input) == absolute(&output) {
        return Err(format!(
            "输入目录和输出目录是同一个（{}），构建会覆盖源码。",
            input.display()
        ));
    }

    // 输出目录如果在输入目录里（`input = "."`、`output = "dist"` 很常见），
    // 遍历时必须把它跳过——否则第二次构建会去编译上一次的产物，
    // 而且 `dist/*.lua` 会被当成「不是 .sun 的文件」再拷一遍进 `dist/dist`。
    let output_abs = absolute(&output);
    let mut files = Vec::new();
    walk(&input, &output_abs, &mut files)
        .map_err(|e| format!("遍历 {} 失败：{}", input.display(), e))?;
    // 排序只为输出稳定（错误顺序、拷贝顺序都可复现），不影响正确性
    files.sort();

    let mut report = Report::default();
    for file in &files {
        let rel = file.strip_prefix(&input).unwrap_or(file);
        let entry = is_entry(file, &config.input, &config.entry);
        report.entry_found |= entry;
        if is_sun(file) {
            // `.sun` → 同名 `.lua`
            let target = output.join(rel).with_extension(TARGET_EXT);
            compile(file, &target, entry, config, &mut report);
        } else {
            // 别的文件连名字都不改：`game/art/logo.png` 就是 `game/art/logo.png`
            let target = output.join(rel);
            copy(file, &target, &mut report);
        }
    }
    Ok(report)
}

/// 编译一个 `.sun`，产物写到 `target`。`entry` 决定要不要带注入。
fn compile(file: &Path, target: &Path, entry: bool, config: &ProjectConfig, report: &mut Report) {
    let src = match fs::read_to_string(file) {
        Ok(src) => src,
        Err(e) => {
            report
                .errors
                .push(format!("{}: 读不出来：{}", file.display(), e));
            return;
        }
    };

    // 注入只给 entry：四段全局是进程级单例，谁先装载谁说了算，只该由入口带进来。
    let options = Options {
        var_attrs: config.var_attrs,
        rawlen: config.rawlen,
        traceback: config.traceback,
        inject: config.inject && entry,
    };

    // 报错里的路径用**相对路径**（`src/game/main.sun:3: …`）：绝对路径一行能顶到
    // 屏幕外面，而「在哪个文件」这件事对正在看终端的人来说没有歧义。
    let shown = file.display().to_string();
    let out = match emit_with(&src, &shown, &options) {
        Ok(out) => out,
        Err(e) => {
            // `render` 才带得上 `文件:行:列`（`Display` 只有消息本身）。
            // 构建一次可能报十几个错，带位置的才点得进编辑器。
            report.errors.push(e.render(&src));
            return;
        }
    };

    if let Err(e) = write(target, &out.code) {
        report.errors.push(format!("{}: 写不出来：{}", target.display(), e));
        return;
    }
    report.compiled += 1;

    if config.map {
        let map = target.with_extension(MAP_EXT);
        if let Err(e) = write(&map, &out.map_json(&src)) {
            report.errors.push(format!("{}: 写不出来：{}", map.display(), e));
            return;
        }
        report.maps += 1;
    }
}

/// 原样拷贝一个非 `.sun` 文件（父目录先建出来）。
fn copy(file: &Path, target: &Path, report: &mut Report) {
    if target.is_dir() {
        report.errors.push(format!(
            "{}: 输出位置上是个目录，没法写文件。",
            target.display()
        ));
        return;
    }
    if let Some(parent) = target.parent() {
        if let Err(e) = fs::create_dir_all(parent) {
            report
                .errors
                .push(format!("{}: 建目录失败：{}", parent.display(), e));
            return;
        }
    }
    if let Err(e) = fs::copy(file, target) {
        report
            .errors
            .push(format!("{} → {}: 拷贝失败：{}", file.display(), target.display(), e));
        return;
    }
    report.copied += 1;
}

/// 写文件，顺手把父目录建出来。`dist/a/b.lua` 里的 `dist/a` 没有人会预先建。
fn write(target: &Path, content: &str) -> std::io::Result<()> {
    if let Some(parent) = target.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    fs::write(target, content)
}

fn is_sun(path: &Path) -> bool {
    path.extension()
        .map(|e| e.eq_ignore_ascii_case(SOURCE_EXT))
        .unwrap_or(false)
}

/// 文件递归收集（不跟符号链接：跟进去可能绕成环，Windows 上还会复制出重复内容）。
fn walk(dir: &Path, skip: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let meta = match fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(_) => continue,
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            if absolute(&path) == *skip {
                continue;
            }
            walk(&path, skip, out)?;
        } else if meta.is_file() {
            out.push(path);
        }
    }
    Ok(())
}

/// 相对路径按当前目录展开，绝对路径原样。**不** `canonicalize`：输出目录可以还不存在。
fn absolute(path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    }
}

/// 这个文件是不是 `entry` 指的那一个。
///
/// `entry` 和 `input` 各写各的，三种情况都要认：
///
/// * `input = "src"`、`entry = "src/main.sun"`（最常见，`entry` 在 `input` 下面）；
/// * `input = "src"`、`entry = "main.sun"`（`entry` 已经相对 `input` 了）；
/// * 两边有一个是绝对路径 / 带 `../` —— 交给 `canonicalize` 说。
fn is_entry(file: &Path, input: &str, entry: &str) -> bool {
    let input = Path::new(input);
    let entry_path = Path::new(entry);
    if let Ok(rel) = file.strip_prefix(input) {
        if entry_path.strip_prefix(input).map(|e| e == rel).unwrap_or(false) {
            return true;
        }
        if entry_path == rel {
            return true;
        }
    }
    match (fs::canonicalize(file), fs::canonicalize(entry_path)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(input: &Path, output: &Path) -> ProjectConfig {
        ProjectConfig {
            input: input.display().to_string(),
            entry: input.join("main.sun").display().to_string(),
            output: output.display().to_string(),
            var_attrs: true,
            inject: true,
            traceback: false,
            rawlen: true,
            map: false,
            require_paths: "./?.lua".to_string(),
        }
    }

    /// 独立临时目录：并行测试共用一个名字会互相删目录。
    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join("sun-build-tests").join(name);
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("src/game")).unwrap();
        dir
    }

    #[test]
    fn sun_is_compiled_and_everything_else_is_copied() {
        let dir = scratch("mixed");
        let (input, output) = (dir.join("src"), dir.join("dist"));
        fs::write(input.join("main.sun"), "let a = [1, 2];\n").unwrap();
        fs::write(input.join("game/title.ini"), "name = Sun\n").unwrap();
        fs::write(input.join("game/util.lua"), "-- 手写 Lua\n").unwrap();
        fs::create_dir_all(input.join("game/art")).unwrap();
        fs::write(input.join("game/art/logo.png"), [0x89, b'P', b'N', b'G']).unwrap();

        let report = build(&config(&input, &output)).unwrap();
        assert!(!report.failed(), "{:?}", report.errors);
        assert_eq!((report.compiled, report.copied), (1, 3));

        // 路径关系原样保留
        assert!(output.join("main.lua").is_file());
        assert_eq!(
            fs::read_to_string(output.join("game/title.ini")).unwrap(),
            "name = Sun\n"
        );
        assert_eq!(
            fs::read(output.join("game/art/logo.png")).unwrap(),
            [0x89, b'P', b'N', b'G']
        );
    }

    /// 只有 entry 带注入：别的文件是裸 Lua，但 `traceback` 照样生效
    /// （回溯靠 `_sun` 登记，运行时前言可以省，登记不能省）。
    #[test]
    fn only_the_entry_is_injected() {
        let dir = scratch("inject");
        let (input, output) = (dir.join("src"), dir.join("dist"));
        fs::write(input.join("main.sun"), "let a = [1];\n").unwrap();
        fs::write(input.join("game/lib.sun"), "let b = [2];\n").unwrap();

        let mut cfg = config(&input, &output);
        cfg.inject = true;
        cfg.traceback = true;
        let report = build(&cfg).unwrap();
        assert!(!report.failed(), "{:?}", report.errors);

        let entry = fs::read_to_string(output.join("main.lua")).unwrap();
        let lib = fs::read_to_string(output.join("game/lib.lua")).unwrap();
        // 数组字面量本身会引用 `_G._SunArray`，所以只能认注入段自己的特征
        assert!(entry.contains("if _G._SunArray==nil then"), "{entry}");
        assert!(!lib.contains("if _G._SunArray==nil then"), "{lib}");
        // 但两份都要登记 `_sun`，否则后者的栈翻不回 Sun 行号
        assert!(entry.contains("_G._sun"), "{entry}");
        assert!(lib.contains("_G._sun"), "{lib}");
    }

    #[test]
    fn map_writes_a_sunmap_next_to_the_lua() {
        let dir = scratch("map");
        let (input, output) = (dir.join("src"), dir.join("dist"));
        fs::write(input.join("main.sun"), "let a = 1;\n").unwrap();

        let mut cfg = config(&input, &output);
        cfg.map = true;
        let report = build(&cfg).unwrap();
        assert!(!report.failed(), "{:?}", report.errors);
        assert_eq!(report.maps, 1);

        let map = fs::read_to_string(output.join("main.sunmap")).unwrap();
        // 带 Sun 侧的 1 基行列，且记着自己来自哪个文件
        assert!(map.contains("\"sl\":1"), "{map}");
        assert!(map.contains("main.sun"), "{map}");
    }

    /// 输出目录在输入目录里面时不能把上一次的产物再吃进去。
    #[test]
    fn the_output_directory_is_not_walked() {
        let dir = scratch("nested");
        let input = dir.join("src");
        let output = input.join("dist");
        fs::write(input.join("main.sun"), "let a = 1;\n").unwrap();

        let report = build(&config(&input, &output)).unwrap();
        assert!(!report.failed(), "{:?}", report.errors);
        assert_eq!(report.compiled, 1);

        // 再来一次：dist 里的产物不该被当成源码再吃进去
        let report = build(&config(&input, &output)).unwrap();
        assert!(!report.failed(), "{:?}", report.errors);
        assert_eq!((report.compiled, report.copied), (1, 0), "{:?}", report.errors);
        assert!(!input.join("dist/dist").exists(), "产物被拷进了自己里面");
    }

    /// 编译错误不掐断构建：别的文件照编，全部错误一起报。
    #[test]
    fn a_broken_file_does_not_stop_the_others() {
        let dir = scratch("broken");
        let (input, output) = (dir.join("src"), dir.join("dist"));
        fs::write(input.join("main.sun"), "let = ;\n").unwrap();
        fs::write(input.join("game/ok.sun"), "let b = 2;\n").unwrap();

        let report = build(&config(&input, &output)).unwrap();
        assert!(report.failed());
        assert_eq!(report.compiled, 1);
        assert!(output.join("game/ok.lua").is_file());
        assert!(
            report.errors.iter().any(|e| e.contains("main.sun")),
            "{:?}",
            report.errors
        );
    }

    #[test]
    fn a_missing_input_directory_is_fatal() {
        let dir = scratch("missing");
        let err = build(&config(&dir.join("nope"), &dir.join("dist"))).unwrap_err();
        assert!(err.contains("不存在"), "{err}");
    }

    /// `entry` 写错不算构建失败，但要能报出来——否则产物跑起来才发现缺 `_SunArray`。
    #[test]
    fn a_missing_entry_is_reported() {
        let dir = scratch("no-entry");
        let (input, output) = (dir.join("src"), dir.join("dist"));
        fs::write(input.join("main.sun"), "let a = 1;\n").unwrap();

        let mut cfg = config(&input, &output);
        cfg.entry = input.join("nope.sun").display().to_string();
        let report = build(&cfg).unwrap();
        assert!(!report.failed(), "{:?}", report.errors);
        assert!(!report.entry_found);
        assert_eq!(report.compiled, 1);
        // 没有 entry 就谁都不注入
        let code = fs::read_to_string(output.join("main.lua")).unwrap();
        assert!(!code.contains("if _G._SunArray==nil then"), "{code}");
    }

    #[test]
    fn entry_matching_accepts_both_spellings() {
        let dir = scratch("entry");
        let input = dir.join("src");
        let file = input.join("main.sun");
        fs::write(&file, "").unwrap();

        // entry 相对工程根
        assert!(is_entry(&file, &input.display().to_string(), &file.display().to_string()));
        // entry 相对 input
        assert!(is_entry(&file, &input.display().to_string(), "main.sun"));
        // 不是它
        assert!(!is_entry(&file, &input.display().to_string(), "src/other.sun"));
    }
}
