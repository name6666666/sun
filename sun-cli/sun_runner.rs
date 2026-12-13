use mlua::prelude::*;
use super::Cli;
use clap::Parser;
use std::process::ExitCode;
use std::fs;
use sun::semantics::{emit_with, Options};
use std::env::set_current_dir;

fn module_options() -> Options {
    Options {
        var_attrs: false,
        rawlen: true,
        inject: false,
        traceback: true,
    }
}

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

    let set_dir = lua.create_function(|_, path: LuaString| {
        let path = path.to_string_lossy();
        set_current_dir(&path).map_err(|error| {
            LuaError::RuntimeError(format!("Failed to set current directory '{}': {}", path, error))
        })
    }).unwrap();
    lua.globals().set("setCurrentDir", set_dir).unwrap();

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

    inject_require(lua).expect("Installing the sun module searcher failed.");
}

/// 此函数AI负责
fn inject_require(lua: &Lua) -> LuaResult<()> {
    // 宿主要是没开 package 库，就没有模块系统可言：`import` 本来也会报错，别在这儿炸。
    if !matches!(lua.globals().get::<LuaValue>("package")?, LuaValue::Table(_)) {
        return Ok(());
    }

    let searcher = lua.create_function(|lua, name: LuaString| {
        let module = name.to_string_lossy();
        let Some(rel) = module_rel(&module) else {
            // 名字本身不合法（空、带 `/`、带 `..`）：什么都不返回，让别的
            // searcher 去答（通常是标准的 `.lua` 搜索，它也找不到就是了）。
            return Ok(LuaMultiValue::new());
        };

        let package: LuaTable = lua.globals().get("package")?;
        // `package.path` 里可能有非 UTF-8 字节（可执行文件装在中文目录下，
        // 路径就按系统编码进来）：lossy 之后至少能试，不会一上来就报编码错。
        let path: LuaString = package.get("path")?;
        let candidates = sun_candidates(&path.to_string_lossy(), &rel);

        let mut tried: Vec<String> = Vec::new();
        for candidate in candidates {
            let Ok(source) = fs::read_to_string(&candidate) else {
                tried.push(candidate);
                continue;
            };
            let code = match emit_with(&source, &candidate, &module_options()) {
                Ok(output) => output.code,
                // 编译错误不能用「找不到模块」来报：那会把人引到路径上去。
                Err(error) => {
                    return Err(LuaError::RuntimeError(format!(
                        "\n\t{}: {}",
                        candidate,
                        error.render(&source)
                    )));
                }
            };
            let loader = lua
                .load(&code)
                .set_name(format!("@{}", candidate))
                .into_function()?;
            return Ok(LuaMultiValue::from_vec(vec![
                LuaValue::Function(loader),
                LuaValue::String(lua.create_string(&candidate)?),
            ]));
        }

        // 摆进 `require` 的汇总报错里：`module 'x' not found:` 后面就是这一行。
        let message = if tried.is_empty() {
            format!("\n\tno sun module '{}' (package.path has no .lua template)", module)
        } else {
            format!("\n\tno sun module '{}' (tried: {})", module, tried.join(", "))
        };
        Ok(LuaMultiValue::from_vec(vec![LuaValue::String(
            lua.create_string(&message)?,
        )]))
    })?;

    // 插入位置用 Lua 写：`package.loaders` 是 5.1 / LuaJIT 的名字，
    // 5.2+ 改叫 `package.searchers`，这里是同一张表的两个名字。
    let insert: LuaFunction = lua
        .load(
            "local searcher = ...\n\
             local list = package.loaders or package.searchers\n\
             if list then table.insert(list, 2, searcher) end",
        )
        .set_name("=[sun require]")
        .into_function()?;
    insert.call::<()>(searcher)?;
    Ok(())
}

/// 此函数AI负责
fn sun_candidates(package_path: &str, module_rel: &str) -> Vec<String> {
    package_path
        .split(';')
        .filter_map(|template| {
            let template = template.trim();
            let bytes = template.as_bytes();
            if bytes.len() <= 4 || !bytes[bytes.len() - 4..].eq_ignore_ascii_case(b".lua") {
                return None;
            }
            let stem = &template[..template.len() - 4];
            Some(format!("{}.sun", stem).replace('?', module_rel))
        })
        .collect()
}

/// 此函数AI负责
fn module_rel(module: &str) -> Option<String> {
    let parts: Vec<&str> = module.split('.').collect();
    if parts.iter().any(|p| {
        p.is_empty() || !p.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '#')
    }) {
        return None;
    }
    Some(parts.join("/"))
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

#[cfg(test)]
/// 测试AI负责
mod tests {
    use super::*;

    /// 一次运行要用的临时工程。返回目录，里面的文件按 `(相对路径, 内容)` 写。
    fn scratch(name: &str, files: &[(&str, &str)]) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join("sun-runner").join(name);
        let _ = std::fs::remove_dir_all(&dir);
        for (path, text) in files {
            let full = dir.join(path);
            std::fs::create_dir_all(full.parent().unwrap()).unwrap();
            std::fs::write(full, text).unwrap();
        }
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn runtime() -> Lua {
        unsafe {
            Lua::unsafe_new_with(
                mlua::StdLib::ALL_SAFE | mlua::StdLib::DEBUG,
                LuaOptions::default(),
            )
        }
    }

    /// 让 `require` 只在本测试的目录里找，不掺进宿主环境。
    fn use_dir(lua: &Lua, dir: &std::path::Path) {
        let path = format!("{}/?.lua;{}/?/init.lua;", dir.display(), dir.display())
            .replace('\\', "/");
        lua.load(format!("package.path = {:?}", path)).exec().unwrap();
    }

    #[test]
    fn candidates_are_the_sun_variants_of_the_lua_templates() {
        assert_eq!(
            sun_candidates("?.lua;?/init.lua;/usr/share/lua/5.1/?.lua", "a/b"),
            vec![
                "a/b.sun".to_string(),
                "a/b/init.sun".to_string(),
                "/usr/share/lua/5.1/a/b.sun".to_string(),
            ]
        );
    }

    /// 不以 `.lua` 结尾的模板不产生候选，空段（`;;`）也跳过。
    #[test]
    fn candidates_skip_templates_that_are_not_lua() {
        assert!(sun_candidates(";?.foo;;", "a").is_empty());
    }

    #[test]
    fn module_names_must_be_dotted_identifiers() {
        assert_eq!(module_rel("a.b").as_deref(), Some("a/b"));
        assert_eq!(module_rel("a..b"), None);
        assert_eq!(module_rel(""), None);
        assert_eq!(module_rel("a/../b"), None);
    }

    /// 同一个模块被 require 两次：文件只跑一遍，拿到的是同一张表。
    #[test]
    fn require_runs_a_module_once() {
        let dir = scratch(
            "once",
            &[(
                "m.sun",
                "if (_G.sun_runs == nil) {\n    _G.sun_runs = 0;\n}\n\
                 _G.sun_runs = _G.sun_runs + 1;\nreturn { n = _G.sun_runs };\n",
            )],
        );
        let lua = runtime();
        inject_cli(&lua);
        use_dir(&lua, &dir);

        let result: i64 = lua
            .load(
                "local first = require('m')\n\
                 local second = require('m')\n\
                 return _G.sun_runs + (first == second and 0 or 100)",
            )
            .eval()
            .unwrap();
        // 1 次执行；两次拿到同一张表（不等就 +100）
        assert_eq!(result, 1);
    }

    /// 手写的 `.lua` 模块照样能用，且和 `.sun` 共用同一套缓存。
    #[test]
    fn lua_modules_still_load() {
        let dir = scratch(
            "lua",
            &[("legacy.lua", "return { v = 42 }\n")],
        );
        let lua = runtime();
        inject_cli(&lua);
        use_dir(&lua, &dir);

        let value: i64 = lua
            .load("local m = require('legacy'); local again = require('legacy'); return m.v + (m == again and 0 or 100)")
            .eval()
            .unwrap();
        assert_eq!(value, 42);
    }

    /// `.sun` 排在 `.lua` 前面：同名时源码赢，产物不该抢走跳转/加载。
    #[test]
    fn sun_wins_over_lua() {
        let dir = scratch(
            "precedence",
            &[
                ("same.sun", "return { from = 'sun' };\n"),
                ("same.lua", "return { from = 'lua' }\n"),
            ],
        );
        let lua = runtime();
        inject_cli(&lua);
        use_dir(&lua, &dir);

        let from: String = lua.load("return require('same').from").eval().unwrap();
        assert_eq!(from, "sun");
    }

    /// 嵌套 `import`：模块里再 require 别的模块，同样走 `.sun` 规则。
    #[test]
    fn nested_requires_resolve() {
        let dir = scratch(
            "nested",
            &[
                ("outer.sun", "const inner = require('deep.inner');\nreturn { v = inner.v };\n"),
                ("deep/inner.sun", "return { v = 7 };\n"),
            ],
        );
        let lua = runtime();
        inject_cli(&lua);
        use_dir(&lua, &dir);

        let value: i64 = lua.load("return require('outer').v").eval().unwrap();
        assert_eq!(value, 7);
    }

    /// 找不到时是 Lua 自己的 `not found` 报错，里面带着我们那一条理由。
    #[test]
    fn missing_module_mentions_the_sun_search() {
        let dir = scratch("missing", &[]);
        let lua = runtime();
        inject_cli(&lua);
        use_dir(&lua, &dir);

        let err = lua.load("require('nope.here')").exec().unwrap_err().to_string();
        assert!(err.contains("module 'nope.here' not found"), "{err}");
        assert!(err.contains("no sun module 'nope.here'"), "{err}");
    }
}
