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
}

fn inject_cli(x: &Lua) {
    let func = x.create_function(|_, (cmd,): (LuaTable,)| {
        let mut cmd_vec: Vec<String> = vec![];
        let mut index = 0;
        loop {
            let result = cmd.get::<String>(index);
            let content = match result {
                Err(_) => break,
                Ok(ok) => ok
            };
            cmd_vec.push(content);
            index += 1;
        }
        if Cli::parse_from(cmd_vec).run() != ExitCode::SUCCESS {
            return Err(LuaError::RuntimeError("Sun cli exit with failure code".into()));
        }
        Ok(())
    }).unwrap();
    x.globals().set("sunCli", func).unwrap();
}

pub fn run_lua<T: FromLuaMulti>(
    file: &str,
    Options { var_attrs, rawlen, inject, traceback }: Options,
) -> Result<T, String> {
    let lua = unsafe {
        Lua::unsafe_new_with(
            mlua::StdLib::ALL_SAFE | mlua::StdLib::DEBUG,
            LuaOptions::default(),
        )
    };
    inject_cli(&lua);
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
            CliSub::Run { file, no_inject, no_rawlen, no_traceback } => {
                if let Err(e) = run_lua::<mlua::Value>(file, Options {
                    var_attrs: false, rawlen: !*no_rawlen, inject: !*no_inject, traceback: !*no_traceback
                }) {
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
            CliSub::Comp {
                file, output, map, no_inject, no_var_attrs, no_rawlen, no_traceback
            } => {
                if let Err(e) = build(file, output, map, Options {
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
                        eprintln!("Initialize failed.");
                        return ExitCode::FAILURE;
                    }
                }
        }
        ExitCode::SUCCESS
    }
}

fn main() -> ExitCode {
    Cli::parse().run()
}
