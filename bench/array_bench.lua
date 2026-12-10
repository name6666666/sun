-- Array vs 裸表 性能基准
--
-- 用法（Windows / Git Bash）：
--   printf 'let _seed = [0];\n' > seed.sun
--   ./target/debug/sun.exe seed.sun --stdout > base.lua
--   luajit bench/array_bench.lua base.lua          # JIT 开
--   luajit bench/array_bench.lua base.lua nojit    # JIT 关（解释器）
--
-- 第一个参数是 sun 生成的、带 Array 注入段的基础文件；本脚本把基准代码
-- 叠在它后面跑，所以被测的 Array 就是编译器真正注入的那一份。
local base = arg and arg[1]
if not base then error('usage: luajit bench/array_bench.lua <base.lua> [nojit]') end
dofile(base)

local Array = _G._SunArray
assert(Array, '_SunArray not injected')


local nojit = arg and arg[2] == 'nojit'
if nojit then jit.off() end
print(nojit and '== LuaJIT JIT OFF (interpreter) ==' or '== LuaJIT JIT ON ==')

-- 高精度计时：Windows 下用 QPC，失败退回 os.clock
local clock
do
    local ok, ffi = pcall(require, 'ffi')
    if ok and ffi.os == 'Windows' then
        pcall(ffi.cdef, [[
            int QueryPerformanceCounter(int64_t *lpPerformanceCount);
            int QueryPerformanceFrequency(int64_t *lpFrequency);
        ]])
        local k32 = ffi.load('kernel32')
        local freq = ffi.new('int64_t[1]')
        local ctr = ffi.new('int64_t[1]')
        if k32.QueryPerformanceFrequency(freq) ~= 0 then
            local f = tonumber(freq[0])
            clock = function()
                k32.QueryPerformanceCounter(ctr)
                return tonumber(ctr[0]) / f
            end
        end
    end
    clock = clock or os.clock
end

local gc = collectgarbage
local fmt = string.format
local N = 300000
local R = 7
local J = nojit and 0.05 or 1
local sink = 0
math.randomseed(42)

local function new_arr() return setmetatable({ __sun_len = 0 }, Array) end

local function fill_arr(n)
    local a = new_arr()
    for i = 1, n do a:push(i) end
    return a
end
local function fill_t0(n)
    local t = {}
    for i = 0, n - 1 do t[i] = i end
    return t
end
local function fill_ins(n)
    local t = {}
    for i = 1, n do table.insert(t, i) end
    return t
end
local function fill_len(n)
    local t = {}
    for i = 1, n do t[#t + 1] = i end
    return t
end

local function reps(n) return math.max(1, math.floor(n * J + 0.5)) end

-- setup 只在计时外跑一次；fn 重复 rs 次，取单次平均
local function bench(name, rs, setup, fn)
    local x = setup and setup() or nil
    fn(x)
    local best = math.huge
    for _ = 1, R do
        x = setup and setup() or x
        gc('collect')
        local t0 = clock()
        for _ = 1, rs do fn(x) end
        local dt = (clock() - t0) / rs
        if dt < best then best = dt end
    end
    print(fmt('%-42s %9.2f ms', name, best * 1000))
    return best
end

print('\n-- 构造 ' .. N .. ' 个元素 --')
bench('Array   a:push(v)', reps(20), nil, function()
    local a = new_arr()
    for i = 1, N do a:push(i) end
    sink = sink + a.__sun_len
end)
bench('table0  t[i]=v  (0 基手写)', reps(20), nil, function()
    local t = {}
    for i = 0, N - 1 do t[i] = i end
    sink = sink + #t
end)
bench('table1  table.insert(t,v)', reps(20), nil, function()
    local t = {}
    for i = 1, N do table.insert(t, i) end
    sink = sink + #t
end)
bench('table1  t[#t+1]=v', reps(20), nil, function()
    local t = {}
    for i = 1, N do t[#t + 1] = i end
    sink = sink + #t
end)

-- 单参 push：量化 push 的变参（select('#',...)) 开销
local function push1(self, v)
    local n = self.__sun_len
    rawset(self, n, v)
    self.__sun_len = n + 1
    return n + 1
end
Array.push1 = push1

print('\n-- push 变参 vs 单参 ' .. N .. ' --')
bench('Array   a:push(v) 变参', reps(30), nil, function()
    local a = new_arr()
    for i = 1, N do a:push(i) end
    sink = sink + a.__sun_len
end)
bench('Array   a:push1(v) 单参', reps(30), nil, function()
    local a = new_arr()
    for i = 1, N do a:push1(i) end
    sink = sink + a.__sun_len
end)

local A = fill_arr(N)
local T0 = fill_t0(N)
local T1 = fill_ins(N)
local A2, A3, A4 = fill_arr(N), fill_arr(N), fill_arr(N)
local AQ = { A, A2, A3, A4 }
local TQ = { T1, T1, T1, T1 }

print('\n-- 顺序读 ' .. N .. ' 次 --')
bench('Array   0 基 a[i]', reps(100), nil, function()
    local s = 0
    for i = 0, N - 1 do s = s + A[i] end
    sink = sink + s
end)
bench('table0  0 基 t[i]', reps(100), nil, function()
    local s = 0
    for i = 0, N - 1 do s = s + T0[i] end
    sink = sink + s
end)
bench('table1  1 基 t[i]', reps(100), nil, function()
    local s = 0
    for i = 1, N do s = s + T1[i] end
    sink = sink + s
end)
bench('table1  ipairs', reps(100), nil, function()
    local s = 0
    for _, v in ipairs(T1) do s = s + v end
    sink = sink + s
end)
bench('Array   a:iter()', reps(100), nil, function()
    local s = 0
    for _, v in A:iter() do s = s + v end
    sink = sink + s
end)
bench('Array   a:forEach(fn)', reps(100), nil, function()
    local s = 0
    A:forEach(function(v) s = s + v end)
    sink = sink + s
end)

print('\n-- 随机读 ' .. N .. ' 次 --')
local RI = {}
for i = 1, N do RI[i] = math.random(0, N - 1) end
bench('Array   随机 a[RI[i]]', reps(100), nil, function()
    local s = 0
    for i = 1, N do s = s + A[RI[i]] end
    sink = sink + s
end)
bench('table0  随机 t[RI[i]]', reps(100), nil, function()
    local s = 0
    for i = 1, N do s = s + T0[RI[i]] end
    sink = sink + s
end)
bench('table1  随机 t[RI[i]+1]', reps(100), nil, function()
    local s = 0
    for i = 1, N do s = s + T1[RI[i] + 1] end
    sink = sink + s
end)

print('\n-- 改已存在元素 ' .. N .. ' 次（不新增） --')
bench('Array   a[i]=v', reps(60), nil, function()
    for i = 0, N - 1 do A[i] = i + 1 end
end)
bench('table0  t[i]=v', reps(60), nil, function()
    for i = 0, N - 1 do T0[i] = i + 1 end
end)
bench('table1  t[i]=v', reps(60), nil, function()
    for i = 1, N do T1[i] = i + 1 end
end)

print('\n-- 读 + 写 混合 ' .. N .. ' 次 --')
bench('Array   a[i]=a[i]+1', reps(60), nil, function()
    for i = 0, N - 1 do A[i] = A[i] + 1 end
end)
bench('table0  t[i]=t[i]+1', reps(60), nil, function()
    for i = 0, N - 1 do T0[i] = T0[i] + 1 end
end)

print('\n-- 尾部删除 1e6 次 --')
local PN = 1000000
bench('Array   a:pop()', reps(1), function() return fill_arr(PN) end, function(a)
    for _ = 1, PN do a:pop() end
end)
bench('table0  手写 n=n-1', reps(1), function() return fill_t0(PN) end, function(t)
    local n = PN
    for _ = 1, PN do n = n - 1; t[n] = nil end
end)
bench('table1  table.remove(t)', reps(1), function() return fill_ins(PN) end, function(t)
    for _ = 1, PN do table.remove(t) end
end)

-- len：交替 4 个数组，避免 JIT 把调用提到循环外
print('\n-- 长度查询 ' .. (N * 10) .. ' 次（4 个数组交替） --')
bench('Array   a:len()', reps(50), nil, function()
    local s = 0
    local q = AQ
    for i = 1, N * 10 do s = s + q[(i & 3) + 1]:len() end
    sink = sink + s
end)
bench('table1  #t', reps(50), nil, function()
    local s = 0
    local q = TQ
    for i = 1, N * 10 do s = s + #q[(i & 3) + 1] end
    sink = sink + s
end)
bench('table0  读字段 n', reps(50), nil, function()
    local s = 0
    local q, n = AQ, N
    for i = 1, N * 10 do s = s + n end
    sink = sink + s
end)
bench('Array   a.__sun_len 直读', reps(50), nil, function()
    local s = 0
    local q = AQ
    for i = 1, N * 10 do s = s + q[(i & 3) + 1].__sun_len end
    sink = sink + s
end)

print('\n-- 写已存在（复测，排除单次 trace 偶然） --')
bench('Array   a[i]=v  (A)', reps(60), nil, function()
    for i = 0, N - 1 do A[i] = i end
end)
bench('table0  t[i]=v  (T0)', reps(60), nil, function()
    for i = 0, N - 1 do T0[i] = i end
end)
bench('Array   a[i]=v  (A2)', reps(60), nil, function()
    for i = 0, N - 1 do A2[i] = i end
end)
bench('table1  t[i]=v  (T1)', reps(60), nil, function()
    for i = 1, N do T1[i] = i end
end)

print('\n-- 头部删除 4000 次（O(n) 操作） --')
local HN = 4000
bench('Array   a:shift()', reps(1), function() return fill_arr(HN) end, function(a)
    for _ = 1, HN do a:shift() end
end)
bench('table1  table.remove(t,1)', reps(1), function() return fill_ins(HN) end, function(t)
    for _ = 1, HN do table.remove(t, 1) end
end)
bench('table0  手写整体左移', reps(1), function() return fill_t0(HN) end, function(t)
    local n = HN
    for _ = 1, HN do
        for i = 1, n - 1 do t[i - 1] = t[i] end
        n = n - 1
        t[n] = nil
    end
end)

print('\n-- map / 变换 ' .. N .. ' --')
bench('Array   a:map(fn)', reps(10), nil, function()
    local b = A:map(function(v) return v + 1 end)
    sink = sink + b.__sun_len
end)
bench('table0  手写新表', reps(10), nil, function()
    local b = {}
    for i = 0, N - 1 do b[i] = T0[i] + 1 end
    sink = sink + #b
end)
bench('table1  手写新表', reps(10), nil, function()
    local b = {}
    for i = 1, N do b[i] = T1[i] + 1 end
    sink = sink + #b
end)

print('\n-- 完整流程：构造 + 遍历求和 + 清空 ' .. N .. ' --')
bench('Array   push/for/pop', reps(5), nil, function()
    local a = new_arr()
    for i = 1, N do a:push(i) end
    local s = 0
    for i = 0, a.__sun_len - 1 do s = s + a[i] end
    for _ = 1, N do a:pop() end
    sink = sink + s
end)
bench('table0  t[i]/for/nil', reps(5), nil, function()
    local t, n = {}, 0
    for i = 1, N do t[n] = i n = n + 1 end
    local s = 0
    for i = 0, n - 1 do s = s + t[i] end
    for i = n - 1, 0, -1 do t[i] = nil end
    sink = sink + s
end)
bench('table1  insert/for/remove', reps(5), nil, function()
    local t = {}
    for i = 1, N do t[#t + 1] = i end
    local s = 0
    for i = 1, #t do s = s + t[i] end
    for _ = 1, N do t[#t] = nil end
    sink = sink + s
end)

print('\n-- 内存（建 1e6 元素） --')
local function mem(fill)
    gc('collect'); gc('collect')
    local before = gc('count')
    local x = fill(1000000)
    gc('collect'); gc('collect')
    local after = gc('count')
    return after - before, x
end
local m1, k1 = mem(fill_arr)
local m2, k2 = mem(fill_t0)
local m3, k3 = mem(fill_ins)
print(fmt('%-42s %9.1f KB  (%.2f B/元素)', 'Array  (1e6)', m1, m1 * 1024 / 1e6))
print(fmt('%-42s %9.1f KB  (%.2f B/元素)', 'table0 (1e6)', m2, m2 * 1024 / 1e6))
print(fmt('%-42s %9.1f KB  (%.2f B/元素)', 'table1 (1e6)', m3, m3 * 1024 / 1e6))
print('keep', #k1, #k2, #k3, sink ~= 0)
