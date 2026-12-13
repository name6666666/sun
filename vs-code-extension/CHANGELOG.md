# Change Log

## [0.2.1]

`sun lsp` 的子命令已经能用了，扩展这边去掉过渡脚手架。

- 开发期回退从 `target/<profile>/examples/lsp` 改成 **`target/<profile>/sun`**
  （`cargo build --bin sun` 的产物），启动参数照旧 `["lsp"]`，也就是 `sun lsp`。
  查找顺序还是：设置 `sun.server.command` → `PATH` 上的 `sun` → 仓库里的构建产物。
- 文件监视收回到 `**/*.sun`：工程清单现在是 `project.sun`（本身就是 `.sun`），
  不再有 `Sun.toml` 要单独盯。
- 模块规则**跟着清单热更新**：服务器每次请求前看一眼 `project.sun`，改了
  `requirePaths` / `input` 不用重启编辑器（实现见 `LiveRequirePath`）。扩展这边
  不需要发任何通知。

## [0.2.0]

**破坏性变更**：语言服务器不再随扩展打包。

- 仓库重构成「一个二进制包 + 一个库」之后，`sun-lsp-server` 不再单独存在，
  它是 `sun` 的 `lsp` 子命令。扩展于是改成**纯客户端**：拉 `sun lsp`，
  不再内置 `bin/<platform>-<arch>/` 里的二进制。
- vsix 不再分平台（里面只有 JS），同一个包发所有平台；`scripts/stage-server.mjs`
  删掉，`npm run package` 直接 esbuild + vsce。
- 设置项 `sun.server.path` 换成 `sun.server.command` + `sun.server.args`：
  - `command` 留空 = 用 `PATH` 上的 `sun`，也可以填命令名或可执行文件路径；
  - `args` 默认 `["lsp"]`。
- 开发期回退改成 `target/<profile>/examples/lsp`（过渡入口，见 `examples/lsp.rs`），
  不再找 `target/<profile>/sun-lsp-server`。
- 启动失败/找不到命令时的提示改成能指导下一步的说法（装工具链、设 command、
  或先 `cargo build --example lsp`）。

## [0.1.11]

- **`Sun.toml` 是工程清单**：`[package]` / `[build]` / `[modules]` 三节，
  `sun build` 和这个扩展读同一份。新增 `sun-toml` 语言（按文件名 `Sun.toml` 识别），
  带高亮和补全：
  - 分节名（`[package]` / `[build]` / `[modules]`）、每节里可用的键；
  - `target` 的 `lua51 … lua54`、`map` 的 `true` / `false` 直接给值；
  - `"{module}.sun"` 里的 `{module}` 单独上色——这是清单里最容易写错的地方。
- **跨文件跳转改按清单解析**：`import` 的落点从「当前文件目录 → 工作区根」改成
  `[modules] roots` × `pattern`（没清单时才退回旧行为）。旧规则和 `sun build`
  的 `[build] src` 不一致，`src/` 作为源码根的项目里会「编得过、Ctrl+Click 点不进去」。
  改了 `Sun.toml` 会立刻重读，不用重载窗口。
- 顺手：文件监视从 `**/*.sun` 扩到 `**/{*.sun,Sun.toml}`。

## [0.1.10]

- **扩展图标**：`icon.svg`（源）+ `icon.png`（256×256，打包用）。日轮从一段代码
  上方升起——光芒只朝上发散，下方四行左对齐、逐级缩进、亮度随深度衰减的「代码」
  就是地平线；深紫底 + 暖橘日轮的互补配色，在深色和浅色主题下都读得出来。
  纯几何，无字体依赖，32px 缩略图下仍能认出是太阳。

## [0.1.9]

- **`match by` 的目标可以省略**：`match by 函数 { … }`。这时 `函数` 只收**一个**
  参数——分支值（`函数(分支表达式)`）；带目标的形态仍然是 `函数(目标, 分支值)`。
  两种形态生成同一条 `if` 链，只差参数个数。
- **一整个 `else` 串摊平成一条 `if … elseif … else … end`**：`match` / `match by`
  的分支不再是「每条一个独立 `if` + 已匹配标志」，而是同一条链上的 `elseif`；
  `else` 嫁接进来的 `if` / `match` 也是。`elseif` 只走第一支成立的，所以
  **一个串不可能命中多个分支**，也不再需要内部「已匹配」标志。
  - 守卫并进**同一条条件**（`elseif` 里没法声明 `local`，所以守卫里的绑定名直接
    换成取值表达式）；守卫不成立自然落到下一条分支，语义不变。
  - 唯一摊不平的是 `else match …`：它的目标要等前面全不成立才求值，是语句、
    塞不进 `elseif` 的条件，于是整段落进 `else` 块——但那本身又是一条摊平的链。
- 条件里恒真的 `true`（变量模式）会被折掉，不再生成 `true and 守卫`。
- 文档：`match` / `by` / `else` / `if` 同步上面两条；补 LSP 文档内容断言。

## [0.1.8]

- **`else` 任意嫁接**：`else` 后面除了裸块 `{ … }`，还能直接接 `if` / `match` /
  `match by`，任意顺序、任意深度。生成时**摊平成一条 `if`**：
  - `else if` 是 `elseif`，不再是 `else` 里套一层 `if`；
  - `match` / `match by` 的 `else` 后面接 `if` 时同理，守卫是内部那个
    「还没匹配」标志，每一臂都挂着它，整条链仍然只有一层 `if`；
  - 链尾不是 `if` 时（`else match …`、`else { … }`）才落到 `else` 里
    （`match` 自带 `do`，`else { … }` 用自己的块，不多包一层）。
- **`match` 有了 `else`**：一条都没命中时跑。**「任意匹配」和它冲突**——变量模式
  （不带守卫）无条件成立，`else` 就是死代码，编译期直接报错（加守卫或删 `else`）。
  一条分支都没有时，`else` 无条件执行，不再发「已匹配」标志、也不包 `do`。
- **`iife { … }`**：把一块语句当表达式用，`return` 的值就是整个表达式的值，
  降级成 `(function() … end)()`。它是**函数边界**：`return` 只退出块、
  `break` / `continue` 落不到外层循环；块里用 `...` 时闭包自动变参、
  调用处把 `...` 透传。
- 语法文件里 `else` 的尾部收成了 `ElseTail`（`if` / `match` / `match by` / 裸块），
  并修掉 `r#else.map(…)` 被 LALRPOP 当成字段简写、生成非法 Rust 的写法
  （改成 `r#else: r#else.map(…)`）。
- 文档：`else` 重写（嫁接 + 摊平 + 与任意匹配的冲突）、`if` 补「整条链一个 `if`」、
  `match` 补 `else`、新增 `iife`；TextMate 语法加 `iife`。
- LSP：`else` 嫁接出来的块、`iife` 的块都照常索引（能跳、能着色、能补全）。

## [0.1.7]

- **换行后的绑定闭包**：`对象:方法`（**不带括号**）现在生成把接收者绑好的闭包，
  等价于 `function(...) { return 对象:方法(...); }`；接收者只在绑定时求值一次，
  参数和多返回值原样透传。写 `(对象:方法)(...)` 也是同一个东西；
  带括号的 `对象:方法(...)` 仍是普通方法调用（源码形状决定，不做推断）
- **`match … by … else`**：`by` 后面是自定义匹配函数，每条分支写普通表达式，
  自上而下求值 `函数(目标, 分支表达式)`，返回真就算命中；命中后后面的分支
  **连表达式都不求**（`and` 短路）；分支不绑定名字，兜底写 `else { … }`
- **染色**：
  - 字符串里的**转义**单独成 token（借关键字色）；
  - **常量**改用 `variable` + `readonly` 修饰符（LSP 没有 `constant` 类型，
    `readonly` 才是主题认的常量色），`let const x = 1` 与 `_VERSION` 都算
- **文档注释**：紧贴在声明上面的 `---` 注释会出现在 hover 里（多行按顺序拼，
  `----` 装饰线不算）；行首敲完 `--` 时补全里给一条 `---`
- **修 `#foo` 重命名**：词法器在 `#name` 分支里把同一个名字 push 了两遍，
  重命名据此生成两段**重叠**编辑，客户端整包拒掉——表现就是「这个名字改不了」
- **修 hover 的来源提示**：多名字 `let`（`let a, b = 1, 2` 里 `b` 显示成
  `b = 2`）和 `import m -> 一项`（只框自己那一项，来源写「来自模块 `m`」）
  不再把整条语句当签名；类字段、枚举成员这类不在作用域链上的声明，悬浮
  在声明处也有内容了
- **编辑器**：`` ` ``（模板串）加入自动配对与环绕；TextMate 语法新增
  `---` 文档注释、`_VERSION` / `_SunEnum`
- 文档同步：`match`（含 `by` 变体）、`by`、`class`（方法引用）、`let` / `function`
  （类型注解暂未实现，示例里不再写）

## [0.1.6]

- 抽出**枚举基类 `_SunEnum`**（`src/ir/runtime/enum.lua`，和其它运行时一样编译期
  压成一行、注入到生成代码第 1 行）。所有 `enum` 生成的类都
  `setmetatable(类, _SunEnum)`，`init` / `value` / `name` / `__tostring` 只有一份：
  - `成员:value()` 序号、`成员:name()` 成员名（等价于 `类[成员]` 反查）
  - `tostring(成员)` / `print(成员)` 输出 `枚举.成员`（`tostring(Phase.Menu)`
    就是 `"Phase.Menu"`）；打印类本身是 `<enum 枚举>`
  - `__tostring` 因为是元方法（Lua 只读元表的原始字段、不沿 `__index`），
    生成时复制一份到每个枚举的类表上，函数体共用
  - 不给 `__eq`：同值成员仍是不同实例，跨枚举也不判等
  - 成员名新增禁用 `name` / `__tostring` / `_sunEnumType`（和原有入口一起报错）
- 文档：`enum` 重写，新增 `_SunEnum` 全局悬浮说明

## [0.1.5]

- `enum` 的降级换成「**一个类 + 每个成员一个实例**」：
  - `Color.GREEN:value()` 拿序号，`Color[Color.GREEN]` 反查名字
  - `Color.RED isof Color` 成立，`match` 的 `isof 类` 模式也能用
  - 序号仍在编译期算好（显式值会重置递增序列），存在成员的 `_sunEnumNumber` 上
  - 成员不能叫 `new` / `init` / `value` / `_attrs` / `__index`，编译期报错
  - 同值的两个成员现在各有各的实例，反查不再互相覆盖
- `match 值 { }`（一条分支都没有）现在**什么也不生成**，不再报编译错误
- 文档校正：`enum` 重写、`match` 补空分支语义、`_sun` 的行号偏移方向、
  `_SunArray` 方法补全、`raw` 的优先级说明、`isof` 在 `match` 里的写法

## [0.1.4]

- `match` 的分支语法改成 `模式 [ if 守卫 ] { … }`（去掉 `->`，也去掉 `else`）
  - 兜底改用**变量模式** `x { … }`：无条件匹配，并把目标绑给 `x`
  - 新增**守卫** `模式 if 条件`：在绑定之后求值、可以直接用绑定的名字；
    守卫失败**继续试下一条分支**（生成上用「已匹配」标志 + 独立 `if`，
    因为 LuaJIT 是 5.1、没有 `goto`）
  - 数组模式收紧为**只匹配 `_SunArray` 实例**（`getmetatable(目标) == _SunArray`），
    普通表即使有 `[0]`/`[1]` 也不再当成数组
- 文档同步：`match` 的悬浮说明列出七种模式（含变量模式）与守卫语义

## [0.1.3]

- 新增 `match` 关键字文档：六种模式全列出（`== 值` / `raw == 值` / `isof 类` /
  表模式 / 数组模式 / 空模式），并写清 **表/数组模式是子集匹配——目标里多出来的键
  不影响匹配**（与 Python 的 mapping pattern 一致），读取走 `rawget`、不触发 `__index`
- `match` 里绑定的名字按普通局部变量索引：hover、跳转、重命名、大纲都认
- 语法染色补上 `match`
- `isof` 文档补一句：它也是 `match` 的模式之一

## [0.1.2]

- 关键字文档按降级的**真实语义**重写：`raw` 补齐五种用法（`raw ==` / `raw in` /
  `raw oneof…` / 原始字符串 / 原始模板），`in` 补齐「迭代」和「判断键存在」两种位置，
  `by` 说清「步长」和「catch 错误处理器」两处，并指出 **catch 拿到的是处理器的返回值**
- 新增 `isof` 关键字文档（元表链判断实例属于哪个类）+ `_SunIsof` 全局文档
- 修正 `oneofnonnegativeintborderorstrlenof` 的说法：`#` 对 0 基数组不可靠
  （LuaJIT 不认 `__len`），数组要用 `len()`
- `let` 的写法说清了：一次声明多个变量时**整条语句只有一个 `=`**
  （`let a = 1, b = 2;` 解析不了，得写 `let a, b = 1, 2;`）
- 新增测试：每个关键字/全局的示例都必须真能编译，语法改了也不会让文档变成假代码
- 语法染色补齐：`isof`、全部关键字、`--` 注释、数字、模板字符串、`raw` 字符串

## [0.1.1]

- 关键字悬浮：每个关键字都有说明、写法骨架和**带染色的示例**（示例走 `sun` 代码块）
- `_sun` / `_SunArray` 当全局认：补全、悬浮、染色都对（`_SunArray` 是类色，`_sun` 是变量色）
- 悬浮显示**源码里的定义头**（`function update(dt) {`），不再是服务器拼的「method update」
- 重命名：`#if` 这类「关键字当标识符」的写法也能改，`#` 会一起替换
- 重命名：在引用处也能改（`prepareRename` 返回光标所在的那个 token，而不是定义处）

## [0.1.0]

- 接上 `sun-lsp-server`：语义染色、补全、跳转、重命名、诊断、大纲、hover
- 修正 `language-configuration.json` 的注释符（`--`，不是 `//`）
- 平台特定的 vsix 打包（`npm run package`，二进制随扩展分发）
