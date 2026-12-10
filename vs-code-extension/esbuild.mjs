// 扩展打包：把 src/extension.ts 连同 node_modules 里的 vscode-languageclient 打成
// 一个 CJS 文件。`vscode` 是宿主注入的，必须 external；其余全塞进来，
// 这样 vsix 里不需要 node_modules。
import esbuild from 'esbuild';

const production = process.argv.includes('--production');
const watch = process.argv.includes('--watch');

const ctx = await esbuild.context({
  entryPoints: ['src/extension.ts'],
  outfile: 'dist/extension.js',
  bundle: true,
  format: 'cjs',
  platform: 'node',
  target: 'node20',
  external: ['vscode'],
  sourcemap: !production,
  minify: production,
  logLevel: 'info',
});

if (watch) {
  await ctx.watch();
  console.log('[watch] 改 src/ 后自动重新打包');
} else {
  await ctx.rebuild();
  await ctx.dispose();
}
