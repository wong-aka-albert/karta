import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";

const css = readFileSync(fileURLToPath(new URL("./tokens.css", import.meta.url)), "utf8");

function readBlock(selectorPattern: RegExp): Record<string, string> {
  const body = selectorPattern.exec(css)?.[1];
  expect(body, `missing block for ${selectorPattern}`).toBeTruthy();
  const tokens: Record<string, string> = {};
  for (const match of body!.matchAll(/(--[\w-]+)\s*:\s*([^;]+);/g)) {
    tokens[match[1]!] = match[2]!.trim();
  }
  return tokens;
}

const light = readBlock(/:root,\s*\[data-theme="light"\]\s*\{([^}]+)\}/);
const dark = readBlock(/\[data-theme="dark"\]\s*\{([^}]+)\}/);

describe("L3.5 palette tokens", () => {
  it("uses the exact pure-neutral scale in light and dark themes", () => {
    expect(light).toMatchObject({
      "--bg-canvas": "#FFFFFF",
      "--bg-shell": "#FAFAFA",
      "--bg-card": "#FFFFFF",
      "--border-subtle": "#E6E6E8",
      "--border-hi": "#D4D4D8",
      "--text-primary": "#0A0A0C",
      "--text-secondary": "#52525B",
      "--text-muted": "#71717A",
    });
    expect(dark).toMatchObject({
      "--bg-canvas": "#0E0E10",
      "--bg-shell": "#141417",
      "--bg-card": "#1C1C20",
      "--border-subtle": "#27272A",
      "--border-hi": "#3F3F46",
      "--text-primary": "#F4F4F5",
      "--text-secondary": "#D4D4D8",
      "--text-muted": "#A1A1AA",
    });
  });

  it("converges on the four semantic accents and maps legacy aliases to them", () => {
    for (const tokens of [light, dark]) {
      const [blue, green, amber, red] =
        tokens === light
          ? ["#2F75C3", "#4D8F3B", "#C2781F", "#D94646"]
          : ["#6EA8E5", "#6EC058", "#E5A94C", "#F26B6B"];
      expect(tokens["--accent"]).toBe(blue);
      expect(tokens["--sem-trait"]).toBe(green);
      expect(tokens["--sem-fn"]).toBe(amber);
      expect(tokens["--sem-risk"]).toBe(red);
      expect(tokens["--data-write"]).toBe(amber);
      expect(tokens["--mfas-break"]).toBe(amber);
      expect(tokens["--data-read"]).toBe(blue);

      const neutral = new Set(["#0A0A0C", "#52525B", "#71717A", "#A1A1AA", "#D4D4D8", "#E6E6E8"]);
      const allowed = new Set([blue, green, amber, red, ...neutral]);
      for (const name of [
        "--sem-struct", "--sem-trait", "--sem-fn", "--sem-mod", "--sem-risk",
        "--sem-external", "--sem-manifest", "--impact-0", "--impact-1", "--impact-2",
        "--impact-3", "--data-read", "--data-write", "--data-fk", "--mfas-break",
      ]) {
        expect(allowed.has(tokens[name]!), `${name}=${tokens[name]} must be one of 4 accents or neutral`).toBe(true);
      }
    }
  });

  it("derives translucent 13% accent surfaces and 35% accent borders via color-mix", () => {
    for (const tokens of [light, dark]) {
      for (const prefix of ["--accent", "--sem-trait", "--sem-fn", "--sem-risk"]) {
        const base = tokens[prefix]!;
        const colorRef = prefix === "--accent" ? "var(--accent)" : base.startsWith("#") ? `var(${prefix})` : base;
        expect(tokens[`${prefix}-bg`]).toBe(`color-mix(in srgb, ${colorRef} 13%, transparent)`);
        expect(tokens[`${prefix}-border`]).toBe(`color-mix(in srgb, ${colorRef} 35%, transparent)`);
      }
    }
  });

  it("preserves every pre-existing token name and drops legacy warm palettes", () => {
    const legacyNames = [
      "--bg-canvas", "--bg-shell", "--bg-card", "--bg-hover", "--bg-container",
      "--border-subtle", "--border-hi", "--text-primary", "--text-secondary", "--text-muted",
      "--accent", "--accent-bg", "--accent-contrast", "--scroll-thumb", "--scroll-thumb-hover",
      "--card-shadow", "--backdrop-scrim", "--sem-struct", "--sem-trait", "--sem-fn", "--sem-mod",
      "--sem-risk", "--sem-external", "--impact-0", "--impact-1", "--impact-2", "--impact-3",
      "--edge-default", "--edge-ref", "--grid-dot", "--minimap-mask", "--dsm-cycle",
      "--dsm-cycle-hi", "--dsm-crosshair", "--data-read", "--data-write", "--data-fk",
      "--sem-manifest", "--mfas-break", "--dsm-blue", "--dsm-green", "--dsm-mutual",
      "--tok-kw", "--tok-str", "--tok-cmt", "--tok-type", "--tok-num", "--mono",
    ];
    for (const name of legacyNames) {
      expect(light[name], `light ${name}`).toBeTruthy();
      expect(dark[name] || light[name], `dark ${name}`).toBeTruthy();
    }
    for (const legacyHex of [
      "#FAF9F7", "#F5F4F0", "#ECEAE3", "#F2F0EB", "#E6E3DC", "#D1CDC4",
      "#FAFAFB", "#F4F5F7", "#E5E7EB",
      "#C83226", "#B45309", "#9D3673", "#7C3AED", "#78756E", "#DFDCD4",
      "#6CCEFE", "#47BD91", "#FBC456", "#E383BB", "#F9725A",
    ]) {
      expect(css.toUpperCase()).not.toContain(legacyHex);
    }
  });

  it("统一 Flow v2 样式只引用亮暗主题都真实定义的 token，且不再残留旧工具条样式", () => {
    const flowV2 = readFileSync(fileURLToPath(new URL("./flow-v2.css", import.meta.url)), "utf8");
    const defined = new Set([...Object.keys(light), ...Object.keys(dark)]);
    const referenced = new Set<string>();
    for (const match of flowV2.matchAll(/var\((--[\w-]+)/g)) referenced.add(match[1]!);
    expect(referenced.size).toBeGreaterThan(10);
    expect([...referenced].filter((name) => !defined.has(name))).toEqual([]);
    for (const legacy of [
      "--border-default", "--border-strong", "--accent-soft", "--surface-hover",
      "--surface-1", "--surface-2", "--surface-3", "--sem-warn", "--sem-good", "--font-mono",
    ]) expect(flowV2).not.toContain(legacy);
    expect(flowV2).not.toContain(".flow-inline-toolbar");
    expect(flowV2).not.toContain(".flow-inline-toggle");
  });
});
