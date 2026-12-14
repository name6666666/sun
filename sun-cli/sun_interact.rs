//! 此模块由AI负责
//!
//! `sun interact`：交互式执行 Sun 代码。
//!
//! 这个模块的形状由两件事决定：
//!
//! * **一行一个 chunk**。Lua 的 `local` 活不过 chunk，所以「`let a = 1;` 下一行还能用」
//!   不可能靠 `local` 本身实现。这里的做法是给每条成功编译的输入**追加**一句
//!   `_SunRepl["a"] = a;`，把顶层声明复制进一张会话表——`let` 依旧是 `local`，
//!   源码一个字节都没改，`_G` 也不会多出任何名字。
//! * **环境是会话表，不是 `_G`**。这张表自己不存任何东西，`__index` 指向 `_G`：
//!   读 `print` / `require` / `_G` 一切照旧，写 `a = 1` 落在会话表里。
//!   想真写全局就写 `_G.a = 1`。
//!
//! 两条限制都是 Lua 的，不是这里偷懒：local 的作用域止于 chunk，跨 chunk 共享
//! **只能**经由一张表；区别只在于那张表是 `_G` 还是私有的。

use crate::sun_runner::inject_cli;
use mlua::prelude::*;
use std::io::{self, IsTerminal, Write};
use std::process::ExitCode;
use sun::{VERSION, semantics::emit_with, semantics::Options};

/// 交互模式里假文件的名字：编译期路径用它，报错就会显示成 `repl.sun:1:5: …`。
const REPL_FILE: &str = "repl.sun";
/// chunk 名，带 `@` 前缀才是文件名而不是字符串片段。
const REPL_CHUNK: &str = "@repl.sun";
/// 会话表的名字。和运行时那几个全局（`_SunArray` / `_SunTrace`）同一套命名。
const REPL_TABLE: &str = "_SunRepl";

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
    if let Err(e) = lua
        .load(
            emit_with(
                "",
                REPL_FILE,
                &Options {
                    var_attrs: false,
                    rawlen: true,
                    inject: true,
                    traceback: true,
                },
            )
            .unwrap()
            .code,
        )
        .set_name(REPL_CHUNK)
        .exec()
    {
        eprintln!("运行时前言加载失败: {}", e);
        return ExitCode::FAILURE;
    }
    /* `print` 默认写 C 的 stdout，和 Rust 的 `print!` 是两套缓冲：
    管道下 Lua 那份全缓冲，提示符会先于结果冒出来（或者干脆等到退出才出现）。
    交互模式里换成直写 + 每条 flush 的版本，顺序才是屏幕上看到的顺序。 */
    if let Err(e) = lua
        .load(
            "function print(...)\n\
             local n = select('#', ...)\n\
             local t = {}\n\
             for i = 1, n do t[i] = tostring((select(i, ...))) end\n\
             io.write(table.concat(t, '\\t'), '\\n')\n\
             io.stdout:flush()\n\
             end",
        )
        .set_name("@repl-print")
        .exec()
    {
        eprintln!("print 初始化失败: {}", e);
        return ExitCode::FAILURE;
    }
    let env = match session_table(&lua) {
        Ok(env) => env,
        Err(e) => {
            eprintln!("会话环境初始化失败: {}", e);
            return ExitCode::FAILURE;
        },
    };

    println!(
        "sun {} 交互模式：输入 exit 退出。`let` / `const` / `function` 是会话局部的，\
         变量存在 {} 里，不写 _G。",
        VERSION, REPL_TABLE
    );

    /* Ctrl+D 在真终端上不再退出，只清掉当前这段输入；退出走 exit。
       但管道/重定向里 EOF 就是「输入结束」，不退会无限刷提示符。 */
    let tty = io::stdin().is_terminal();
    let mut told_about_eof = false;
    let mut pending = String::new();
    loop {
        print!("{}", if pending.is_empty() { "> " } else { ".. " });
        if io::stdout().flush().is_err() {
            break;
        }
        let mut line = String::new();
        match io::stdin().read_line(&mut line) {
            Ok(0) => {
                if tty {
                    pending.clear();
                    println!();
                    if !told_about_eof {
                        eprintln!("（Ctrl+D 只清掉当前这段输入；要退出请输入 exit 或 quit）");
                        told_about_eof = true;
                    }
                    continue;
                }
                println!();
                break;
            }
            Ok(_) => {},
            Err(e) => {
                eprintln!("读取输入失败: {}", e);
                break;
            },
        }
        if pending.is_empty() {
            match line.trim() {
                "" => continue,
                "exit" | "quit" | ":q" | ":exit" => break,
                _ => {},
            }
        }
        pending.push_str(&line);

        let compiled = match emit_with(&pending, REPL_FILE, &options()) {
            Ok(ok) => ok,
            Err(e) => {
                let msg = e.render(&pending);
                /* 括号/函数没写完不算错，接着读下一行。 */
                if msg.contains("源码意外结束") {
                    continue;
                }
                eprintln!("{}", msg);
                pending.clear();
                continue;
            },
        };
        /* 编译过了才去问「有哪些顶层声明」——这时一定解析得动，
           免得为了取名字再走一遍错误分支。 */
        let code = match top_level_decls(&pending) {
            Some(decls) if !decls.names.is_empty() => {
                let src = with_exports(&pending, &decls);
                /* 导出语句理论上不会撞语法；真撞了就退回不带导出的版本，
                   宁可变量这一行看不见，也不能让已经能跑的代码变成跑不了。 */
                emit_with(&src, REPL_FILE, &options())
                    .map(|ok| ok.code)
                    .unwrap_or(compiled.code)
            },
            _ => compiled.code,
        };
        pending.clear();

        if let Err(e) = lua
            .load(code)
            .set_environment(env.clone())
            .set_name(REPL_CHUNK)
            .exec()
        {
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

/// 交互模式统一的编译选项。
///
/// `var_attrs: false` / `rawlen: true` 是为了对齐内嵌的 LuaJIT：`<const>` 和
/// `rawlen` 它都不认，开了才会当场报「宿主演不了」而不是等到运行时。
fn options() -> Options {
    Options {
        var_attrs: false,
        rawlen: true,
        inject: false,
        traceback: true,
    }
}

/// 建会话表，并挂到 `_G` 上（注入的导出语句要用 `_SunRepl[...]` 这个名字）。
///
/// 表里一开始什么都没有：`__index` 指向 `_G`，所以 `print`、`require`、`_G`
/// 这些都照常可见；`a = 1` 这种全局赋值落在表自己身上，`_G` 不会变脏。
fn session_table(lua: &Lua) -> LuaResult<mlua::Table> {
    let env = lua.create_table()?;
    let meta = lua.create_table()?;
    meta.set("__index", lua.globals())?;
    env.set_metatable(Some(meta))?;
    lua.globals().set(REPL_TABLE, env.clone())?;
    Ok(env)
}

/// 顶层声明：名字，以及导出语句该插在哪。
struct Decls {
    names: Vec<String>,
    /// 顶层最后一条是 `return` 时，导出语句必须插在它之前——`return` 是块的最后
    /// 一条语句，往它后面追加任何东西都是语法错误。值就是 `return` 的起始字节偏移。
    insert_at: Option<usize>,
}

/// 从编译器的 AST 里取顶层声明名，而不是拿正则去猜源码。
///
/// 走 [`sun::semantics::lower`] 的好处是：字符串里的 `let`、注释里的 `let`、
/// 函数体里的 `let` 全都不会被误当成声明；`let a, b = 1, 2;` 也天然拆成两个名字。
fn top_level_decls(src: &str) -> Option<Decls> {
    let block = sun::semantics::lower(src).ok()?;
    let mut names = Vec::new();
    for stmt in &block.stmts {
        match &stmt.kind {
            sun::ir::StmtKind::Local {
                names: locals, ..
            } => names.extend(locals.iter().map(|l| l.name.text.clone())),
            /* `function f() { … }` 在 Sun 里就是 `local function f`：不污染 `_G`，
               递归也天然可用。这里把它当声明收集。 */
            sun::ir::StmtKind::LocalFunction {
                name, ..
            } => names.push(name.text.clone()),
            sun::ir::StmtKind::FunctionDecl {
                name, ..
            } => names.push(name.base.text.clone()),
            _ => {},
        }
    }
    let insert_at = match block.stmts.last() {
        Some(stmt) if matches!(stmt.kind, sun::ir::StmtKind::Return(_)) => {
            Some(stmt.span.start as usize)
        },
        _ => None,
    };
    Some(Decls { names, insert_at })
}

/// 把 `_SunRepl["a"] = a;` 插进源码。
///
/// **追加在源码级、不追加在生成的 Lua 上**：产物最后会被 traceback 包成
/// `_G._SunTrace(function() <body> end, …)`，直接往生成结果末尾拼字符串会落到
/// 那个函数外面，`a` 早就出作用域了。
fn with_exports(src: &str, decls: &Decls) -> String {
    let mut lines = String::new();
    for name in &decls.names {
        lines.push_str(REPL_TABLE);
        lines.push('[');
        lines.push_str(&lua_string(name));
        lines.push_str("] = ");
        lines.push_str(name);
        lines.push_str(";\n");
    }
    match decls.insert_at {
        Some(at) => {
            let mut out = String::with_capacity(src.len() + lines.len() + 1);
            out.push_str(&src[..at]);
            if !out.ends_with('\n') {
                out.push('\n');
            }
            out.push_str(&lines);
            out.push_str(&src[at..]);
            out
        },
        None => {
            let mut out = String::with_capacity(src.len() + lines.len() + 1);
            out.push_str(src);
            if !out.ends_with('\n') {
                out.push('\n');
            }
            out.push_str(&lines);
            out
        },
    }
}

/// 名字作为 Lua 字符串字面量。
///
/// 用 `["名字"]` 而不是 `.名字`：Sun 的标识符允许中文，`_SunRepl.名字` 在 Lua 里
/// 只是「大多数情况能过」，写成索引键就没有任何疑问了。
fn lua_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            _ => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod repl_tests {
    use super::{lua_string, top_level_decls, with_exports};

    fn names(src: &str) -> Vec<String> {
        top_level_decls(src).map(|d| d.names).unwrap_or_default()
    }

    #[test]
    fn top_level_declarations_are_collected_in_order() {
        assert_eq!(names("let a = 1;\nlet b, c = 2, 3;"), vec!["a", "b", "c"]);
        assert_eq!(names("const x = 1;"), vec!["x"]);
    }

    #[test]
    fn functions_are_declarations_too() {
        assert_eq!(names("function f(x) { return x; }"), vec!["f"]);
    }

    #[test]
    fn nested_and_quoted_lets_are_not_declarations() {
        /* 函数体里的 `let` 属于函数作用域，不该被搬到会话表上 */
        assert_eq!(names("function f() { let inner = 1; return inner; }"), vec![
            "f"
        ]);
        /* 字符串里的 `let` 不是代码 */
        assert_eq!(names("print(\"let a = 1;\");"), Vec::<String>::new());
        assert_eq!(names("-- let a = 1;\nprint(1);"), Vec::<String>::new());
    }

    #[test]
    fn exports_go_after_the_declarations() {
        let src = "let a = 1;";
        let decls = top_level_decls(src).unwrap();
        let out = with_exports(src, &decls);
        assert_eq!(out, "let a = 1;\n_SunRepl[\"a\"] = a;\n");
    }

    #[test]
    fn exports_must_come_before_a_trailing_return() {
        let src = "let a = 1;\nreturn a;";
        let decls = top_level_decls(src).unwrap();
        let out = with_exports(src, &decls);
        let export = out.find("_SunRepl").unwrap();
        let ret = out.find("return a;").unwrap();
        assert!(export < ret, "导出要插在 return 之前:\n{}", out);
        /* 插完还是能编译的 */
        assert!(sun::semantics::emit(&out, "repl.sun").is_ok(), "{}", out);
    }

    #[test]
    fn the_exported_source_still_compiles() {
        for src in [
            "let a = 1;",
            "let a, b = 1, 2;",
            "-- 中文注释\nlet 名字 = 1;",
            "function f() { return 1; }",
        ] {
            let decls = top_level_decls(src).unwrap();
            let out = with_exports(src, &decls);
            assert!(
                sun::semantics::emit(&out, "repl.sun").is_ok(),
                "编译失败:\n{}",
                out
            );
        }
    }

    #[test]
    fn names_are_keyed_as_strings() {
        assert_eq!(lua_string("a"), "\"a\"");
        assert_eq!(lua_string("a\"b"), "\"a\\\"b\"");
        assert_eq!(lua_string("名字"), "\"名字\"");
    }
}
