//! 由AI负责
//! 构建脚本：生成语法分析器 + 把运行时 Lua 压成编译期常量。

use std::path::{Path, PathBuf};

fn main() {
    lalrpop::process_src().unwrap();
    emit_array_prelude();
}


fn emit_array_prelude() {
    let src = Path::new("src/ir/runtime/array.lua");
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
        "// 由 build.rs 从 `src/ir/runtime/array.lua` 生成，不要手改。\n\
         // 296 行 Lua 压成一行（空格分隔），只占生成代码的第 1 行。\n\
         pub const ARRAY_PRELUDE: &'static str = {};\n",
        raw_str(&one)
    );

    let dir = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    std::fs::write(dir.join("array_prelude.rs"), out).expect("写 array_prelude.rs");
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
