// 把 cargo 产出的 sun-lsp-server 摆到扩展里，然后打一个平台特定的 vsix 到
// `target/vsix/`。
//
// 为什么不做进 build.rs：build.rs 的语义是「cargo build 时产出编译产物」，它会在
// 每次 build / check / test 里跑。让它去调 cargo、npm、vsce，等于让「编译一个
// 编译器」绑定 Node 生态，还会把 vsix 塞进 cargo 的 fingerprint（产物每次不同 →
// 无限重跑）。打包是分发步骤，一条 `npm run package` 就够了。
//
// 用法：
//   npm run package            # release + 当前平台
//   npm run stage -- --debug   # 只摆二进制，用 target/debug 的那份
import { spawnSync } from 'node:child_process';
import * as fs from 'node:fs';
import * as path from 'node:path';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const ext = path.resolve(here, '..');
const repo = path.resolve(ext, '..');
const isWindows = process.platform === 'win32';
const BIN = isWindows ? 'sun-lsp-server.exe' : 'sun-lsp-server';
const target = `${process.platform}-${process.arch}`;
const debug = process.argv.includes('--debug');

function run(command, args, cwd = repo) {
  const result = spawnSync(command, args, { stdio: 'inherit', cwd });
  if (result.error) {
    console.error(`跑不起来：${command}（${result.error.message}）`);
    process.exit(1);
  }
  if (result.status !== 0) {
    process.exit(result.status ?? 1);
  }
}

// 1. 编译 LSP（只编这一个 bin，不动 example 之类）
const profile = debug ? 'debug' : 'release';
console.log(`[stage] cargo build --${profile} --bin sun-lsp-server`);
run('cargo', ['build', ...(debug ? [] : ['--release']), '--bin', 'sun-lsp-server']);

// 2. 摆到扩展里：vsce 的平台目标和 `process.platform-process.arch` 同名
const built = path.join(repo, 'target', profile, BIN);
if (!fs.existsSync(built)) {
  console.error(`[stage] 找不到 ${built}`);
  process.exit(1);
}
const destDir = path.join(ext, 'bin', target);
fs.mkdirSync(destDir, { recursive: true });
const dest = path.join(destDir, BIN);
fs.copyFileSync(built, dest);
if (!isWindows) {
  fs.chmodSync(dest, 0o755);
}
console.log(`[stage] ${path.relative(repo, dest)}  ${(fs.statSync(dest).size / 1024 / 1024).toFixed(1)} MB`);

if (debug) {
  process.exit(0);
}

// 3. 打 vsix 到 target/vsix/（用本地装的 vsce，不依赖全局安装）
const vsce = path.join(ext, 'node_modules', '@vscode', 'vsce', 'vsce');
if (!fs.existsSync(vsce)) {
  console.error('[stage] 没装 @vscode/vsce，先跑 npm install');
  process.exit(1);
}
const outDir = path.join(repo, 'target', 'vsix');
fs.mkdirSync(outDir, { recursive: true });
const vsix = path.join(outDir, `sun-${target}.vsix`);
console.log(`[stage] vsce package --target ${target}`);
run(process.execPath, [vsce, 'package', '--target', target, '--out', vsix], ext);
console.log(`[stage] ${path.relative(repo, vsix)}  ${(fs.statSync(vsix).size / 1024 / 1024).toFixed(1)} MB`);
