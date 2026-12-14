//! 此模块由AI负责
use mlua::prelude::*;
use crate::sun_runner::inject_cli;
use std::{borrow::Cow, io::{self, Write}, process::ExitCode};
use sun::{VERSION, semantics::emit_with, semantics::Options};


/// 交互模式里假文件的名字：编译期路径用它，报错就会显示成 `repl.sun:1:5: …`。
const REPL_FILE: &str = "repl.sun";
/// chunk 名，带 `@` 前缀才是文件名而不是字符串片段。
const REPL_CHUNK: &str = "@repl.sun";

pub fn interact() -> ExitCode {
    let lua = unsafe {
        Lua::unsafe_new_with(
            mlua::StdLib::ALL_SAFE | mlua::StdLib::DEBUG,
            LuaOptions::default(),
        )
    };
    inject_cli(&lua);
    /* 运行时前言（`_SunArray` / `_SunIsof` / `_SunTrace` …）只在启动时
        注入一次；后面的每一条输入都按 `inject = false` 编译，否则每行都会
        重定义一遍 `_G._SunArray`。 */
    if let Err(e) = lua.load(emit_with("", REPL_FILE, &Options {
        var_attrs: false, rawlen: true, inject: true, traceback: true
    }).unwrap().code).set_name(REPL_CHUNK).exec() {
        eprintln!("运行时前言加载失败: {}", e);
        return ExitCode::FAILURE;
    }
    /* `print` 默认写 C 的 stdout，和 Rust 的 `print!` 是两套缓冲：
        管道下 Lua 那份全缓冲，提示符会先于结果冒出来（或者干脆等到退出才出现）。
        交互模式里换成直写 + 每条 flush 的版本，顺序才是屏幕上看到的顺序。 */
    if let Err(e) = lua.load(
        "function print(...)\n\
            local n = select('#', ...)\n\
            local t = {}\n\
            for i = 1, n do t[i] = tostring((select(i, ...))) end\n\
            io.write(table.concat(t, '\\t'), '\\n')\n\
            io.stdout:flush()\n\
            end",
    ).set_name("@repl-print").exec() {
        eprintln!("print 初始化失败: {}", e);
        return ExitCode::FAILURE;
    }
    /* 环境就是 `_G`：之前给的是 `lua.create_table()` 空表，里面连 `print`
        都没有，于是每条输入都死在「调用 nil」上——而那个错误又恰好被下面的
        前缀判断吞掉，屏幕上一个字都不剩。 */
    let env = lua.globals();
    println!("sun {} 交互模式：Ctrl+D 退出。`let` / `const` 在这里按全局处理。", VERSION);

    let mut pending = String::new();
    loop {
        print!("{}", if pending.is_empty() { "> " } else { ".. " });
        if io::stdout().flush().is_err() {
            break;
        }
        let mut line = String::new();
        match io::stdin().read_line(&mut line) {
            Ok(0) => { /* Ctrl+D / 管道读完 */
                println!();
                break;
            }
            Ok(_) => {}
            Err(e) => {
                eprintln!("读取输入失败: {}", e);
                break;
            }
        }
        if pending.is_empty() && line.trim().is_empty() {
            continue;
        }
        pending.push_str(&line);

        let src = repl_promote(&pending);
        let src = match repl_function_name(&src) {
            Some(name) => format!("{}\n_G.{} = {};\n", src, name, name),
            None => src.into_owned(),
        };
        let code = match emit_with(&src, REPL_FILE, &Options {
            var_attrs: false, rawlen: true, inject: false, traceback: true
        }) {
            Ok(ok) => ok.code,
            Err(e) => {
                let msg = e.render(&src);
                /* 括号/函数没写完不算错，接着读下一行。 */
                if msg.contains("源码意外结束") {
                    continue;
                }
                eprintln!("{}", msg);
                pending.clear();
                continue;
            },
        };
        pending.clear();
        if let Err(e) = lua.load(code).set_environment(env.clone()).set_name(REPL_CHUNK).exec() {
            /* `_SunTrace` 已经把「Sun 坐标 + 栈」写到 stderr 了，随后用
                `error(msg, 0)` 原样重抛；mlua 再接住时又包了一层
                `runtime error: … in function '_SunTrace'`。认这个尾巴，
                避免同一处报错在屏幕上出现两遍。
                这里判「有没有 `_SunTrace`」，不是判 `runtime error: ` 前缀——
                后者会连 `_G` 都不可见时的真错误一起吞掉（上一版就是这么全吞的）。 */
            let msg = e.to_string();
            if !msg.contains("_SunTrace") {
                eprintln!("{}", msg);
            }
        }
        let _ = io::stdout().flush();
        let _ = io::stderr().flush();
    }
    ExitCode::SUCCESS
}

/// 交互模式下把行首的 `let` / `const` 抹成等长空格。
///
/// `let` 编译成 `local`，一出当前 chunk 就没了——交互时敲 `let a = 1;` 再敲
/// `print(a);` 只会得到 `nil`，这几乎是每个 REPL 用户都要撞一次的东西。
/// 抹成空格（而不是删掉）是为了让列号不变，报错位置还对得上。
fn repl_promote(src: &str) -> Cow<'_, str> {
    let start = src.len() - src.trim_start().len();
    let rest = &src[start..];
    for kw in ["let ", "const "] {
        if rest.starts_with(kw) {
            let mut out = String::with_capacity(src.len());
            out.push_str(&src[..start]);
            out.push_str(&" ".repeat(kw.len()));
            out.push_str(&rest[kw.len()..]);
            return Cow::Owned(out);
        }
    }
    Cow::Borrowed(src)
}

/// 行首是 `function NAME(` 时取出 `NAME`，用来在 chunk 末尾补一句 `_G.NAME = NAME`。
///
/// `function f() { … }` 编译成 `local function f`——在脚本里这没问题（同一个 chunk
/// 后面都看得见），但交互模式一行一个 chunk，定义完就没了。补一句挂到全局上，
/// 比改写声明本身安全：只往末尾追加，不动前面的列号。
fn repl_function_name(src: &str) -> Option<String> {
    let start = src.len() - src.trim_start().len();
    let rest = src[start..].strip_prefix("function")?;
    let rest = rest.trim_start();
    let end = rest
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '.'))
        .unwrap_or(rest.len());
    let name = &rest[..end];
    if name.is_empty() || name.starts_with('.') || name.ends_with('.') {
        return None;
    }
    Some(name.to_string())
}

#[cfg(test)]
mod repl_tests {
    use super::{repl_function_name, repl_promote};

    #[test]
    fn let_becomes_a_global_assignment_with_the_same_columns() {
        assert_eq!(repl_promote("let a = 1;"), "    a = 1;");
        assert_eq!(repl_promote("  const x = 1;"), "        x = 1;");
    }

    #[test]
    fn promotion_leaves_other_code_alone() {
        assert_eq!(repl_promote("print(1);"), "print(1);");
        /* `letter` 不是声明：关键字后面必须真有个空格 */
        assert_eq!(repl_promote("letter = 1;"), "letter = 1;");
        assert_eq!(repl_promote("  a = 1;"), "  a = 1;");
    }

    #[test]
    fn function_declarations_are_exported_by_name() {
        assert_eq!(repl_function_name("function f() {"), Some("f".to_string()));
        assert_eq!(
            repl_function_name("function a.b.c(x) {"),
            Some("a.b.c".to_string())
        );
        /* 匿名函数没有名字可挂，别硬塞一个 */
        assert_eq!(repl_function_name("function(x) {"), None);
        assert_eq!(repl_function_name("let f = function() {"), None);
    }
}
