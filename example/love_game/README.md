# STARFALL —— Sun + LÖVE 示例

![STARFALL 游戏截图](screenshot.png)

一个能跑起来的小游戏：左右移动光栅，接住从天而降的星星。漏一颗掉一条命，三条命用完结束。
分数越高掉得越快，连击倍率等于连击数，大星星值 3 分。

| 文件 | 说明 |
| --- | --- |
| `main.sun` | 游戏源码，用 Sun 写（**改代码改这个**） |
| `main.lua` | `sun` 编译出来的 Lua，LÖVE 实际执行的入口（自动生成，别手改） |
| `conf.lua` | LÖVE 的启动配置（窗口 960×640、标题、vsync），LÖVE 要求它由 Lua 直接执行，所以不是 Sun |
| `smoke_test.lua` | 用假的 `love` 表跑一遍 `main.lua` 的冒烟测试，不需要装 LÖVE |

## 构建 & 运行

```bash
# 1. 编译（LÖVE 跑在 LuaJIT 上：没有 <const>/<close>，也没有 rawlen）
sun comp main.sun -o main.lua --no-var-attrs --no-rawlen

# 2. 运行（在本目录里）
love .
```

两个开关是必须的：LuaJIT 不认 Lua 5.4 的变量属性，也没有 5.2 才进标准库的 `rawlen`。
少了 `--no-var-attrs`，`const` 会生成 `local x <const>`，LÖVE 装载时直接语法错误。

## 操作

| 键 | 作用 |
| --- | --- |
| `←` `→` / `A` `D` | 移动光栅 |
| `空格` / `回车` / 鼠标点击 | 开始、重开 |
| `R` | 结束后重开 |
| `Esc` | 退出 |

## 这个示例演示了什么

- **`class` / `extends` / 方法覆盖**：`Entity` → `Star`（继承匀速下落）、`Entity` → `Spark`（覆盖 `update`，加自重和阻力）。构造一律 `Star.new(x, speed)`，实例方法自带隐式 `self`。
- **`enum`**：`enum Phase { Menu = 0, Playing, Over }` 降级成一个**继承注入基类 `_SunEnum`** 的类 + 每个成员一个实例：`Phase.Playing:value() == 1`、`Phase.Playing:name() == "Playing"`、`tostring(Phase.Playing)` 就是 `"Phase.Playing"`，状态机直接 `phase == Phase.Playing`。
- **`const`**：`const W = 960;`（关掉变量属性后退化成编译期检查，改它就报错）。
- **模板字符串**：`` `SCORE  $score$` `` 直接生成 `"SCORE  " .. tostring(score)`，不用手写 `tostring`。
- **`for i = n -> 1 by -1`**、`while`、`if / else if / else`、`continue`、复合赋值（`self.vx *= 0.985;`）。
- **普通表 `{ … }` 当列表用**：`stars = { n = 0 }` + `stars[stars.n + 1] = …`，等价于手写 Lua 的 `#stars`。

### 为什么不用数组字面量 `[ … ]`

`[a, b]` 会降级成 1 基的 `_SunArray`（`arr[1]` 是第一个元素，和 Lua 表对齐），`a:push(v)` / `a:len()` 这些方法靠它。
这个类**每个编译产物都会注入**（不写数组也带，跨文件传过来的数组才不会落到裸表上），
而且整段压在第 1 行——所以用它不会让产物变长多少，用户代码还是从第 2 行开始。
本示例刻意只用手写列表（`{ n = 0 }` + 数字下标），纯粹是为了读起来和手写 Lua 一样——
想看 `_SunArray` 的实现，见 `src/ir/runtime/array.lua`（构建期由 `build.rs` 压成一行常量，
和行号映射段一起只占生成代码的第 1 行）和仓库根目录的 `bench/array_bench.lua`。

## 冒烟测试（可选）

```bash
luajit smoke_test.lua
```

它把 `love.*` 换成记录参数的假实现，跑 40 局「光栅停着不动」的游戏（覆盖接住 / 漏掉 / 结束 / 重开），
并检查每次绘制调用的参数是不是数字、多边形的顶点数对不对。不需要装 LÖVE 就能验证 `main.lua` 没写坏。

## 想调难度

都在 `main.sun` 顶部和 `update` 里：

- `const W / H / PADDLE_W`：画面与光栅尺寸；
- `spawnStar()` 里的 `130 + random * 80 + min(170, score * 4)`：下落速度；
- `love.update` 里的 `spawnTimer = max(0.17, 0.80 - score * 0.010)`：出星间隔；
- `startGame()` 里的 `lives = 3`：命数。
