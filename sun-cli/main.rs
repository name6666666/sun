mod compile;
mod lsp;
mod project;

use std::{fs, process::ExitCode};
use sun::{VERSION, semantics::emit_with, semantics::Options};
use clap::{Parser, Command, Subcommand};
use mlua::prelude::*;


#[derive(Parser, Debug)]
#[command(name = "sun", version, about)]
struct Cli {
    #[command(subcommand)]
    clisub: CliSub,
}

#[derive(Subcommand, Debug)]
#[command(name = "run", version, about)]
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
    }
}

impl Cli {
    pub fn run(&self) -> ExitCode {
        match &self.clisub {
            CliSub::Run { file, no_inject, no_var_attrs, no_rawlen, no_traceback } => {
                let lua = unsafe {
                    Lua::unsafe_new_with(
                        mlua::StdLib::ALL_SAFE | mlua::StdLib::DEBUG,
                        LuaOptions::default(),
                    )
                };
                let Ok(src) = fs::read_to_string(file) else {
                    eprintln!("Can not open the file {}. Compilation terminated.", file);
                    return ExitCode::FAILURE;
                };
                let code = match emit_with(
                    &src,
                    file,
                    &Options {
                        var_attrs: !no_var_attrs,
                        rawlen: !no_rawlen,
                        inject: !no_inject,
                        traceback: !no_traceback
                    }
                ) {
                    Ok(code) => code.code,
                    Err(e) => {
                        eprintln!("{}", e);
                        return ExitCode::FAILURE;
                    },
                };
                if let Err(e) = lua.load(code).set_name(format!("@{}", file)).exec() {
                    let msg = e.to_string();
                    if *no_traceback || !msg.starts_with("runtime error: ") {
                        eprintln!("{msg}");
                    }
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
