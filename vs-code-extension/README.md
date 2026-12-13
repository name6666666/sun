# Sun

Sun 语言的 VS Code 支持。语言服务由 `sun lsp` 提供（Rust + tower-lsp，和编译器共用同一个词法/语法/语义实现），这个扩展只负责把它拉起来。

## 功能

- **语义染色**：区分变量、形参、函数、类、成员、关键字、字符串、注释；模板插值的 `$` 单独上色，字符串里的**转义**（`\n`、`\\`……）也单独上色；**常量**（`let const x = 1`、`_VERSION`）带 `readonly` 修饰符，主题会按 `variable.readonly` 配成常量色
- **补全**：作用域内的名字、`.` / `:` 之后的类成员、关键字、Lua 标准库；行首刚敲完 `--` 时提示一条 `---`（文档注释）
- **跳转**：局部变量、形参、类/枚举、成员，以及跨文件的 `import a.b`。跨文件的落点由**工程的模块规则**决定（`sun lsp` 从 `project.sun` 的 `requirePaths` 读出来，和 `sun build` 用的是同一份），编辑器这边不另算一套——否则迟早出现「编得过、点不进去」。改了 `project.sun` 不用重启编辑器：服务器每次请求前都会看一眼清单有没有变
- **重命名**：按作用域改，同名遮蔽的变量不会被误改；`#foo` 这种转义标识符也能改；`F2` 就地改，`Ctrl+.` 快速修复
- **诊断**：语法/语义错误直接压到编辑器里
- **大纲**、**hover**：签名直接用源码里的定义头，下面挂 `---` 文档注释、所属类、来源模块
- **`Sun.toml` 支持**：按文件名识别为独立语言（`sun-toml`），有高亮（分节 / 键 / 字符串 / `{module}` 占位符单独上色）和补全——三个分节名、每节里的键、以及 `target`（lua51…lua54）和 `map`（true/false）的取值。键名和取值都是编译器自己定义的，通用 TOML 工具不知道 `[modules] roots` 是什么
- 基础语法高亮（`syntaxes/sun.tmLanguage.json`），字符串（含反引号模板串）自动配对

## 要求

`sun` 命令要在 `PATH` 上，并且带 `lsp` 子命令：

```bash
sun lsp     # 从 stdin 读 JSON-RPC，往 stdout 写
```

扩展只做这件事的客户端：不内置任何二进制、不猜编译器版本。换工具链就是换 `PATH` 上那个 `sun`，不用重装扩展。

## 在仓库里开发

语言服务器在 `sun` 二进制包里（`sun-cli/lsp`，由 `sun lsp` 拉起），库里只有编译器。

```bash
cargo build --bin sun                # 产出 target/debug/sun（Windows 上是 sun.exe）
cd vs-code-extension
npm install
npm run compile                      # esbuild 打包 + tsc 类型检查
```

然后用 VS Code 打开 `vs-code-extension`，按 `F5`（`launch.json` 已经配好 `preLaunchTask`）。扩展按这个顺序找命令：

1. 设置 `sun.server.command`（命令名或可执行文件路径）
2. `PATH` 上的 `sun`
3. 仓库里的构建产物：`target/<profile>/sun`（`debug` 优先，其次 `release`）

> 第 3 条是为了「克隆下来按 F5 就能用」。正常安装走第 2 条：`cargo install --path .`
> 或者把 `target/<profile>/sun` 放进 `PATH`。

## 打包

```bash
npm run package     # esbuild --production + vsce，产物在 ../target/vsix/sun.vsix
```

vsix **不再分平台**：里面只有 JS，语言服务器由 `sun` 命令提供。以前每个平台要各打一个包（里面塞了原生二进制），现在是同一个包发所有平台。

```bash
code --install-extension target/vsix/sun.vsix
```

> 打包**没有**放进 `build.rs`：那边每次 `cargo build/check/test` 都会跑，把 cargo、npm、vsce 串进去既绑死了 Node 生态，也会让 cargo 的 fingerprint 因为 vsix 每次都变而失效。打包是分发步骤，`npm run package` 一条命令足够。

## 设置

| 设置项 | 说明 |
| --- | --- |
| `sun.server.command` | 启动语言服务的命令。留空 = `PATH` 上的 `sun`（找不到就用仓库里的 `target/<profile>/sun`）；可填命令名或可执行文件路径，支持 `${workspaceFolder}` 与 `~`。 |
| `sun.server.args` | 传给命令的参数，默认 `["lsp"]`，也就是 `sun lsp`。 |

## 为什么服务端是 Rust

LSP 里的跳转、诊断、重命名都建立在**真正的解析结果**上：服务器直接复用编译器的 `ast` / `semantics`，所以「编辑器里能不能跳」和「编译能不能过」不会两套实现。用 TS 重写一遍意味着把容错词法器、作用域索引、成员解析全部重做，并且和编译器长期双份维护——除非将来要在 vscode.dev（web 扩展，不能起子进程）里用，否则不划算。
