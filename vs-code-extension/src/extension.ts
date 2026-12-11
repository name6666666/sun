// Sun 扩展的入口：把 `sun-lsp-server`（Rust 写的）拉起来，剩下交给语言服务器。
//
// 这里刻意只做**传输层**：选二进制、启动/停止、配置变了重启。染色、补全、跳转、
// 重命名全在 Rust 那边实现，TS 侧不再重复一遍语言逻辑。

import * as fs from 'node:fs';
import * as path from 'node:path';
import * as vscode from 'vscode';
import {
  type Executable,
  LanguageClient,
  type LanguageClientOptions,
  TransportKind,
} from 'vscode-languageclient/node';

const BIN = process.platform === 'win32' ? 'sun-lsp-server.exe' : 'sun-lsp-server';
const CLIENT_ID = 'sun';
const CLIENT_NAME = 'Sun Language Server';

let client: LanguageClient | undefined;
let watcher: vscode.FileSystemWatcher | undefined;

export async function activate(context: vscode.ExtensionContext): Promise<void> {
  context.subscriptions.push({ dispose: () => void stop() });

  const command = resolveServer(context);
  if (!command) {
    const settings = '配置 sun.server.path';
    const picked = await vscode.window.showErrorMessage(
      '找不到 sun-lsp-server。在仓库里开发时先跑 `cargo build --bin sun-lsp-server`；' +
        '否则请在设置里填 sun.server.path。',
      settings,
    );
    if (picked === settings) {
      void vscode.commands.executeCommand('workbench.action.openSettings', 'sun.server.path');
    }
    return;
  }

  await start(command);

  // 换二进制（比如从 debug 切到 release）时不需要重载窗口
  context.subscriptions.push(
    vscode.workspace.onDidChangeConfiguration(async (e) => {
      if (!e.affectsConfiguration('sun.server.path')) {
        return;
      }
      await stop();
      const next = resolveServer(context);
      if (next) {
        await start(next);
      } else {
        void vscode.window.showWarningMessage('sun.server.path 指向的程序不存在，语言服务已停止。');
      }
    }),
  );
}

export async function deactivate(): Promise<void> {
  await stop();
}

async function start(command: string): Promise<void> {
  // stdio 传输：服务器从 stdin 读 JSON-RPC，往 stdout 写，和命令行里手跑完全一样。
  const server: Executable = {
    command,
    args: [],
    transport: TransportKind.stdio,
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
  await client.start();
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
    // 启动失败过（比如二进制跑不起来）时 stop 也会抛，这里没必要再报一次
  }
}

/// 找 `sun-lsp-server`：设置 > 扩展自带 > 仓库里的 target（开发期）。
function resolveServer(context: vscode.ExtensionContext): string | undefined {
  const configured = vscode.workspace.getConfiguration('sun').get<string>('server.path')?.trim();
  if (configured) {
    const resolved = resolveConfigured(configured);
    if (resolved) {
      return resolved;
    }
  }

  // vsce 的平台目标名和 `process.platform-process.arch` 一致（win32-x64 / darwin-arm64 / linux-x64）
  const platform = `${process.platform}-${process.arch}`;
  const bundled = path.join(context.extensionPath, 'bin', platform, BIN);
  if (isFile(bundled)) {
    return bundled;
  }

  // 开发期：扩展目录的上一级就是仓库根，cargo 的产物在 target/<profile>/
  const repo = path.resolve(context.extensionPath, '..');
  for (const profile of ['debug', 'release']) {
    const candidate = path.join(repo, 'target', profile, BIN);
    if (isFile(candidate)) {
      return candidate;
    }
  }
  return undefined;
}

/// 设置里填的可以是可执行文件本身，也可以是它所在的目录。
function resolveConfigured(configured: string): string | undefined {
  const expanded = configured
    .replace(/^\$\{workspaceFolder\}/, vscode.workspace.workspaceFolders?.[0]?.uri.fsPath ?? '')
    .replace(/^~/, process.env.USERPROFILE ?? process.env.HOME ?? '');

  const p = path.resolve(expanded);
  if (isFile(p)) {
    return p;
  }
  const inDir = path.join(p, BIN);
  return isFile(inDir) ? inDir : undefined;
}

function isFile(p: string): boolean {
  try {
    return fs.statSync(p).isFile();
  } catch {
    return false;
  }
}
