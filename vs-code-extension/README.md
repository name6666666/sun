# Sun

Sun 语言的 VS Code 支持。语言服务由仓库里的 `sun-lsp-server` 提供（Rust + tower-lsp，和编译器共用同一个词法/语法/语义实现），这个扩展只负责把它拉起来。

## 功能

- **语义染色**：区分变量、形参、函数、类、成员、关键字、字符串、注释；模板插值的 `$` 单独上色，字符串里的**转义**（`\n`、`\\`……）也单独上色；**常量**（`let const x = 1`、`_VERSION`）带 `readonly` 修饰符，主题会按 `variable.readonly` 配成常量色
- **补全**：作用域内的名字、`.` / `:` 之后的类成员、关键字、Lua 标准库；行首刚敲完 `--` 时提示一条 `---`（文档注释）
- **跳转**：局部变量、形参、类/枚举、成员，以及跨文件的 `import a.b` → `a/b.sun`。有 `Sun.toml` 时**按清单里的 `[modules]` 解析**，和 `sun build` 用的是同一份规则（之前这边按「当前目录 + 工作区根」找，那边按 `[build] src` 找，`src/` 作为源码根的项目里必然对不上：编得过、点不进去）
- **重命名**：按作用域改，同名遮蔽的变量不会被误改；`#foo` 这种转义标识符也能改；`F2` 就地改，`Ctrl+.` 快速修复
- **诊断**：语法/语义错误直接压到编辑器里
- **大纲**、**hover**：签名直接用源码里的定义头，下面挂 `---` 文档注释、所属类、来源模块
- **`Sun.toml` 支持**：按文件名识别为独立语言（`sun-toml`），有高亮（分节 / 键 / 字符串 / `{module}` 占位符单独上色）和补全——三个分节名、每节里的键、以及 `target`（lua51…lua54）和 `map`（true/false）的取值。键名和取值都是编译器自己定义的，通用 TOML 工具不知道 `[modules] roots` 是什么
- 基础语法高亮（`syntaxes/sun.tmLanguage.json`），字符串（含反引号模板串）自动配对

## 在仓库里开发

```bash
cargo build --bin sun-lsp-server     # 先在仓库根编译语言服务器
cd vs-code-extension
npm install
npm run compile                      # esbuild 打包 + tsc 类型检查
```

然后用 VS Code 打开 `vs-code-extension`，按 `F5`（`launch.json` 已经配好 `preLaunchTask`）。扩展按这个顺序找服务器：

1. 设置 `sun.server.path`（可执行文件本身，或它所在的目录）
2. 扩展内自带的 `bin/<platform>-<arch>/sun-lsp-server`
3. 仓库里的 `target/debug` → `target/release`

所以开发时不用管 `bin/`，改完 Rust 重新 `cargo build` 再重启语言服务就行（改 `sun.server.path` 会自动重启）。

## 打包

```bash
npm run package     # cargo build --release + 摆二进制 + vsce，产物在 ../target/vsix/
```

`--target win32-x64` 这类平台目标由 `scripts/stage-server.mjs` 按当前平台自动定，产物名是 `sun-<platform>-<arch>.vsix`：

```bash
code --install-extension target/vsix/sun-win32-x64.vsix
```

跨平台要分别打包（每个平台一个 vsix，`--target` 不同），因为里面塞的是原生二进制。

> 打包**没有**放进 `build.rs`：那边每次 `cargo build/check/test` 都会跑，把 cargo、npm、vsce 串进去既绑死了 Node 生态，也会让 cargo 的 fingerprint 因为 vsix 每次都变而失效。打包是分发步骤，`npm run package` 一条命令足够。

## 设置

| 设置项 | 说明 |
| --- | --- |
| `sun.server.path` | `sun-lsp-server` 的路径（可执行文件或所在目录）。留空则用扩展自带的二进制，仓库里开发时回退到 `target/`。 |

## 为什么服务端是 Rust

LSP 里的跳转、诊断、重命名都建立在**真正的解析结果**上：`sun-lsp-server` 直接复用编译器的 `ast` / `semantics`，所以「编辑器里能不能跳」和「编译能不能过」不会两套实现。用 TS 重写一遍意味着把容错词法器、作用域索引、成员解析全部重做，并且和编译器长期双份维护——除非将来要在 vscode.dev（web 扩展，不能起子进程）里用，否则不划算。
