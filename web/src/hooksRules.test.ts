/**
 * React Rules-of-Hooks 静态 AST 守门测试。
 *
 * 检查 `web/src/` 下所有非测试 `.ts`/`.tsx` 文件，拦截：
 * 1. 同函数作用域内位于 `return` / `throw` 语句之后的 hook 调用（典型如 React #310）；
 * 2. 位于 `if`、三元表达式、`switch`、循环、`catch` 或逻辑短路右侧的 hook 调用。
 */

import { readFileSync, readdirSync } from "node:fs";
import { fileURLToPath } from "node:url";
import ts from "typescript";
import { describe, expect, it } from "vitest";

const srcDir = fileURLToPath(new URL("./", import.meta.url));

/** 递归收集 `web/src` 下所有非测试 TS/TSX 源文件。 */
function collectSourceFiles(directory: string, prefix = ""): string[] {
  const files: string[] = [];
  for (const entry of readdirSync(directory, { withFileTypes: true })) {
    const relative = prefix ? `${prefix}/${entry.name}` : entry.name;
    if (entry.isDirectory()) {
      files.push(...collectSourceFiles(`${directory}/${entry.name}`, relative));
    } else if (/\.(tsx?|ts)$/.test(entry.name) && !/\.test\.tsx?$/.test(entry.name)) {
      files.push(relative);
    }
  }
  return files;
}

/** 提取被调用的 React Hook 名称；非 Hook 调用返回 `null`。 */
function hookCalleeName(call: ts.CallExpression): string | null {
  const expr = call.expression;
  if (ts.isIdentifier(expr) && /^use[A-Z]/.test(expr.text)) {
    return expr.text;
  }
  if (
    ts.isPropertyAccessExpression(expr)
    && ts.isIdentifier(expr.expression)
    && expr.expression.text === "React"
    && /^use[A-Z]/.test(expr.name.text)
  ) {
    return `React.${expr.name.text}`;
  }
  return null;
}

function isFunctionBoundary(node: ts.Node): boolean {
  return (
    ts.isFunctionDeclaration(node)
    || ts.isFunctionExpression(node)
    || ts.isArrowFunction(node)
    || ts.isMethodDeclaration(node)
  );
}

/** 判断节点在当前函数作用域内是否包含 `return` 或 `throw`（不跨越嵌套函数）。 */
function containsReturnOrThrow(node: ts.Node): boolean {
  let found = false;
  function visit(child: ts.Node): void {
    if (found || isFunctionBoundary(child)) return;
    if (ts.isReturnStatement(child) || ts.isThrowStatement(child)) {
      found = true;
      return;
    }
    ts.forEachChild(child, visit);
  }
  ts.forEachChild(node, visit);
  if (ts.isReturnStatement(node) || ts.isThrowStatement(node)) {
    return true;
  }
  return found;
}

interface HookViolation {
  file: string;
  line: number;
  hook: string;
  reason: string;
}

function scanFunctionBody(
  sourceFile: ts.SourceFile,
  file: string,
  body: ts.Block,
  violations: HookViolation[],
): void {
  let seenReturnOrThrow = false;

  const inspectNode = (node: ts.Node, conditionalReason: string | null): void => {
    if (isFunctionBoundary(node)) {
      // 子函数拥有独立的调用帧与 hook 序列，单独递归扫描其自身体，不继承外层状态。
      const childBody = (node as ts.FunctionLikeDeclaration).body;
      if (childBody && ts.isBlock(childBody)) {
        scanFunctionBody(sourceFile, file, childBody, violations);
      } else if (childBody) {
        ts.forEachChild(childBody, (child) => {
          if (isFunctionBoundary(child)) {
            const grandBody = (child as ts.FunctionLikeDeclaration).body;
            if (grandBody && ts.isBlock(grandBody)) {
              scanFunctionBody(sourceFile, file, grandBody, violations);
            }
          }
        });
      }
      return;
    }

    if (ts.isCallExpression(node)) {
      const hook = hookCalleeName(node);
      if (hook) {
        const { line } = sourceFile.getLineAndCharacterOfPosition(node.getStart(sourceFile));
        if (conditionalReason) {
          violations.push({ file, line: line + 1, hook, reason: conditionalReason });
        } else if (seenReturnOrThrow) {
          violations.push({ file, line: line + 1, hook, reason: "出现在早退 return/throw 语句之后" });
        }
      }
    }

    if (ts.isIfStatement(node)) {
      inspectNode(node.expression, conditionalReason);
      inspectNode(node.thenStatement, conditionalReason ?? "位于 if 分支内");
      if (node.elseStatement) {
        inspectNode(node.elseStatement, conditionalReason ?? "位于 else 分支内");
      }
      return;
    }
    if (ts.isConditionalExpression(node)) {
      inspectNode(node.condition, conditionalReason);
      inspectNode(node.whenTrue, conditionalReason ?? "位于三元条件分支内");
      inspectNode(node.whenFalse, conditionalReason ?? "位于三元条件分支内");
      return;
    }
    if (ts.isSwitchStatement(node)) {
      inspectNode(node.expression, conditionalReason);
      inspectNode(node.caseBlock, conditionalReason ?? "位于 switch 分支内");
      return;
    }
    if (
      ts.isForStatement(node)
      || ts.isForInStatement(node)
      || ts.isForOfStatement(node)
      || ts.isWhileStatement(node)
      || ts.isDoStatement(node)
    ) {
      ts.forEachChild(node, (child) => inspectNode(child, conditionalReason ?? "位于循环内"));
      return;
    }
    if (ts.isCatchClause(node)) {
      ts.forEachChild(node, (child) => inspectNode(child, conditionalReason ?? "位于 catch 分支内"));
      return;
    }
    if (
      ts.isBinaryExpression(node)
      && (node.operatorToken.kind === ts.SyntaxKind.AmpersandAmpersandToken
        || node.operatorToken.kind === ts.SyntaxKind.BarBarToken
        || node.operatorToken.kind === ts.SyntaxKind.QuestionQuestionToken)
    ) {
      inspectNode(node.left, conditionalReason);
      inspectNode(node.right, conditionalReason ?? "位于逻辑短路分支右侧");
      return;
    }

    ts.forEachChild(node, (child) => inspectNode(child, conditionalReason));
  };

  for (const stmt of body.statements) {
    inspectNode(stmt, null);
    if (containsReturnOrThrow(stmt)) {
      seenReturnOrThrow = true;
    }
  }
}

describe("React Rules of Hooks 静态守门", () => {
  it("web/src 非测试源码中不允许在早退或条件分支内调用 Hook", () => {
    const files = collectSourceFiles(srcDir);
    expect(files.length).toBeGreaterThan(20);
    const violations: HookViolation[] = [];

    for (const file of files) {
      const fullPath = `${srcDir}/${file}`;
      const content = readFileSync(fullPath, "utf8");
      const kind = file.endsWith(".tsx") ? ts.ScriptKind.TSX : ts.ScriptKind.TS;
      const sourceFile = ts.createSourceFile(file, content, ts.ScriptTarget.Latest, true, kind);

      const walkTopLevel = (node: ts.Node): void => {
        if (isFunctionBoundary(node)) {
          const fnBody = (node as ts.FunctionLikeDeclaration).body;
          if (fnBody && ts.isBlock(fnBody)) {
            scanFunctionBody(sourceFile, file, fnBody, violations);
          }
          return;
        }
        ts.forEachChild(node, walkTopLevel);
      };
      ts.forEachChild(sourceFile, walkTopLevel);
    }

    expect(
      violations,
      violations.map((v) => `${v.file}:${v.line} ${v.hook} (${v.reason})`).join("\n"),
    ).toEqual([]);
  });
});
