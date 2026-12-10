//! 语言服务器的单元测试：词法、位置换算、作用域、补全/跳转/重命名。

use serde_json::{json, Value};

use crate::lexer::{self, Kind};
use crate::server::{self, Server};
use crate::symbols;
use crate::text::{LineIndex, Pos};

/// 打开一个文档，返回装好它的服务器和它的 uri。
fn open(text: &str) -> (Server, String) {
    let uri = "file:///test.sun".to_string();
    let mut server = Server::default();
    let (_, messages) = server.handle(json!({
        "jsonrpc": "2.0",
        "method": "textDocument/didOpen",
        "params": {"textDocument": {"uri": uri, "languageId": "sun", "version": 1, "text": text}},
    }));
    assert_eq!(messages.len(), 1, "didOpen 应该发一条诊断通知");
    (server, uri)
}

fn request(server: &mut Server, method: &str, mut params: Value) -> Value {
    if params.get("textDocument").is_none() {
        params["textDocument"] = json!({"uri": "file:///test.sun"});
    }
    let (_, messages) = server.handle(json!({
        "jsonrpc": "2.0", "id": 1, "method": method, "params": params,
    }));
    messages
        .into_iter()
        .find_map(|m| {
            if m.get("id").is_some() {
                Some(m)
            } else {
                None
            }
        })
        .expect("应该有响应")
}

/// 在源码里找 `needle` 第 `nth` 次出现的起点，再转成 LSP 位置。
fn at(text: &str, needle: &str, nth: usize) -> Value {
    let mut from = 0;
    for _ in 0..nth {
        let found = text[from..].find(needle).expect("找不到锚点") + from;
        from = found + needle.len();
    }
    let offset = text[from..].find(needle).unwrap_or_else(|| panic!("找不到锚点 {needle:?} nth={nth} from={from} text={text:?}")) + from;
    let lines = LineIndex::new(text);
    let pos = lines.position(text, offset);
    json!({"line": pos.line, "character": pos.character})
}

// ---------------------------------------------------------------------------
// 词法 / 位置
// ---------------------------------------------------------------------------

#[test]
fn lexer_separates_code_from_strings_and_templates() {
    let src = "let a = \"x  y\"; -- 注释\nlet b = `hi $a$ !`;\n";
    let toks = lexer::scan(src);
    let kinds: Vec<Kind> = toks.iter().map(|t| t.kind).collect();
    assert!(kinds.contains(&Kind::Str));
    assert!(kinds.contains(&Kind::Tmpl));
    assert!(kinds.contains(&Kind::Comment));
    assert!(kinds.contains(&Kind::Keyword), "let 是关键字");

    // 模板：文本段 + 插值里的标识符各算各的
    let tmpl_texts: Vec<&str> = toks
        .iter()
        .filter(|t| t.kind == Kind::Tmpl)
        .map(|t| t.text(src))
        .collect();
    assert_eq!(tmpl_texts, vec!["hi ", " !"]);
    assert!(toks
        .iter()
        .any(|t| t.kind == Kind::Ident && t.text(src) == "a"));
}

#[test]
fn lexer_keeps_broken_source_scannable() {
    // 没闭合的字符串/注释/模板都不能 panic，也不能吞掉整份文件
    for src in [
        "let a = \"unterminated",
        "let a = `unterminated",
        "let a = `x $y",
        "/* 没有收尾",
    ] {
        let toks = lexer::scan(src);
        assert!(!toks.is_empty(), "{src} 应该有 token");
    }
}

#[test]
fn positions_use_utf16_units() {
    let src = "-- 中文注释\nlet x = 1;\n";
    let lines = LineIndex::new(src);
    // 第二行第 0 列 → 第一行之后的字节
    let line1 = lines.line_start(1);
    assert_eq!(&src[line1..line1 + 3], "let");
    // 中文注释是 6 个码元（"-- " + 4 个字），不是 10 个字节
    assert_eq!(lines.position(src, 3).character, 3);
    assert_eq!(lines.position(src, src.find("中").unwrap()).character, 3);

    // 往返：位置 → 偏移 → 位置
    for offset in [0, 2, 3, line1, line1 + 4] {
        let pos = lines.position(src, offset);
        assert_eq!(lines.offset(src, pos), offset, "offset {offset} 往返失败");
    }
    assert_eq!(lines.offset(src, Pos::new(1, 4)), line1 + 4);
}

#[test]
fn range_is_clamped_to_line_ends() {
    let src = "abc\ndef";
    let lines = LineIndex::new(src);
    let (start, end) = lines.range(src, (1, 2));
    assert_eq!((start.line, start.character), (0, 1));
    assert_eq!((end.line, end.character), (0, 2));
}

// ---------------------------------------------------------------------------
// 作用域
// ---------------------------------------------------------------------------

fn index_of(src: &str) -> (symbols::Index, usize) {
    let block = sun::ast::parse(src).expect("语法应该过");
    (symbols::build(src, &block), src.len())
}

#[test]
fn inner_let_shadows_outer() {
    let src = "let x = 1;\ndo {\n    let x = 2;\n    print(x);\n}\nprint(x);\n";
    let (index, _) = index_of(src);
    let inner_use = src.find("print(x)").unwrap() + 6;
    let outer_use = src.rfind("print(x)").unwrap() + 6;

    let inner = index.resolve("x", inner_use).expect("内层应该能解析");
    let outer = index.resolve("x", outer_use).expect("外层应该能解析");
    assert_ne!(inner.name_span, outer.name_span);
    assert_eq!(&src[inner.name_span.0..inner.name_span.1], "x");
    assert!(inner.scope.1 - inner.scope.0 < outer.scope.1 - outer.scope.0);
}

#[test]
fn params_and_loop_vars_are_scoped_to_body() {
    let src = "function f(a) {\n    print(a);\n}\nfor i = 0 -> 3 {\n    print(i);\n}\nprint(a);\n";
    let (index, _) = index_of(src);
    let a_use = src.find("print(a)").unwrap() + 6;
    let i_use = src.find("print(i)").unwrap() + 6;
    let a_out = src.rfind("print(a)").unwrap() + 6;

    assert_eq!(index.resolve("a", a_use).unwrap().kind, symbols::DeclKind::Parameter);
    assert_eq!(index.resolve("i", i_use).unwrap().kind, symbols::DeclKind::Variable);
    // 出了函数体，`a` 不再可见（这里也没有别的 a）
    assert!(index.resolve("a", a_out).is_none());
}

#[test]
fn functions_can_forward_reference() {
    let src = "function f() {\n    return g();\n}\nfunction g() {\n    return 1;\n}\n";
    let (index, _) = index_of(src);
    let use_at = src.find("g()").unwrap();
    let decl = index.resolve("g", use_at).expect("前向引用应该能解析");
    assert!(decl.name_span.0 > use_at);
}

#[test]
fn methods_resolve_inside_their_class() {
    let src = "class Star {\n    hp = 1;\n    update(dt) {\n        self.hp = 1;\n        self.update();\n    }\n    hit() {\n        return 1;\n    }\n}\n";
    let (index, _) = index_of(src);
    let hit_at = src.find("hit()").unwrap();
    let decl = index.resolve_member("hit", hit_at).expect("成员应该能解析");
    assert_eq!(decl.owner.as_deref(), Some("Star"));

    // 方法体里的 `self` 是隐式形参
    let self_at = src.find("self.hp").unwrap();
    let self_decl = index.resolve("self", self_at).expect("self 应该能解析");
    assert!(self_decl.implicit);
    assert_eq!(self_decl.kind, symbols::DeclKind::Parameter);
}

// ---------------------------------------------------------------------------
// 补全
// ---------------------------------------------------------------------------

#[test]
fn completion_lists_visible_names() {
    let text = "let alpha = 1;\nfunction beta() {\n    let gamma = 2;\n    al\n}\n";
    let (mut server, _) = open(text);
    // 光标放在 `al` 之后
    let pos = at(text, "    al", 0);
    let char = pos["character"].as_u64().unwrap() + 6;
    let resp = request(
        &mut server,
        "textDocument/completion",
        json!({"position": {"line": 3, "character": char}}),
    );
    let items = resp["result"].as_array().expect("补全应该是数组");
    let labels: Vec<&str> = items
        .iter()
        .filter_map(|i| i["label"].as_str())
        .collect();
    assert!(labels.contains(&"alpha"), "{labels:?}");
    assert!(!labels.contains(&"beta"), "前缀 al 不该出 beta");
}

#[test]
fn completion_after_dot_offers_members() {
    let text = "class Star {\n    hp = 1;\n    hit() { return 1; }\n}\nlet s = 1;\ns.h\n";
    let (mut server, _) = open(text);
    let pos = at(text, "s.h", 0);
    let resp = request(
        &mut server,
        "textDocument/completion",
        json!({"position": {"line": pos["line"], "character": pos["character"].as_u64().unwrap() + 3}}),
    );
    let labels: Vec<String> = resp["result"]
        .as_array()
        .expect("补全应该是数组")
        .iter()
        .filter_map(|i| i["label"].as_str().map(str::to_string))
        .collect();
    assert!(labels.contains(&"hp".to_string()), "{labels:?}");
    assert!(labels.contains(&"hit".to_string()), "{labels:?}");
}

// ---------------------------------------------------------------------------
// 跳转 / 重命名
// ---------------------------------------------------------------------------

#[test]
fn definition_points_at_the_declaration() {
    let text = "let alpha = 1;\nprint(alpha);\n";
    let (mut server, _) = open(text);
    let pos = at(text, "print(alpha)", 0);
    let resp = request(
        &mut server,
        "textDocument/definition",
        json!({"position": {"line": pos["line"], "character": pos["character"].as_u64().unwrap() + 6}}),
    );
    let result = &resp["result"];
    assert_eq!(result["uri"], "file:///test.sun");
    assert_eq!(result["range"]["start"]["line"], 0);
    assert_eq!(result["range"]["start"]["character"], 4);
}

#[test]
fn rename_only_touches_the_same_declaration() {
    let text = "let x = 1;\ndo {\n    let x = 2;\n    print(x);\n}\nprint(x);\n";
    let (mut server, _) = open(text);
    // 内层的 print(x)
    let pos = at(text, "    let x = 2;", 0);
    let resp = request(
        &mut server,
        "textDocument/rename",
        json!({
            "position": {"line": pos["line"], "character": pos["character"].as_u64().unwrap() + 8},
            "newName": "inner",
        }),
    );
    let edits = resp["result"]["changes"]["file:///test.sun"]
        .as_array()
        .expect("重命名应该给出编辑");
    assert_eq!(edits.len(), 2, "只有声明 + 内层使用两处：{edits:?}");
    for edit in edits {
        assert_eq!(edit["newText"], "inner");
    }
}

#[test]
fn prepare_rename_rejects_builtin_globals() {
    let text = "print(1);\n";
    let (mut server, _) = open(text);
    let pos = at(text, "print(1)", 0);
    let resp = request(
        &mut server,
        "textDocument/prepareRename",
        json!({"position": pos}),
    );
    assert!(resp.get("error").is_some(), "无声明应该报错：{resp}");
}

// ---------------------------------------------------------------------------
// 染色 / 诊断 / 大纲 / 协议
// ---------------------------------------------------------------------------

#[test]
fn semantic_tokens_classify_identifiers() {
    let text = "class Star {\n    hp = 1;\n}\nlet s = Star();\n-- hi\n";
    let (mut server, _) = open(text);
    let resp = request(&mut server, "textDocument/semanticTokens/full", json!({}));
    let data: Vec<u64> = resp["result"]["data"]
        .as_array()
        .expect("data 应该是数组")
        .iter()
        .filter_map(Value::as_u64)
        .collect();
    assert_eq!(data.len() % 5, 0);
    let types: Vec<u64> = data.chunks(5).map(|c| c[3]).collect();
    // 至少出现关键字、类、属性、变量、注释
    assert!(types.contains(&9), "关键字：{types:?}");
    assert!(types.contains(&1), "类：{types:?}");
    assert!(types.contains(&8), "属性：{types:?}");
    assert!(types.contains(&12), "注释：{types:?}");
}

#[test]
fn semantic_tokens_never_span_lines() {
    let text = "let s = \"a\nb\";\n/* x\ny */\nlet t = `a\nb$1$c`;\n";
    let analysis = server::analyze(text);
    let data = crate::tokens::build(text, &analysis.toks, &analysis.index, &analysis.lines);
    // 按 delta 还原每段的绝对位置，确认它整段落在同一行内
    let lines = LineIndex::new(text);
    let (mut line, mut ch) = (0u32, 0u32);
    for chunk in data.chunks(5) {
        if chunk[0] == 0 {
            ch += chunk[1];
        } else {
            line += chunk[0];
            ch = chunk[1];
        }
        let len = chunk[2];
        assert!(len > 0, "长度不能为 0");
        let line_len = crate::text::utf16_len(lines.line_text(text, line));
        assert!(
            ch + len <= line_len,
            "token 越过了行尾：line={line} ch={ch} len={len} 行长={line_len}"
        );
    }
}

#[test]
fn diagnostics_report_parse_errors() {
    let text = "let x = ;\n";
    let (mut server, _) = open(text);
    let (_, messages) = server.handle(json!({
        "jsonrpc": "2.0",
        "method": "textDocument/didChange",
        "params": {
            "textDocument": {"uri": "file:///test.sun", "version": 2},
            "contentChanges": [{"text": "let y = ;\n"}],
        },
    }));
    let diag = messages
        .iter()
        .find(|m| m["method"] == "textDocument/publishDiagnostics")
        .expect("应该发诊断");
    assert_eq!(diag["params"]["diagnostics"][0]["severity"], 1);
}

#[test]
fn document_symbols_are_nested() {
    let text = "class Star {\n    hit() { return 1; }\n}\nfunction free() {}\n";
    let (mut server, _) = open(text);
    let resp = request(&mut server, "textDocument/documentSymbol", json!({}));
    let symbols = resp["result"].as_array().expect("应该是数组");
    assert_eq!(symbols.len(), 2);
    assert_eq!(symbols[0]["name"], "Star");
    assert_eq!(symbols[0]["children"][0]["name"], "hit");
    assert_eq!(symbols[1]["name"], "free");
}

#[test]
fn initialize_advertises_the_features() {
    let mut server = Server::default();
    let (_, messages) = server.handle(json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"rootUri": null},
    }));
    let caps = &messages[0]["result"]["capabilities"];
    assert_eq!(caps["definitionProvider"], true);
    assert_eq!(caps["renameProvider"]["prepareProvider"], true);
    assert_eq!(caps["semanticTokensProvider"]["full"], true);
    assert!(caps["completionProvider"]["triggerCharacters"]
        .as_array()
        .unwrap()
        .contains(&json!(".")));
}

#[test]
fn unknown_requests_get_an_error_instead_of_a_panic() {
    let mut server = Server::default();
    let (_, messages) = server.handle(json!({
        "jsonrpc": "2.0", "id": 7, "method": "textDocument/formatting", "params": {},
    }));
    assert_eq!(messages[0]["id"], 7);
    assert!(messages[0]["error"]["message"].as_str().unwrap().contains("不支持"));
}

#[test]
fn definition_crosses_import_boundary() {
    let dir = std::env::temp_dir().join(format!("sun-lsp-import-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("建临时目录");
    std::fs::write(dir.join("lib.sun"), "function helper() {\n    return 1;\n}\n").expect("写 lib");
    let main = "import lib -> helper;\nprint(helper());\n";
    std::fs::write(dir.join("main.sun"), main).expect("写 main");

    let main_uri = crate::server::path_to_uri(&dir.join("main.sun"));
    let mut server = Server::default();
    server.handle(json!({
        "jsonrpc": "2.0",
        "method": "textDocument/didOpen",
        "params": {"textDocument": {"uri": main_uri, "languageId": "sun", "version": 1, "text": main}},
    }));

    let pos = at(main, "print(helper)", 0);
    let (_, messages) = server.handle(json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "textDocument/definition",
        "params": {
            "textDocument": {"uri": main_uri},
            "position": {"line": pos["line"], "character": pos["character"].as_u64().unwrap() + 6},
        },
    }));
    let result = &messages[0]["result"];
    let uri = result["uri"].as_str().expect("应该跳到 lib.sun");
    assert!(uri.ends_with("lib.sun"), "{uri}");
    assert_eq!(result["range"]["start"]["line"], 0);

    let _ = std::fs::remove_dir_all(&dir);
}
