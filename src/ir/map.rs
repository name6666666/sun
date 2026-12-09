//! 映射表：Lua 源码位置 → Sun 源文件 span。
//!
//! 每生成一个节点就落一条 [`Seg`]，记录「Sun 的字节区间」和「Lua 里的行列区间」。
//! 查询时取**包含该位置且 span 最短**的那条，也就是最内层节点——这样在
//! `local x = a + b` 的 `a` 上查，拿到的就是 `a` 而不是整条语句。

use super::Span;

/// 一条映射：Sun 的 `[start, end)` 对应 Lua 的 `[lua_start, lua_end)`。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Seg {
    pub sun: Span,
    /// 1 基 `(行, 列)`，列按字符计。
    pub lua_start: (u32, u32),
    /// 右开区间。
    pub lua_end: (u32, u32),
}

impl Seg {
    pub fn contains_lua(&self, line: u32, col: u32) -> bool {
        let p = (line, col);
        p >= self.lua_start && p < self.lua_end
    }

    /// Lua 侧覆盖的行数（报错定位时，跨行节点更有用）。
    pub fn lua_lines(&self) -> u32 {
        self.lua_end.0.saturating_sub(self.lua_start.0) + 1
    }
}

#[derive(Clone, Debug, Default)]
pub struct Mapping {
    segs: Vec<Seg>,
    /// Sun 源文件路径（登记 `_sun[source].path` 时也用它，JSON 里也带上）
    file: Option<String>,
}

impl Mapping {
    pub(crate) fn from_segs(segs: Vec<Seg>) -> Self {
        Mapping { segs, file: None }
    }

    pub fn segs(&self) -> &[Seg] {
        &self.segs
    }

    /// Sun 源文件路径（没登记就是 `None`）。
    pub fn file(&self) -> Option<&str> {
        self.file.as_deref()
    }

    pub(crate) fn set_file(&mut self, file: &str) {
        self.file = Some(file.to_string());
    }

    /// 整体下移若干行：往代码前面插东西之后，Lua 侧的行号全变了。
    pub(crate) fn shift_lines(&mut self, delta: u32) {
        for seg in &mut self.segs {
            seg.lua_start.0 += delta;
            seg.lua_end.0 += delta;
        }
    }

    pub fn len(&self) -> usize {
        self.segs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.segs.is_empty()
    }

    /// 找出覆盖这个 Lua 位置的最内层节点。
    pub fn lookup(&self, line: u32, col: u32) -> Option<Span> {
        self.lookup_seg(line, col).map(|s| s.sun)
    }

    pub fn lookup_seg(&self, line: u32, col: u32) -> Option<&Seg> {
        let mut best: Option<&Seg> = None;
        for seg in &self.segs {
            if !seg.contains_lua(line, col) {
                continue;
            }
            match best {
                None => best = Some(seg),
                Some(b) if seg.sun.len() < b.sun.len() => best = Some(seg),
                _ => {}
            }
        }
        best
    }

    /// 反向查：Sun 里某个字节被生成到了哪里（多对多，返回全部）。
    pub fn lookup_sun(&self, byte: u32) -> impl Iterator<Item = &Seg> {
        self.segs.iter().filter(move |s| s.sun.contains(byte))
    }

    /// 纯字节区间版本（不需要源码）。
    ///
    /// `sb/eb` = Sun 字节，`gl/gc` = Lua 起始行列，`gel/gec` = Lua 结束行列。
    pub fn to_json(&self) -> String {
        let mut out = self.json_head();
        out.push_str(",\"segments\":[");
        for (i, seg) in self.segs.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str(&format!(
                "{{\"sb\":{},\"eb\":{},\"gl\":{},\"gc\":{},\"gel\":{},\"gec\":{}}}",
                seg.sun.start,
                seg.sun.end,
                seg.lua_start.0,
                seg.lua_start.1,
                seg.lua_end.0,
                seg.lua_end.1
            ));
        }
        out.push_str("]}");
        out
    }

    /// 带上 Sun 的 1 基行列（`sl/sc/el/ec`），编辑器和报错用这个。
    pub fn to_json_with_source(&self, src: &SourceIndex<'_>) -> String {
        let mut out = self.json_head();
        out.push_str(",\"segments\":[");
        for (i, seg) in self.segs.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            let (sl, sc) = src.line_col(seg.sun.start);
            let (el, ec) = src.line_col(seg.sun.end);
            out.push_str(&format!(
                "{{\"sl\":{},\"sc\":{},\"el\":{},\"ec\":{},\"sb\":{},\"eb\":{},\
                 \"gl\":{},\"gc\":{},\"gel\":{},\"gec\":{}}}",
                sl,
                sc,
                el,
                ec,
                seg.sun.start,
                seg.sun.end,
                seg.lua_start.0,
                seg.lua_start.1,
                seg.lua_end.0,
                seg.lua_end.1
            ));
        }
        out.push_str("]}");
        out
    }

    fn json_head(&self) -> String {
        match &self.file {
            Some(file) => format!(
                "{{\"version\":2,\"file\":\"{}\"",
                json_escape(file)
            ),
            None => String::from("{\"version\":2,\"file\":null"),
        }
    }

    /// 注入到 Lua 里的紧凑行：`[gl, gc, gel, gec, sl, sc, el, ec]`。
    ///
    /// 只服务于 [`super::Output::inject_position_map`]：那边要把这些数字塞进
    /// 生成的 `_sun[source].transformLine`，所以不能带任何多余字段。
    pub fn to_rows(&self, src: &SourceIndex<'_>) -> Vec<[u32; 8]> {
        self.segs
            .iter()
            .map(|seg| {
                let (sl, sc) = src.line_col(seg.sun.start);
                let (el, ec) = src.line_col(seg.sun.end);
                [
                    seg.lua_start.0,
                    seg.lua_start.1,
                    seg.lua_end.0,
                    seg.lua_end.1,
                    sl,
                    sc,
                    el,
                    ec,
                ]
            })
            .collect()
    }
}

/// JSON 字符串转义（路径里有 `\` 和 `"`，Windows 上很常见）。
pub fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

/// 把字节偏移换成 1 基行列。IR 本身不需要源码，只有导出 JSON 时才用得上。
pub struct SourceIndex<'a> {
    src: &'a str,
    line_starts: Vec<usize>,
}

impl<'a> SourceIndex<'a> {
    pub fn new(src: &'a str) -> Self {
        let mut line_starts = vec![0];
        for (i, b) in src.bytes().enumerate() {
            if b == b'\n' {
                line_starts.push(i + 1);
            }
        }
        SourceIndex { src, line_starts }
    }

    /// `(行, 列)`，都是 1 基，列按字符数算（不是字节，方便和编辑器对齐）。
    pub fn line_col(&self, byte: u32) -> (u32, u32) {
        let mut byte = (byte as usize).min(self.src.len());
        // 落在多字节字符中间时往回收，避免切片 panic
        while byte > 0 && !self.src.is_char_boundary(byte) {
            byte -= 1;
        }
        let idx = match self.line_starts.binary_search(&byte) {
            Ok(i) => i,
            Err(i) => i.saturating_sub(1),
        };
        let start = self.line_starts[idx];
        let col = self.src[start..byte].chars().count() as u32 + 1;
        (idx as u32 + 1, col)
    }
}
