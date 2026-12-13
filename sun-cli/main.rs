mod build;
mod lsp;
mod project;
mod parse_config;
mod sun_runner;

use std::{fs, path::PathBuf, process::ExitCode, sync::Arc};
use sun::{VERSION, semantics::emit_with, semantics::Options};
use clap::{Parser, Subcommand};
use sun_runner::run_lua;
use parse_config::ProjectConfig;
use project::{ModuleResolver, RequirePath};


#[derive(Parser, Debug)]
#[command(name = "sun", version = VERSION, about)]
/// Sun programming language's toolset within one cli app.
/// 
/// Including sun compiler, sun runner, sun building system, sun language server.
pub struct Cli {
    #[command(subcommand)]
    clisub: CliSub,
}

#[derive(Subcommand, Debug)]
#[command(name = "run", version, about)]
enum CliSub {
    /// Run sun file with a embeded luajit runtime.
    Run {
        file: String,
        #[arg(long)]
        no_inject: bool,
        #[arg(long)]
        no_rawlen: bool,
        #[arg(long)]
        no_traceback: bool
    },
    /// Compile a sun file into lua file with the output and map file you specified.
    Comp {
        file: String,
        #[arg(short)]
        output: String,
        #[arg(short)]
        map: Option<String>,
        #[arg(long)]
        no_inject: bool,
        #[arg(long)]
        no_var_attrs: bool,
        #[arg(long)]
        no_rawlen: bool,
        #[arg(long)]
        no_traceback: bool
    },
    /// Open the sun language server.
    Lsp,
    /// Initialize a sun project at current work directory.
    Init,
    /// Build current sun project based on the project.sun configuration file.
    Build,
}

/// 此函数AI负责
fn compile_file(
    file: &str,
    output: &str,
    map: &Option<String>,
    Options { var_attrs, rawlen, inject, traceback }: Options
) -> Result<(), String> {
    let Ok(src) = fs::read_to_string(file) else {
        return Err(format!("Can not open the file {}. Compilation terminated.", file));
    };
    let result = match emit_with(
        &src,
        file,
        &Options {
            var_attrs,
            rawlen,
            inject,
            traceback
        }
    ) {
        Ok(result) => result,
        Err(e) => {
            return Err(e.render(&src));
        },
    };
    if let Err(e) = fs::write(output, &result.code) {
        return Err(format!("Can not write at {}: {}", output, e));
    }
    if let Some(map) = map {
        if let Err(e) = fs::write(map, result.map_json(&src)) {
            return Err(format!("Can not write at {}: {}", map, e));
        }
    }
    Ok(())
}

/// 此函数AI负责
fn require_path_of(config: &ProjectConfig) -> RequirePath {
    let input = PathBuf::from(&config.input);
    let base = if input.is_absolute() {
        input
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(input)
    };
    RequirePath::new(base, &config.require_paths)
}

impl Cli {
    pub fn run(&self) -> ExitCode {
        match &self.clisub {
            CliSub::Run { file, no_inject, no_rawlen, no_traceback } => {
                if let Err(e) = run_lua::<mlua::Value>(file, Options {
                    var_attrs: false, rawlen: !*no_rawlen, inject: !*no_inject, traceback: !*no_traceback
                }) {
                    eprintln!("{}", e);
                    return ExitCode::FAILURE;
                }
            },
            CliSub::Lsp => {
                // 模块解析规则只该有一份：`sun build` 按 `project.sun` 的
                // `requirePaths` 组织产物，编辑器就得按同一份规则找源码，
                // 否则「编得过」和「点得进去」迟早不一致。
                //
                // 读不到 `project.sun`（单文件、或者不在工程目录里起服务）就
                // **什么都不递**，让服务端按「当前文件目录 → 工作区根」自己猜：
                // 猜得好过没有，也好过递一个空规则进去。
                let resolver: Option<Arc<dyn ModuleResolver>> = match ProjectConfig::from_sun() {
                    Ok(config) => Some(Arc::new(require_path_of(&config))),
                    Err(e) => {
                        if PathBuf::from("project.sun").exists() {
                            eprintln!("读取 project.sun 失败，模块跳转退回默认规则：{}", e);
                        }
                        None
                    }
                };
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("Creating tokio runtime failed.");
                match resolver {
                    Some(resolver) => rt.block_on(lsp::run_stdio_with(resolver)),
                    None => rt.block_on(lsp::run_stdio()),
                }
            },
            CliSub::Comp {
                file, output, map, no_inject, no_var_attrs, no_rawlen, no_traceback
            } => {
                if let Err(e) = compile_file(file, output, map, Options {
                    var_attrs: !*no_var_attrs, rawlen: !*no_rawlen, inject: !*no_inject, traceback: !*no_traceback
                }) {
                    eprintln!("{}", e);
                    return ExitCode::FAILURE;
                }
            },
            CliSub::Init => {
                let is_exist = match fs::read_dir(".") {
                    Ok(mut dir) => dir.next().is_some(),
                    Err(e) => {
                        eprintln!("{}", e);
                        return ExitCode::FAILURE;
                    }
                };
                if is_exist {
                    eprintln!("Can not initialize non-empty directory.");
                    return ExitCode::FAILURE;
                }
                if fs::write("project.sun", include_str!("project.sun")).is_err() {
                    eprintln!("Initialization failed.");
                    return ExitCode::FAILURE;
                }
                if fs::write(".gitignore", "/dist").is_err() {
                    eprintln!("Initialization terminated.");
                    return ExitCode::FAILURE;
                }
            },
            CliSub::Build => {
                /* build命令AI负责 */
                let config = match ProjectConfig::from_sun() {
                    Ok(ok) => ok,
                    Err(e) => {
                        eprintln!("{}", e);
                        return ExitCode::FAILURE;
                    }
                };
                let report = match build::build(&config) {
                    Ok(report) => report,
                    Err(e) => {
                        eprintln!("{}", e);
                        return ExitCode::FAILURE;
                    }
                };
                for error in &report.errors {
                    eprintln!("{}", error);
                }
                if config.inject && !report.entry_found {
                    eprintln!(
                        "warning: entry {} 不在输入目录 {} 里，没有任何文件带运行时注入。",
                        config.entry, config.input
                    );
                }
                println!(
                    "Compiled {} sun file(s), copied {} file(s){} into {}.",
                    report.compiled,
                    report.copied,
                    if report.maps > 0 {
                        format!(", wrote {} map file(s)", report.maps)
                    } else {
                        String::new()
                    },
                    config.output
                );
                if report.failed() {
                    return ExitCode::FAILURE;
                }
                /* 结束 */
            }
        }
        ExitCode::SUCCESS
    }
}

fn main() -> ExitCode {
    Cli::parse().run()
}
