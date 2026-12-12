use super::*;

const D: Span = Span::DUMMY;

fn sp(a: usize, b: usize) -> Span {
    Span::new(a, b)
}

fn nm(s: &str) -> Name {
    Name::new(s, D)
}

fn name(s: &str) -> Expr {
    Expr::name(s, D)
}

fn int(v: i64) -> Expr {
    Expr::int(v, D)
}

fn bin(op: BinOp, l: Expr, r: Expr) -> Expr {
    Expr::bin(op, l, r, D)
}

/// 把单个表达式塞进 `local x = ...` 里生成，再剥掉壳
fn expr_src(e: Expr) -> String {
    let b = Block::new(
        vec![Stmt::local(vec![LocalName::plain(nm("x"))], vec![e], D)],
        D,
    );
    let code = b.to_lua().code;
    code.trim_end_matches('\n')
        .strip_prefix("local x = ")
        .expect("前缀不对")
        .to_string()
}

// ---------------------------------------------------------------------------
// 语法输出
// ---------------------------------------------------------------------------

#[test]
fn golden_program() {
    let prog = Block::new(
        vec![
            Stmt::local(vec![LocalName::plain(nm("x"))], vec![int(1)], sp(0, 10)),
            Stmt::new(
                StmtKind::While {
                    cond: bin(BinOp::Lt, name("x"), int(10)),
                    body: Block::new(
                        vec![Stmt::assign(
                            vec![name("x")],
                            vec![bin(BinOp::Add, name("x"), int(1))],
                            D,
                        )],
                        D,
                    ),
                },
                sp(11, 40),
            ),
        ],
        sp(0, 40),
    );

    assert_eq!(
        prog.to_lua().code,
        "local x = 1\nwhile x < 10 do\n    x = x + 1\nend\n"
    );
}

#[test]
fn if_elseif_else() {
    let prog = Block::new(
        vec![Stmt::new(
            StmtKind::If {
                arms: vec![
                    Arm {
                        cond: bin(BinOp::Eq, name("a"), int(1)),
                        body: Block::new(vec![Stmt::brk(D)], D),
                        span: D,
                    },
                    Arm {
                        cond: bin(BinOp::Eq, name("a"), int(2)),
                        body: Block::new(vec![Stmt::brk(D)], D),
                        span: D,
                    },
                ],
                else_block: Some(Block::new(vec![], D)),
            },
            D,
        )],
        D,
    );

    assert_eq!(
        prog.to_lua().code,
        "if a == 1 then\n    break\nelseif a == 2 then\n    break\nelse\nend\n"
    );
}

#[test]
fn table_and_function() {
    let f = FuncBody {
        params: vec![Param::new(nm("a")), Param::new(nm("b"))],
        vararg: true,
        body: Block::new(
            vec![Stmt::ret(vec![bin(BinOp::Add, name("a"), name("b"))], D)],
            D,
        ),
        span: D,
    };

    let e = Expr::table(
        vec![
            Field::pos(int(1)),
            Field {
                kind: FieldKind::Named {
                    name: nm("x"),
                    value: int(2),
                },
                span: D,
            },
            Field {
                kind: FieldKind::Computed {
                    key: Expr::string("k", D),
                    value: int(3),
                },
                span: D,
            },
        ],
        D,
    );

    assert_eq!(expr_src(e), "{1, x = 2, [\"k\"] = 3}");
    assert_eq!(
        expr_src(Expr::function(f, D)),
        "function(a, b, ...)\n    return a + b\nend"
    );
}

#[test]
fn func_decl_with_method_name() {
    let body = FuncBody {
        params: vec![Param::new(nm("self"))],
        vararg: false,
        body: Block::new(vec![], D),
        span: D,
    };
    let stmt = Stmt::new(
        StmtKind::FunctionDecl {
            name: FuncName {
                base: nm("a"),
                fields: vec![nm("b")],
                method: Some(nm("c")),
                span: D,
            },
            body,
        },
        D,
    );

    assert_eq!(
        Block::new(vec![stmt], D).to_lua().code,
        "function a.b:c(self)\nend\n"
    );
}

#[test]
fn numeric_for_with_step() {
    let stmt = Stmt::new(
        StmtKind::NumericFor {
            var: nm("i"),
            start: int(0),
            limit: int(10),
            step: Some(int(2)),
            body: Block::new(vec![], D),
        },
        D,
    );
    assert_eq!(
        Block::new(vec![stmt], D).to_lua().code,
        "for i = 0, 10, 2 do\nend\n"
    );
}

// ---------------------------------------------------------------------------
// 优先级 / 括号
// ---------------------------------------------------------------------------

#[test]
fn precedence_parens() {
    // 左结合同优先级不补括号
    assert_eq!(
        expr_src(bin(BinOp::Add, bin(BinOp::Add, int(1), int(2)), int(3))),
        "1 + 2 + 3"
    );
    // 乘法比加法紧，左操作数要括号
    assert_eq!(
        expr_src(bin(BinOp::Mul, bin(BinOp::Add, int(1), int(2)), int(3))),
        "(1 + 2) * 3"
    );
    // ^ 右结合
    assert_eq!(
        expr_src(bin(BinOp::Pow, int(2), bin(BinOp::Pow, int(3), int(2)))),
        "2 ^ 3 ^ 2"
    );
    assert_eq!(
        expr_src(bin(BinOp::Pow, bin(BinOp::Pow, int(2), int(3)), int(2))),
        "(2 ^ 3) ^ 2"
    );
    // ^ 比一元 - 紧：-2^2 == -(2^2)
    assert_eq!(
        expr_src(Expr::un(UnOp::Neg, bin(BinOp::Pow, int(2), int(2)), D)),
        "-2 ^ 2"
    );
    assert_eq!(
        expr_src(Expr::un(
            UnOp::Neg,
            bin(BinOp::Mul, name("a"), name("b")),
            D
        )),
        "-(a * b)"
    );
    // 一元嵌套必须括号，否则拼出 `--`
    assert_eq!(
        expr_src(Expr::un(UnOp::Neg, Expr::un(UnOp::Neg, name("x"), D), D)),
        "-(-x)"
    );
    // and 比 or 紧
    assert_eq!(
        expr_src(bin(
            BinOp::And,
            name("a"),
            bin(BinOp::Or, name("b"), name("c"))
        )),
        "a and (b or c)"
    );
    // .. 比 + 松
    assert_eq!(
        expr_src(bin(
            BinOp::Concat,
            name("a"),
            bin(BinOp::Add, name("b"), name("c"))
        )),
        "a .. b + c"
    );
    assert_eq!(
        expr_src(bin(
            BinOp::Add,
            name("a"),
            bin(BinOp::Concat, name("b"), name("c"))
        )),
        "a + (b .. c)"
    );
    // not 是单目，比较运算要括号
    assert_eq!(
        expr_src(Expr::un(UnOp::Not, bin(BinOp::Eq, name("a"), name("b")), D)),
        "not (a == b)"
    );
}

// ---------------------------------------------------------------------------
// 前缀表达式 / 后缀访问
// ---------------------------------------------------------------------------

#[test]
fn index_dot_vs_bracket() {
    assert_eq!(expr_src(Expr::dot(name("a"), "b", D)), "a.b");
    assert_eq!(
        expr_src(Expr::index(name("a"), Expr::string("b c", D), D)),
        "a[\"b c\"]"
    );
    // 关键字不能写点号
    assert_eq!(
        expr_src(Expr::index(name("a"), Expr::string("end", D), D)),
        "a[\"end\"]"
    );
    assert_eq!(
        expr_src(Expr::index(name("a"), Expr::string("_1", D), D)),
        "a._1"
    );
    // 非前缀表达式做 obj 必须括号
    assert_eq!(
        expr_src(Expr::method(
            bin(BinOp::Add, name("a"), name("b")),
            nm("m"),
            Args::empty(),
            D
        )),
        "(a + b):m()"
    );
}

#[test]
fn call_sugar() {
    assert_eq!(
        expr_src(Expr::call(
            name("f"),
            Args::Table(Box::new(Expr::table(vec![Field::pos(int(1))], D))),
            D
        )),
        "f{1}"
    );
    assert_eq!(
        expr_src(Expr::call(name("f"), Args::Str("hi".into()), D)),
        "f\"hi\""
    );
}

// ---------------------------------------------------------------------------
// 字面量
// ---------------------------------------------------------------------------

#[test]
fn string_escaping() {
    assert_eq!(
        expr_src(Expr::string("a\"b\nc\\d", D)),
        "\"a\\\"b\\nc\\\\d\""
    );
    // 三位十进制，避免 "\0" .. "1" 变成 \01
    assert_eq!(expr_src(Expr::string("\0", D)), "\"\\000\"");
    assert_eq!(expr_src(Expr::string("中文", D)), "\"中文\"");
}

#[test]
fn numbers() {
    assert_eq!(expr_src(int(42)), "42");
    assert_eq!(expr_src(Expr::raw_number("0xff", D)), "0xff");
    assert_eq!(expr_src(Expr::float(1.0, D)), "1.0");
    assert_eq!(expr_src(Expr::float(1.5, D)), "1.5");
}

// ---------------------------------------------------------------------------
// return 位置
// ---------------------------------------------------------------------------

#[test]
fn return_not_last_gets_wrapped() {
    let prog = Block::new(
        vec![
            Stmt::ret(vec![int(1)], sp(0, 8)),
            Stmt::call(Expr::call(name("print"), Args::empty(), D), sp(9, 17)),
        ],
        D,
    );
    assert_eq!(prog.to_lua().code, "do\n    return 1\nend\nprint()\n");
}

// ---------------------------------------------------------------------------
// 映射表
// ---------------------------------------------------------------------------

#[test]
fn mapping_points_at_innermost_node() {
    let block_span = sp(0, 40);
    let stmt_span = sp(0, 18);
    let name_span = sp(6, 7);
    let value_span = sp(10, 15);

    let prog = Block::new(
        vec![Stmt::local(
            vec![LocalName::plain(Name::new("x", name_span))],
            vec![Expr::int(12345, value_span)],
            stmt_span,
        )],
        block_span,
    );

    let out = prog.to_lua();
    assert_eq!(out.code, "local x = 12345\n");
    assert_eq!(out.map.len(), 4, "block / stmt / name / value 各一条");

    // "local x = 12345"：x 在第 7 列，值是第 11 列
    assert_eq!(out.map.lookup(1, 7), Some(name_span));
    assert_eq!(out.map.lookup(1, 11), Some(value_span));
    assert_eq!(out.map.lookup(1, 1), Some(stmt_span));
    assert_eq!(out.map.lookup(1, 16), None, "行尾之后不覆盖");
    assert_eq!(out.map.lookup(99, 1), None);
}

#[test]
fn mapping_json_has_source_lines() {
    let prog = Block::new(
        vec![Stmt::local(
            vec![LocalName::plain(Name::new("x", sp(6, 7)))],
            vec![Expr::int(12345, sp(10, 15))],
            sp(0, 18),
        )],
        sp(0, 18),
    );
    let out = prog.to_lua();
    // "local x = 12345;" 里 x 在第 7 个字符，值是第 11 个
    let json = out.map_json("local x = 12345;");
    assert!(
        json.starts_with("{\"version\":2,\"file\":null,\"segments\":["),
        "{}",
        json
    );
    assert!(json.contains("\"sl\":1,\"sc\":7"), "{}", json);
    assert!(json.contains("\"gc\":11"), "{}", json);
}

// ---------------------------------------------------------------------------
// 真机跑一遍（本机没有 luajit 就跳过）
// ---------------------------------------------------------------------------

#[test]
fn generated_lua_executes() {
    let print_ok = Stmt::call(
        Expr::call(
            name("print"),
            Args::list(vec![Expr::string("ok", D), name("sum")]),
            D,
        ),
        D,
    );

    let prog = Block::new(
        vec![
            Stmt::local(
                vec![LocalName::plain(nm("t"))],
                vec![Expr::table(
                    (1..=4).map(|i| Field::pos(int(i))).collect(),
                    D,
                )],
                D,
            ),
            Stmt::local(vec![LocalName::plain(nm("sum"))], vec![int(0)], D),
            Stmt::new(
                StmtKind::GenericFor {
                    names: vec![nm("i"), nm("v")],
                    exprs: vec![Expr::call(name("ipairs"), Args::list(vec![name("t")]), D)],
                    body: Block::new(
                        vec![Stmt::assign(
                            vec![name("sum")],
                            vec![bin(BinOp::Add, name("sum"), name("v"))],
                            D,
                        )],
                        D,
                    ),
                },
                D,
            ),
            Stmt::new(
                StmtKind::If {
                    arms: vec![Arm {
                        cond: bin(BinOp::Eq, name("sum"), int(10)),
                        body: Block::new(vec![print_ok], D),
                        span: D,
                    }],
                    else_block: None,
                },
                D,
            ),
        ],
        D,
    );

    let code = prog.to_lua().code;
    let res = std::process::Command::new("luajit")
        .arg("-e")
        .arg(&code)
        .output();

    let res = match res {
        Ok(r) => r,
        Err(_) => {
            eprintln!("跳过：没找到 luajit\n{}", code);
            return;
        }
    };

    assert!(
        res.status.success(),
        "生成的 Lua 跑挂了：\n{}\n--- stderr ---\n{}",
        code,
        String::from_utf8_lossy(&res.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&res.stdout).trim(), "ok\t10");
}

/// `_SunArray` 是**编译期常量**：`build.rs` 把 `runtime/array.lua` 压成一行写进
/// `OUT_DIR`，`emit.rs` 用 `include!` 引进来。运行时只剩一次 `push_str`。
///
/// 这里守住三件事：常量与源码压行结果逐字节一致（防漏行、防 `OUT_DIR` 过期）、
/// 没有换行（只占生成代码第 1 行）、没有注释（注入段是给机器看的）。
#[test]
fn array_prelude_is_a_compile_time_one_liner() {
    let prelude = emit::ARRAY_PRELUDE;
    let src = include_str!("runtime/array.lua");

    let joined = src
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    assert_eq!(prelude, joined, "编译期常量与 array.lua 不同步");

    assert!(!prelude.contains('\n'), "注入段必须是一行");
    assert!(!prelude.contains("--"), "注入段不该带 Lua 注释");
    assert!(
        prelude.starts_with("if _G._SunArray==nil then"),
        "{}",
        prelude
    );
    assert!(
        prelude.ends_with("end"),
        "…{}",
        &prelude[prelude.len() - 12..]
    );
    // 296 行源码压进 ~9KB 的一行，行数没变少就说明真的没丢内容
    assert!(src.lines().count() >= 290, "{}", src.lines().count());
}

/// 同样的规矩适用于 `_SunIsof` 与 `_SunEnum`：编译期常量、压成一行、不带注释。
#[test]
fn isof_and_enum_preludes_are_compile_time_one_liners() {
    for (prelude, src, head) in [
        (
            emit::ISOF_PRELUDE,
            include_str!("runtime/isof.lua"),
            "if _G._SunIsof==nil then",
        ),
        (
            emit::ENUM_PRELUDE,
            include_str!("runtime/enum.lua"),
            "if _G._SunEnum==nil then",
        ),
    ] {
        let joined = src
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        assert_eq!(prelude, joined, "编译期常量与源码不同步");
        assert!(!prelude.contains('\n'), "注入段必须是一行");
        assert!(!prelude.contains("--"), "注入段不该带 Lua 注释");
        assert!(prelude.starts_with(head), "{}", prelude);
        assert!(
            prelude.ends_with("end"),
            "…{}",
            &prelude[prelude.len() - 12..]
        );
    }
}
