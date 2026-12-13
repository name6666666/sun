//! 语言服务器的单元测试。
//!
//! 分两层测：
//!
//! * 纯函数层（`lexer` / `symbols` / `text` / `features`）——绝大多数断言在这儿，
//!   不用起客户端；
//! * 协议层（`server`）——只验能力声明，外加一次真的走 `tower_lsp` 服务的
//!   「打开文档 → 收到诊断」往返，确认接线没接错。

use std::collections::HashMap;

use lsp_types::{
    CompletionItem, GotoDefinitionResponse, OneOf, Position, PrepareRenameResponse, SemanticTokens,
    Url,
};
use tower_lsp::LanguageServer;

use crate::lsp::analysis::{self, analyze};
use crate::lsp::features;
use crate::lsp::lexer::{self, Kind};
use crate::lsp::symbols;
use crate::lsp::text::LineIndex;
use crate::project::ModuleLayout;

/// 在源码里找 `needle` 第 `nth` 次出现的起点，再转成字节偏移。
fn offset_of(text: &str, needle: &str, nth: usize) -> usize {
    let mut from = 0;
    for _ in 0..nth {
        from = text[from..]
            .find(needle)
            .unwrap_or_else(|| panic!("找不到锚点 {needle:?} nth={nth}"))
            + from
            + needle.len();
    }
    text[from..]
        .find(needle)
        .unwrap_or_else(|| panic!("找不到锚点 {needle:?} nth={nth} from={from}"))
        + from
}

/// 同 [`offset_of`]，直接给 LSP 位置（用锚点起点）。
fn pos_of(text: &str, needle: &str, nth: usize, shift: u32) -> Position {
    let offset = offset_of(text, needle, nth) + shift as usize;
    LineIndex::new(text).position(text, offset)
}

fn uri() -> Url {
    Url::parse("file:///test.sun").expect("合法的 file uri")
}

/// 分析一份源码（语法坏掉时也能拿到 token）。
fn analyzed(text: &str) -> analysis::Analysis {
    analyze(text)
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
    assert!(
        toks.iter()
            .any(|t| t.kind == Kind::Ident && t.text(src) == "a")
    );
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
    assert_eq!(
        lines.offset(
            src,
            Position {
                line: 1,
                character: 4
            }
        ),
        line1 + 4
    );
}

#[test]
fn range_is_clamped_to_line_ends() {
    let src = "abc\ndef";
    let lines = LineIndex::new(src);
    let range = lines.range(src, (1, 2));
    assert_eq!((range.start.line, range.start.character), (0, 1));
    assert_eq!((range.end.line, range.end.character), (0, 2));
}

// ---------------------------------------------------------------------------
// 作用域
// ---------------------------------------------------------------------------

fn index_of(src: &str) -> symbols::Index {
    let block = sun::ast::parse(src).expect("语法应该过");
    symbols::build(src, &block)
}

#[test]
fn inner_let_shadows_outer() {
    let src = "let x = 1;\ndo {\n    let x = 2;\n    print(x);\n}\nprint(x);\n";
    let index = index_of(src);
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
    let index = index_of(src);
    let a_use = src.find("print(a)").unwrap() + 6;
    let i_use = src.find("print(i)").unwrap() + 6;
    let a_out = src.rfind("print(a)").unwrap() + 6;

    assert_eq!(
        index.resolve("a", a_use).unwrap().kind,
        symbols::DeclKind::Parameter
    );
    assert_eq!(
        index.resolve("i", i_use).unwrap().kind,
        symbols::DeclKind::Variable
    );
    // 出了函数体，`a` 不再可见（这里也没有别的 a）
    assert!(index.resolve("a", a_out).is_none());
}

#[test]
fn functions_can_forward_reference() {
    let src = "function f() {\n    return g();\n}\nfunction g() {\n    return 1;\n}\n";
    let index = index_of(src);
    let use_at = src.find("g()").unwrap();
    let decl = index.resolve("g", use_at).expect("前向引用应该能解析");
    assert!(decl.name_span.0 > use_at);
}

#[test]
fn methods_resolve_inside_their_class() {
    let src = "class Star {\n    hp = 1;\n    update(dt) {\n        self.hp = 1;\n        self.update();\n    }\n    hit() {\n        return 1;\n    }\n}\n";
    let index = index_of(src);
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

fn labels(items: Vec<CompletionItem>) -> Vec<String> {
    items.into_iter().map(|i| i.label).collect()
}

#[test]
fn completion_lists_visible_names() {
    let text = "let alpha = 1;\nfunction beta() {\n    let gamma = 2;\n    al\n}\n";
    // 光标放在 `al` 之后（这一行本来就写坏了，靠容错分析救回来）
    let at = offset_of(text, "    al", 0) + 6;
    let items = labels(complete(text, at));
    assert!(items.contains(&"alpha".to_string()), "{items:?}");
    assert!(!items.contains(&"beta".to_string()), "前缀 al 不该出 beta");
}

#[test]
fn completion_after_dot_offers_members() {
    let text = "class Star {\n    hp = 1;\n    hit() { return 1; }\n}\nlet s = 1;\ns.h\n";
    let at = offset_of(text, "s.h", 0) + 3;
    let items = labels(complete(text, at));
    assert!(items.contains(&"hp".to_string()), "{items:?}");
    assert!(items.contains(&"hit".to_string()), "{items:?}");
}

/// 补全总是发生在「源码还没写完」的时刻，所以统一走容错分析。
fn complete(text: &str, at: usize) -> Vec<CompletionItem> {
    complete_in(text, at, None)
}

/// 同上，但带上跨文件信息（模块解析规则 + 当前文档）。
fn complete_in(
    text: &str,
    at: usize,
    imports: Option<features::Imports<'_>>,
) -> Vec<CompletionItem> {
    let doc = analyze(text);
    let analysis = analysis::for_cursor(text, &doc, at);
    features::completion(&analysis, text, at, imports)
}

#[test]
fn completion_survives_a_half_typed_line() {
    // 用户刚敲完 `obj.`，整份源码是坏语法——容错分析要能救回来
    let text = "class Star {\n    hp = 1;\n    hit() { return 1; }\n}\nlet s = Star();\ns.\n";
    let doc = analyze(text);
    assert!(doc.issue.is_some(), "这份源码本来就是坏的");
    let at = text.find("s.\n").unwrap() + 2;
    let analysis = analysis::for_cursor(text, &doc, at);
    let labels = labels(features::completion(&analysis, text, at, None));
    assert!(labels.contains(&"hp".to_string()), "{labels:?}");
}

// ---------------------------------------------------------------------------
// 跨文件：按 requirePaths 理解模块系统
// ---------------------------------------------------------------------------

use crate::project::{ModuleResolver, RequirePath};

/// 一个最小的工程目录：`src/a/b.sun` 就是模块 `a.b`。
fn cross_file_project(name: &str, module_src: &str) -> (std::path::PathBuf, RequirePath) {
    let dir = std::env::temp_dir().join("sun-lsp-require").join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("src/a")).unwrap();
    std::fs::write(dir.join("src/a/b.sun"), module_src).unwrap();
    // `package.path` 的常见形状：源码放在输入目录，`a.b` → `a/b.lua` → `a/b.sun`
    let resolver = RequirePath::new(dir.join("src"), "./?.lua;./?/init.lua");
    (dir, resolver)
}

#[test]
fn require_path_finds_the_source_before_the_artifact() {
    let (_dir, resolver) = cross_file_project("order", "function f() {}\n");
    let paths = resolver.paths_for("a.b");
    assert_eq!(
        paths,
        vec![
            // 先源码：编辑器该跳的地方
            std::env::temp_dir()
                .join("sun-lsp-require/order/src/a/b.sun"),
            std::env::temp_dir().join("sun-lsp-require/order/src/a/b.lua"),
            std::env::temp_dir()
                .join("sun-lsp-require/order/src/a/b/init.sun"),
            std::env::temp_dir().join("sun-lsp-require/order/src/a/b/init.lua"),
        ]
    );
}

#[test]
fn require_path_is_the_inverse_of_the_module_name() {
    let dir = std::env::temp_dir().join("sun-lsp-require/inverse");
    let resolver = RequirePath::new(&dir, "./?.lua;./?/init.lua");
    assert_eq!(
        resolver
            .module_name(&dir.join("a/b.sun"))
            .as_deref(),
        Some("a.b")
    );
    assert_eq!(
        resolver
            .module_name(&dir.join("a/b/init.lua"))
            .as_deref(),
        Some("a.b")
    );
    assert_eq!(resolver.module_name(&dir.join("elsewhere/x.ini")), None);
}

#[test]
fn completion_reads_members_from_the_imported_module() {
    let (dir, resolver) = cross_file_project(
        "members",
        "class Star {\n    hp = 0;\n    hit() { return 1; }\n}\nfunction make() {\n    return 1;\n}\n",
    );
    let main = "import a.b;\nb.\n";
    let file = dir.join("main.sun");
    std::fs::write(&file, main).unwrap();
    let uri = Url::from_file_path(&file).unwrap();

    let items = labels(complete_in(
        main,
        main.find("b.\n").unwrap() + 2,
        Some(features::Imports {
            uri: &uri,
            resolver: &resolver,
        }),
    ));
    assert!(items.contains(&"Star".to_string()), "{items:?}");
    assert!(items.contains(&"make".to_string()), "{items:?}");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn completion_reads_members_of_an_imported_class() {
    let (dir, resolver) = cross_file_project(
        "class-members",
        "class Star {\n    hp = 0;\n    hit() { return 1; }\n}\n",
    );
    let main = "import a.b -> Star;\nStar.\n";
    let file = dir.join("main.sun");
    std::fs::write(&file, main).unwrap();
    let uri = Url::from_file_path(&file).unwrap();

    let items = labels(complete_in(
        main,
        main.find("Star.\n").unwrap() + 5,
        Some(features::Imports {
            uri: &uri,
            resolver: &resolver,
        }),
    ));
    assert!(items.contains(&"hp".to_string()), "{items:?}");
    assert!(items.contains(&"hit".to_string()), "{items:?}");

    let _ = std::fs::remove_dir_all(&dir);
}

/// 解析不到模块时给空，**不要**退回「本文件所有成员」：那会把无关名字全倒出来。
#[test]
fn completion_of_an_unknown_module_is_empty() {
    let resolver = RequirePath::new(std::env::temp_dir().join("nowhere"), "./?.lua");
    let main = "import a.b;\nb.\n";
    let items = labels(complete_in(
        main,
        main.find("b.\n").unwrap() + 2,
        Some(features::Imports {
            uri: &uri(),
            resolver: &resolver,
        }),
    ));
    assert!(items.is_empty(), "{items:?}");
}

/// 文件末尾的 `return { … }` 才是导出表：没进表的东西是模块私有的，不该出现。
#[test]
fn completion_uses_the_export_table() {
    let (dir, resolver) = cross_file_project(
        "exports",
        "class Star {\n    hp = 0;\n}\nfunction helper() {\n    return 1;\n}\nfunction secret() {\n    return 2;\n}\nreturn { Star = Star, helper = helper };\n",
    );
    let main = "import a.b;\nb.\n";
    let file = dir.join("main.sun");
    std::fs::write(&file, main).unwrap();
    let uri = Url::from_file_path(&file).unwrap();

    let items = labels(complete_in(
        main,
        main.find("b.\n").unwrap() + 2,
        Some(features::Imports {
            uri: &uri,
            resolver: &resolver,
        }),
    ));
    assert!(items.contains(&"Star".to_string()), "{items:?}");
    assert!(items.contains(&"helper".to_string()), "{items:?}");
    assert!(!items.contains(&"secret".to_string()), "{items:?}");

    let _ = std::fs::remove_dir_all(&dir);
}

/// 导出可以改名：`return { S = Star }` 之后 `S.` 要给 `Star` 的成员。
#[test]
fn completion_follows_a_renamed_export() {
    let (dir, resolver) = cross_file_project(
        "renamed",
        "class Star {\n    hp = 0;\n    hit() {\n        return 1;\n    }\n}\nreturn { S = Star };\n",
    );
    let main = "import a.b -> S;\nS.\n";
    let file = dir.join("main.sun");
    std::fs::write(&file, main).unwrap();
    let uri = Url::from_file_path(&file).unwrap();

    let items = labels(complete_in(
        main,
        main.find("S.\n").unwrap() + 2,
        Some(features::Imports {
            uri: &uri,
            resolver: &resolver,
        }),
    ));
    assert!(items.contains(&"hp".to_string()), "{items:?}");
    assert!(items.contains(&"hit".to_string()), "{items:?}");

    let _ = std::fs::remove_dir_all(&dir);
}

/// `import a.b -> x` 的 `x` 点进去要落到**源码**文件（`.sun`），不是产物。
#[test]
fn definition_follows_the_require_path() {
    let (dir, resolver) = cross_file_project(
        "jump",
        "function helper() {\n    return 1;\n}\nreturn { helper = helper };\n",
    );
    std::fs::create_dir_all(dir.join("src")).unwrap();
    let main = "import a.b -> helper;\nprint(helper());\n";
    std::fs::write(dir.join("src/main.sun"), main).unwrap();

    let uri = Url::from_file_path(dir.join("src/main.sun")).unwrap();
    let at = offset_of(main, "helper()", 0);
    let Some(GotoDefinitionResponse::Scalar(location)) =
        features::definition(&analyzed(main), main, at, &uri, &resolver)
    else {
        panic!("应该跳到 a/b.sun");
    };
    assert!(location.uri.path().ends_with("a/b.sun"), "{}", location.uri);
    // 落点是那个函数的**名字**，不是文件开头
    assert_eq!(location.range.start.line, 0);
    assert_eq!(location.range.start.character, 9);

    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// 跳转 / 重命名
// ---------------------------------------------------------------------------

#[test]
fn definition_points_at_the_declaration() {
    let text = "let alpha = 1;\nprint(alpha);\n";
    let analysis = analyzed(text);
    let at = offset_of(text, "print(alpha)", 0) + 6;
    let Some(GotoDefinitionResponse::Scalar(location)) =
        features::definition(&analysis, text, at, &uri(), &ModuleLayout::new())
    else {
        panic!("应该有跳转目标");
    };
    assert_eq!(location.uri, uri());
    assert_eq!(location.range.start.line, 0);
    assert_eq!(location.range.start.character, 4);
}

#[test]
fn definition_crosses_import_boundary() {
    let dir = std::env::temp_dir().join(format!("sun-lsp-import-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("建临时目录");
    std::fs::write(
        dir.join("lib.sun"),
        "function helper() {\n    return 1;\n}\n",
    )
    .expect("写 lib");
    let main = "import lib -> helper;\nprint(helper());\n";
    std::fs::write(dir.join("main.sun"), main).expect("写 main");

    let main_uri = Url::from_file_path(dir.join("main.sun")).expect("路径 → uri");
    let analysis = analyzed(main);
    let at = offset_of(main, "print(helper", 0) + 6;
    let Some(GotoDefinitionResponse::Scalar(location)) =
        features::definition(
            &analysis,
            main,
            at,
            &main_uri,
            &ModuleLayout::new().with_workspace(&dir),
        )
    else {
        panic!("应该跳到 lib.sun");
    };
    assert!(location.uri.path().ends_with("lib.sun"), "{}", location.uri);
    assert_eq!(location.range.start.line, 0);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn rename_only_touches_the_same_declaration() {
    let text = "let x = 1;\ndo {\n    let x = 2;\n    print(x);\n}\nprint(x);\n";
    let analysis = analyzed(text);
    // 内层的 `let x = 2;`（`x` 在行内第 8 列）
    let at = offset_of(text, "    let x = 2;", 0) + 8;
    let edit = features::rename(&analysis, text, at, "inner", &uri()).expect("应该能改");
    let changes: HashMap<Url, Vec<lsp_types::TextEdit>> = edit.changes.expect("changes");
    let edits = changes.get(&uri()).expect("test.sun 的编辑");
    assert_eq!(edits.len(), 2, "只有声明 + 内层使用两处：{edits:?}");
    assert!(edits.iter().all(|e| e.new_text == "inner"));
}

#[test]
fn rename_rejects_keywords_and_builtin_globals() {
    let text = "let x = 1;\nprint(x);\n";
    let analysis = analyzed(text);
    let at = offset_of(text, "let x", 0) + 4;
    let err = features::rename(&analysis, text, at, "return", &uri()).expect_err("关键字不行");
    assert!(err.contains("不是合法的 Sun 标识符"), "{err}");

    let at = offset_of(text, "print(x)", 0);
    let err = features::prepare_rename(&analysis, text, at).expect_err("print 没有声明");
    assert!(err.contains("没有对应的声明"), "{err}");
}

#[test]
fn prepare_rename_returns_the_name_range() {
    let text = "let alpha = 1;\nprint(alpha);\n";
    let analysis = analyzed(text);
    let at = offset_of(text, "let alpha", 0) + 4;
    let Some(PrepareRenameResponse::RangeWithPlaceholder { range, placeholder }) =
        features::prepare_rename(&analysis, text, at).ok()
    else {
        panic!("应该给出可改范围");
    };
    assert_eq!(placeholder, "alpha");
    assert_eq!((range.start.line, range.start.character), (0, 4));
    assert_eq!((range.end.line, range.end.character), (0, 9));
}

#[test]
fn references_share_one_declaration() {
    let text = "let x = 1;\ndo {\n    let x = 2;\n    print(x);\n}\nprint(x);\n";
    let analysis = analyzed(text);
    let at = offset_of(text, "    let x = 2;", 0) + 8;
    let all = features::references(&analysis, text, at, &uri(), true);
    assert_eq!(all.len(), 2, "{all:?}");
    let without_decl = features::references(&analysis, text, at, &uri(), false);
    assert_eq!(without_decl.len(), 1);
}

// ---------------------------------------------------------------------------
// 染色 / 诊断 / 大纲
// ---------------------------------------------------------------------------

fn token_types(tokens: &SemanticTokens) -> Vec<u32> {
    tokens.data.iter().map(|t| t.token_type).collect()
}

/// 把 delta 编码还原成 `(行, 列, 长度, 类型)`，方便按位置断言。
fn decoded(tokens: &SemanticTokens) -> Vec<(u32, u32, u32, u32)> {
    let mut out = Vec::with_capacity(tokens.data.len());
    let (mut line, mut ch) = (0u32, 0u32);
    for t in &tokens.data {
        if t.delta_line == 0 {
            ch += t.delta_start;
        } else {
            line += t.delta_line;
            ch = t.delta_start;
        }
        out.push((line, ch, t.length, t.token_type));
    }
    out
}

/// `(行, 列)` 处的那个 token 是什么类型。
fn type_at(text: &str, line: u32, ch: u32) -> Option<u32> {
    let toks = decoded(&features::semantic_tokens(&analyzed(text), text));
    toks.iter()
        .find(|(l, c, _, _)| *l == line && *c == ch)
        .map(|(_, _, _, ty)| *ty)
}

/// 同 [`decoded`]，多带出修饰符位：`(行, 列, 长度, 类型, 修饰符位)`。
fn decoded_full(text: &str) -> Vec<(u32, u32, u32, u32, u32)> {
    let tokens = features::semantic_tokens(&analyzed(text), text);
    let mut out = Vec::with_capacity(tokens.data.len());
    let (mut line, mut ch) = (0u32, 0u32);
    for t in &tokens.data {
        if t.delta_line == 0 {
            ch += t.delta_start;
        } else {
            line += t.delta_line;
            ch = t.delta_start;
        }
        out.push((line, ch, t.length, t.token_type, t.token_modifiers_bitset));
    }
    out
}

/// `(行, 列)` 处的 token 的 `(类型, 修饰符位)`。
fn colored_at(text: &str, line: u32, ch: u32) -> Option<(u32, u32)> {
    decoded_full(text)
        .iter()
        .find(|(l, c, _, _, _)| *l == line && *c == ch)
        .map(|(_, _, _, ty, mods)| (*ty, *mods))
}

#[test]
fn semantic_tokens_classify_identifiers() {
    let text = "class Star {\n    hp = 1;\n}\nlet s = Star();\n-- hi\n";
    let analysis = analyzed(text);
    let types = token_types(&features::semantic_tokens(&analysis, text));
    // 至少出现关键字、类、属性、变量、注释
    assert!(types.contains(&9), "关键字：{types:?}");
    assert!(types.contains(&1), "类：{types:?}");
    assert!(types.contains(&8), "属性：{types:?}");
    assert!(types.contains(&12), "注释：{types:?}");
}

/// 函数要各自有「函数 / 方法 / 形参」的颜色，而不是混成一片变量色。
#[test]
fn semantic_tokens_color_functions() {
    let text = "class Star {\n    hit(x) { return x; }\n}\n\
                function free(a) { return a; }\n\
                let h = function(b) { return b; };\n";
    // 方法声明（`self` 的隐式声明借的是方法名的 span，不能让它抢了这条染色）
    assert_eq!(type_at(text, 1, 4), Some(5), "方法声明");
    // 顶层函数声明 / 调用
    assert_eq!(type_at(text, 3, 9), Some(4), "函数声明");
    // 具名形参、匿名函数形参
    assert_eq!(type_at(text, 1, 8), Some(7), "方法形参");
    assert_eq!(type_at(text, 3, 14), Some(7), "函数形参");
    assert_eq!(type_at(text, 4, 17), Some(7), "匿名函数形参");
    // 绑到函数字面量的变量按函数染
    assert_eq!(type_at(text, 4, 4), Some(4), "函数值变量");
    // 认不出来的调用也按函数染（`print` / 外部模块里的函数都落这一档）
    assert_eq!(type_at("print(1);\n", 0, 0), Some(4), "未解析的调用");
}

/// 模板插值的 `$` 自己成 token，染得比文本段更显眼。
#[test]
fn template_interpolation_dollars_are_colored() {
    let text = "let s = `a$b$c`;\n";
    // l e t ␣ s ␣ = ␣ ` a $ → `$` 在第 10、12 列，长度 1
    assert_eq!(type_at(text, 0, 10), Some(9), "开定界符");
    assert_eq!(type_at(text, 0, 12), Some(9), "收定界符");

    let toks = decoded(&features::semantic_tokens(&analyzed(text), text));
    let dollars: Vec<_> = toks
        .iter()
        .filter(|(_, _, len, ty)| *len == 1 && *ty == 9)
        .collect();
    assert_eq!(dollars.len(), 2, "{toks:?}");
    // 文本段不该把 `$` 包进去（否则 `$` 又变回字符串色）
    for (line, ch, len, ty) in toks {
        if ty == 10 {
            let start = ch as usize;
            let seg = &text[start..start + len as usize];
            assert!(
                !seg.contains('$'),
                "文本段里混进了 `$`：{seg:?} line={line}"
            );
        }
    }
}

/// 字符串里的转义单独染色（`\n`、`\\` 一起标），剩下的文本段还是字符串色。
///
/// LSP 没有「转义」这一档，实现借的是关键字色（见 `tokens::T_ESCAPE`）。
#[test]
fn string_escapes_get_their_own_color() {
    // Sun 源码：let s = "a\nb\\c";
    let text = "let s = \"a\\nb\\\\c\";\n";
    // 8 是「开引号 + a」的文本段、10..12 是 `\n`、12 是 b、13..15 是 `\\`、15 是「c + 收引号」
    assert_eq!(colored_at(text, 0, 8), Some((10, 0)), "普通文本段");
    assert_eq!(colored_at(text, 0, 10), Some((9, 0)), "`\\n` 是转义色");
    assert_eq!(colored_at(text, 0, 12), Some((10, 0)), "转义后面的文本");
    assert_eq!(colored_at(text, 0, 13), Some((9, 0)), "`\\\\` 也是转义色");
    assert_eq!(colored_at(text, 0, 15), Some((10, 0)), "剩下的 c");
    // 转义是一个整体：`\n` 两列、`\\` 两列（`let` 也是关键字色，按列排掉）
    let lens: Vec<(u32, u32)> = decoded_full(text)
        .into_iter()
        .filter(|(_, ch, _, ty, _)| *ty == 9 && *ch >= 8)
        .map(|(_, ch, len, _, _)| (ch, len))
        .collect();
    assert_eq!(lens, vec![(10, 2), (13, 2)], "{lens:?}");
}

/// `\` 紧跟换行是续行：只标反斜杠本身，不跨行（token 不能跨行）。
#[test]
fn a_line_continuation_escape_stays_on_its_line() {
    let text = "let t = \"a\\\nb\";\n";
    assert_eq!(colored_at(text, 0, 10), Some((9, 0)), "反斜杠是转义色");
    let first_line: Vec<(u32, u32, u32)> = decoded_full(text)
        .into_iter()
        .filter(|(line, _, _, _, _)| *line == 0)
        .map(|(_, ch, len, ty, _)| (ch, len, ty))
        .collect();
    // 第一行上：`let t = ` → 字符串开引号+`a` → 反斜杠
    assert!(
        first_line
            .iter()
            .any(|(ch, len, ty)| *ch == 10 && *len == 1 && *ty == 9),
        "{first_line:?}"
    );
    // 第二行从 `b` 起还是字符串色
    assert_eq!(colored_at(text, 1, 0), Some((10, 0)), "续行的文本");
}

/// 常量拿 `readonly` 修饰符（主题按 `variable.readonly` 上色，就是常量色）。
#[test]
fn constants_use_the_readonly_modifier() {
    let text = "let const LIMIT = 1;\nprint(LIMIT, _VERSION);\n";
    // 声明处：`let const ` 之后是第 10 列
    assert_eq!(colored_at(text, 0, 10), Some((6, 1)), "常量声明");
    // 使用处同样带 readonly
    assert_eq!(colored_at(text, 1, 6), Some((6, 1)), "常量使用");
    // 标准库里的常量也走这条路
    let line2 = text.find('\n').unwrap() as u32 + 1;
    let ch = text.find("_VERSION").unwrap() as u32 - line2;
    assert_eq!(colored_at(text, 1, ch), Some((6, 1)), "_VERSION");

    // 普通变量一票修饰符都不带
    assert_eq!(colored_at("let x = 1;\n", 0, 4), Some((6, 0)));
    // legend 里得真的报了 `readonly`，不然客户端不认这个位
    let legend = crate::lsp::tokens::legend();
    assert!(
        legend
            .token_modifiers
            .contains(&lsp_types::SemanticTokenModifier::READONLY),
        "{:?}",
        legend.token_modifiers
    );
}

#[test]
fn semantic_tokens_never_span_lines() {
    let text = "let s = \"a\nb\";\n/* x\ny */\nlet t = `a\nb$1$c`;\n";
    let analysis = analyzed(text);
    let tokens = features::semantic_tokens(&analysis, text);
    // 按 delta 还原每段的绝对位置，确认它整段落在同一行内
    let lines = &analysis.lines;
    let (mut line, mut ch) = (0u32, 0u32);
    for token in &tokens.data {
        if token.delta_line == 0 {
            ch += token.delta_start;
        } else {
            line += token.delta_line;
            ch = token.delta_start;
        }
        assert!(token.length > 0, "长度不能为 0");
        let line_len = crate::lsp::text::utf16_len(lines.line_text(text, line));
        assert!(
            ch + token.length <= line_len,
            "token 越过了行尾：line={line} ch={ch} len={} 行长={line_len}",
            token.length
        );
    }
}

#[test]
fn diagnostics_report_errors() {
    // 语法错
    let text = "let x = ;\n";
    let diags = analysis::diagnostics(text, &analyzed(text));
    assert_eq!(diags.len(), 1);
    assert_eq!(diags[0].range.start.line, 0);

    // 语法过、语义不过（`break` 在循环外）
    let text = "break;\n";
    let diags = analysis::diagnostics(text, &analyzed(text));
    assert_eq!(diags.len(), 1, "{diags:?}");

    // 干净的源码不该有诊断
    assert!(analysis::diagnostics("let x = 1;\n", &analyzed("let x = 1;\n")).is_empty());
}

#[test]
fn document_symbols_are_nested() {
    let text = "class Star {\n    hit() { return 1; }\n}\nfunction free() {}\n";
    let analysis = analyzed(text);
    let symbols = features::document_symbols(&analysis, text);
    assert_eq!(symbols.len(), 2);
    assert_eq!(symbols[0].name, "Star");
    let children = symbols[0].children.as_ref().expect("类有成员");
    assert_eq!(children[0].name, "hit");
    assert_eq!(symbols[1].name, "free");
}

#[test]
fn hover_shows_the_declaration() {
    let text = "function helper() {\n    return 1;\n}\nhelper();\n";
    let analysis = analyzed(text);
    let at = pos_of(text, "helper();", 0, 1);
    let at = LineIndex::new(text).offset(text, at);
    let hover = features::hover(&analysis, text, at).expect("应该有 hover");
    let lsp_types::HoverContents::Markup(markup) = hover.contents else {
        panic!("用 markdown");
    };
    assert!(markup.value.contains("function helper"), "{}", markup.value);
}

// ---------------------------------------------------------------------------
// 协议层
// ---------------------------------------------------------------------------

#[test]
fn capabilities_cover_the_features() {
    let caps = crate::lsp::server::capabilities();
    assert!(matches!(caps.definition_provider, Some(OneOf::Left(true))));
    assert!(matches!(caps.references_provider, Some(OneOf::Left(true))));
    let Some(OneOf::Right(rename)) = caps.rename_provider else {
        panic!("应该声明 rename");
    };
    assert_eq!(rename.prepare_provider, Some(true));

    let Some(lsp_types::SemanticTokensServerCapabilities::SemanticTokensOptions(tokens)) =
        caps.semantic_tokens_provider
    else {
        panic!("应该声明染色");
    };
    assert!(matches!(
        tokens.full,
        Some(lsp_types::SemanticTokensFullOptions::Bool(true))
    ));
    // legend 里的类型必须和 `tokens::build` 发出去的数字对得上
    assert_eq!(
        tokens.legend.token_types.len(),
        crate::lsp::tokens::TOKEN_TYPES.len()
    );

    let triggers = caps.completion_provider.expect("补全").trigger_characters;
    assert!(triggers.unwrap().contains(&".".to_string()));
}

/// 真走一遍 `tower_lsp` 的服务：初始化 → 打开文档 → 收到诊断通知。
///
/// 这一段纯函数测试覆盖不到：它验的是「能力协商、方法路由、往客户端发通知」这条
/// 线真的接上了。
#[tokio::test]
async fn service_publishes_diagnostics_on_open() {
    use futures::StreamExt;
    use tower::{Service, ServiceExt};
    use tower_lsp::LspService;
    use tower_lsp::jsonrpc::Request;

    let (mut service, socket) = LspService::new(crate::lsp::server::Backend::new);
    let (mut requests, _responses) = socket.split();

    // 必须先 initialize：tower-lsp 在收到成功的 initialize 之前会**丢弃**服务端
    // 通知，不初始化的话后面根本发不出诊断，测试就会一直等。
    let init = Request::build("initialize")
        .id(1)
        .params(serde_json::json!({"capabilities": {}}))
        .finish();
    let response = service
        .ready()
        .await
        .expect("服务应该就绪")
        .call(init)
        .await
        .expect("initialize 不该失败");
    assert!(response.expect("initialize 要有响应").result().is_some());

    let reader = tokio::spawn(async move {
        while let Some(request) = requests.next().await {
            if request.method() == "textDocument/publishDiagnostics" {
                return request.params().cloned();
            }
        }
        None
    });

    service
        .inner()
        .did_open(lsp_types::DidOpenTextDocumentParams {
            text_document: lsp_types::TextDocumentItem {
                uri: uri(),
                language_id: "sun".to_string(),
                version: 1,
                text: "let x = ;\n".to_string(),
            },
        })
        .await;

    let params = reader
        .await
        .expect("读通知的任务不该崩")
        .expect("应该推诊断");
    assert_eq!(params["diagnostics"][0]["severity"], 1, "{params}");
    assert_eq!(params["diagnostics"][0]["source"], "sun", "{params}");
}

// ---------------------------------------------------------------------------
// 全局 / 关键字文档 / 重命名位置（第 47 轮）
// ---------------------------------------------------------------------------

/// `_sun` / `_SunArray` / `_SunEnum` 是编译器注入的全局：补全要能出、hover 要有说明、
/// 染色别当成「认不出来的变量」。
#[test]
fn injected_globals_are_known_everywhere() {
    let text = "let e = _sun;\nlet a = _SunArray;\nlet n = _SunEnum;\n";
    let analysis = analyzed(text);

    // 补全：不敲前缀时全局表里就有这几个名字
    let labels = labels(complete(text, text.len()));
    assert!(labels.contains(&"_sun".to_string()), "{labels:?}");
    assert!(labels.contains(&"_SunArray".to_string()), "{labels:?}");
    assert!(labels.contains(&"_SunEnum".to_string()), "{labels:?}");

    // hover：`_sun` 给出它到底是干什么的
    let at = offset_of(text, "_sun", 0);
    let value = hover_text(&analysis, text, at);
    assert!(value.contains("transformLine"), "{value}");
    // hover：`_SunEnum` 也一样（枚举基类）
    let at = offset_of(text, "_SunEnum", 0);
    let value = hover_text(&analysis, text, at);
    assert!(value.contains("枚举基类"), "{value}");

    // 染色：`_sun` 是变量，`_SunArray` / `_SunEnum` 是类
    let tokens = decoded(&features::semantic_tokens(&analysis, text));
    let at = |line, ch| {
        tokens
            .iter()
            .find(|(l, c, _, _)| *l == line && *c == ch)
            .map(|(_, _, _, ty)| *ty)
    };
    assert_eq!(at(0, 8), Some(6), "_sun 该是变量色：{tokens:?}");
    assert_eq!(at(1, 8), Some(1), "_SunArray 该是类色：{tokens:?}");
    assert_eq!(at(2, 8), Some(1), "_SunEnum 该是类色：{tokens:?}");
}

/// 悬浮的文本（测试用）。
fn hover_text(analysis: &analysis::Analysis, text: &str, at: usize) -> String {
    let hover = features::hover(analysis, text, at).unwrap_or_else(|| panic!("{at} 处该有 hover"));
    let lsp_types::HoverContents::Markup(markup) = hover.contents else {
        panic!("用 markdown");
    };
    markup.value
}

/// 关键字要有详细说明 + 带染色的示例，而且每一个关键字都得有。
#[test]
fn keywords_have_docs_with_examples() {
    for keyword in lexer::KEYWORDS {
        assert!(
            crate::lsp::docs::keyword(keyword).is_some(),
            "`{keyword}` 缺文档"
        );
    }
    assert_eq!(
        crate::lsp::docs::KEYWORDS.len(),
        lexer::KEYWORDS.len(),
        "多写了没用的文档"
    );

    let text = "if true {\n}\n";
    let analysis = analyzed(text);
    let value = hover_text(&analysis, text, 0);
    assert!(value.contains("### `if`"), "{value}");
    assert!(value.contains("**写法**"), "{value}");
    assert!(
        value.contains("```sun"),
        "示例要带语言标记才有染色：{value}"
    );
    assert!(value.contains("else"), "示例得讲清楚分支：{value}");
}

/// 文档里的示例必须**真的能编译**：语法或降级改了之后，别让示例变成假代码。
///
/// 示例是 hover 里最容易被信任的部分，一旦写了不存在的语法（比如把 `label`
/// 当变量名，而它其实是关键字），比没有示例更糟。
#[test]
fn doc_examples_compile() {
    let opts = sun::semantics::Options::default();
    let check = |what: &str, example: &str| {
        sun::semantics::lower_with(example, &opts)
            .unwrap_or_else(|e| panic!("`{what}` 的示例编译失败：{e:?}\n{example}"));
    };
    for keyword in crate::lsp::docs::KEYWORDS {
        check(keyword.name, keyword.example);
    }
    for global in crate::lsp::docs::GLOBALS {
        check(global.name, global.example);
    }
}

/// `isof` 和其他关键字一样：hover 出的是关键字说明（带示例），不是变量。
#[test]
fn isof_keyword_has_hover_docs() {
    let text = "let r = a isof B;\n";
    let analysis = analyzed(text);
    let at = offset_of(text, "isof", 0);
    let value = hover_text(&analysis, text, at);
    assert!(value.contains("### `isof`"), "{value}");
    assert!(value.contains("**写法**"), "{value}");
    assert!(value.contains("```sun"), "{value}");
}

/// `match` 也是关键字：hover 出的是关键字说明，不是变量；分支里绑定的名字
/// 则按普通局部变量解析（能 hover 出声明、能重命名）。
#[test]
fn match_keyword_and_bindings_are_indexed() {
    let text = "let t = { a = 1 };\nmatch t {\n    { a } {\n        print(a);\n    }\n}\n";
    let analysis = analyzed(text);

    let at = offset_of(text, "match", 0);
    let keyword = hover_text(&analysis, text, at);
    assert!(keyword.contains("### `match`"), "{keyword}");
    assert!(keyword.contains("```sun"), "{keyword}");

    // 分支体内的 `a` 指的是模式绑定的那个 `a`，不是外层的任何东西
    let binding = offset_of(text, "{ a }", 0) + 2;
    let value = hover_text(&analysis, text, binding);
    assert!(value.contains("a"), "{value}");
}

/// `raw` / `in` / `by` 都是一词多用：文档必须把每个位置都讲到。
///
/// 上一版 hover 里 `raw` 只说「取原始长度」、`in` 只说 `for … in`，
/// 写 `a raw == b` 或 `k in t` 的人看到的解释是错的。这条测试把它们钉住。
#[test]
fn multi_meaning_keywords_document_every_usage() {
    let body = |k: &str| crate::lsp::docs::keyword(k).unwrap().body;

    // raw：rawequal / rawget / rawlen / 原始字符串 / 原始模板
    let raw = body("raw");
    for needle in ["raw ==", "raw in", "oneof", "原始字符串", "原始模板"] {
        assert!(raw.contains(needle), "`raw` 漏了「{needle}」：\n{raw}");
    }

    // in：泛型 for 迭代 + 表达式判键存在
    let membership = body("in");
    for needle in ["for", "pairs", "~= nil", "raw in"] {
        assert!(
            membership.contains(needle),
            "`in` 漏了「{needle}」：\n{membership}"
        );
    }

    // by：步长 + 错误处理器，且要说清 catch 拿到的是处理器的返回值；
    // match 的两种形态（带目标 / 省略目标）与参数个数
    let by = body("by");
    for needle in [
        "步长",
        "xpcall",
        "返回值",
        "目标可以省略",
        "一个**参数",
        "函数(值, 分支表达式)",
    ] {
        assert!(by.contains(needle), "`by` 漏了「{needle}」：\n{by}");
    }

    // match：六种模式 + 「多出来的不影响匹配」这条关键语义
    let m = body("match");
    for needle in [
        "== 值",
        "raw ==",
        "isof",
        "表模式",
        "数组模式",
        "变量模式",
        "rawget",
        "多出来的键或元素不影响匹配",
        "子集匹配",
        "_SunArray",
        "守卫",
        "什么也不生成",
        "同一条",
        "目标可省略",
    ] {
        assert!(m.contains(needle), "`match` 漏了「{needle}」：\n{m}");
    }

    // else：`if` 的兜底 + 嫁给 match + 摊平成一条 elseif 链 + if 表达式
    let els = body("else");
    for needle in [
        "elseif",
        "嫁接",
        "match by",
        "另一个值",
        "任意匹配",
        "不可能命中多个分支",
        "摊不平",
    ] {
        assert!(els.contains(needle), "`else` 漏了「{needle}」：\n{els}");
    }

    // iife：表达式的块，且是函数边界
    let iife = body("iife");
    for needle in ["函数边界", "return", "break", "..." , "do {"] {
        assert!(iife.contains(needle), "`iife` 漏了「{needle}」：\n{iife}");
    }

    // enum：是「继承 _SunEnum 的类 + 实例」，不是一张数字表
    let e = body("enum");
    for needle in [
        "实例",
        ":value()",
        ":name()",
        "_sunEnumNumber",
        "反查",
        "isof",
        "_SunEnum",
        "tostring",
        "元方法",
    ] {
        assert!(e.contains(needle), "`enum` 漏了「{needle}」：\n{e}");
    }
}

/// `#if` 这种「关键字当标识符」的写法，光标停在 `#` 上也算指着这个名字。
#[test]
fn escaped_identifiers_are_renameable_from_the_hash() {
    let text = "let #if = 1;\nprint(#if);\n";
    let analysis = analyzed(text);
    let hash = offset_of(text, "let #if", 0) + 4;
    assert_eq!(&text[hash..hash + 1], "#");

    let Some(PrepareRenameResponse::RangeWithPlaceholder { range, placeholder }) =
        features::prepare_rename(&analysis, text, hash).ok()
    else {
        panic!("`#if` 应该能重命名");
    };
    assert_eq!(placeholder, "if", "占位符不带 `#`");
    assert_eq!(
        (range.start.line, range.start.character),
        (0, 4),
        "范围要把 `#` 包进去"
    );
    assert_eq!((range.end.line, range.end.character), (0, 7));

    let edit = features::rename(&analysis, text, hash, "hp", &uri()).expect("应该能改");
    let edits = edit.changes.expect("changes");
    let edits = edits.get(&uri()).expect("test.sun 的编辑");
    assert_eq!(edits.len(), 2, "{edits:?}");
    assert!(edits.iter().all(|e| e.new_text == "hp"), "{edits:?}");
    // 两处都把 `#` 一起替换掉，不留下孤零零的 `#`
    assert_eq!(edits[0].range.start.character, 4);
    assert_eq!(edits[1].range.start.character, 6);
}

/// 在**使用处**也要能重命名：返回的范围必须是光标底下那个 token，
/// 客户端会校验「范围里得包含光标」，回定义处的范围会被直接判无效。
#[test]
fn rename_works_from_a_usage() {
    let text = "let alpha = 1;\nprint(alpha);\n";
    let analysis = analyzed(text);
    let at = offset_of(text, "print(alpha)", 0) + 6;

    let Some(PrepareRenameResponse::RangeWithPlaceholder { range, .. }) =
        features::prepare_rename(&analysis, text, at).ok()
    else {
        panic!("使用处应该能重命名");
    };
    assert_eq!(
        (range.start.line, range.start.character),
        (1, 6),
        "范围落在使用处，不是定义处"
    );

    let edit = features::rename(&analysis, text, at, "beta", &uri()).expect("应该能改");
    let edits = edit.changes.expect("changes");
    let edits = edits.get(&uri()).expect("test.sun 的编辑");
    assert_eq!(edits.len(), 2, "定义 + 使用：{edits:?}");
}

/// hover 显示的是**源码里的定义头**，不是服务器拼的一行假签名。
#[test]
fn hover_shows_the_definition_head() {
    let text =
        "function update(dt, speed = 1) {\n    return dt * speed;\n}\nupdate(1);\n";
    let analysis = analyzed(text);
    let at = offset_of(text, "update(1)", 0) + 1;
    let value = hover_text(&analysis, text, at);
    assert!(
        value.contains("function update(dt, speed = 1) {"),
        "{value}"
    );

    // 方法声明显示成 `hit(x) {`，而不是「method hit」
    let class = "class Star {\n    hit(x) { return x; }\n}\nlet s = Star();\ns.hit(1);\n";
    let analysis = analyzed(class);
    let at = offset_of(class, "s.hit", 0) + 2;
    let value = hover_text(&analysis, class, at);
    assert!(value.contains("hit(x) {"), "{value}");
    assert!(value.contains("属于 `Star`"), "{value}");
}



/// `#` 转义标识符（`#foo`、`#if`）能重命名，而且**不产生重叠编辑**。
///
/// 回归用例：词法分析器过去在 `#name` 分支里既自己推进、又调了一遍 `ident()`，
/// 同一个名字被 push 成两个同位置 token。重命名据此生成两段完全重叠的
/// `TextEdit`，客户端按「编辑冲突」整包拒掉——表现就是「这个名字改不了」。
#[test]
fn rename_handles_escaped_identifiers() {
    for (text, name, span_len) in [
        ("let #foo = 1;\nprint(#foo);\n", "foo", 4u32),
        ("let #if = 1;\nprint(#if);\n", "if", 3u32),
    ] {
        let analysis = analyzed(text);
        let at = offset_of(text, "print(#", 0) + 7;

        let Some(PrepareRenameResponse::RangeWithPlaceholder { range, placeholder }) =
            features::prepare_rename(&analysis, text, at).ok()
        else {
            panic!("{name}：使用处应该能重命名");
        };
        assert_eq!(placeholder, name);
        // 编辑范围含 `#`（它是名字的一部分），所以列是 6、长度是名字 + 1
        assert_eq!(
            (range.start.line, range.start.character),
            (1, 6),
            "{name}"
        );
        assert_eq!(
            (range.end.line, range.end.character),
            (1, 6 + span_len),
            "{name}"
        );

        let edit = features::rename(&analysis, text, at, "bar", &uri())
            .unwrap_or_else(|e| panic!("{name}：{e}"));
        let changes = edit.changes.expect("changes");
        let mut edits: Vec<_> = changes
            .get(&uri())
            .expect("test.sun 的编辑")
            .iter()
            .map(|e| {
                (
                    e.range.start.line,
                    e.range.start.character,
                    e.range.end.line,
                    e.range.end.character,
                )
            })
            .collect();
        edits.sort();
        assert_eq!(
            edits,
            vec![(0, 4, 0, 4 + span_len), (1, 6, 1, 6 + span_len)],
            "{name}"
        );
        // 同位置重复的 token 会撞成两段一模一样的编辑，这里顺手钉死「不重叠」
        for pair in edits.windows(2) {
            assert!(pair[0].2 < pair[1].0 || (pair[0].2 == pair[1].0 && pair[0].3 <= pair[1].1));
        }
    }
}

// ---------------------------------------------------------------------------
// 文档注释 / 悬浮的小段头
// ---------------------------------------------------------------------------

/// 紧贴在声明上面的 `---` 注释会跟着悬浮一起浮出来（多行按顺序拼）；
/// `----` 装饰线和普通 `--` 注释都不算。
#[test]
fn doc_comments_float_up_in_hover() {
    let text = "-- 普通注释，不算文档\n\
                ----\n\
                --- 星星的血量。\n\
                --- 第二行说明。\n\
                class Star {\n    hp = 1;\n}\n\
                let s = Star;\n";
    let analysis = analyzed(text);
    let at = offset_of(text, "class Star", 0) + 6;
    let value = hover_text(&analysis, text, at);
    assert!(value.contains("星星的血量。"), "{value}");
    assert!(value.contains("第二行说明。"), "{value}");
    assert!(!value.contains("普通注释"), "`--` 不算文档：{value}");

    // 装饰线把文档和声明隔开：只有它的时候什么都不显示
    let text = "--- 早就说过的话。\n----\nclass Star {\n    hp = 1;\n}\n";
    let analysis = analyzed(text);
    let at = offset_of(text, "class Star", 0) + 6;
    let value = hover_text(&analysis, text, at);
    assert!(!value.contains("早就说过的话"), "{value}");

    // 成员也有文档
    let text = "class Star {\n    --- 血量上限。\n    hp = 1;\n}\n";
    let analysis = analyzed(text);
    let at = offset_of(text, "hp = 1", 0);
    let value = hover_text(&analysis, text, at);
    assert!(value.contains("血量上限。"), "{value}");
}

/// 行首刚敲完 `--` 时给一条 `---` 的候选，选中后换成 `--- `。
#[test]
fn doc_comment_completion_only_fires_on_a_bare_dash_dash() {
    let text = "let x = 1;\n--";
    let items = complete(text, text.len());
    assert_eq!(labels(items.clone()), vec!["---".to_string()]);
    match items[0].text_edit.clone().expect("候选带编辑") {
        lsp_types::CompletionTextEdit::Edit(edit) => {
            assert_eq!(edit.new_text, "--- ");
            assert_eq!(
                (edit.range.start.line, edit.range.start.character),
                (1, 0)
            );
            assert_eq!((edit.range.end.line, edit.range.end.character), (1, 2));
        }
        other => panic!("应该是普通编辑：{other:?}"),
    }

    // 已经写了正文：注释里不弹任何东西
    let text = "let x = 1;\n-- hi";
    assert!(complete(text, text.len()).is_empty());
}

/// 悬浮的「签名」只取**自己那一小段**，不是整条语句。
#[test]
fn hover_heads_are_narrow() {
    // 多名字 `let`：每个名字只显示自己的 `名字 = 值`
    let text = "let alpha, beta = 1, 2;\nprint(beta);\n";
    let analysis = analyzed(text);
    let at = offset_of(text, "beta);", 0);
    let value = hover_text(&analysis, text, at);
    assert!(value.contains("beta = 2"), "{value}");
    assert!(!value.contains("alpha"), "别把邻居也带上：{value}");

    // `import … -> a, x as y`：单项签名就是那一个绑定，来源写成「来自模块」
    let text = "import lib -> helper, other as alias;\nprint(helper());\n";
    let analysis = analyzed(text);
    let at = offset_of(text, "helper());", 0);
    let value = hover_text(&analysis, text, at);
    assert!(value.contains("来自模块 `lib`"), "{value}");
    assert!(!value.contains("alias"), "别把整条 import 当签名：{value}");
}


/// `else` 嫁接出来的块、`iife` 的块都要照常索引：里面的声明能跳、能着色。
#[test]
fn else_and_iife_blocks_are_indexed() {
    let text = "if a {\n    let p = 1;\n} else if b {\n    let q = 2;\n    print(q);\n} else {\n    let r = 3;\n    print(r);\n}\nlet v = iife {\n    let inner = 4;\n    print(inner);\n    return inner;\n};\nmatch v {\n    == 1 { }\n} else match v {\n    w { print(w); }\n} else {\n    let tail = 5;\n    print(tail);\n}\n";
    let analysis = analyzed(text);

    // `else if` 块里的声明、`else` 块里的声明、`iife` 块里的声明都能跳到定义
    for (needle, decl_line) in [
        ("print(q)", 3u32),
        ("print(r)", 6),
        ("print(inner)", 10),
        ("print(tail)", 19),
        ("print(w)", 17),
    ] {
        let at = offset_of(text, needle, 0) + 6;
        let Some(GotoDefinitionResponse::Scalar(loc)) =
            features::definition(&analysis, text, at, &uri(), &ModuleLayout::new())
        else {
            panic!("{needle} 该能跳到定义");
        };
        assert_eq!(loc.range.start.line, decl_line, "{needle}");
    }

    // 着色：`iife` 块里的 `inner` 是普通变量（声明处 + 使用处）
    let tokens = decoded(&features::semantic_tokens(&analysis, text));
    let at = |line: u32, ch: u32| {
        tokens
            .iter()
            .find(|(l, c, _, _)| *l == line && *c == ch)
            .map(|(_, _, _, ty)| *ty)
    };
    assert_eq!(at(10, 8), Some(6), "inner 声明：{tokens:?}");
    assert_eq!(at(11, 10), Some(6), "inner 使用：{tokens:?}");
}

// ---------------------------------------------------------------------------
// Sun.toml 补全
// ---------------------------------------------------------------------------

#[test]
fn toml_completes_sections_at_top_level() {
    let text = "[]\n";
    let items = features::toml_completion(text, 1);
    let got = labels(items);
    assert!(got.contains(&"[package]".to_string()), "{got:?}");
    assert!(got.contains(&"[build]".to_string()), "{got:?}");
    assert!(got.contains(&"[modules]".to_string()), "{got:?}");
}

#[test]
fn toml_completes_keys_inside_a_section() {
    let text = "[build]\n";
    let items = features::toml_completion(text, text.len());
    let got = labels(items);
    for key in ["src", "out", "target", "map", "keep"] {
        assert!(got.contains(&key.to_string()), "缺 {key}：{got:?}");
    }
    // 别的分节的键不该串进来
    assert!(!got.contains(&"roots".to_string()), "{got:?}");

    // 已经敲了一半就按前缀收窄
    let text = "[modules]\nro";
    let got = labels(features::toml_completion(text, text.len()));
    assert_eq!(got, vec!["roots".to_string()], "{got:?}");
}

#[test]
fn toml_completes_values_for_target_and_map() {
    let text = "[build]\ntarget = \"\"\n";
    // 光标在两个引号中间
    let at = text.find("\"\"").unwrap() + 1;
    let got = labels(features::toml_completion(text, at));
    assert!(got.contains(&"lua51".to_string()), "{got:?}");
    assert!(got.contains(&"lua54".to_string()), "{got:?}");

    let text = "[build]\nmap = t";
    let got = labels(features::toml_completion(text, text.len()));
    assert_eq!(got, vec!["true".to_string()], "{got:?}");
}

/// 值位置不该再给人一堆键名：`target = ` 后面写 `src` 没有意义。
#[test]
fn toml_value_position_does_not_offer_keys() {
    let text = "[build]\ntarget = ";
    let got = labels(features::toml_completion(text, text.len()));
    assert!(!got.contains(&"src".to_string()), "{got:?}");
}

#[test]
fn toml_unknown_section_offers_nothing() {
    let text = "[whatever]\n";
    assert!(features::toml_completion(text, text.len()).is_empty());
}

// ---------------------------------------------------------------------------
// Sun.toml 决定 import 落到哪个文件
// ---------------------------------------------------------------------------

/// 工程规则说 `framework.core.app` 落在 `<root>/src/...` 时，跳转必须听它的。
///
/// 这个断言盯着一条真实的回归：早先编辑器按「当前文件目录 + 工作区根」找模块，
/// 而构建系统按 `[build] src` 找。`src/game/main.sun` 里的
/// `import framework.core.app` 于是**编得过、点不进去**——两个都"对"，但不一样。
/// 现在规则由调用方（构建系统）建好递进来，两边共用一份。
#[test]
fn resolver_decides_where_an_import_lands() {
    let root = std::env::temp_dir().join("sun-lsp-resolver-goto");
    let src = root.join("src");
    std::fs::create_dir_all(src.join("framework/core")).unwrap();
    std::fs::create_dir_all(src.join("game")).unwrap();
    std::fs::write(
        src.join("framework/core/app.sun"),
        "function create(config) {\n    return config;\n}\n\nreturn { create };\n",
    )
    .unwrap();

    // 构建系统读清单后要构造的东西：源码根 = `src`
    let layout = ModuleLayout::new().with_workspace(&root).with_root("src");

    // 用 `-> create` 这种具名导入：跨文件只认目标文件的**顶层声明**，
    // `as App` 的别名在目标里不存在，点了只能回到 import 这一行（这是已知边界，
    // 跨文件的成员跳转要等类型系统）。
    let text = "import framework.core.app -> create;\n\nlet app = create({});\n";
    let main_path = src.join("game/main.sun");
    let main_uri = Url::from_file_path(&main_path).unwrap();
    let analysis = analyzed(text);
    let at = offset_of(text, "create({}", 0);

    let response = features::definition(&analysis, text, at, &main_uri, &layout)
        .expect("应当跳到 app.sun");

    let GotoDefinitionResponse::Scalar(location) = response else {
        panic!("期望单个位置");
    };
    let target = location.uri.to_file_path().unwrap();
    assert!(
        target.ends_with("framework/core/app.sun"),
        "跳错文件了：{target:?}"
    );

    // 同一个位置，没有规则（只剩「当前文件目录 + 工作区根」的兜底）时跳不到
    let fallback = ModuleLayout::new().with_workspace(&root);
    let without = features::definition(&analysis, text, at, &main_uri, &fallback);
    let lands_wrong = without
        .map(|r| match r {
            GotoDefinitionResponse::Scalar(l) => l
                .uri
                .to_file_path()
                .map(|p| p.ends_with("framework/core/app.sun"))
                .unwrap_or(false),
            _ => false,
        })
        .unwrap_or(false);
    assert!(!lands_wrong, "没有源码根时不应该也能跳到 app.sun");
}
