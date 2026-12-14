mod build;
mod lsp;
mod project;
mod parse_config;
mod sun_runner;

use std::{fs, io::{self, Write}, path::{self, PathBuf}, process::ExitCode, sync::Arc};
use sun::{VERSION, semantics::emit_with, semantics::Options};
use clap::{Parser, Subcommand};
use sun_runner::run_lua;
use parse_config::ProjectConfig;
use project::{CONFIG_FILE, LiveRequirePath, ModuleResolver, RequirePath};
use mlua::prelude::*;
use crate::sun_runner::inject_cli;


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
    Lsp {
        #[arg(long, hide = true)]
        stdio: bool,
    },
    /// Initialize a sun project at current work directory.
    Init,
    /// Build current sun project based on the project.sun configuration file.
    Build,
    /// Interactively run your sun code.
    Interact,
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
                let p = path::Path::new(file);
                let file: String = match p.extension() {
                    Some(_) => file.to_string(),
                    None => if p.is_file() {file.to_string()} else {file.clone() + ".sun"}
                };
                if let Err(e) = run_lua::<mlua::Value>(&file, Options {
                    var_attrs: false, rawlen: !*no_rawlen, inject: !*no_inject, traceback: !*no_traceback
                }) {
                    eprintln!("{}", e);
                    return ExitCode::FAILURE;
                }
            },
            CliSub::Lsp { stdio: _ } => {
                /* lsp命令AI负责 */
                let resolver: Arc<dyn ModuleResolver> = Arc::new(LiveRequirePath::new(
                    CONFIG_FILE,
                    || ProjectConfig::from_sun().map(|config| require_path_of(&config)),
                ));
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("Creating tokio runtime failed.");
                rt.block_on(lsp::run_stdio_with(resolver));
                /* 结束 */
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
                if fs::write(CONFIG_FILE, include_str!("project.sun")).is_err() {
                    eprintln!("Initialization failed.");
                    return ExitCode::FAILURE;
                }
                if fs::write(".gitignore", "/dist").is_err()
                || fs::create_dir("src").is_err()
                || fs::write("src/main.sun", "").is_err() {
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
            },
            CliSub::Interact => {
                let lua = unsafe {
                    Lua::unsafe_new_with(
                        mlua::StdLib::ALL_SAFE | mlua::StdLib::DEBUG,
                        LuaOptions::default(),
                    )
                };
                inject_cli(&lua);
                let env = lua.create_table().unwrap();
                lua.load(emit_with("", "virtual-file.sun", &Options {
                    var_attrs: false, rawlen: true, inject: true, traceback: true
                }).unwrap().code).set_name("@virtual-file.sun").exec().unwrap();
                loop {
                    let mut input = String::new();
                    print!("> ");
                    io::stdout().flush().unwrap();
                    io::stdin().read_line(&mut input).unwrap();
                    let code = match emit_with(&input, "virtual-file.sun", &Options {
                        var_attrs: false, rawlen: true, inject: false, traceback: true
                    }) {
                        Ok(ok) => ok.code,
                        Err(e) => {
                            eprintln!("{}", e);
                            continue;
                        },
                    };
                    match lua.load(code).set_environment(env.clone()).set_name("@virtual-file.sun").exec() {
                        Err(e) => {
                            let msg = e.to_string();
                            if !msg.starts_with("runtime error: ") {
                                eprintln!("{}", msg);
                            }
                        },
                        Ok(_) => {}
                    }
                    io::stderr().flush().unwrap();
                    io::stdout().flush().unwrap();
                }
            }
        }
        ExitCode::SUCCESS
    }
}

fn main() -> ExitCode {
    Cli::parse().run()
}
