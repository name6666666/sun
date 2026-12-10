//! Lua 源码生成器。
//!
//! 一个 [`Emitter`] 同时干三件事：拼字符串、维护「当前行列」、在每个节点进出时
//! 落一条映射段。因为位置是**写的时候顺手算出来的**，所以映射表永远和代码一致，
//! 不存在「生成完再解析回来对不齐」的问题。
//!
//! 括号全部由 [`BinOp::prec`] / [`UNARY_PREC`] 推出来，IR 里不需要 `Paren` 节点，
//! 也不会出现 `((a))` 这种冗余括号。

use super::ast::*;
use super::map::{Mapping, Seg};
use super::Span;

/// 生成结果。
pub struct Output {
    pub code: String,
    pub map: Mapping,
}

impl Output {
    /// 带 Sun 行列的映射 JSON（`sl/sc/el/ec`）。
    pub fn map_json(&self, src: &str) -> String {
        self.map.to_json_with_source(&super::SourceIndex::new(src))
    }

    /// 在生成的 Lua **最前面**注入两段运行时支持：数组类 `_G._SunArray` 和行号映射
    /// 登记表 `_G._sun`。
    ///
    /// 两段都**压在第 1 行**。LÖVE / LuaJIT 装载一个 chunk 时按行号记账，注入占多少行
    /// 就把用户代码顶下去多少行；压成一行后用户代码永远从第 2 行开始，跑起来看到的
    /// 行号和源码基本对得上，注入量再大也不会改变这一点。
    ///
    /// `_SunArray` **无条件注入**（只要给了 `path`）：用它不只是数组字面量——跨文件传来
    /// 的数组、别的模块造出来的表都可能落到这里，少注入一次，别处拿到的就可能是没有
    /// 元方法的裸表。`_G._SunArray` 已存在时整段跳过，所以多处重复注入不会互相覆盖。
    ///
    /// `_sun` 是「Lua 侧 source → 条目」的全局表：条目里 `path` 是 Sun 源文件路径，
    /// `transformLine(lua_line)` 返回这个 Lua 行对应的 Sun 行号（查不到返回 `nil`）。
    /// 运行时栈回溯（`debug.traceback` / `xpcall`）和 Lua 5.1/LuaJIT 的
    /// `debug.getinfo(2, 'l')` 都只给行号、拿不到列，所以这里只做行号翻译。
    ///
    /// 键**原样用** `debug.getinfo(1, "S").source`（含 `@` 前缀，不剥不改），
    /// 这样 `_sun[debug.getinfo(n, "S").source]` 一定命中；同一个 Lua 状态里
    /// 装载多少个编译产物都不会互相覆盖，`_sun` 已存在就往里插，不存在才新建。
    ///
    /// 代价是第 1 行里的行号全是 1，所以映射表整体下移 1 行（`delta`），行号翻译照旧准确。
    ///
    /// `path` 为空表示不注入——内存里编译、只看代码时用。
    pub fn inject_position_map(mut self, src: &str, path: &str) -> Self {
        if path.is_empty() {
            return self;
        }
        let index = super::SourceIndex::new(src);
        let rows = self.map.to_rows(&index);

        // 注入内容整段占第 1 行，用户代码从第 2 行开始。
        const DELTA: u32 = 1;
        let mut prelude = oneline(&array_helper());
        prelude.push(' ');
        prelude.push_str(&position_helper(path, &rows, DELTA));

        self.map.shift_lines(DELTA);
        self.map.set_file(path);
        self.code.insert_str(0, &prelude);
        self
    }
}

/// 把一段 Lua 压成一行：逐行去空白、用一个空格连起来。
///
/// 只在**没有歧义**的代码上用。Lua 允许语句之间不写分隔符，唯一的坑是下一行以
/// `(`（续成调用）、`[`（续成索引）、`-`（续成减法）或字符串开头（续成 `f"…"`）——
/// 那时会被看成一条长表达式。注入段里没有这种行首，空格就够了。
///
/// 也**不能**改成行尾补 `;`：`if x then;` 里的裸分号是 Lua 5.2 才允许的空语句，
/// Lua 5.1 / LuaJIT 会报 `unexpected symbol near ';'`。
const fn oneline(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    for line in src.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(line);
    }
    out
}

/// 数组字面量（`[...]`）用的全局 `_SunArray` 类。
///
/// 下面这份是**给人读的**排版；真正注入到生成代码里之前会由 [`oneline`] 压成一整行，
/// 和 `_sun` 登记段一起占第 1 行。
///
/// 语义要点（和 `lower` 里数组字面量的生成对应）：
///
/// * 索引从 **0** 开始，长度单独记在实例的 `__sun_len` 上（Lua 的 `#` 只看
///   数组部分，对 0 基表不可靠——`#a` 在 Lua 5.4 走 `__len`，LuaJIT 忽略）；
/// * 只能通过 `push` / `insert` / `splice` 新增元素：`a[5] = v` 走 `__newindex`，
///   键是数字就报错；已存在的下标赋值是普通赋值，不触发 `__newindex`，所以能改；
/// * 非数字键（`a.name = v`）允许，方便挂附属字段；
/// * `_G._SunArray` 已经有值就整段跳过，不覆盖使用者自己的实现。
///
/// 实现约定（性能相关，改动前先读）：
///
/// * 所有系统函数（`rawset` / `type` / `error` / `select` / `setmetatable` /
///   `table.sort` / `table.concat` / `tostring`）在进入本段时一次性捕获成
///   **local upvalue**：方法体里不再做 `_G.xxx` 的表查找，也顺手隔掉用户的
///   同名局部变量；
/// * 方法内部**读用 `self[i]`、写用 `rawset`**。读不触发元方法，索引读是一条
///   `GETTABLE` 字节码，比 `rawget` 这个 C 函数调用快得多（关掉 JIT 的解释器
///   下实测约 2 倍）；写必须走 `rawset`，因为一旦键不存在就会撞上 `__newindex`
///   （`push` / `insert` / `splice` 正是这种情况）；
/// * `push` 有单参快速路径（最常见的 `a:push(v)` 只走一次 `select('#')`）；
/// * **构造新数组时先填表、再 `setmetatable`**（`slice` / `map` / `filter` /
///   `copy` / `splice` 的返回值），填表阶段是原生赋值，不经过元方法；
/// * `__index` 指向类表本身（而不是函数），JIT 能把方法查找收敛成一次表读。
fn array_helper() -> String {
    "\
if _G._SunArray==nil then
    local A={}
    local rawset,type,error,select,setmt,tsort,tconcat,tostring=_G.rawset,_G.type,_G.error,_G.select,_G.setmetatable,_G.table.sort,_G.table.concat,_G.tostring
    A.__index=A
    A.__sun_len=0
    local function next_index(t,i)
        i=i+1
        if i>=t.__sun_len then return nil end
        return i,t[i]
    end
    function A:push(...)
        local n=self.__sun_len
        local argc=select('#',...)
        if argc==1 then
            rawset(self,n,(...))
            self.__sun_len=n+1
        elseif argc>1 then
            for i=1,argc do
                rawset(self,n,(select(i,...)))
                n=n+1
            end
            self.__sun_len=n
        end
        return self.__sun_len
    end
    function A:pop()
        local n=self.__sun_len
        if n==0 then return nil end
        n=n-1
        local v=self[n]
        rawset(self,n,nil)
        self.__sun_len=n
        return v
    end
    function A:shift()
        local n=self.__sun_len
        if n==0 then return nil end
        local v=self[0]
        for i=1,n-1 do rawset(self,i-1,self[i]) end
        rawset(self,n-1,nil)
        self.__sun_len=n-1
        return v
    end
    function A:unshift(...)
        local n=self.__sun_len
        local argc=select('#',...)
        if argc==0 then return n end
        for i=n-1,0,-1 do rawset(self,i+argc,self[i]) end
        for i=1,argc do rawset(self,i-1,(select(i,...))) end
        self.__sun_len=n+argc
        return self.__sun_len
    end
    function A:insert(index,value)
        local n=self.__sun_len
        if index==nil then index=n end
        if index<0 then index=n+index end
        if index<0 then index=0 elseif index>n then index=n end
        for i=n-1,index,-1 do rawset(self,i+1,self[i]) end
        rawset(self,index,value)
        self.__sun_len=n+1
        return self
    end
    function A:remove(index)
        local n=self.__sun_len
        if n==0 then return nil end
        if index==nil then index=n-1 end
        if index<0 then index=n+index end
        if index<0 or index>=n then return nil end
        local v=self[index]
        for i=index+1,n-1 do rawset(self,i-1,self[i]) end
        rawset(self,n-1,nil)
        self.__sun_len=n-1
        return v
    end
    function A:splice(start,deleteCount,...)
        local n=self.__sun_len
        if start==nil then start=0 end
        if start<0 then start=n+start end
        if start<0 then start=0 elseif start>n then start=n end
        if deleteCount==nil then deleteCount=n-start end
        if deleteCount<0 then deleteCount=0 elseif start+deleteCount>n then deleteCount=n-start end
        local argc=select('#',...)
        local removed={__sun_len=deleteCount}
        for i=0,deleteCount-1 do removed[i]=self[start+i] end
        local d=argc-deleteCount
        if d>0 then
            for i=n-1,start+deleteCount,-1 do rawset(self,i+d,self[i]) end
        elseif d<0 then
            for i=start+deleteCount,n-1 do rawset(self,i+d,self[i]) end
            for i=n+d,n-1 do rawset(self,i,nil) end
        end
        for i=1,argc do rawset(self,start+i-1,(select(i,...))) end
        self.__sun_len=n+d
        return setmt(removed,A)
    end
    function A:slice(from,to)
        local n=self.__sun_len
        if from==nil then from=0 end
        if from<0 then from=n+from end
        if from<0 then from=0 elseif from>n then from=n end
        if to==nil then to=n end
        if to<0 then to=n+to end
        if to<from then to=from elseif to>n then to=n end
        local out={__sun_len=to-from}
        for i=from,to-1 do out[i-from]=self[i] end
        return setmt(out,A)
    end
    function A:concat(...)
        local n=self.__sun_len
        local out={}
        local m=0
        for i=0,n-1 do out[m]=self[i] m=m+1 end
        for k=1,select('#',...) do
            local o=(select(k,...))
            if type(o)=='table' then
                local ol=o.__sun_len
                if ol==nil then
                    for i=1,#o do out[m]=o[i] m=m+1 end
                else
                    for i=0,ol-1 do out[m]=o[i] m=m+1 end
                end
            elseif o~=nil then
                out[m]=o m=m+1
            end
        end
        out.__sun_len=m
        return setmt(out,A)
    end
    function A:append(...)
        local n=self.__sun_len
        for k=1,select('#',...) do
            local o=(select(k,...))
            if type(o)=='table' then
                local ol=o.__sun_len
                if ol==nil then
                    for i=1,#o do rawset(self,n,o[i]) n=n+1 end
                else
                    for i=0,ol-1 do rawset(self,n,o[i]) n=n+1 end
                end
            elseif o~=nil then
                rawset(self,n,o) n=n+1
            end
        end
        self.__sun_len=n
        return self
    end
    function A:join(sep)
        local n=self.__sun_len
        if n==0 then return '' end
        if sep==nil then sep=',' end
        local buf={}
        for i=0,n-1 do buf[i+1]=tostring(self[i]) end
        return tconcat(buf,sep)
    end
    function A:indexOf(value,from)
        local n=self.__sun_len
        if from==nil then from=0 end
        if from<0 then from=n+from end
        if from<0 then from=0 end
        for i=from,n-1 do if self[i]==value then return i end end
        return -1
    end
    function A:lastIndexOf(value,from)
        local n=self.__sun_len
        if from==nil then from=n-1 end
        if from<0 then from=n+from end
        if from>n-1 then from=n-1 end
        for i=from,0,-1 do if self[i]==value then return i end end
        return -1
    end
    function A:includes(value) return self:indexOf(value)>=0 end
    function A:reverse()
        local i,j=0,self.__sun_len-1
        while i<j do
            local v=self[i]
            rawset(self,i,self[j])
            rawset(self,j,v)
            i=i+1
            j=j-1
        end
        return self
    end
    function A:sort(cmp)
        local n=self.__sun_len
        if n<2 then return self end
        local t={}
        for i=0,n-1 do t[i+1]=self[i] end
        if cmp then tsort(t,cmp) else tsort(t) end
        for i=0,n-1 do rawset(self,i,t[i+1]) end
        return self
    end
    function A:map(fn)
        local n=self.__sun_len
        local out={__sun_len=n}
        for i=0,n-1 do out[i]=fn(self[i],i,self) end
        return setmt(out,A)
    end
    function A:filter(fn)
        local n=self.__sun_len
        local out={}
        local m=0
        for i=0,n-1 do
            local v=self[i]
            if fn(v,i,self) then out[m]=v m=m+1 end
        end
        out.__sun_len=m
        return setmt(out,A)
    end
    function A:reduce(fn,init)
        local n=self.__sun_len
        local acc=init
        local start=0
        if acc==nil then
            if n==0 then return nil end
            acc=self[0]
            start=1
        end
        for i=start,n-1 do acc=fn(acc,self[i],i,self) end
        return acc
    end
    function A:forEach(fn)
        local n=self.__sun_len
        for i=0,n-1 do fn(self[i],i,self) end
        return self
    end
    function A:find(fn)
        local n=self.__sun_len
        for i=0,n-1 do
            local v=self[i]
            if fn(v,i,self) then return v,i end
        end
        return nil,-1
    end
    function A:findIndex(fn)
        local n=self.__sun_len
        for i=0,n-1 do if fn(self[i],i,self) then return i end end
        return -1
    end
    function A:some(fn)
        local n=self.__sun_len
        for i=0,n-1 do if fn(self[i],i,self) then return true end end
        return false
    end
    function A:every(fn)
        local n=self.__sun_len
        for i=0,n-1 do if not fn(self[i],i,self) then return false end end
        return true
    end
    function A:fill(value,from,to)
        local n=self.__sun_len
        if from==nil then from=0 end
        if from<0 then from=n+from end
        if from<0 then from=0 end
        if to==nil then to=n end
        if to<0 then to=n+to end
        if to>n then to=n end
        for i=from,to-1 do rawset(self,i,value) end
        return self
    end
    function A:clear()
        local n=self.__sun_len
        for i=0,n-1 do rawset(self,i,nil) end
        self.__sun_len=0
        return self
    end
    function A:copy()
        local n=self.__sun_len
        local out={__sun_len=n}
        for i=0,n-1 do out[i]=self[i] end
        return setmt(out,A)
    end
    function A:first() return self[0] end
    function A:last()
        local n=self.__sun_len
        if n==0 then return nil end
        return self[n-1]
    end
    function A:isEmpty() return self.__sun_len==0 end
    function A:len() return self.__sun_len end
    function A:iter() return next_index,self,-1 end
    function A:toTable()
        local n=self.__sun_len
        local out={}
        for i=0,n-1 do out[i+1]=self[i] end
        return out
    end
    function A:__newindex(key,value)
        if type(key)=='number' then
            error('_SunArray: cannot add an element by index; use push() instead',2)
        end
        rawset(self,key,value)
    end
    function A:__tostring() return '_SunArray('..self.__sun_len..')' end
    A.__len=A.len
    _G._SunArray=A
end
"
    .to_string()
}


/// 生成注入到 Lua 的 `_sun` 登记代码（按 Lua 侧 source 索引，值是 `path` + `transformLine`）。
///
/// 整段**一行、无注释**：读生成结果时它就是噪音，注释更会让「第 1 行是什么」变得可疑；
/// 压成一行后，用户代码严格从第 2 行开始（`delta` = 1，但这里仍按实参算，不写死）。
///
/// 语句之间显式写 `;`：单行时靠换行分辨语句的机会没了，
/// 而 Lua 的 `a = b\n(f)()`、`return\nx` 这类歧义正是拿换行当分隔符的。
fn position_helper(path: &str, rows: &[[u32; 8]], delta: u32) -> String {
    let mut s = String::new();
    // 表按需新建：同一个 Lua 状态里多个编译产物共用一个 `_sun`。
    //
    // `end do` 之间**不能写分号**：`do ;` 里的裸 `;` 是 Lua 5.2 才允许的空语句，
    // Lua 5.1 / LuaJIT（LÖVE 里那个严格 5.1 模式）会报 `unexpected symbol near ';'`。
    s.push_str("if _G._sun==nil then _G._sun={} end do local function transformLine(line) local segs={");
    for r in rows {
        // 一行 8 个数：Lua 起止行列、Sun 起止行列……翻行只用到行，列留着给调试
        s.push_str(&format!(
            "{{{},{},{},{},{},{},{},{}}},",
            r[0] + delta,
            r[1],
            r[2] + delta,
            r[3],
            r[4],
            r[5],
            r[6],
            r[7]
        ));
    }
    // 只有行号可用（`xpcall` / `debug.getinfo` 都不给列），所以只按行区间
    // `[起行, 止行]` 判断是否命中。同一行上往往压着好几段，取「Lua 行数最少
    // （本行独占优先）→ Sun 行数最少 → 最靠左」，落到这条语句在 Sun 里的起始行。
    s.push_str("};local best,best_lua_lines,best_sun_lines,best_col;");
    s.push_str("for i=1,#segs do local s=segs[i];if line>=s[1] and line<=s[3] then ");
    s.push_str("local lua_lines=s[3]-s[1];local sun_lines=s[7]-s[5];local better;");
    s.push_str("if best==nil then better=true elseif lua_lines~=best_lua_lines then better=lua_lines<best_lua_lines ");
    s.push_str("elseif sun_lines~=best_sun_lines then better=sun_lines<best_sun_lines else better=s[2]<best_col end;");
    s.push_str("if better then best=s;best_lua_lines,best_sun_lines=lua_lines,sun_lines;best_col=s[2] end ");
    s.push_str("end end;if best==nil then return nil end;return best[5] end;");
    // debug 库被裁掉时静默跳过：这条路只给回溯用，不该让装载失败。
    // 走 `_G.debug`：用户可能声明了同名的局部 `debug`，裸写会拿到那个。
    s.push_str("local info=_G.debug and _G.debug.getinfo and _G.debug.getinfo(1,\"S\");local file=info and info.source;");
    s.push_str(&format!(
        // 键是 source 原文（`@a.lua` / `=(command line)` / `[string "..."]` 都照抄）
        "if file~=nil then _G._sun[file]={{path={},transformLine=transformLine}} end end\n",
        lua_str(path)
    ));
    s
}

/// Lua 短字符串字面量（只转义 `\` 和 `"`，路径里这两种最常见）。
fn lua_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// 一步到位：`Block` → Lua 源码 + 映射表。
pub fn generate(block: &Block) -> Output {
    Emitter::new().emit_program(block)
}

pub struct Emitter {
    out: String,
    indent: usize,
    indent_width: usize,
    line: u32,
    col: u32,
    segs: Vec<Seg>,
}

impl Default for Emitter {
    fn default() -> Self {
        Self::new()
    }
}

impl Emitter {
    pub fn new() -> Self {
        Emitter {
            out: String::new(),
            indent: 0,
            indent_width: 4,
            line: 1,
            col: 1,
            segs: Vec::new(),
        }
    }

    /// 缩进宽度，默认 4 空格。
    pub fn with_indent_width(mut self, n: usize) -> Self {
        self.indent_width = n;
        self
    }

    pub fn emit_program(mut self, block: &Block) -> Output {
        self.block(block);
        if !self.out.is_empty() && !self.out.ends_with('\n') {
            self.write("\n");
        }
        Output {
            code: self.out,
            map: Mapping::from_segs(self.segs),
        }
    }

    // -----------------------------------------------------------------
    // 光标 / 映射
    // -----------------------------------------------------------------

    fn write(&mut self, s: &str) {
        self.out.push_str(s);
        for ch in s.chars() {
            if ch == '\n' {
                self.line += 1;
                self.col = 1;
            } else {
                self.col += 1;
            }
        }
    }

    fn write_indent(&mut self) {
        debug_assert_eq!(self.col, 1, "write_indent 只能在行首调用");
        for _ in 0..self.indent * self.indent_width {
            self.out.push(' ');
            self.col += 1;
        }
    }

    /// 换行并把缩进 +1（`do` / `then` 之后用）。
    fn open(&mut self) {
        self.write("\n");
        self.indent += 1;
    }

    /// 缩进 -1 并回到行首（`end` 之前用）。
    fn close(&mut self) {
        self.indent -= 1;
        self.write_indent();
    }

    /// 包住一个节点：记录它占用的 Lua 区间，然后落一条映射。
    fn node<T>(&mut self, sp: Span, f: impl FnOnce(&mut Self) -> T) -> T {
        let start = (self.line, self.col);
        let v = f(self);
        let end = (self.line, self.col);
        if !sp.is_dummy() && start != end {
            self.push_seg(sp, start, end);
        }
        v
    }

    fn push_seg(&mut self, sun: Span, lua_start: (u32, u32), lua_end: (u32, u32)) {
        // 同一个节点重复记录（比如加了括号后内外两段完全一致）没必要
        if let Some(last) = self.segs.last() {
            if last.sun == sun && last.lua_start == lua_start && last.lua_end == lua_end {
                return;
            }
        }
        self.segs.push(Seg {
            sun,
            lua_start,
            lua_end,
        });
    }

    // -----------------------------------------------------------------
    // 语句
    // -----------------------------------------------------------------

    fn block(&mut self, b: &Block) {
        // 不直接用 node()：块的结束位置要停在最后一条语句的末尾，
        // 而不是它后面那个换行，否则行尾位置会被误判成落在块里。
        let start = (self.line, self.col);
        let last = b.stmts.len().saturating_sub(1);
        let mut end = start;
        for (i, s) in b.stmts.iter().enumerate() {
            end = self.stmt(s, i == last);
        }
        if !b.span.is_dummy() && start != end {
            self.push_seg(b.span, start, end);
        }
    }

    /// 生成一条语句，返回它内容的结束位置（不含尾随换行）。
    fn stmt(&mut self, s: &Stmt, is_last: bool) -> (u32, u32) {
        // Lua 只允许 return / break 是块的最后一条语句。Sun 里如果它写在中间
        // （比如 `if` 之后还有语句，或者循环体末尾要补 `continue` 标签），
        // 包一层 `do ... end` 就能合法化，语义不变（`break` 照样跳出外面那层循环）。
        if matches!(s.kind, StmtKind::Return(_) | StmtKind::Break) && !is_last {
            self.write_indent();
            self.write("do\n");
            self.indent += 1;
            self.stmt(s, true);
            self.indent -= 1;
            self.write_indent();
            self.write("end");
            let end = (self.line, self.col);
            self.write("\n");
            return end;
        }

        self.write_indent();
        self.node(s.span, |e| e.stmt_body(&s.kind));
        let end = (self.line, self.col);
        self.write("\n");
        end
    }

    fn stmt_body(&mut self, k: &StmtKind) {
        match k {
            StmtKind::Local { names, values } => {
                self.write("local ");
                for (i, n) in names.iter().enumerate() {
                    if i > 0 {
                        self.write(", ");
                    }
                    self.node(n.span, |e| {
                        e.node(n.name.span, |me| me.write(&n.name.text));
                        match n.attr {
                            Some(Attrib::Const) => e.write(" <const>"),
                            Some(Attrib::Close) => e.write(" <close>"),
                            None => {}
                        }
                    });
                }
                if !values.is_empty() {
                    self.write(" = ");
                    self.expr_list(values);
                }
            }

            StmtKind::Assign { targets, values } => {
                debug_assert!(targets.iter().all(Expr::is_assignable));
                self.expr_list(targets);
                self.write(" = ");
                self.expr_list(values);
            }

            StmtKind::Call(f) => {
                debug_assert!(matches!(
                    f.kind,
                    ExprKind::Call { .. } | ExprKind::Method { .. }
                ));
                self.expr_ctx(f, 0);
            }

            StmtKind::Do(b) => {
                self.write("do");
                self.open();
                self.block(b);
                self.close();
                self.write("end");
            }

            StmtKind::While { cond, body } => {
                self.write("while ");
                self.expr_ctx(cond, 0);
                self.write(" do");
                self.open();
                self.block(body);
                self.close();
                self.write("end");
            }

            StmtKind::Repeat { body, cond } => {
                self.write("repeat");
                self.open();
                self.block(body);
                self.close();
                self.write("until ");
                self.expr_ctx(cond, 0);
            }

            StmtKind::If { arms, else_block } => {
                if arms.is_empty() {
                    debug_assert!(false, "if 至少要有一个分支");
                    self.write("if false then");
                    self.open();
                    self.close();
                    self.write("end");
                    return;
                }
                for (i, arm) in arms.iter().enumerate() {
                    self.write(if i == 0 { "if " } else { "elseif " });
                    self.node(arm.span, |e| e.expr_ctx(&arm.cond, 0));
                    self.write(" then");
                    self.open();
                    self.block(&arm.body);
                    self.close();
                }
                if let Some(b) = else_block {
                    self.write("else");
                    self.open();
                    self.block(b);
                    self.close();
                }
                self.write("end");
            }

            StmtKind::NumericFor {
                var,
                start,
                limit,
                step,
                body,
            } => {
                self.write("for ");
                self.node(var.span, |e| e.write(&var.text));
                self.write(" = ");
                self.expr_ctx(start, 0);
                self.write(", ");
                self.expr_ctx(limit, 0);
                if let Some(s) = step {
                    self.write(", ");
                    self.expr_ctx(s, 0);
                }
                self.write(" do");
                self.open();
                self.block(body);
                self.close();
                self.write("end");
            }

            StmtKind::GenericFor {
                names,
                exprs,
                body,
            } => {
                self.write("for ");
                for (i, n) in names.iter().enumerate() {
                    if i > 0 {
                        self.write(", ");
                    }
                    self.node(n.span, |e| e.write(&n.text));
                }
                self.write(" in ");
                self.expr_list(exprs);
                self.write(" do");
                self.open();
                self.block(body);
                self.close();
                self.write("end");
            }

            StmtKind::FunctionDecl { name, body } => {
                self.write("function ");
                self.func_name(name);
                self.func_body(body);
            }

            StmtKind::LocalFunction { name, body } => {
                self.write("local function ");
                self.node(name.span, |e| e.write(&name.text));
                self.func_body(body);
            }

            StmtKind::Return(values) => {
                self.write("return");
                if !values.is_empty() {
                    self.write(" ");
                    self.expr_list(values);
                }
            }

            StmtKind::Break => self.write("break"),
            StmtKind::Goto(name) => {
                self.write("goto ");
                self.node(name.span, |e| e.write(&name.text));
            }
            StmtKind::Label(name) => {
                self.write("::");
                self.node(name.span, |e| e.write(&name.text));
                self.write("::");
            }
        }
    }

    fn func_name(&mut self, f: &FuncName) {
        self.node(f.span, |e| {
            e.node(f.base.span, |me| me.write(&f.base.text));
            for field in &f.fields {
                e.write(".");
                e.node(field.span, |me| me.write(&field.text));
            }
            if let Some(m) = &f.method {
                e.write(":");
                e.node(m.span, |me| me.write(&m.text));
            }
        });
    }

    fn func_body(&mut self, b: &FuncBody) {
        self.node(b.span, |e| {
            e.write("(");
            for (i, p) in b.params.iter().enumerate() {
                if i > 0 {
                    e.write(", ");
                }
                e.node(p.span, |me| me.write(&p.name.text));
            }
            if b.vararg {
                if !b.params.is_empty() {
                    e.write(", ");
                }
                e.write("...");
            }
            e.write(")");
            e.open();
            e.block(&b.body);
            e.close();
            e.write("end");
        });
    }

    // -----------------------------------------------------------------
    // 表达式
    // -----------------------------------------------------------------

    fn expr_list(&mut self, xs: &[Expr]) {
        for (i, x) in xs.iter().enumerate() {
            if i > 0 {
                self.write(", ");
            }
            self.expr_ctx(x, 0);
        }
    }

    /// 生成表达式，`min_prec` 是「父节点要求的最低优先级」，低于它就补括号。
    fn expr_ctx(&mut self, e: &Expr, min_prec: u8) {
        let paren = own_prec(e) < min_prec;
        if paren {
            self.write("(");
        }
        self.node(e.span, |me| me.expr_body(e));
        if paren {
            self.write(")");
        }
    }

    fn expr_body(&mut self, e: &Expr) {
        match &e.kind {
            ExprKind::Nil => self.write("nil"),
            ExprKind::True => self.write("true"),
            ExprKind::False => self.write("false"),
            ExprKind::Vararg => self.write("..."),
            ExprKind::Number(n) => {
                let s = number_to_lua(n);
                self.write(&s);
            }
            ExprKind::Str(s) => {
                let s = quote_str(s);
                self.write(&s);
            }
            ExprKind::Name(n) => self.write(n),

            ExprKind::Index { obj, key } => {
                self.prefix(obj);
                // key 是合法标识符且不是关键字时写 `a.b`，否则 `a["b"]`
                if let ExprKind::Str(s) = &key.kind {
                    if is_dot_key(s) {
                        self.write(".");
                        self.node(key.span, |me| me.write(s));
                        return;
                    }
                }
                self.write("[");
                self.expr_ctx(key, 0);
                self.write("]");
            }

            ExprKind::Call { func, args } => {
                self.prefix(func);
                self.args(args);
            }

            ExprKind::Method { obj, name, args } => {
                if is_dot_key(&name.text) {
                    self.prefix(obj);
                    self.write(":");
                    self.node(name.span, |me| me.write(&name.text));
                    self.args(args);
                } else {
                    // 关键字方法名写不出 `obj:end()`，退成 `obj["end"](obj, ...)`。
                    // 代价是 `obj` 会求值两次——Sun 里方法名是关键字本来就极罕见。
                    self.prefix(obj);
                    self.write("[");
                    self.node(name.span, |me| {
                        let s = quote_str(&name.text);
                        me.write(&s);
                    });
                    self.write("](");
                    self.expr_ctx(obj, 0);
                    if let Args::Paren(xs) = args {
                        if !xs.is_empty() {
                            self.write(", ");
                        }
                        self.expr_list(xs);
                    }
                    self.write(")");
                }
            }

            ExprKind::Bin { op, lhs, rhs } => {
                let p = op.prec();
                let right = op.right_assoc();
                self.expr_ctx(lhs, if right { p + 1 } else { p });
                self.write(" ");
                self.write(op.symbol());
                self.write(" ");
                self.expr_ctx(rhs, if right { p } else { p + 1 });
            }

            ExprKind::Un { op, expr } => {
                self.write(op.symbol());
                if matches!(op, UnOp::Not) {
                    self.write(" ");
                }
                // `-(-x)` 必须加括号，否则拼出 `--` 变成注释
                let min = if matches!(op, UnOp::Neg)
                    && matches!(expr.kind, ExprKind::Un { op: UnOp::Neg, .. })
                {
                    UNARY_PREC + 1
                } else {
                    UNARY_PREC
                };
                self.expr_ctx(expr, min);
            }

            ExprKind::Table(fields) => {
                if fields.is_empty() {
                    self.write("{}");
                } else {
                    self.write("{");
                    for (i, f) in fields.iter().enumerate() {
                        if i > 0 {
                            self.write(", ");
                        }
                        self.field(f);
                    }
                    self.write("}");
                }
            }

            ExprKind::Function(b) => {
                self.write("function");
                self.func_body(b);
            }

            // 括号是用户/降级层显式要求的，原样输出（自己已经带了，不再套一层）
            ExprKind::Paren(e) => {
                self.write("(");
                self.expr_ctx(e, 0);
                self.write(")");
            }
        }
    }

    /// 作为前缀表达式（`f(...)` 的 `f`、`a.b` 的 `a`）使用时的生成。
    /// 不是 `Name` / `Index` / `Call` / `Method` 的要加括号，否则 `a + b.c` 会拼错。
    fn prefix(&mut self, e: &Expr) {
        match &e.kind {
            ExprKind::Name(_) | ExprKind::Index { .. } | ExprKind::Call { .. } | ExprKind::Method { .. } | ExprKind::Paren(_) => {
                self.expr_ctx(e, 0)
            }
            _ => {
                self.write("(");
                self.expr_ctx(e, 0);
                self.write(")");
            }
        }
    }

    fn args(&mut self, a: &Args) {
        match a {
            Args::Paren(xs) => {
                self.write("(");
                self.expr_list(xs);
                self.write(")");
            }
            Args::Table(t) => {
                debug_assert!(matches!(t.kind, ExprKind::Table(_)));
                self.expr_ctx(t, 0);
            }
            Args::Str(s) => {
                let s = quote_str(s);
                self.write(&s);
            }
        }
    }

    fn field(&mut self, f: &Field) {
        self.node(f.span, |e| match &f.kind {
            FieldKind::Pos(v) => e.expr_ctx(v, 0),
            FieldKind::Named { name, value } => {
                // 字段名是字符串键：不是合法点号键（含 Lua 关键字）时写 `["end"]`
                if is_dot_key(&name.text) {
                    e.node(name.span, |me| me.write(&name.text));
                } else {
                    e.node(name.span, |me| {
                        let s = quote_str(&name.text);
                        me.write("[");
                        me.write(&s);
                        me.write("]");
                    });
                }
                e.write(" = ");
                e.expr_ctx(value, 0);
            }
            FieldKind::Computed { key, value } => {
                e.write("[");
                e.expr_ctx(key, 0);
                e.write("] = ");
                e.expr_ctx(value, 0);
            }
        });
    }
}

// ---------------------------------------------------------------------------
// 叶子节点格式化
// ---------------------------------------------------------------------------

fn own_prec(e: &Expr) -> u8 {
    match &e.kind {
        ExprKind::Bin { op, .. } => op.prec(),
        ExprKind::Un { .. } => UNARY_PREC,
        _ => u8::MAX,
    }
}

fn number_to_lua(n: &Number) -> String {
    match n {
        Number::Int(v) => v.to_string(),
        Number::Raw(s) => s.clone(),
        Number::Float(f) => {
            if f.is_nan() {
                // Lua 没有 NaN 字面量
                "(0/0)".to_string()
            } else if f.is_infinite() {
                if *f > 0.0 {
                    "(1/0)".to_string()
                } else {
                    "(-1/0)".to_string()
                }
            } else if f.fract() == 0.0 && f.abs() < 1e16 {
                // 保留 `.0`，否则 `1.0` 会变成整数字面量
                format!("{:.1}", f)
            } else {
                format!("{:?}", f)
            }
        }
    }
}

fn quote_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            // 控制字符统一走三位十进制转义，且**固定三位**，
            // 这样 `"\0" .. "1"` 不会变成 `\01`
            c if (c as u32) < 0x20 || c as u32 == 0x7f => {
                out.push_str(&format!("\\{:03}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn is_dot_key(s: &str) -> bool {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() || c == '_' => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_') && !super::is_lua_keyword(s)
}
