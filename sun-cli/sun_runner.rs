use mlua::prelude::*;
use super::Cli;
use clap::Parser;
use std::process::ExitCode;
use std::fs;
use sun::semantics::{emit_with, Options};

fn inject_cli(lua: &Lua) {
    let func = lua.create_function(|_, (cmd,): (LuaTable,)| {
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
    lua.globals().set("sunCli", func).unwrap();

    let emit = lua.create_function(|lua, args: LuaMultiValue| {
        let mut values = args.iter();
        let source = match values.next() {
            Some(LuaValue::String(s)) => s.to_string_lossy(),
            _ => return Err(LuaError::RuntimeError(
                "sunEmit expects source string as the first argument".into()
            )),
        };
        let path = match values.next() {
            Some(LuaValue::String(s)) => s.to_string_lossy(),
            Some(LuaValue::Nil) | None => String::new(),
            _ => return Err(LuaError::RuntimeError(
                "sunEmit expects an optional path string as the second argument".into()
            )),
        };
        let mut options = Options::default();
        if let Some(LuaValue::Table(table)) = values.next() {
            let read_bool = |keys: &[&str], current: bool| -> LuaResult<bool> {
                for key in keys {
                    match table.get::<LuaValue>(*key)? {
                        LuaValue::Boolean(value) => return Ok(value),
                        LuaValue::Nil => {},
                        _ => return Err(LuaError::RuntimeError(format!(
                            "sunEmit option '{}' must be a boolean", key
                        ))),
                    }
                }
                Ok(current)
            };
            options.var_attrs = read_bool(&["var_attrs", "varAttrs"], options.var_attrs)?;
            options.rawlen = read_bool(&["rawlen", "rawLen", "raw_len"], options.rawlen)?;
            options.inject = read_bool(&["inject"], options.inject)?;
            options.traceback = read_bool(&["traceback"], options.traceback)?;
        }
        match emit_with(&source, &path, &options) {
            Ok(output) => Ok(LuaMultiValue::from_iter([
                LuaValue::String(lua.create_string(&output.code)?),
                LuaValue::String(lua.create_string(output.map.to_json())?),
            ])),
            Err(error) => Err(LuaError::RuntimeError(error.to_string())),
        }
    }).unwrap();
    lua.globals().set("sunEmit", emit).unwrap();

    let package: LuaTable = lua.globals().get("package").unwrap();
    // `package.path` 里带着**可执行文件所在目录**，而 Lua 5.1 拼这个路径用的是
    // ANSI 代码页：工程只要放在中文目录下（`…\projects合集2\…`），这里就是一串
    // GBK 字节，强转 `String` 会直接 panic。这些模板要的是「有哪些形状」，
    // 不是路径本身，lossy 转换足够——何况非法的部分只会出现在前缀里。
    let path: String = package.get::<mlua::LuaString>("path").unwrap().to_string_lossy();
    let mut paths = path
        .split(";")
        .map(str::to_owned)
        .collect::<Vec<String>>();
    for i in 0..paths.len() {
        paths.push((&paths)[i].replace(".lua", ".sun"));
    }

    let new: LuaFunction = lua.create_function(|lua, (args,): (LuaMultiValue,)| {
        let package: LuaTable = lua.globals().get("package")?;
        let search: LuaFunction = package.get("searchpath")?;
        let values: Vec<LuaValue> = args.into_iter().collect();
        let first = values.first();
        let Some(first) = first else {
            return Err(LuaError::RuntimeError("Require must have at least one argument".into()))
        };
        let package_path: String = package.get("path")?;
        let path: String = search.call(
            LuaMultiValue::from_vec(vec![first.clone(), LuaValue::String(lua.create_string(&package_path)?)])
        )?;
        let mut source = match fs::read_to_string(&path) {
            Err(e) => return Err(LuaError::RuntimeError(e.to_string())),
            Ok(ok) => ok
        };
        if path.ends_with(".sun") {
            source = match emit_with(
                &source, &path, &Options { var_attrs: false, rawlen: true, inject: false, traceback: true }
            ) {
                Ok(ok) => ok.code,
                Err(e) => return Err(LuaError::RuntimeError(e.to_string()))
            }
        }
        lua.load(source).set_name(format!("@{}", &path)).call::<LuaMultiValue>(LuaMultiValue::from_vec(values))
    }).unwrap();
    lua.globals().set("require", new).unwrap();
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