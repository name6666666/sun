# Change Log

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
