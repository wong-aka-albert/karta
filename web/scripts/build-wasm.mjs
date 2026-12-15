import { spawnSync } from "node:child_process";
import { copyFileSync, mkdirSync, renameSync, rmSync, statSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const scripts = dirname(fileURLToPath(import.meta.url));
const web = resolve(scripts, "..");
const root = resolve(web, "..");
const outDir = resolve(root, "target/wasm-pure");
const input = resolve(root, "target/wasm32-unknown-unknown/wasm-release/karta_viz_web.wasm");

function run(command, args, cwd = root, env = process.env) {
  const result = spawnSync(command, args, {
    cwd,
    stdio: "inherit",
    env,
  });
  if (result.error) throw result.error;
  if (result.status !== 0) throw new Error(`${command} exited with ${result.status}`);
}

// 体积开关(只影响 wasm 产物,不改行为):
// - `panic_immediate_abort`:panic 只落 `unreachable`,不格式化消息;
// - `location-detail=none`:去掉 panic 位置字符串;
// - `optimize_for_size`:std 按体积优化。
// 三者合计为 Phase 3 的新视图腾出约 20 KiB(体积只观测,不设门禁)。
run(
  "cargo",
  [
    "+nightly",
    "build",
    "-Z", "build-std=std,panic_abort",
    "-Z", "build-std-features=optimize_for_size",
    "-p", "karta-viz-web",
    "--target", "wasm32-unknown-unknown",
    "--profile", "wasm-release",
  ],
  root,
  {
    ...process.env,
    RUSTFLAGS:
      `${process.env.RUSTFLAGS ?? ""} -Z location-detail=none -Z unstable-options -C panic=immediate-abort`.trim(),
  },
);
rmSync(outDir, { recursive: true, force: true });
run("wasm-bindgen", [
  "--target", "web",
  "--remove-name-section",
  "--remove-producers-section",
  "--out-dir", outDir,
  input,
]);
const wasm = resolve(outDir, "karta_viz_web_bg.wasm");
const optimized = resolve(outDir, "karta_viz_web_bg.opt.wasm");
run(process.execPath, [
  resolve(web, "node_modules/binaryen/bin/wasm-opt"),
  "-Oz", "--converge", "--enable-bulk-memory", "--strip-debug", "--strip-producers", wasm, "-o", optimized,
], web);
renameSync(optimized, wasm);
// vite build 从 web/public/wasm 复制产物到 dist/wasm；同步到那里，部署不再依赖手工拷贝。
const publicWasm = resolve(web, "public/wasm");
mkdirSync(publicWasm, { recursive: true });
for (const name of [
  "karta_viz_web.js",
  "karta_viz_web.d.ts",
  "karta_viz_web_bg.wasm",
  "karta_viz_web_bg.wasm.d.ts",
]) {
  copyFileSync(resolve(outDir, name), resolve(publicWasm, name));
}
const bytes = statSync(wasm).size;
// 体积只观测、不设门禁:导出器与 11 个视图映射都要进包体,压到某个数字不是目标。
// 真要盯体积,看这里的数字和 git 历史,而不是让构建失败挡住功能。
const kib = bytes / 1024;
console.log(`karta_viz_web_bg.wasm: ${bytes} bytes (${kib.toFixed(1)} KiB)`);
if (kib >= 500) {
  console.warn(`提示:WASM 已 ${kib.toFixed(1)} KiB;如果确实在意,先看是哪个视图把代码拉进来的。`);
}
