mod lsp;
mod project;
mod parse_config;

use std::{fs, process::ExitCode};
use sun::{VERSION, semantics::emit_with, semantics::Options};
use clap::{Parser, Subcommand};
use mlua::prelude::*;


#[derive(Parser, Debug)]
#[command(name = "sun", version = VERSION, about)]
/// Sun programming language's toolset within one cli app.
/// 
/// Including sun compiler, sun package manager, sun language server.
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
        no_var_attrs: bool,
        #[arg(long)]
        no_rawlen: bool,
        #[arg(long)]
        no_traceback: bool
    },
    /// Build a sun file into lua file with the output and map file you specified.
    Build {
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
    /// Sun package manager.
    Spm {
        #[command(subcommand)]
        sub: SpmSub
    },
}

#[derive(Subcommand, Debug)]
#[command(name = "spm", version, about)]
enum SpmSub {
    /// Initialize a sun package at current work directory.
    Init,
}

pub fn run_lua<T: FromLuaMulti>(
    file: &str,
    Options { var_attrs, rawlen, inject, traceback }: Options,
    hook: Option<Box<dyn Fn(&Lua) -> ()>>
) -> Result<T, String> {
    let lua = unsafe {
        Lua::unsafe_new_with(
            mlua::StdLib::ALL_SAFE | mlua::StdLib::DEBUG,
            LuaOptions::default(),
        )
    };
    if let Some(hook) = hook {
        hook(&lua);
    }
    let Ok(src) = fs::read_to_string(file) else {
        return Err(format!("Can not open the file {}. Compilation terminated.", file));
    };
    let code = match emit_with(
        &src,
        file,
        &Options {
            var_attrs,
            rawlen,
            inject,
            traceback
        }
    ) {
        Ok(code) => code.code,
        Err(e) => {
            return Err(format!("{}", e));
        },
    };
    match lua.load(code).set_name(format!("@{}", file)).eval::<T>() {
        Err(e) => {
            let msg = e.to_string();
            if (!traceback) || !msg.starts_with("runtime error: ") {
                return Err(msg);
            }
            return Err(String::new());
        },
        Ok(v) => {
            return Ok(v);
        }
    }
}

fn build(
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
            return Err(format!("{}", e));
        },
    };
    if let Err(e) = fs::write(output, &result.code) {
        return Err(format!("Can not write at {}: {}", output, e));
    }
    if let Some(map) = map {
        if let Err(e) = fs::write(map, &result.code) {
            return Err(format!("Can not write at {}: {}", map, e));
        }
    }
    Ok(())
}

impl Cli {
    pub fn run(&self) -> ExitCode {
        match &self.clisub {
            CliSub::Run { file, no_inject, no_var_attrs, no_rawlen, no_traceback } => {
                if let Err(e) = run_lua::<mlua::Value>(file, Options {
                    var_attrs: !*no_var_attrs, rawlen: !*no_rawlen, inject: !*no_inject, traceback: !*no_traceback
                }, None) {
                    eprintln!("{}", e);
                    return ExitCode::FAILURE;
                }
            },
            CliSub::Lsp => {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("Creating tokio runtime failed.");
                rt.block_on(lsp::run_stdio());
            },
            CliSub::Build {
                file, output, map, no_inject, no_var_attrs, no_rawlen, no_traceback
            } => {
                if let Err(e) = build(file, output, map, Options {
                    var_attrs: !*no_var_attrs, rawlen: !*no_rawlen, inject: !*no_inject, traceback: !*no_traceback
                }) {
                    eprintln!("{}", e);
                    return ExitCode::FAILURE;
                }
            },
            CliSub::Spm { sub } => match sub {
                SpmSub::Init => {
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
                    if fs::write("package.sun", include_str!("package.sun")).is_err() {
                        eprintln!("Initialize failed.");
                        return ExitCode::FAILURE;
                    }
                }
            }
        }
        ExitCode::SUCCESS
    }
}

fn main() -> ExitCode {
    Cli::parse().run()
}
