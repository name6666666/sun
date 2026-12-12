use std::{collections::HashMap, process::ExitCode};
use clap::Parser;
use mlua::prelude::*;
use sun::semantics::Options;
use crate::{run_lua, Cli};


pub struct PackageConfig {
    name: String,
    author: String,
    version: String,
    input: String,
    output: String,
    main: String,
    scripts: HashMap<String, LuaFunction>,
    require_paths: String,
}

impl PackageConfig {
    pub fn call_script(&self, name: &str) -> LuaResult<LuaMultiValue> {
        let func = &self.scripts[name];
        func.call::<LuaMultiValue>(LuaMultiValue::new())
    }
    pub fn from_sun() -> Result<Self, String> {
        run_lua::<Self>("package.sun", Options {
            var_attrs: false,
            rawlen: true,
            inject: true,
            traceback: true,
        }, Some(Box::new(|x| {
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
        })))
    }
}

impl FromLua for PackageConfig {
    fn from_lua(value: LuaValue, lua: &Lua) -> LuaResult<Self> {
        let table = match value.as_table() {
            None => return LuaResult::Err(LuaError::RuntimeError("Invalid return type. Table expected".into())),
            Some(table) => table,
        };

        let name: String = table.get("name")?;
        let author: String = table.get("author")?;
        let version: String = table.get("version")?;
        let input: String = table.get("input")?;
        let output: String = table.get("output")?;
        let main: String = table.get("main")?;
        let require_paths: String = table.get("requirePaths")?;

        let scripts_table: LuaTable = table.get("scripts")?;
        let mut scripts = HashMap::new();
        for pair in scripts_table.pairs::<String, LuaFunction>() {
            let (name, function) = pair?;
            scripts.insert(name, function);
        }

        let _ = lua;
        Ok(PackageConfig {
            name,
            author,
            version,
            input,
            output,
            scripts,
            main,
            require_paths
        })
    }
}
