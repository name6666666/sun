//! 此模块（不包含子模块）由AI负责
//!  Sun 语言编译器命令行入口。
//!
//! ```text
//! sun hello.sun                # 编译到 hello.lua
//! sun hello.sun -o out.lua     # 指定输出
//! sun hello.sun --stdout       # 打到标准输出（方便管道）
//! sun hello.sun --map hello.map.json
//! sun *.sun --check            # 只检查，不落地
//! ```
//!
//! 退出码：0 全部成功，1 至少一个文件失败（错误信息走 stderr）。
//! 提示信息一律走 stderr，这样 `--stdout` 的输出可以被管道安全消费。

mod ast;
mod ir;
mod semantics;
mod solve_str;

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Arg, ArgAction, Command};

fn cli() -> Command {
    Command::new("sun")
        .version(env!("CARGO_PKG_VERSION"))
        .about("Sun 语言编译器：把 Sun 源码编译成 Lua")
        .after_help(
            "默认把每个 FILE 编译成同目录的同名 .lua；\
             `-o` / `--map` 只在单个源文件时可用。",
        )
        .arg(
            Arg::new("file")
                .value_name("FILE")
                .help("Sun 源文件（可以给多个）")
                .num_args(1..)
                .required(true)
                .value_parser(clap::value_parser!(PathBuf)),
        )
        .arg(
            Arg::new("output")
                .short('o')
                .long("output")
                .value_name("FILE")
                .help("Lua 输出路径，`-` 表示标准输出")
                .value_parser(clap::value_parser!(PathBuf))
                .conflicts_with_all(["stdout", "check"]),
        )
        .arg(
            Arg::new("map")
                .long("map")
                .value_name("FILE")
                .help("额外写出映射表 JSON（Sun 行列 ↔ Lua 行列），`-` 表示标准输出")
                .value_parser(clap::value_parser!(PathBuf))
                .conflicts_with("check"),
        )
        .arg(
            Arg::new("stdout")
                .long("stdout")
                .help("Lua 写到标准输出，不写文件")
                .action(ArgAction::SetTrue),
        )
        .arg(
            Arg::new("check")
                .long("check")
                .help("只做语法与语义检查，不写出任何文件")
                .action(ArgAction::SetTrue),
        )
        .arg(
            Arg::new("quiet")
                .short('q')
                .long("quiet")
                .help("成功时不打印提示")
                .action(ArgAction::SetTrue),
        )
}

fn main() -> ExitCode {
    let m = cli().get_matches();

    let inputs: Vec<PathBuf> = m
        .get_many::<PathBuf>("file")
        .expect("file 是 required")
        .cloned()
        .collect();
    let out = m.get_one::<PathBuf>("output").cloned();
    let map = m.get_one::<PathBuf>("map").cloned();
    let to_stdout = m.get_flag("stdout") || out.as_deref() == Some(Path::new("-"));
    let check = m.get_flag("check");
    let quiet = m.get_flag("quiet");

    // `-o` / `--map` 在多个源文件时没有明确含义，直接拒绝而不是猜。
    if inputs.len() > 1 {
        if out.is_some() {
            eprintln!(
                "sun: 错误：-o/--output 只能用于单个源文件（当前给了 {} 个）",
                inputs.len()
            );
            return ExitCode::FAILURE;
        }
        if map.is_some() {
            eprintln!(
                "sun: 错误：--map 只能用于单个源文件（当前给了 {} 个）",
                inputs.len()
            );
            return ExitCode::FAILURE;
        }
    }

    // 两路内容同时抢 stdout 会互相污染。
    if map.as_deref() == Some(Path::new("-")) && to_stdout {
        eprintln!("sun: 错误：Lua 和映射表不能同时写到标准输出，请给其中一个指定文件");
        return ExitCode::FAILURE;
    }

    let mut failures = 0usize;
    for input in &inputs {
        if let Err(msg) = compile(
            input,
            out.as_deref(),
            map.as_deref(),
            to_stdout,
            check,
            quiet,
        ) {
            eprintln!("{msg}");
            failures += 1;
        }
    }

    if failures == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// 编译一个文件。失败时返回已经渲染好的错误文本（调用方只管往 stderr 打）。
fn compile(
    input: &Path,
    out: Option<&Path>,
    map: Option<&Path>,
    to_stdout: bool,
    check: bool,
    quiet: bool,
) -> Result<(), String> {
    let src = fs::read_to_string(input)
        .map_err(|e| format!("sun: {}: 无法读取源文件：{e}", input.display()))?;

    // 注入 `_transformLineColumn` 和报错前缀都用这个字符串，所以保持原样（Windows 反斜杠
    // 由 ir/semantics 里的转义负责）。
    let name = input.to_string_lossy().into_owned();

    if check {
        semantics::lower(&src).map_err(|e| e.with_path(&name).render(&src))?;
        if !quiet {
            eprintln!("{}: 检查通过", input.display());
        }
        return Ok(());
    }

    let output = semantics::emit(&src, &name).map_err(|e| e.render(&src))?;

    if to_stdout {
        write_stdout(&output.code)?;
    } else {
        let dest = out
            .map(Path::to_path_buf)
            .unwrap_or_else(|| default_output(input));
        write_file(&dest, &output.code)?;
        if !quiet {
            eprintln!(
                "{} -> {}（{} 行 Lua）",
                input.display(),
                dest.display(),
                output.code.lines().count()
            );
        }
    }

    // 映射表单独存：Lua 里塞不下，编辑器/报错翻译要拿它。
    if let Some(dest) = map {
        let json = output.map_json(&src);
        if dest == Path::new("-") {
            write_stdout(&json)?;
        } else {
            write_file(dest, &json)?;
            if !quiet {
                eprintln!("映射表 -> {}", dest.display());
            }
        }
    }

    Ok(())
}

/// `foo.sun` → `foo.lua`（就地同目录）。
fn default_output(input: &Path) -> PathBuf {
    input.with_extension("lua")
}

fn write_file(path: &Path, content: &str) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        if !dir.as_os_str().is_empty() {
            fs::create_dir_all(dir)
                .map_err(|e| format!("sun: {}: 无法创建目录：{e}", dir.display()))?;
        }
    }
    fs::write(path, content).map_err(|e| format!("sun: {}: 无法写入：{e}", path.display()))
}

fn write_stdout(content: &str) -> Result<(), String> {
    let mut out = io::stdout().lock();
    out.write_all(content.as_bytes())
        .and_then(|_| out.flush())
        .map_err(|e| format!("sun: 无法写入标准输出：{e}"))
}
