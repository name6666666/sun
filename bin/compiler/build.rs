//! `sun build`：读 `Sun.toml`，把 `[build] src` 编译到 `[build] out`。
//!
//! 这一条命令存在的理由是**工程级信息无处可放**。`sun src -o game` 能把文件编出来，
//! 但「输出是给哪个 Lua 版本、哪些模块是宿主给的、`out` 里哪些文件是手写的不许清」
//! 这些只能靠人记或者写进 shell 脚本——每个项目抄一遍 `build.sh` 的时候，抄错一个
//! `--no-rawlen` 就会在 LÖVE 里 `attempt to call a nil value (global 'rawlen')`。
//! 把它写进清单，`sun build` 就是唯一入口。
//!
//! 三条约定：
//!
//! * **增量靠 mtime**：`.sun` 不比 `.lua` 新就跳过。没有依赖图（Sun 还没有跨文件
//!   依赖分析），所以 `--force` 是逃生口；
//!
//!   但 mtime 只回答「源码变了没有」，回答不了「**编译选项变了没有**」，也回答不了
//!   「**生成器变了没有**」。改 `[build] target`（比如 lua51 → lua54）之后所有
//!   `.lua` 都还是新的，于是全部跳过，产物一个字节都没变——静默地忽略了一次配置修改。
//!   所以每轮把「用的是什么选项 + 编译器版本 + 注入段指纹」写进 `<out>/.sunbuild`，
//!   下次对不上就全量重编。注入段指纹不是保险起见加的：产物是自包含的，
//!   改了 `runtime/array.lua` 却没升版本号时，新旧 `.lua` 混装的表现是
//!   「谁先 require 谁定义 `_G._SunArray`」，后加载者整段跳过，
//!   新加的方法在运行时凭空不存在（本项目亲历）；
//! * **`--clean` 只删「孤儿产物」**：`out` 里有 `.lua` 但 `src` 里没有对应 `.sun`
//!   的文件才算孤儿，`[build] keep` 里列的一律不动。不做「先清空再编译」，
//!   因为那会顺手带走 `conf.lua` 这种手写文件；
//! * **`import` 找不到文件只警告不中断**：宿主注入的模块（`love.*`）本来就没有
//!   对应源码，`[modules] host` 是白名单；真正写错名字时警告已经足够显眼，
//!   而把它变成错误会让「先写 import 再写实现」这种正常节奏没法编译；
//! * **`lua51` 目标会用到位运算符时警告**：这是真踩过的坑。Sun 支持 `&`、生成的
//!   Lua 也对（Lua 5.3+ 里 `&` 优先级高于 `~=`），但**LÖVE 11 内置的 LuaJIT 是按
//!   严格 5.1 编的，`&` 连语法都过不去**——标准 LuaJIT 2.1 开了 5.2 兼容才认，
//!   两个都叫 LuaJIT。`--no-rawlen` 只说明「没有 rawlen」，说明不了「认不认位运算符」，
//!   所以在 `lua51` 档里扫一遍生成结果，把行号报出来。

use std::collections::BTreeSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::SystemTime;

use clap::{Arg, ArgAction, ArgMatches, Command};

use sun::ast::{self, Top};
use sun::manifest::{Manifest, Target, FILE_NAME};

/// `sun build` 的命令行定义（挂在顶层 `sun` 下面）。
pub fn command() -> Command {
    Command::new("build")
        .about("按 Sun.toml 编译整个工程（原地增量，可 --clean）")
        .long_about(
            "在当前目录（或 --manifest-path 指定）找 Sun.toml，把 [build] src 递归编译到 \
             [build] out，相对路径原样保留：src/a/b.sun -> out/a/b.lua。\n\n\
             已经是新的产物会跳过（比 .sun 新的 .lua），--force 强制全量重编。\n\
             --clean 只删「out 里有、src 里已经没有对应 .sun」的孤儿产物，\
             [build] keep 里列的文件不动。",
        )
        .arg(
            Arg::new("manifest-path")
                .long("manifest-path")
                .value_name("PATH")
                .help("Sun.toml 的路径（默认从当前目录向上找）")
                .value_parser(clap::value_parser!(PathBuf)),
        )
        .arg(
            Arg::new("target")
                .long("target")
                .value_name("LUA")
                .help("覆盖清单里的 [build] target（lua51 / lua52 / lua53 / lua54）"),
        )
        .arg(
            Arg::new("force")
                .long("force")
                .help("忽略时间戳，全部重编")
                .action(ArgAction::SetTrue),
        )
        .arg(
            Arg::new("clean")
                .long("clean")
                .help("顺手删掉 src 里已经没有对应源码的孤儿产物")
                .action(ArgAction::SetTrue),
        )
        .arg(
            Arg::new("check")
                .long("check")
                .help("只检查，不写任何文件（也不增量，全部过一遍）")
                .action(ArgAction::SetTrue),
        )
        .arg(
            Arg::new("no-import-check")
                .long("no-import-check")
                .help("跳过 import 落点检查")
                .action(ArgAction::SetTrue),
        )
        .arg(
            Arg::new("quiet")
                .short('q')
                .long("quiet")
                .help("只打印错误")
                .action(ArgAction::SetTrue),
        )
}

pub fn run(m: &ArgMatches) -> ExitCode {
    let quiet = m.get_flag("quiet");
    let check = m.get_flag("check");

    // 找清单：显式路径优先，否则从当前目录一路往上。
    let path = match m.get_one::<PathBuf>("manifest-path") {
        Some(p) => {
            if !p.is_file() {
                eprintln!("sun build: {} 不是文件", p.display());
                return ExitCode::FAILURE;
            }
            p.clone()
        }
        None => {
            let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
            match Manifest::find(&cwd) {
                Some(p) => p,
                None => {
                    eprintln!("sun build: 当前目录（及上级）没有 {FILE_NAME}");
                    eprintln!();
                    eprintln!("在工程根放一份最小的 {FILE_NAME} 就能用：");
                    eprintln!();
                    eprintln!("  [build]");
                    eprintln!("  src = \"src\"");
                    eprintln!("  out = \"out\"");
                    eprintln!("  target = \"lua51\"    # lua51 / lua52 / lua53 / lua54");
                    eprintln!();
                    eprintln!("（只想编一两个文件的话，`sun <文件> -o <输出>` 仍然是原样可用的）");
                    return ExitCode::FAILURE;
                }
            }
        }
    };

    let manifest = match Manifest::load(&path) {
        Ok(m) => m,
        Err(msg) => {
            eprintln!("{msg}");
            return ExitCode::FAILURE;
        }
    };

    if !quiet {
        for w in manifest.warnings() {
            eprintln!("sun build: 提示：{w}");
        }
    }

    // `--target` 覆盖清单：临时验证别的 Lua 版本时不必改文件。
    let target = match m.get_one::<String>("target") {
        Some(s) => match Target::parse(s) {
            Some(t) => t,
            None => {
                eprintln!("sun build: --target {s} 不认识；可选 lua51 / lua52 / lua53 / lua54");
                return ExitCode::FAILURE;
            }
        },
        None => manifest.build.target,
    };
    let opts = target.options();

    let src_dir = manifest.src_dir();
    if !src_dir.is_dir() {
        eprintln!(
            "sun build: {}: [build] src = \"{}\" 不是目录",
            src_dir.display(),
            manifest.build.src.display()
        );
        return ExitCode::FAILURE;
    }

    let mut sources = Vec::new();
    if let Err(msg) = super::collect_sources(&src_dir, &mut sources) {
        eprintln!("{msg}");
        return ExitCode::FAILURE;
    }
    sources.sort();
    if sources.is_empty() {
        eprintln!("sun build: {} 里没有 .sun 文件", src_dir.display());
        return ExitCode::FAILURE;
    }

    let out_dir = manifest.out_dir();
    // 产物新不新只看 mtime，但 mtime 不知道「选项变了」——见文件头。
    let stamp = stamp_text(&manifest, target);
    let stamp_file = out_dir.join(STAMP_NAME);
    let stamp_changed = read_stamp(&stamp_file).as_deref() != Some(stamp.as_str());
    let explicit_force = m.get_flag("force");
    let force = explicit_force || stamp_changed;
    if stamp_changed && !explicit_force && !check && !quiet {
        eprintln!("sun build: 编译选项变了（或者第一次构建），这一轮全量重编");
    }
    let mut built = 0usize;
    let mut skipped = 0usize;
    let mut failures = 0usize;

    // 先收集模块名 → 源文件，最后一遍做 import 落点检查。
    // 顺序上必须先编译完再检查：检查只看文件在不在，与编译结果无关，
    // 但把警告放在后面，错误信息不会夹在「编译中」的进度里。
    for src in &sources {
        let rel = src.strip_prefix(&src_dir).unwrap_or(src);
        let dest = out_dir.join(rel).with_extension("lua");

        if !check && !force && is_fresh(src, &dest) {
            skipped += 1;
            continue;
        }

        match build_one(src, &dest, &manifest, &opts, target, check, quiet) {
            Ok(()) => built += 1,
            Err(msg) => {
                eprintln!("{msg}");
                failures += 1;
            }
        }
    }

    let mut orphans = 0usize;
    if m.get_flag("clean") && !check {
        orphans = match clean(&manifest, &sources) {
            Ok(n) => n,
            Err(msg) => {
                eprintln!("{msg}");
                failures += 1;
                0
            }
        };
    }

    // `--check` 也要查 import：它被当作 CI 的「能不能编」闸门时，
    // 「模块找不到」正是最该拦下的那类问题。
    if !m.get_flag("no-import-check") {
        check_imports(&manifest, &sources, quiet);
    }

    if !check && failures == 0 {
        // 标记写不下去不该让整轮失败（只读挂载、权限之类的），提示一下继续。
        if let Err(msg) = write_file(&stamp_file, &stamp) {
            eprintln!("sun build: 提示：无法写构建标记：{msg}");
        }
    }

    if !quiet {
        let verb = if check { "检查" } else { "编译" };
        let mut line = format!(
            "工程 {} [{}]：{verb} {} 个文件",
            manifest.name(),
            target.as_str(),
            sources.len()
        );
        if !check {
            line.push_str(&format!("，重编 {built} 个"));
            if skipped > 0 {
                line.push_str(&format!("，跳过 {skipped} 个"));
            }
            if orphans > 0 {
                line.push_str(&format!("，清掉 {orphans} 个孤儿产物"));
            }
        }
        if failures > 0 {
            line.push_str(&format!("，失败 {failures} 个"));
        }
        eprintln!("{line}");
        if !check {
            eprintln!(
                "输出 {}",
                display_rel(&out_dir, &manifest.root)
            );
        }
    }

    if failures == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// 编一个文件。
fn build_one(
    src: &Path,
    dest: &Path,
    manifest: &Manifest,
    opts: &sun::semantics::Options,
    target: Target,
    check: bool,
    quiet: bool,
) -> Result<(), String> {
    let text = std::fs::read_to_string(src)
        .map_err(|e| format!("sun: {}: 无法读取源文件：{e}", src.display()))?;
    // 报错前缀与 `_G._sun` 登记都用这个写法：相对工程根，跨机器可读。
    let name = display_rel(src, &manifest.root);

    if check {
        sun::semantics::lower_with(&text, opts)
            .map_err(|e| e.with_path(&name).render(&text))?;
        if !quiet {
            eprintln!("{name}: 检查通过");
        }
        return Ok(());
    }

    let output =
        sun::semantics::emit_with(&text, &name, opts).map_err(|e| e.render(&text))?;
    write_file(dest, &output.code)?;

    if manifest.build.map {
        let map = dest.with_extension("map.json");
        write_file(&map, &output.map_json(&text))?;
    }

    if !quiet {
        eprintln!(
            "{} -> {}（{} 行 Lua）",
            name,
            display_rel(dest, &manifest.root),
            output.code.lines().count()
        );
    }

    // lua51 档里用到位运算符 → 目标八成不认（见文件头）。
    if target == Target::Lua51 {
        let lines = bitwise_lines(&output.code);
        if !lines.is_empty() {
            let at = lines
                .iter()
                .take(3)
                .map(u32::to_string)
                .collect::<Vec<_>>()
                .join("、");
            eprintln!(
                "sun build: 警告：{name} 生成的 Lua 用到位运算符（第 {at} 行），\
                 lua51 目标多半跑不了"
            );
            eprintln!(
                "           LÖVE 11 的 LuaJIT 不认 `&`：改用算术/布尔运算，\
                 或把 [build] target 改成 lua53 / lua54"
            );
        }
    }
    Ok(())
}

/// 扫一遍生成的 Lua，返回用了位运算符（`&` / `|` / `~` / `<<` / `>>`）的行号（1 基）。
///
/// 要跳过字符串和注释，否则 `"-- 用 & 表示"` 这种会被当成真的运算符。
/// 只实现 Lua 里真会出现的几种：单/双引号串（带 `\` 转义）、长串 `[[…]]` /
/// `[==[…]==]`、行注释 `--`、长注释 `--[[…]]`。
fn bitwise_lines(code: &str) -> Vec<u32> {
    let bytes = code.as_bytes();
    let mut out = Vec::new();
    let mut line = 1u32;
    let mut hit = false;
    let mut i = 0usize;

    // 从 `i`（指向 `[`）读一个长括号级别，返回 (等号个数, 吃掉多长)；不是长括号返回 None
    fn long_bracket(bytes: &[u8], i: usize) -> Option<(usize, usize)> {
        if bytes.get(i) != Some(&b'[') {
            return None;
        }
        let mut j = i + 1;
        while bytes.get(j) == Some(&b'=') {
            j += 1;
        }
        if bytes.get(j) == Some(&b'[') {
            Some((j - i - 1, j - i + 1))
        } else {
            None
        }
    }

    while i < bytes.len() {
        let c = bytes[i];
        match c {
            b'\n' => {
                if hit {
                    out.push(line);
                    hit = false;
                }
                line += 1;
                i += 1;
            }
            b'-' if bytes.get(i + 1) == Some(&b'-') => {
                // 注释：长注释整段跳过，否则跳到行尾
                if let Some((level, used)) = long_bracket(bytes, i + 2) {
                    let close = format!("]{}]", "=".repeat(level));
                    i += 2 + used;
                    while i < bytes.len() && !code[i..].starts_with(&close) {
                        if bytes[i] == b'\n' {
                            line += 1;
                        }
                        i += 1;
                    }
                    i += close.len();
                } else {
                    while i < bytes.len() && bytes[i] != b'\n' {
                        i += 1;
                    }
                }
            }
            b'"' | b'\'' => {
                let quote = c;
                i += 1;
                while i < bytes.len() && bytes[i] != quote {
                    if bytes[i] == b'\\' {
                        i += 1;
                    } else if bytes[i] == b'\n' {
                        line += 1;
                    }
                    i += 1;
                }
                i += 1;
            }
            b'[' => match long_bracket(bytes, i) {
                Some((level, used)) => {
                    let close = format!("]{}]", "=".repeat(level));
                    i += used;
                    while i < bytes.len() && !code[i..].starts_with(&close) {
                        if bytes[i] == b'\n' {
                            line += 1;
                        }
                        i += 1;
                    }
                    i += close.len();
                }
                None => i += 1,
            },
            // `&` / `|` 在 Lua 里只有位运算这一种含义；
            // `<` / `>` 要成对才算移位（`<` `>` `<=` `>=` 都是普通比较）。
            b'&' | b'|' => {
                hit = true;
                i += 1;
            }
            b'<' | b'>' if bytes.get(i + 1) == Some(&c) => {
                hit = true;
                i += 1;
            }
            b'~' if bytes.get(i + 1) != Some(&b'=') => {
                hit = true;
                i += 1;
            }
            _ => i += 1,
        }
    }
    if hit {
        out.push(line);
    }
    out
}

/// 产物是不是比源码新。读不到时间戳就当作「需要重编」。
fn is_fresh(src: &Path, dest: &Path) -> bool {
    let Ok(src_time) = modified(src) else {
        return false;
    };
    match modified(dest) {
        Ok(dest_time) => dest_time >= src_time,
        Err(_) => false,
    }
}

fn modified(path: &Path) -> std::io::Result<SystemTime> {
    std::fs::metadata(path)?.modified()
}

/// 构建标记文件名（放在 `out` 里）。`--clean` 只认 `.lua` / `.map.json`，不会误删它。
const STAMP_NAME: &str = ".sunbuild";

/// 这一轮用的是**什么**选项。字面量比较，不做解析——它只用来判断「和上次一样吗」。
///
/// 除了编译选项，还记两样「看不见但会让产物失效」的东西：
/// * 编译器版本号；
/// * 注入段指纹（`_SunArray` / `_SunIsof` / `_SunEnum` 的内容哈希）。
///
/// 后者是补版本号的漏：改了 `runtime/*.lua` 却没升版本号时，`sun.toml` 没变、
/// 源码 mtime 也没变，增量构建会全部跳过。而产物是**自包含**的（每个 `.lua`
/// 自带一份 prelude），混装后的表现极其难查：`_G._SunArray` 谁先加载谁说了算，
/// 后加载的文件整段跳过——于是刚加的方法在运行时「凭空不存在」。
fn stamp_text(manifest: &Manifest, target: Target) -> String {
    let opts = target.options();
    format!(
        "sun {}\nruntime = {:016x}\ntarget = {}\nvar_attrs = {}\nrawlen = {}\nmap = {}\nsrc = {}\nout = {}\n",
        env!("CARGO_PKG_VERSION"),
        sun::ir::prelude_fingerprint(),
        target.as_str(),
        opts.var_attrs,
        opts.rawlen,
        manifest.build.map,
        manifest.build.src.display(),
        manifest.build.out.display(),
    )
}

fn read_stamp(path: &Path) -> Option<String> {
    std::fs::read_to_string(path).ok()
}

/// 删掉 `out` 里「没有对应 `.sun`」的产物。
///
/// 只认两种文件名：`.lua` 和 `.map.json`。别的东西（`conf.lua` 之外的手写资源）
/// 一律不碰——它们不是我们生成的，删了就找不回来。`[build] keep` 再兜一层。
fn clean(manifest: &Manifest, sources: &[PathBuf]) -> Result<usize, String> {
    let src_dir = manifest.src_dir();
    let out_dir = manifest.out_dir();
    if !out_dir.is_dir() {
        return Ok(0);
    }

    let expected: BTreeSet<String> = sources
        .iter()
        .map(|s| {
            let rel = s.strip_prefix(&src_dir).unwrap_or(s);
            rel.with_extension("lua")
                .to_string_lossy()
                .replace('\\', "/")
        })
        .collect();

    let keep: BTreeSet<String> = manifest
        .build
        .keep
        .iter()
        .map(|k| k.replace('\\', "/"))
        .collect();

    let mut produced = Vec::new();
    collect_outputs(&out_dir, &mut produced)?;

    let mut removed = 0usize;
    for path in produced {
        let rel = path
            .strip_prefix(&out_dir)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");

        if keep.contains(&rel) {
            continue;
        }
        // `.map.json` 跟着 `.lua` 走：`.lua` 还在就留着。
        let stem_rel = match rel.strip_suffix(".map.json") {
            Some(stem) => format!("{stem}.lua"),
            None => rel.clone(),
        };
        if expected.contains(&stem_rel) {
            continue;
        }

        match std::fs::remove_file(&path) {
            Ok(()) => {
                removed += 1;
                eprintln!(
                    "清理孤儿 {}",
                    display_rel(&path, &manifest.root)
                );
            }
            Err(e) => {
                return Err(format!("sun: {}: 无法删除：{e}", path.display()));
            }
        }
    }
    Ok(removed)
}

fn collect_outputs(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let entries = std::fs::read_dir(dir)
        .map_err(|e| format!("sun: {}: 无法读取目录：{e}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("sun: {}: 读取目录项失败：{e}", dir.display()))?;
        let path = entry.path();
        let meta = std::fs::symlink_metadata(&path)
            .map_err(|e| format!("sun: {}: 无法读取元信息：{e}", path.display()))?;
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            collect_outputs(&path, out)?;
        } else {
            let name = path.to_string_lossy();
            if name.ends_with(".lua") || name.ends_with(".map.json") {
                out.push(path);
            }
        }
    }
    Ok(())
}

/// 每个 `import a.b as X` 都要落得到一个文件，除非它是 `[modules] host` 里的。
///
/// 只警告：`love.graphics` 这类宿主模块本来就没有源码，写错名字时警告也够显眼。
fn check_imports(manifest: &Manifest, sources: &[PathBuf], quiet: bool) {
    let mut missing: BTreeSet<(String, String)> = BTreeSet::new();
    for src in sources {
        let Ok(text) = std::fs::read_to_string(src) else {
            continue;
        };
        let Ok(block) = ast::parse(&text) else {
            // 语法错误留给编译那一步报，这里别重复喊
            continue;
        };
        for top in &block.node {
            let Top::Import { path, .. } = &top.node else {
                continue;
            };
            let module = path
                .iter()
                .map(|p| p.node.as_str())
                .collect::<Vec<_>>()
                .join(".");
            if manifest.modules.is_host(&module) {
                continue;
            }
            if manifest.modules.find(&manifest.root, &module).is_none() {
                missing.insert((display_rel(src, &manifest.root), module));
            }
        }
    }

    if quiet || missing.is_empty() {
        return;
    }
    for (file, module) in missing {
        eprintln!(
            "sun build: 警告：{file} 里 `import {module}` 在 [modules] roots 下找不到对应文件"
        );
    }
    eprintln!(
        "           （宿主提供的模块写进 [modules] host，比如 host = [\"love\"]）"
    );
}

fn write_file(path: &Path, content: &str) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        if !dir.as_os_str().is_empty() {
            std::fs::create_dir_all(dir)
                .map_err(|e| format!("sun: {}: 无法创建目录：{e}", dir.display()))?;
        }
    }
    let mut file = std::fs::File::create(path)
        .map_err(|e| format!("sun: {}: 无法写入：{e}", path.display()))?;
    file.write_all(content.as_bytes())
        .map_err(|e| format!("sun: {}: 无法写入：{e}", path.display()))
}

/// 相对 `root` 的显示形式；不在 `root` 下面时退回原路径。
fn display_rel(path: &Path, root: &Path) -> String {
    match path.strip_prefix(root) {
        Ok(rel) => rel.to_string_lossy().replace('\\', "/"),
        Err(_) => path.to_string_lossy().replace('\\', "/"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bitwise_scan_ignores_strings_and_comments() {
        // 真的运算符
        assert_eq!(bitwise_lines("local x = a & b\n"), vec![1]);
        // 字符串里的 `&` 不算
        assert_eq!(bitwise_lines("local s = 'a & b'\n"), Vec::<u32>::new());
        assert_eq!(bitwise_lines("local s = \"a | b\"\n"), Vec::<u32>::new());
        // 注释里的不算（含长注释）
        assert_eq!(bitwise_lines("-- a & b\n"), Vec::<u32>::new());
        assert_eq!(bitwise_lines("--[[\n a & b\n]]\n"), Vec::<u32>::new());
        assert_eq!(bitwise_lines("local s = [[ a >> b ]]\n"), Vec::<u32>::new());
    }

    #[test]
    fn bitwise_scan_reports_the_right_line() {
        let code = "local a = 1\nlocal b = 2\nlocal c = a & b\n";
        assert_eq!(bitwise_lines(code), vec![3]);
    }

    #[test]
    fn bitwise_scan_ignores_plain_comparisons() {
        // `<` `>` `<=` `>=` `~=` 都不是位运算
        assert_eq!(bitwise_lines("if a < b and c > d then end\n"), Vec::<u32>::new());
        assert_eq!(bitwise_lines("if a <= b and c >= d then end\n"), Vec::<u32>::new());
        assert_eq!(bitwise_lines("if a ~= b then end\n"), Vec::<u32>::new());
        // 但移位是
        assert_eq!(bitwise_lines("local x = a << 1\n"), vec![1]);
        assert_eq!(bitwise_lines("local x = a >> 1\n"), vec![1]);
        assert_eq!(bitwise_lines("local x = ~a\n"), vec![1]);
    }

    #[test]
    fn bitwise_scan_reports_each_line_once() {
        let code = "local x = a & b | c\nlocal y = 1\nlocal z = a \u{7e} b\n";
        assert_eq!(bitwise_lines(code), vec![1, 3]);
    }

    #[test]
    fn target_options_line_up_with_lua_features() {
        // 5.1：变量属性、rawlen、表 __len、位运算全没有
        let o = Target::Lua51.options();
        assert!(!o.var_attrs && !o.rawlen);
        // 5.2/5.3：有 rawlen、没有变量属性
        for t in [Target::Lua52, Target::Lua53] {
            let o = t.options();
            assert!(!o.var_attrs && o.rawlen, "{:?}", t);
        }
        // 5.4：都有
        let o = Target::Lua54.options();
        assert!(o.var_attrs && o.rawlen);
    }
}
