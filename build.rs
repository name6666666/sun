//! 由AI负责
//! 构建脚本：生成语法分析器 + 把运行时 Lua 压成编译期常量。

use std::path::{Path, PathBuf};

/// 语法文件与运行时 Lua 都在 `sun-lib/` 下（这个包只是外壳，代码全在那边）。
///
/// 注意 `lalrpop` 的默认约定认死 `src/`：仓库拆成 `sun-lib` / `sun-cli` 之后
/// `process_src()` 会去 `./src` 找 `.lalrpop`，找不到就直接 panic。所以这里
/// **显式**给输入/输出目录，不依赖约定。
const LIB: &str = "sun-lib";

fn main() {
    // 语法文件变了必须重跑：lalrpop 自己不声明这条依赖，
    // 少了它改 `parser.lalrpop` 会用回上次生成的旧解析器。
    println!("cargo:rerun-if-changed={LIB}/parser.lalrpop");
    lalrpop::Configuration::new()
        .set_in_dir(LIB)
        .set_out_dir(std::env::var("OUT_DIR").expect("OUT_DIR"))
        .process()
        .unwrap();
    emit_prelude(
        "sun-lib/ir/runtime/array.lua",
        "ARRAY_PRELUDE",
        "array_prelude.rs",
    );
    emit_prelude(
        "sun-lib/ir/runtime/isof.lua",
        "ISOF_PRELUDE",
        "isof_prelude.rs",
    );
    emit_prelude(
        "sun-lib/ir/runtime/enum.lua",
        "ENUM_PRELUDE",
        "enum_prelude.rs",
    );
    emit_prelude(
        "sun-lib/ir/runtime/traceback.lua",
        "TRACEBACK_PRELUDE",
        "traceback_prelude.rs",
    );
}

/// 把一份给人读的运行时 Lua（缩进排版、能被 LuaJIT 单独语法检查）压成一行、
/// 写成 `OUT_DIR/<out_name>` 里的 `pub const <const_name>: &'static str`。
///
/// 压行只在构建期做一次：生成 Lua 时注入的就是一个常量，运行时不再碰字符串处理。
fn emit_prelude(src: &str, const_name: &str, out_name: &str) {
    let src = Path::new(src);
    println!("cargo:rerun-if-changed={}", src.display());

    let lua =
        std::fs::read_to_string(src).unwrap_or_else(|e| panic!("读不到 {}: {e}", src.display()));

    // 压成一行后，语句之间只剩一个空格。Lua 允许省略语句分隔符，唯一的坑是下一行
    // 以 `(`（续成调用）、`[`（续成索引）、`-`（续成减法）或引号（续成 `f"…"`）开头——
    // 那会被粘成上一条表达式的续写。出现这种行就让构建失败，别等到装载时才报错。
    // 也**不能**改成行尾补 `;`：`if x then;` 的裸分号是 Lua 5.2 才有的空语句。
    for (i, raw) in lua.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        let first = line.as_bytes()[0];
        if matches!(first, b'(' | b'[' | b'-' | b'"' | b'\'') {
            panic!(
                "{}:{} 以 `{}` 开头，压成一行会被上一行粘成续写表达式",
                src.display(),
                i + 1,
                first as char
            );
        }
    }

    let mut one = String::with_capacity(lua.len());
    for line in lua.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if !one.is_empty() {
            one.push(' ');
        }
        one.push_str(line);
    }

    let out = format!(
        "// 由 build.rs 从 `{}` 生成，不要手改。\n\
         // {} 行 Lua 压成一行（空格分隔），只占生成代码的第 1 行。\n\
         pub const {}: &'static str = {};\n",
        src.display(),
        lua.lines().filter(|l| !l.trim().is_empty()).count(),
        const_name,
        raw_str(&one)
    );

    let dir = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    std::fs::write(dir.join(out_name), out).unwrap_or_else(|e| panic!("写 {out_name}: {e}"));
}

/// 包成 Rust 原始字符串字面量：`r#"…"#`，按内容里 `"` + `#` 的最长连续自动加井号。
fn raw_str(s: &str) -> String {
    let mut hashes = 1;
    loop {
        let close = format!("\"{}", "#".repeat(hashes));
        if !s.contains(&close) {
            break;
        }
        hashes += 1;
    }
    let fence = "#".repeat(hashes);
    format!("r{fence}\"{s}\"{fence}")
}
