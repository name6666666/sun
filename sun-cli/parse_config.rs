use mlua::prelude::*;
use sun::semantics::Options;
use crate::run_lua;


pub struct ProjectConfig {
    input: String,
    output: String,
    before_build: Option<LuaFunction>,
    require_paths: String,
}

impl ProjectConfig {
    pub fn before_build(&self) -> Result<(), String> {
        let func = &self.before_build;
        if let Some(func) = func {
            return match func.call::<LuaMultiValue>(LuaMultiValue::new()) {
                Ok(_) => Ok(()),
                Err(e) => Err(e.to_string())
            }
        }
        Ok(())
    }
    pub fn from_sun() -> Result<Self, String> {
        run_lua::<Self>("package.sun", Options {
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
        let require_paths: String = table.get("requirePaths")?;
        let before_build: Option<LuaFunction> = match table.get("beforeBuild") {
            Ok(ok) => Some(ok),
            Err(_) => None
        };

        let _ = lua;
        Ok(ProjectConfig {
            input,
            output,
            require_paths,
            before_build
        })
    }
}
