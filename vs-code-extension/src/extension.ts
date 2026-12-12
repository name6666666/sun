// Sun 扩展的入口：把 `sun lsp` 拉起来，剩下交给语言服务器。
//
// 这里刻意只做**传输层**：找命令、启动/停止、配置变了重启。染色、补全、跳转、
// 重命名全在 Rust 那边实现，TS 侧不再重复一遍语言逻辑。
//
// 语言服务器**不再随扩展打包**：它已经是 `sun` 这一个可执行文件里的一个子命令，
// 扩展只是它的客户端。好处很实际——不再需要为每个平台各打一个 vsix，也不会出现
// 「扩展里那份二进制比编译器旧」这种最难查的问题。

import { spawnSync } from 'node:child_process';
import * as fs from 'node:fs';
import * as path from 'node:path';
import * as vscode from 'vscode';
import {
  type Executable,
  LanguageClient,
  type LanguageClientOptions,
  TransportKind,
} from 'vscode-languageclient/node';

const CLIENT_ID = 'sun';
const CLIENT_NAME = 'Sun Language Server';

let client: LanguageClient | undefined;
let watcher: vscode.FileSystemWatcher | undefined;

/// 一次启动要用的东西。
interface Target {
  command: string;
  args: string[];
  /// 人类可读的来源，报错时告诉用户「这个命令是从哪来的」。
  source: string;
}

export async function activate(context: vscode.ExtensionContext): Promise<void> {
  context.subscriptions.push({ dispose: () => void stop() });

  const target = resolveTarget(context);
  if (!target) {
    await reportMissing(context);
    return;
  }

  await start(context, target);

  // 换命令/参数（比如刚换了 sun 的版本）时不需要重载窗口
  context.subscriptions.push(
    vscode.workspace.onDidChangeConfiguration(async (e) => {
      if (
        !e.affectsConfiguration('sun.server.command') &&
        !e.affectsConfiguration('sun.server.args')
      ) {
        return;
      }
      await stop();
      const next = resolveTarget(context);
      if (next) {
        await start(context, next);
      } else {
        void vscode.window.showWarningMessage(
          '找不到可用的 sun 命令，Sun 语言服务已停止。检查 `sun.server.command` 或把 sun 装进 PATH。',
        );
      }
    }),
  );
}

export async function deactivate(): Promise<void> {
  await stop();
}

async function start(context: vscode.ExtensionContext, target: Target): Promise<void> {
  // stdio 传输：服务器从 stdin 读 JSON-RPC，往 stdout 写，和命令行里手跑完全一样。
  const server: Executable = {
    command: target.command,
    args: target.args,
    transport: TransportKind.stdio,
    options: {
      // 工作区根当 cwd：`sun lsp` 的默认规则（当前文件目录 / 工作区根）
      // 于是和用户在终端里手跑的行为一致。
      cwd: firstWorkspaceFolder() ?? process.cwd(),
    },
  };

  const clientOptions: LanguageClientOptions = {
    // `sun-toml` 也挂在这个服务器上：Sun.toml 的键名、取值、模块规则都是编译器
    // 自己定义的，没有任何通用 TOML 工具知道 `[modules] roots` 是什么。
    documentSelector: [
      { scheme: 'file', language: 'sun' },
      { scheme: 'file', language: 'sun-toml' },
    ],
    outputChannelName: CLIENT_NAME,
    synchronize: {
      // 跨文件 `import` 要靠文件系统通知：新建/改动别的 .sun 文件后跳转才准。
      // Sun.toml 也要盯——改了 `[modules] roots`，跳转规则当场就得换。
      // watcher 每次 start 新建一个，stop 里统一 dispose，不跟着 client 一起活。
      fileEvents: (watcher = vscode.workspace.createFileSystemWatcher('**/{*.sun,Sun.toml}')),
    },
  };

  client = new LanguageClient(CLIENT_ID, CLIENT_NAME, server, clientOptions);
  try {
    await client.start();
  } catch (err) {
    client = undefined;
    const detail = err instanceof Error ? err.message : String(err);
    await reportStartFailure(context, target, detail);
  }
}

async function stop(): Promise<void> {
  watcher?.dispose();
  watcher = undefined;

  const current = client;
  client = undefined;
  if (!current) {
    return;
  }
  try {
    await current.stop();
  } catch {
    // 启动失败过（比如命令跑不起来）时 stop 也会抛，这里没必要再报一次
  }
}

/// 开发期过渡入口：`cargo build --example lsp` 的产物。
///
/// 这是过渡脚手架，CLI 落地后可以删。**不**回退 `target/<profile>/sun`：
/// 在 `lsp` 子命令落地之前那是个 `todo!()`，拉起来必崩，指过去只会得到一句
/// 看不懂的「服务器意外退出」。
function devExample(context: vscode.ExtensionContext): string | undefined {
  const repo = path.resolve(context.extensionPath, '..');
  const bin = process.platform === 'win32' ? 'lsp.exe' : 'lsp';
  for (const profile of ['debug', 'release']) {
    const candidate = path.join(repo, 'target', profile, 'examples', bin);
    if (isFile(candidate)) {
      return candidate;
    }
  }
  return undefined;
}

/// 找 `sun` 命令：设置 > PATH > 开发期过渡入口。
function resolveTarget(context: vscode.ExtensionContext): Target | undefined {
  const config = vscode.workspace.getConfiguration('sun');
  const args = config.get<string[]>('server.args') ?? ['lsp'];

  const configured = config.get<string>('server.command')?.trim();
  if (configured) {
    const command = resolveConfigured(configured);
    // 设置写了却指不到：不要再偷偷换别的命令，如实报告更好查
    return command ? { command, args, source: '设置 sun.server.command' } : undefined;
  }

  if (onPath('sun')) {
    return { command: 'sun', args, source: 'PATH' };
  }

  const example = devExample(context);
  // example 不解析参数，传了也无害；不带更干净
  return example ? { command: example, args: [], source: '开发期过渡入口' } : undefined;
}

/// 设置里可以写命令名（走 PATH），也可以写路径（可执行文件本身）。
function resolveConfigured(configured: string): string | undefined {
  const expanded = configured
    .replace(/^\$\{workspaceFolder\}/, firstWorkspaceFolder() ?? '')
    .replace(/^~/, process.env.USERPROFILE ?? process.env.HOME ?? '');

  if (path.isAbsolute(expanded) || expanded.includes('/') || expanded.includes('\\')) {
    return isFile(expanded) ? expanded : undefined;
  }
  return onPath(expanded) ? expanded : undefined;
}

/// 这个命令名能不能在 PATH 上找到。
///
/// 自己查一遍而不是直接 `client.start()`：拉不起来时 LanguageClient 抛的是
/// spawn 的 `ENOENT`，对用户没有指导意义。
function onPath(command: string): boolean {
  const finder = process.platform === 'win32' ? 'where' : 'which';
  const result = spawnSync(finder, [command], { stdio: 'ignore', windowsHide: true });
  return result.status === 0;
}

function firstWorkspaceFolder(): string | undefined {
  return vscode.workspace.workspaceFolders?.[0]?.uri.fsPath;
}

function isFile(p: string): boolean {
  try {
    return fs.statSync(p).isFile();
  } catch {
    return false;
  }
}

async function reportMissing(context: vscode.ExtensionContext): Promise<void> {
  const settings = '打开设置';
  const hint = devExample(context)
    ? ''
    : '在仓库里开发时先跑 `cargo build --example lsp`。';
  const picked = await vscode.window.showErrorMessage(
    '找不到 sun 命令。装好工具链并确认 `sun` 在 PATH 上，或用 `sun.server.command` 指定它的路径。' +
      hint,
    settings,
  );
  if (picked === settings) {
    void vscode.commands.executeCommand('workbench.action.openSettings', 'sun.server.command');
  }
}

async function reportStartFailure(
  context: vscode.ExtensionContext,
  target: Target,
  detail: string,
): Promise<void> {
  const settings = '打开设置';
  const commandLine = [target.command, ...target.args].join(' ');
  // PATH 上那份 sun 可能还没 `lsp`（CLI 重写中）。这时明确给出开发期入口，
  // 比让用户自己去翻 target/ 强。
  const example = target.source === 'PATH' ? devExample(context) : undefined;
  const hint = example
    ? ` 也可以先把 \`sun.server.command\` 设成 ${example}（开发期过渡入口）。`
    : '';
  const picked = await vscode.window.showErrorMessage(
    `Sun 语言服务启动失败（${target.source}：${commandLine}）。可能这份 sun 还没有 lsp 子命令。` +
      `${detail}${hint}`,
    settings,
  );
  if (picked === settings) {
    void vscode.commands.executeCommand('workbench.action.openSettings', 'sun.server.command');
  }
}
