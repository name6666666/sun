mod lsp;
mod project;

use std::{fs, process::ExitCode};
use sun::{VERSION, semantics::emit_with, semantics::Options};
use clap::{Parser, Subcommand};
use mlua::prelude::*;


#[derive(Parser, Debug)]
#[command(name = "sun", version, about)]
/// Sun programming language's toolset within one cli app.
/// Including sun compiler, sun package manager, sun language server.
struct Cli {
    #[command(subcommand)]
    clisub: CliSub,
}

#[derive(Subcommand, Debug)]
#[command(name = "run", version, about)]
/// Run sun file with a embeded luajit runtime.
enum CliSub {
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
    Lsp
}

fn run_lua(file: &str, Options { var_attrs, rawlen, inject, traceback }: Options) -> Result<mlua::Value, String> {
    let lua = unsafe {
        Lua::unsafe_new_with(
            mlua::StdLib::ALL_SAFE | mlua::StdLib::DEBUG,
            LuaOptions::default(),
        )
    };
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
    match lua.load(code).set_name(format!("@{}", file)).eval::<mlua::Value>() {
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
                if let Err(e) = run_lua(file, Options {
                    var_attrs: !*no_var_attrs, rawlen: !*no_rawlen, inject: !*no_inject, traceback: !*no_traceback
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
            CliSub::Build {
                file, output, map, no_inject, no_var_attrs, no_rawlen, no_traceback
            } => {
                if let Err(e) = build(file, output, map, Options {
                    var_attrs: !*no_var_attrs, rawlen: !*no_rawlen, inject: !*no_inject, traceback: !*no_traceback
                }) {
                    eprintln!("{}", e);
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

#[cfg(test)]
mod test {
    use super::*;

    #[test]
    fn parse_run() {
        let result = Cli::parse_from(vec!["sun", "run", "test.sun"]);
    }
}
