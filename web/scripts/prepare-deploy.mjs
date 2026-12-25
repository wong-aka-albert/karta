import { copyFileSync, mkdirSync, readFileSync, statSync, writeFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

// 独立 WASM 演示站部署前的数据准备。
//
// Cloudflare 静态资源单文件上限 25 MiB。`.karta/graph.json` 带缩进约 35.8 MiB，
// 压成紧凑 JSON 后再去掉只供增量索引使用的 `unresolved` 约 22.7 MiB；`dropped`
// 是 treemap/audit 使用的盲区真值必须保留。生成物写入 web/public/，不入库。
//
// `unresolved` 是链接阶段输入，WASM 只读图不重建索引，GraphFile 反序列化缺省为空；
// 不修改 `.karta/graph.json` 原文件，只在部署副本上剔除。

const scripts = dirname(fileURLToPath(import.meta.url));
const web = resolve(scripts, "..");
const root = resolve(web, "..");
const publicDir = resolve(web, "public");
const maxAssetBytes = 25 * 1024 * 1024;

const jsonAssets = [
  ["graph.json", resolve(root, ".karta/graph.json")],
  ["manifest.json", resolve(root, ".karta/manifest.json")],
];
const rawAssets = [["karta.arch.toml", resolve(root, "karta.arch.toml")]];

mkdirSync(publicDir, { recursive: true });

for (const [name, source] of jsonAssets) {
  const original = readFileSync(source, "utf8");
  const parsed = JSON.parse(original);
  if (name === "graph.json") delete parsed.unresolved;
  const compact = JSON.stringify(parsed);
  const bytes = Buffer.byteLength(compact);
  if (bytes >= maxAssetBytes) {
    throw new Error(
      `${name} 压缩后 ${(bytes / 1024 / 1024).toFixed(2)} MiB，仍超过 Cloudflare 25 MiB 单文件上限`,
    );
  }
  writeFileSync(resolve(publicDir, name), compact);
  console.log(
    `${name}: ${(statSync(source).size / 1024 / 1024).toFixed(2)} MiB -> ${(bytes / 1024 / 1024).toFixed(2)} MiB`,
  );
}

for (const [name, source] of rawAssets) {
  const bytes = statSync(source).size;
  if (bytes >= maxAssetBytes) {
    throw new Error(`${name} ${(bytes / 1024 / 1024).toFixed(2)} MiB，超过 Cloudflare 25 MiB 单文件上限`);
  }
  copyFileSync(source, resolve(publicDir, name));
  console.log(`${name}: ${(bytes / 1024).toFixed(1)} KiB`);
}
