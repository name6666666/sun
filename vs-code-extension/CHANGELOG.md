# Change Log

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
