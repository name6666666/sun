use mlua::prelude::*;
use sun::semantics::Options;
use crate::run_lua;
use crate::project::CONFIG_FILE;


pub struct ProjectConfig {
    pub input: String,
    pub entry: String,
    pub output: String,
    pub var_attrs: bool,
    pub inject: bool,
    pub traceback: bool,
    pub rawlen: bool,
    pub map: bool,
    pub require_paths: String,
}

impl ProjectConfig {
    pub fn from_sun() -> Result<Self, String> {
        run_lua::<Self>(CONFIG_FILE, Options {
            var_attrs: false,
            rawlen: true,
            inject: true,
            traceback: true,
        })
    }
}

impl FromLua for ProjectConfig {
    fn from_lua(value: LuaValue, lua: &Lua) -> LuaResult<Self> {
        let table = match value.as_table() {
            None => return LuaResult::Err(LuaError::RuntimeError("Invalid return type. Table expected".into())),
            Some(table) => table,
        };

        let input: String = table.get("input")?;
        let output: String = table.get("output")?;
        // `requirePaths` 默认就是 `package.path`：里面带着可执行文件所在目录，
        // 在中文目录下是 GBK 字节，不是 UTF-8。强转 `String` 会失败，lossy 才有得谈。
        let require_paths: String = table
            .get::<mlua::LuaString>("requirePaths")?
            .to_string_lossy();
        let var_attrs: bool = table.get("varAttrs")?;
        let inject: bool = table.get("inject")?;
        let traceback: bool = table.get("traceback")?;
        let rawlen: bool = table.get("rawlen")?;
        let map: bool = table.get("map")?;
        let entry: String = table.get("entry")?;

        let _ = lua;
        Ok(ProjectConfig {
            input,
            output,
            var_attrs,
            inject,
            traceback,
            rawlen,
            require_paths,
            map,
            entry
        })
    }
}
