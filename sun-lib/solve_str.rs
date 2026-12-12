//! 本模块由AI负责

use super::ast::*;

/// 短字符串（`"…"` / `'…'`）**内容**的解码：把转义序列还原成真实字符。
///
/// 入参已经去掉定界引号，所以 `\'` 和 `\"` 都得处理——调用方不必告诉这里
/// 原来用的是哪种引号。解码是单趟扫描，`\\` 优先配对，`"\\n"` 不会被误读成换行。
pub fn solve_str(s: &str) -> Expr {
    Expr::String(unescape(s))
}

/// 原始字符串（`raw "…"` / `raw '…'`）**内容**的解码。
///
/// 原串不认转义：反斜杠就是反斜杠。唯一的例外是**定界引号本身**——
/// 词法器的 `"([^"\\]|\\[\S\s])*"` 不允许内容里出现裸引号，`\"`（或 `\'`）是
/// 唯一写进引号的办法，所以这一个序列要还原，其余原样保留。
///
/// 因为要区分 `\"` 和 `\'`，这里必须知道定界符，参数 `quote` 就是它。
/// （`raw` 是**独立的 token**，不会混进 `s` 里，所以这里不用管它。）
pub fn solve_r_str(s: &str, quote: char) -> Expr {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' && chars.peek() == Some(&quote) {
            chars.next();
            out.push(quote);
        } else {
            out.push(c);
        }
    }
    Expr::String(out)
}

/// 剥掉定界符。`prefix` 是前缀长度（`"` / `'` 是 1 字节），尾部引号固定 1 字节。
///
/// 原始字符串的 `raw` 是独立 token，不在内容里；模板的四种 token 也都是
/// 「1 字节前缀 + 文本 + 1 字节后缀」（见 [`solve_tmpl`]），所以传 `1` 永远是对的。
///
/// 用 `get` 而不是直接索引：词法器不会给出畸形 token，但这里没必要为它 panic。
pub fn inner(s: &str, prefix: usize) -> &str {
    s.get(prefix..s.len().saturating_sub(1)).unwrap_or("")
}

// ---------------------------------------------------------------------------
// 模板字符串（`` `…` `` + `$…$` 插值）
// ---------------------------------------------------------------------------

/// 模板一个文本段的**内容**：剥掉两端各一个定界符，再按转义规则解码。
///
/// 模板被 `$ … $` 切成若干文本段，词法器把每一段单独做成一个 token，定界符
/// 绑在 token 两端。因为插值两边的引号都是 `$`，四种 token 的剥法**完全一样**
/// （前后各 1 字节）：
///
/// | token | 形状 |
/// |---|---|
/// | `TMPL` | `` `text` `` |
/// | `TMPL_BEGIN` | `` `text$ `` |
/// | `TMPL_MIDDLE` | `$text$` |
/// | `TMPL_END` | `$text`` ` `` |
///
/// 为什么文本段 token 的前缀必须用 `$` 而不是 `}`：LALRPOP 的内置 lexer 只做
/// **最长匹配**，而 `}` 在普通代码里到处都是（函数体、表、if 块）。以 `}` 开头
/// 的 token 会把「代码里的 `}` + 其后任意文本 + 某个反引号」整段吃成一个 token，
/// 于是文件里只要先出现过一个 `}`，后面的模板全部报错。`$` 不是 Sun 的 token，
/// 正常代码里根本不出现——这些 token 只可能从模板内部被触发。
///
/// 转义集是短字符串那一套（`\n`、`\xXX`、`\u{…}`、`\ddd`、`\z`…），另加两个
/// 模板专用的：
///
/// * `` \` `` → `` ` ``：文本里的反引号（否则会提前结束模板）；
/// * `\$` → `$`：文本里的 `$`（否则会被当成插值边界）。
///
/// 文本里的 `}` 不用转义（它不再是定界符）；真写了 `\}` 会按未知转义原样保留。
/// 不识别的转义（`\q`）也原样保留，和 [`solve_str`] 一致。
pub fn solve_tmpl(s: &str) -> String {
    unescape_tmpl(strip_tmpl(s))
}

/// 原始模板段的内容：剥掉定界符，**不做普通转义**。
///
/// `\n` 就是反斜杠加 `n`，`\\` 就是两个反斜杠（和 [`solve_r_str`] 一致：原始串里
/// 反斜杠不参与转义）。只有下面两个要还原，因为它们参与词法分组，不还原的话
/// 文本里根本写不出这些字符：
///
/// * `` \` `` → `` ` ``：否则会提前结束模板；
/// * `\$` → `$`：否则会被当成插值边界。
///
/// 单个 `\` 直接写就行（后面跟的不是 `$` / `` ` `` 时原样保留），所以「`\\` 还原成
/// 一个反斜杠」这条规则并不需要——有它反而让 `raw "a\\b"` 和 `` raw `a\\b` `` 给出
/// 不同的值。
pub fn solve_r_tmpl(s: &str) -> String {
    raw_tmpl(strip_tmpl(s))
}

/// 同 [`solve_tmpl`]，但直接包成带 span 的 `StringNode`。
///
/// span 会往内收 1 字节，让节点的位置正好落在**内容**上（报错/高亮不会框住
/// 反引号和 `$`）。语法侧现在用 `Node<T>` 包整个 token（span 含定界符），
/// 想要内容跨度就换成本函数——所以留着，不当死代码。
#[allow(dead_code)] // 语法侧目前用 Node<T> 包整 token，见上
pub fn solve_tmpl_node(s: &str, span: (usize, usize)) -> StringNode {
    StringNode {
        node: solve_tmpl(s),
        span: (span.0 + 1, span.1.saturating_sub(1)),
    }
}

/// 同 [`solve_r_tmpl`]，带 span 的版本。
#[allow(dead_code)] // 语法侧目前用 Node<T> 包整 token，见 [`solve_tmpl_node`]
pub fn solve_r_tmpl_node(s: &str, span: (usize, usize)) -> StringNode {
    StringNode {
        node: solve_r_tmpl(s),
        span: (span.0 + 1, span.1.saturating_sub(1)),
    }
}

/// 剥掉模板段两端的定界符，留下纯文本（还没解码）。
///
/// 四种 token 都是「1 字节前缀 + 文本 + 1 字节后缀」，所以就是 [`inner`]。
fn strip_tmpl(s: &str) -> &str {
    inner(s, 1)
}

/// 模板文本的解码：短字符串的转义集 + `` \` ``、`\$`。
fn unescape_tmpl(s: &str) -> String {
    unescape_with(s, "`$")
}

/// 原始模板文本：只还原 `` \` `` 和 `\$`，其余原样（`\\` 也是两个反斜杠）。
fn raw_tmpl(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.peek().copied() {
            // 定界符相关：必须还原，否则文本里写不出这两个字符
            Some(next) if matches!(next, '`' | '$') => {
                chars.next();
                out.push(next);
            }
            // 其余 `\x` 两个字符都留着（原始模板不认转义）
            Some(next) => {
                chars.next();
                out.push('\\');
                out.push(next);
            }
            None => out.push('\\'),
        }
    }
    out
}

/// 短字符串的单趟反转义（Lua 5.4 的转义集）。
///
/// 认：`\a \b \f \n \r \t \v \\ \" \'`、`\ddd`（最多三位十进制，≤255）、
/// `\xXX`（两位十六进制）、`\u{XXX}`（一到八位十六进制）、`\z`（吞掉后续空白）、
/// `\` + 换行（续行，得到一个换行符；词法器目前不让字符串里出现裸换行，
/// 这条分支是留给以后放开多行短字符串的）。
///
/// 不认的序列（`\q`、`\999`、`\x4`、坏掉的 `\u{…}`、末尾孤立反斜杠）**原样保留**，
/// 因为这两个函数拿不到错误通道（`-> Expr`），宁可在生成时看得见
/// `"\q"` 也不静默改值。要报错得把签名改成 `Result` 并让语法侧走 `=>?`。
fn unescape(s: &str) -> String {
    unescape_with(s, "")
}

/// 反转义的实体。`extra` 是「按普通转义之外还要认的字符」：模板片段传
/// `` `$} ``，短字符串传空串——这样 `"\$"` 在短字符串里仍然保留成 `\$`，
/// 不会因为模板的规则被悄悄改掉。
fn unescape_with(s: &str, extra: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        let ch = match s[i..].chars().next() {
            Some(c) => c,
            None => break,
        };
        if ch != '\\' {
            out.push(ch);
            i += ch.len_utf8();
            continue;
        }

        // 反斜杠是 ASCII，`i + 1` 一定是字符边界。
        let rest = &s[i + 1..];
        let Some(next) = rest.chars().next() else {
            out.push('\\');
            break;
        };

        match next {
            'a' => {
                out.push('\u{7}');
                i += 2;
            }
            'b' => {
                out.push('\u{8}');
                i += 2;
            }
            'f' => {
                out.push('\u{c}');
                i += 2;
            }
            'n' => {
                out.push('\n');
                i += 2;
            }
            'r' => {
                out.push('\r');
                i += 2;
            }
            't' => {
                out.push('\t');
                i += 2;
            }
            'v' => {
                out.push('\u{b}');
                i += 2;
            }
            '\\' => {
                out.push('\\');
                i += 2;
            }
            '"' => {
                out.push('"');
                i += 2;
            }
            '\'' => {
                out.push('\'');
                i += 2;
            }
            // 续行：反斜杠 + 换行 = 一个换行符（CRLF 算一个）
            '\n' => {
                out.push('\n');
                i += 2;
            }
            '\r' => {
                out.push('\n');
                i += if rest[1..].starts_with('\n') { 3 } else { 2 };
            }
            // `\z` 吞掉后续所有空白（只认 ASCII 空白，和 Lua 一致）
            'z' => {
                let tail = &rest[1..];
                let skipped = tail.len()
                    - tail
                        .trim_start_matches(|c: char| c.is_ascii_whitespace())
                        .len();
                i += 2 + skipped;
            }
            'x' => match hex(&rest[1..], 2) {
                Some((value, used)) => {
                    push_byte(&mut out, value);
                    i += 2 + used;
                }
                None => {
                    out.push('\\');
                    out.push('x');
                    i += 2;
                }
            },
            'u' if rest[1..].starts_with('{') => match unicode_escape(&rest[1..]) {
                Some((ch, used)) => {
                    out.push(ch);
                    i += 2 + used;
                }
                None => {
                    out.push('\\');
                    out.push('u');
                    i += 2;
                }
            },
            d if d.is_ascii_digit() => {
                let digits: String = rest
                    .chars()
                    .take(3)
                    .take_while(|c| c.is_ascii_digit())
                    .collect();
                match digits.parse::<u32>() {
                    Ok(value) if value <= 255 => {
                        push_byte(&mut out, value);
                        i += 1 + digits.len();
                    }
                    // `\999` 之类超范围：只吃掉反斜杠，数字留作普通字符
                    _ => {
                        out.push('\\');
                        i += 1;
                    }
                }
            }
            // 模板片段额外认的定界符转义：`` \` ``、`\$`、`\}`
            c if extra.contains(c) => {
                out.push(c);
                i += 1 + c.len_utf8();
            }
            // 未知转义原样保留（反斜杠 + 字符）
            other => {
                out.push('\\');
                out.push(other);
                i += 1 + other.len_utf8();
            }
        }
    }
    out
}

/// 从 `s` 开头取恰好 `n` 位十六进制；不够或夹杂非十六进制字符就返回 `None`。
fn hex(s: &str, n: usize) -> Option<(u32, usize)> {
    let mut value = 0u32;
    let mut used = 0usize;
    for c in s.chars().take(n) {
        value = value * 16 + c.to_digit(16)?;
        used += 1;
    }
    (used == n).then_some((value, used))
}

/// `{XXX}`（含花括号）形式的 Unicode 转义。返回 (字符, 消耗字节数)。
///
/// 代理区 / 超过 `U+10FFFF` 的码点在 Rust 里没有对应 `char`，按非法处理。
fn unicode_escape(s: &str) -> Option<(char, usize)> {
    let body = s.strip_prefix('{')?;
    let close = body.find('}')?;
    let digits = &body[..close];
    if digits.is_empty() || digits.len() > 8 {
        return None;
    }
    if !digits.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let value = u32::from_str_radix(digits, 16).ok()?;
    char::from_u32(value).map(|ch| (ch, close + 2))
}

/// `\ddd` / `\xXX` 解出来的字节按 Latin-1 映射成字符（`\255` → `U+00FF`）。
///
/// 注意：`Expr::String` 存的是 UTF-8 文本，`\x80` 以上的字节还原后再生成 Lua
/// 会变成两字节 UTF-8，跟原始字节串不完全等价——目前只当文本用，二进制字面量
/// 以后要么另开 `Expr::Bytes`，要么让发射器把 `U+0080..=U+00FF` 送成 `\xNN`。
fn push_byte(out: &mut String, byte: u32) {
    out.push(char::from_u32(byte).unwrap_or('\u{fffd}'));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 走完整条词法/语法路径，取出 `let x = <literal>;` 解出来的字符串值。
    fn value_of(literal: &str) -> String {
        let src = format!("let x = {};", literal);
        let block = parse(&src).unwrap_or_else(|e| panic!("`{}` 解析失败: {:?}", literal, e));
        for top in &block.node {
            if let Top::Let {
                values: Some(values),
                ..
            } = &top.node
            {
                for v in values {
                    if let Expr::String(s) = &v.node {
                        return s.clone();
                    }
                }
            }
        }
        panic!("没找到字符串值");
    }

    #[test]
    fn short_string_escapes() {
        assert_eq!(value_of(r#""hi""#), "hi");
        assert_eq!(value_of(r"'hi'"), "hi");
        assert_eq!(value_of(r#""a\nb""#), "a\nb");
        assert_eq!(value_of(r#""a\tb\r""#), "a\tb\r");
        assert_eq!(value_of(r#""a\\b""#), "a\\b");
        assert_eq!(value_of(r#""a\"b""#), "a\"b");
        assert_eq!(value_of(r"'it\'s'"), "it's");
    }

    #[test]
    fn numeric_and_unicode_escapes() {
        assert_eq!(value_of(r#""\65\66\67""#), "ABC");
        // 三位十进制必须整体吃掉，`\065` 是 `A`，不是 `\0` + `65`
        assert_eq!(value_of(r#""\065""#), "A");
        assert_eq!(value_of(r#""\x41\x42""#), "AB");
        assert_eq!(value_of(r#""\u{4F60}\u{597D}""#), "你好");
    }

    #[test]
    fn z_escape_skips_whitespace() {
        assert_eq!(value_of("\"a\\z  \n\t b\""), "ab");
    }

    #[test]
    fn raw_strings_keep_backslashes() {
        // 原始字符串用 `raw` 前缀：`raw "…"` / `raw '…'`
        assert_eq!(value_of(r#"raw "a\nb""#), r"a\nb");
        assert_eq!(value_of(r#"raw 'a\tb'"#), r"a\tb");
        // 只有定界引号能被还原，另一种引号的 `\` 属于字面量
        assert_eq!(value_of(r#"raw "a\"b""#), "a\"b");
        assert_eq!(value_of(r#"raw 'a\'b'"#), "a'b");
        assert_eq!(value_of(r#"raw 'a\"b'"#), r#"a\"b"#);
    }

    #[test]
    fn malformed_escapes_are_kept_verbatim() {
        assert_eq!(value_of(r#""\q""#), r"\q");
        assert_eq!(value_of(r#""\999""#), r"\999");
        assert_eq!(value_of(r#""\x4""#), r"\x4");
        assert_eq!(value_of(r#""\u{}""#), r"\u{}");
        assert_eq!(value_of(r#""\u{110000}""#), r"\u{110000}");
    }

    #[test]
    fn empty_strings() {
        assert_eq!(value_of(r#""""#), "");
        assert_eq!(value_of("''"), "");
        assert_eq!(value_of("raw \"\""), "");
        assert_eq!(value_of("raw ''"), "");
    }

    // -----------------------------------------------------------------------
    // 模板字符串
    // -----------------------------------------------------------------------

    /// 四种 token 都是「1 字节前缀 + 文本 + 1 字节后缀」，剥法一致。
    #[test]
    fn tmpl_segments_strip_one_byte_each_side() {
        assert_eq!(solve_tmpl("`abc`"), "abc");
        assert_eq!(solve_tmpl("`abc$"), "abc");
        assert_eq!(solve_tmpl("$abc$"), "abc");
        assert_eq!(solve_tmpl("$abc`"), "abc");

        // 空文本
        assert_eq!(solve_tmpl("``"), "");
        assert_eq!(solve_tmpl("`$"), "");
        assert_eq!(solve_tmpl("$$"), "");
        assert_eq!(solve_tmpl("$`"), "");
    }

    /// 非原始模板：短字符串的转义集照用，另认 `` \` ``、`\$`；`}` 不再是定界符。
    #[test]
    fn tmpl_unescapes_lua_set_and_delimiters() {
        assert_eq!(solve_tmpl(r"`a\nb$"), "a\nb");
        assert_eq!(solve_tmpl(r"`\65\x41$"), "AA");
        assert_eq!(solve_tmpl(r"`\u{4F60}$"), "你");
        // 模板专用两个
        assert_eq!(solve_tmpl(r"`a\`b$"), "a`b");
        // `\$` 是文本里的 `$`，`${…}` 这种写法现在只是文本
        assert_eq!(solve_tmpl(r"`\${x}`"), "${x}");
        // `}` 随便写，不用转义
        assert_eq!(solve_tmpl("`a}b$"), "a}b");
        // 但 `\}` 已经不在转义集里了，按未知转义原样保留
        assert_eq!(solve_tmpl(r"`a\}b$"), r"a\}b");
        // `\\` 先配对，后面的 `n` 不会被当转义
        assert_eq!(solve_tmpl(r"`a\\nb$"), r"a\nb");
        // 不认识的照旧原样
        assert_eq!(solve_tmpl(r"`a\qb$"), r"a\qb");
        // 裸换行保留（模板可以跨行）
        assert_eq!(solve_tmpl("`a\nb$"), "a\nb");
    }

    /// 原始模板：普通转义不还原，但定界符相关的两个必须还原。
    #[test]
    fn raw_tmpl_keeps_escapes_but_strips_delimiters() {
        assert_eq!(solve_r_tmpl(r"`a\nb$"), r"a\nb");
        assert_eq!(solve_r_tmpl(r"`\u{4F60}$"), r"\u{4F60}");
        assert_eq!(solve_r_tmpl(r"`a\`b$"), "a`b");
        assert_eq!(solve_r_tmpl(r"`a\$b$"), "a$b");
        // `\\` 是两个反斜杠（和 raw 串一致，不再「还原成一个」）
        assert_eq!(solve_r_tmpl(r"`a\\b$"), r"a\\b");
        // 单个反斜杠后面跟普通字符时原样保留，所以「一个 `\`」写成 `\` 就够了
        assert_eq!(solve_r_tmpl(r"`a\b$"), r"a\b");
        // `}` 本来就不用转义
        assert_eq!(solve_r_tmpl("$a}b$"), "a}b");
    }

    /// span 收进内容边界：前后各让 1 字节。
    #[test]
    fn tmpl_node_spans_cover_content_only() {
        let begin = solve_tmpl_node("`abc$", (10, 15));
        assert_eq!(begin.node, "abc");
        assert_eq!(begin.span, (11, 14));

        let whole = solve_r_tmpl_node("`abc`", (0, 5));
        assert_eq!(whole.node, "abc");
        assert_eq!(whole.span, (1, 4));
    }

    /// 模板额外的转义不会污染短字符串：`"\$"` / `"\}"` 仍然原样保留。
    #[test]
    fn template_escapes_do_not_leak_into_short_strings() {
        assert_eq!(value_of(r#""\$""#), r"\$");
        assert_eq!(value_of(r#""\}""#), r"\}");
    }
}
