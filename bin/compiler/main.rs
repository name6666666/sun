//! 此模块由AI负责
//!  Sun 语言编译器命令行入口。
//!
//! ```text
//! sun hello.sun                # 编译到 hello.lua
//! sun hello.sun -o out.lua     # 指定输出
//! sun hello.sun --stdout       # 打到标准输出（方便管道）
//! sun hello.sun --map hello.map.json
//! sun src/ -o build/           # 整个目录，按相对路径镜像到 build/
//! sun *.sun --check            # 只检查，不落地
//! sun old.sun --no-var-attrs   # 目标不认 <const>/<close> 时用
//! sun old.sun --no-rawlen      # 目标没有 rawlen（5.1 / LuaJIT）时用
//! ```
//!
//! 退出码：0 全部成功，1 至少一个文件失败（错误信息走 stderr）。
//! 提示信息一律走 stderr，这样 `--stdout` 的输出可以被管道安全消费。

// 前端模块都搬进 `src/lib.rs` 了：`sun-lsp-server` 要和编译器共用同一个解析器，
// 所以这里只当 lib 的壳。
mod build;

use sun::semantics;

use std::ffi::OsStr;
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
            "FILE 可以是文件也可以是目录。目录会递归找 `*.sun`，\
             默认就地生成同名 `.lua`；给了 `-o` 就把输出写进该目录（或该目录下），\
             内部相对路径保持不变。`-o` / `--map` 只在单个输入时可用。\n\n\
             有 Sun.toml 的工程直接 `sun build`：不用每次把 src / out / target \
             再敲一遍，也不会漏掉 --no-rawlen。",
        )
        // 什么都不给时打帮助（里面列着 build），而不是只丢一句「缺少 <FILE>」
        .arg_required_else_help(true)
        // 有子命令时不再要求位置参数（`sun` 后面跟的是命令名，不是文件）
        .subcommand_negates_reqs(true)
        .subcommand(build::command())
        .arg(
            Arg::new("file")
                .value_name("FILE")
                .help("Sun 源文件或目录（可以给多个）")
                .num_args(1..)
                .required(true)
                .value_parser(clap::value_parser!(PathBuf)),
        )
        .arg(
            Arg::new("output")
                .short('o')
                .long("output")
                .value_name("PATH")
                .help("文件输入：Lua 输出路径（`-` 为 stdout）；目录输入：输出根目录")
                .value_parser(clap::value_parser!(PathBuf))
                .conflicts_with_all(["stdout", "check"]),
        )
        .arg(
            Arg::new("map")
                .long("map")
                .value_name("PATH")
                .help("额外写出映射表 JSON；目录输入时是映射表根目录")
                .value_parser(clap::value_parser!(PathBuf))
                .conflicts_with("check"),
        )
        .arg(
            Arg::new("stdout")
                .long("stdout")
                .help("Lua 写到标准输出，不写文件（目录输入不可用）")
                .action(ArgAction::SetTrue),
        )
        .arg(
            Arg::new("check")
                .long("check")
                .help("只做语法与语义检查，不写出任何文件")
                .action(ArgAction::SetTrue),
        )
        .arg(
            Arg::new("no-var-attrs")
                .long("no-var-attrs")
                .help("关掉变量属性：`defer` 报错，`const` 退化成编译期检查（给 Lua 5.1/LuaJIT）")
                .action(ArgAction::SetTrue),
        )
        .arg(
            Arg::new("no-rawlen")
                .long("no-rawlen")
                .help(
                    "关掉 `rawlen`：`raw oneof…` 降级成 `#`，不注入运行时兜底（给 Lua 5.1/LuaJIT）",
                )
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

    // 子命令先分派：`build` 自己读 Sun.toml，跟下面的「给文件/目录」是两套输入。
    if let Some(("build", sub)) = m.subcommand() {
        return build::run(sub);
    }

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

    let opts = match (m.get_flag("no-var-attrs"), m.get_flag("no-rawlen")) {
        (false, false) => semantics::Options::default(),
        (true, false) => semantics::Options::without_var_attrs(),
        (false, true) => semantics::Options::without_rawlen(),
        (true, true) => semantics::Options::for_lua51(),
    };

    // `-o` / `--map` 在多个输入时没有明确含义，直接拒绝而不是猜。
    if inputs.len() > 1 {
        if out.is_some() {
            eprintln!(
                "sun: 错误：-o/--output 只能用于单个输入（当前给了 {} 个）",
                inputs.len()
            );
            return ExitCode::FAILURE;
        }
        if map.is_some() {
            eprintln!(
                "sun: 错误：--map 只能用于单个输入（当前给了 {} 个）",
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

    let jobs = match plan(&inputs, out.as_deref(), map.as_deref(), to_stdout) {
        Ok(jobs) => jobs,
        Err(msg) => {
            eprintln!("{msg}");
            return ExitCode::FAILURE;
        }
    };

    let mut failures = 0usize;
    for job in &jobs {
        if let Err(msg) = compile(job, &opts, check, quiet) {
            eprintln!("{msg}");
            failures += 1;
        }
    }

    if !quiet && jobs.len() > 1 {
        eprintln!("共 {} 个文件，{} 个失败", jobs.len(), failures);
    }

    if failures == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// 一个待编译的文件：源文件 + 它该落到的位置。
struct Job {
    src: PathBuf,
    /// `None` 表示写标准输出
    lua: Option<PathBuf>,
    /// `None` 表示不写映射表
    map: Option<PathBuf>,
}

/// 把命令行里的「文件/目录」摊平成一个个 [`Job`]。
///
/// 目录是递归的：`src/a/b.sun` 配 `-o out` 会落到 `out/a/b.lua`，
/// 相对路径原样保留。
fn plan(
    inputs: &[PathBuf],
    out: Option<&Path>,
    map: Option<&Path>,
    to_stdout: bool,
) -> Result<Vec<Job>, String> {
    let mut jobs = Vec::new();

    for input in inputs {
        if input.is_dir() {
            if to_stdout {
                return Err(format!(
                    "sun: 错误：{} 是目录，不能配合 --stdout（一次只有一个流）",
                    input.display()
                ));
            }
            if map == Some(Path::new("-")) {
                return Err("sun: 错误：编译目录时 --map 要给目录，不能是 `-`".to_string());
            }

            let mut files = Vec::new();
            collect_sources(input, &mut files)?;
            files.sort();

            if files.is_empty() {
                return Err(format!("sun: 错误：{} 里没有 `.sun` 文件", input.display()));
            }

            for file in files {
                // `strip_prefix` 一定成功（file 来自这次遍历），失败就退回整个路径
                let rel = file.strip_prefix(input).unwrap_or(&file).to_path_buf();
                jobs.push(Job {
                    lua: Some(match out {
                        Some(root) => root.join(&rel).with_extension("lua"),
                        None => file.with_extension("lua"),
                    }),
                    map: map.map(|root| root.join(&rel).with_extension("map.json")),
                    src: file,
                });
            }
        } else {
            // `-o` / `--map` 给了个已存在的目录时，按文件名落进去，别直接写到目录上
            let name = input.file_name().unwrap_or_default();

            jobs.push(Job {
                lua: if to_stdout {
                    None
                } else {
                    Some(match out {
                        Some(o) if o.is_dir() => o.join(name).with_extension("lua"),
                        Some(o) => o.to_path_buf(),
                        None => input.with_extension("lua"),
                    })
                },
                map: map.map(|p| {
                    if p.is_dir() {
                        p.join(name).with_extension("map.json")
                    } else {
                        p.to_path_buf()
                    }
                }),
                src: input.clone(),
            });
        }
    }

    Ok(jobs)
}

/// 递归收集 `*.sun`。排序后返回，保证每次编译的顺序一致；不跟符号链接（防环）。
pub(crate) fn collect_sources(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let mut entries: Vec<_> = fs::read_dir(dir)
        .map_err(|e| format!("sun: {}: 无法读取目录：{e}", dir.display()))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("sun: {}: 读取目录项失败：{e}", dir.display()))?;
    entries.sort_by_key(|e| e.file_name());

    for entry in entries {
        let path = entry.path();
        let meta = fs::symlink_metadata(&path)
            .map_err(|e| format!("sun: {}: 无法读取元信息：{e}", path.display()))?;
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            collect_sources(&path, out)?;
        } else if path.extension() == Some(OsStr::new("sun")) {
            out.push(path);
        }
    }

    Ok(())
}

/// 编译一个文件。失败时返回已经渲染好的错误文本（调用方只管往 stderr 打）。
fn compile(job: &Job, opts: &semantics::Options, check: bool, quiet: bool) -> Result<(), String> {
    let src = fs::read_to_string(&job.src)
        .map_err(|e| format!("sun: {}: 无法读取源文件：{e}", job.src.display()))?;

    // 登记到 `_G._sun` 的 Sun 路径和报错前缀都用这个字符串，所以保持原样（Windows 反斜杠
    // 由 ir/semantics 里的转义负责）。
    let name = job.src.to_string_lossy().into_owned();

    if check {
        semantics::lower_with(&src, opts).map_err(|e| e.with_path(&name).render(&src))?;
        if !quiet {
            eprintln!("{}: 检查通过", job.src.display());
        }
        return Ok(());
    }

    let output = semantics::emit_with(&src, &name, opts).map_err(|e| e.render(&src))?;

    match &job.lua {
        None => write_stdout(&output.code)?,
        Some(dest) => {
            write_file(dest, &output.code)?;
            if !quiet {
                eprintln!(
                    "{} -> {}（{} 行 Lua）",
                    job.src.display(),
                    dest.display(),
                    output.code.lines().count()
                );
            }
        }
    }

    // 映射表单独存：Lua 里塞不下，编辑器/报错翻译要拿它。
    if let Some(dest) = &job.map {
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
