/**
 * 全仓 GraphStage 分层方向静态契约。
 *
 * GraphStageProps 的必填判别联合 `layoutDirection` 负责在编译期拦截漏传；这里再用 AST 锁定：
 * - 生产源码恰好 9 个 `<GraphStage>` 调用点：8 个分层图显式声明对象形态 `layoutDirection`
 *   并接共享 `useGraphDirection`；DSM 固定坐标局部拓扑显式声明 `"fixed"`；
 * - `GraphStage` 导出公共 `GraphDirectionContext` / `<DirectedHandles />`，对象形态才把方向透传给控制岛；
 * - 平台外（除泳道 FlowSwimlane 豁免）不再手写 `<Handle>` 模板、`Position.Left/Right/Top/Bottom`
 *   直接方位、方向三元或节点 `data.direction`。DSM 局部拓扑也走公共 GraphStage，不再单飞 ReactFlow。
 */

import { readdirSync, readFileSync } from "node:fs";
import { dirname, join, relative } from "node:path";
import { fileURLToPath } from "node:url";
import ts from "typescript";
import { describe, expect, it } from "vitest";

const SRC_ROOT = dirname(fileURLToPath(import.meta.url));

interface ExpectedGraphStageFile {
  graphStages: number;
  initials: string[];
  /** 固定坐标只读图：显式 `layoutDirection="fixed"`，不接方向 hook。 */
  fixed?: boolean;
}

const EXPECTED_GRAPH_STAGE_FILES: Record<string, ExpectedGraphStageFile> = {
  "views/arch/ArchView.tsx": { graphStages: 1, initials: ["DOWN"] },
  "views/dsm/DsmLocalGraph.tsx": { graphStages: 1, initials: [], fixed: true },
  "views/data-model/DataModelView.tsx": { graphStages: 1, initials: ["RIGHT"] },
  "views/domains/DomainGovernanceView.tsx": { graphStages: 1, initials: ["RIGHT"] },
  "views/explore/ButterflyView.tsx": { graphStages: 1, initials: ["RIGHT"] },
  "views/explore/PathQueryPane.tsx": { graphStages: 1, initials: ["RIGHT"] },
  "views/flow/FlowGroupGraph.tsx": { graphStages: 1, initials: ["RIGHT"] },
  "views/flow/FlowEventsGraph.tsx": { graphStages: 1, initials: ["RIGHT"] },
  "views/flow/FlowExecutionCanvas.tsx": { graphStages: 1, initials: ["DOWN"] },
};

/** 零豁免：生产环境所有 ReactFlow `<Handle>` 与方位选择都由平台组件 GraphStage / DirectedHandles 承载。 */
const HANDLE_EXEMPT_FILES: string[] = [];
const PLATFORM_HANDLE_FILE = "components/shell/GraphStage.tsx";
const PLATFORM_DIRECTION_MODEL_FILE = "shared/graphDirection.ts";

function productionTsFiles(directory: string): string[] {
  const result: string[] = [];
  for (const entry of readdirSync(directory, { withFileTypes: true })) {
    const full = join(directory, entry.name);
    if (entry.isDirectory()) result.push(...productionTsFiles(full));
    else if (/\.tsx?$/.test(entry.name) && !/\.test\.tsx?$/.test(entry.name)) result.push(full);
  }
  return result;
}

function parse(file: string): ts.SourceFile {
  return ts.createSourceFile(file, readFileSync(file, "utf8"), ts.ScriptTarget.Latest, true, file.endsWith(".tsx") ? ts.ScriptKind.TSX : ts.ScriptKind.TS);
}

function tagName(node: ts.JsxOpeningLikeElement): string {
  return node.tagName.getText();
}

function jsxAttributeNames(node: ts.JsxOpeningLikeElement): string[] {
  return node.attributes.properties.flatMap((prop) => ts.isJsxAttribute(prop) ? [prop.name.getText()] : []);
}

function jsxAttribute(node: ts.JsxOpeningLikeElement, name: string): ts.JsxAttribute | undefined {
  return node.attributes.properties.find((prop): prop is ts.JsxAttribute => (
    ts.isJsxAttribute(prop) && prop.name.getText() === name
  ));
}

function visitAll(root: ts.Node, visit: (node: ts.Node) => void): void {
  visit(root);
  ts.forEachChild(root, (child) => visitAll(child, visit));
}

function isHandlePositionAccess(node: ts.Node): boolean {
  if (!ts.isPropertyAccessExpression(node)) return false;
  const expression = node.expression;
  return ts.isIdentifier(expression)
    && expression.text === "Position"
    && ["Left", "Right", "Top", "Bottom"].includes(node.name.text);
}

/** 子树里是否直接出现 React Flow 方位（`Position.Left/Right/Top/Bottom`、小写方位字面量或 `<Handle>`）。 */
function containsHandlePosition(node: ts.Node): boolean {
  let found = false;
  visitAll(node, (child) => {
    if (found) return;
    if (isHandlePositionAccess(child)) {
      found = true;
      return;
    }
    if ((ts.isJsxSelfClosingElement(child) || ts.isJsxOpeningElement(child)) && tagName(child) === "Handle") {
      found = true;
      return;
    }
    if ((ts.isStringLiteral(child) || ts.isNoSubstitutionTemplateLiteral(child))
      && ["left", "right", "top", "bottom"].includes(child.text)) {
      const parent = child.parent;
      // 只关心方位三元/替身，不误伤普通的左/右文案或 CSS 属性值。
      if (parent && ts.isConditionalExpression(parent)) found = true;
    }
  });
  return found;
}

describe("全仓 GraphStage 方向必填与共享模型防回归", () => {
  it("生产环境恰好 9 个 <GraphStage>：分层图接共享方向 hook，固定坐标局部拓扑显式 fixed 并使用 DirectedHandles", () => {
    const files = productionTsFiles(SRC_ROOT);
    const foundFiles: string[] = [];
    let totalGraphStages = 0;

    for (const file of files) {
      const rel = relative(SRC_ROOT, file).split("\\").join("/");
      const source = parse(file);
      const graphStageElements: ts.JsxOpeningLikeElement[] = [];
      const hookInitials: string[] = [];
      visitAll(source, (node) => {
        if (ts.isJsxSelfClosingElement(node) || ts.isJsxOpeningElement(node)) {
          if (tagName(node) === "GraphStage") graphStageElements.push(node);
        }
        if (ts.isCallExpression(node) && ts.isIdentifier(node.expression) && node.expression.text === "useGraphDirection") {
          const first = node.arguments[0];
          hookInitials.push(first && ts.isStringLiteral(first) ? first.text : "");
        }
      });

      if (graphStageElements.length > 0) foundFiles.push(rel);
      for (const element of graphStageElements) {
        const attrs = jsxAttributeNames(element);
        expect(attrs, `${rel} GraphStage 缺必填 layoutDirection`).toContain("layoutDirection");
        expect(attrs, `${rel} 旧 direction prop 必须已移除`).not.toContain("direction");
        expect(attrs, `${rel} 旧 onToggleDirection prop 必须已移除`).not.toContain("onToggleDirection");

        const layoutDirection = jsxAttribute(element, "layoutDirection");
        expect(layoutDirection?.initializer, `${rel} layoutDirection 不能是裸布尔属性`).toBeDefined();
        const initializer = layoutDirection!.initializer!;
        if (EXPECTED_GRAPH_STAGE_FILES[rel]?.fixed) {
          expect(
            ts.isStringLiteral(initializer) && initializer.text === "fixed",
            `${rel} 固定坐标图必须显式写 layoutDirection="fixed"`,
          ).toBe(true);
        } else {
          expect(ts.isJsxExpression(initializer), `${rel} layoutDirection 需为 JSX 表达式`).toBe(true);
          const expression = (initializer as ts.JsxExpression).expression;
          expect(expression && ts.isObjectLiteralExpression(expression), `${rel} 分层图必须使用对象形态 layoutDirection`).toBe(true);
          const object = expression as ts.ObjectLiteralExpression;
          const propertyNames = object.properties.map((prop) => (
            ts.isShorthandPropertyAssignment(prop) || ts.isPropertyAssignment(prop)
              ? prop.name.getText()
              : prop.getText()
          ));
          expect(propertyNames.sort(), `${rel} layoutDirection 只应包含 direction/onToggle`).toEqual(["direction", "onToggle"]);
          for (const prop of object.properties) {
            if (ts.isShorthandPropertyAssignment(prop)) {
              expect(prop.name.text, `${rel} layoutDirection 仅支持 direction/onToggle`).toBe("direction");
              continue;
            }
            expect(ts.isPropertyAssignment(prop), `${rel} layoutDirection 属性不可为访问器/展开`).toBe(true);
            if (!ts.isPropertyAssignment(prop)) continue;
            if (prop.name.getText() === "direction") {
              expect(prop.initializer.getText(), `${rel} layoutDirection.direction 应取本地 hook 的 direction`).toBe("direction");
            } else if (prop.name.getText() === "onToggle") {
              expect(prop.initializer.getText(), `${rel} layoutDirection.onToggle 应接共享 hook 的 toggleDirection`).toContain("toggleDirection");
            }
          }
        }
      }

      if (rel in EXPECTED_GRAPH_STAGE_FILES) {
        const expected = EXPECTED_GRAPH_STAGE_FILES[rel]!;
        expect(graphStageElements, rel).toHaveLength(expected.graphStages);
        expect(hookInitials.sort(), `${rel} useGraphDirection 初始方向`).toEqual([...expected.initials].sort());
        const text = readFileSync(file, "utf8");
        expect(text, `${rel} 自定义节点必须走公共 <DirectedHandles />`).toContain("<DirectedHandles");
        expect(text, `${rel} 不允许再手写 graphHandlePositions`).not.toContain("graphHandlePositions(");
        totalGraphStages += graphStageElements.length;
      } else {
        expect(graphStageElements, `未登记的新 GraphStage 调用点 ${rel}`).toHaveLength(0);
      }
    }

    expect(foundFiles.sort()).toEqual(Object.keys(EXPECTED_GRAPH_STAGE_FILES).sort());
    expect(totalGraphStages).toBe(9);
  });

  it("layoutDirection 是必填判别联合；GraphStage 导出 GraphDirectionContext / DirectedHandles，对象形态才透传给控制岛", () => {
    const source = parse(join(SRC_ROOT, PLATFORM_HANDLE_FILE));
    const text = readFileSync(join(SRC_ROOT, PLATFORM_HANDLE_FILE), "utf8");
    const propNames: string[] = [];
    let layoutDirectionRequired = false;
    let layoutDirectionType = "";
    let directedHandlesProps: string[] = [];
    let islandAttributes = "";

    visitAll(source, (node) => {
      if (ts.isInterfaceDeclaration(node) && node.name.text === "GraphStageProps") {
        for (const member of node.members) {
          if (!ts.isPropertySignature(member)) continue;
          propNames.push(member.name.getText());
          if (member.name.getText() === "layoutDirection") {
            layoutDirectionRequired = member.questionToken === undefined;
            layoutDirectionType = member.type?.getText() ?? "";
          }
        }
      }
      if (ts.isInterfaceDeclaration(node) && node.name.text === "DirectedHandlesProps") {
        directedHandlesProps = node.members.flatMap((member) => (
          ts.isPropertySignature(member) ? [member.name.getText()] : []
        ));
      }
      if ((ts.isJsxSelfClosingElement(node) || ts.isJsxOpeningElement(node)) && tagName(node) === "FlowCanvasControlIsland") {
        islandAttributes = node.attributes.properties.map((prop) => prop.getText()).join("\n");
      }
    });

    expect(layoutDirectionRequired).toBe(true);
    expect(layoutDirectionType).toBe("GraphLayoutDirection");
    expect(propNames).not.toContain("direction");
    expect(propNames).not.toContain("onToggleDirection");
    expect(propNames).toContain("layoutDirection");

    // 公共 context 与 <DirectedHandles /> 均由 GraphStage 模块导出。
    expect(text).toMatch(/export const GraphDirectionContext = createContext<GraphDirection>\("RIGHT"\)/);
    expect(text).toContain("export function DirectedHandles(");
    expect(text).toContain("useContext(GraphDirectionContext)");
    expect(text).toContain("graphHandlePositions(direction)");
    expect(text).toContain("position={positions.target}");
    expect(text).toContain("position={positions.source}");
    expect(directedHandlesProps.sort()).toEqual(["isConnectable", "source", "target"]);

    // 对象形态才传 direction/onToggleDirection；"fixed" 走空对象，不渲染方向按钮。
    expect(islandAttributes).toContain("onToggleDirection ? { direction, onToggleDirection } : {}");

    // 判别联合定义在公共 shared/graphDirection.ts：{ direction: GraphDirection; onToggle(): void } | "fixed"。
    const model = parse(join(SRC_ROOT, PLATFORM_DIRECTION_MODEL_FILE));
    const unions: ts.TypeNode[] = [];
    visitAll(model, (node) => {
      if (ts.isTypeAliasDeclaration(node) && node.name.text === "GraphLayoutDirection") {
        unions.push(node.type);
      }
    });
    expect(unions).toHaveLength(1);
    expect(ts.isUnionTypeNode(unions[0]!)).toBe(true);
    const members = (unions[0] as ts.UnionTypeNode).types;
    const fixedLiteral = members.find((member): member is ts.LiteralTypeNode => (
      ts.isLiteralTypeNode(member) && ts.isStringLiteral(member.literal) && member.literal.text === "fixed"
    ));
    expect(fixedLiteral).toBeDefined();
    const objectMember = members.find((member): member is ts.TypeLiteralNode => ts.isTypeLiteralNode(member));
    expect(objectMember).toBeDefined();
    const directionMember = objectMember!.members.find((member) => member.name?.getText() === "direction");
    const toggleMember = objectMember!.members.find((member) => member.name?.getText() === "onToggle");
    expect(directionMember && ts.isPropertySignature(directionMember)).toBe(true);
    expect((directionMember as ts.PropertySignature).type?.getText()).toBe("GraphDirection");
    expect(toggleMember && ts.isMethodSignature(toggleMember)).toBe(true);
    expect((toggleMember as ts.MethodSignature).parameters).toHaveLength(0);
    expect((toggleMember as ts.MethodSignature).type?.getText()).toBe("void");
  });

  it("底层 FlowCanvasControlIsland 的方向属性只由 GraphStage 传；其它直接使用者仅为泳道 FlowSwimlane", () => {
    const files = productionTsFiles(SRC_ROOT);
    const directionalIslands: string[] = [];
    const nonDirectionalIslands: string[] = [];
    for (const file of files) {
      const rel = relative(SRC_ROOT, file).split("\\").join("/");
      const source = parse(file);
      visitAll(source, (node) => {
        if (!(ts.isJsxSelfClosingElement(node) || ts.isJsxOpeningElement(node))) return;
        if (tagName(node) !== "FlowCanvasControlIsland") return;
        const attrs = jsxAttributeNames(node);
        const passesDirection = attrs.includes("direction")
          || attrs.includes("onToggleDirection")
          || node.attributes.properties.some((prop) => (
            ts.isJsxSpreadAttribute(prop)
            && /\bdirection\b/.test(prop.getText())
            && /onToggleDirection/.test(prop.getText())
          ));
        if (passesDirection) directionalIslands.push(rel);
        else nonDirectionalIslands.push(rel);
      });
    }
    expect(directionalIslands).toEqual([PLATFORM_HANDLE_FILE]);
    expect(nonDirectionalIslands).toEqual([]);
  });

  it("平台外没有重复 Handle 模板：仅 DirectedHandles 与豁免底层使用 <Handle>/Position 方位，节点不再手写方向三元或 data.direction", () => {
    const files = productionTsFiles(SRC_ROOT);
    const handleFiles: string[] = [];
    const directPositionFiles: string[] = [];
    const helperCallFiles: string[] = [];
    const directionTernaryViolations: string[] = [];
    const nodeDataDirectionViolations: string[] = [];

    for (const file of files) {
      const rel = relative(SRC_ROOT, file).split("\\").join("/");
      const source = parse(file);
      const text = readFileSync(file, "utf8");
      if (text.includes("graphHandlePositions(")) helperCallFiles.push(rel);

      visitAll(source, (node) => {
        if (ts.isJsxSelfClosingElement(node) || ts.isJsxOpeningElement(node)) {
          if (tagName(node) === "Handle" && !handleFiles.includes(rel)) handleFiles.push(rel);
          for (const prop of node.attributes.properties) {
            if (!ts.isJsxAttribute(prop) || prop.name.getText() !== "position") continue;
            const initializer = prop.initializer;
            if (initializer && ts.isJsxExpression(initializer) && initializer.expression && isHandlePositionAccess(initializer.expression)) {
              if (!directPositionFiles.includes(rel)) directPositionFiles.push(rel);
            }
          }
        }
        if (ts.isConditionalExpression(node)
          && /\bdirection\b/.test(node.condition.getText())
          && (containsHandlePosition(node.whenTrue) || containsHandlePosition(node.whenFalse))) {
          directionTernaryViolations.push(`${rel}:${source.getLineAndCharacterOfPosition(node.getStart(source)).line + 1}`);
        }
        if (ts.isPropertyAccessExpression(node)
          && node.name.text === "direction"
          && ts.isIdentifier(node.expression)
          && node.expression.text === "data") {
          nodeDataDirectionViolations.push(`${rel}:${source.getLineAndCharacterOfPosition(node.getStart(source)).line + 1}`);
        }
      });
    }

    expect(handleFiles.sort()).toEqual([PLATFORM_HANDLE_FILE, ...HANDLE_EXEMPT_FILES].sort());
    expect(directPositionFiles).toEqual([]);
    // graphHandlePositions 仅存在于公共模型定义与 GraphStage 的 <DirectedHandles /> 实现。
    expect(helperCallFiles.sort()).toEqual([PLATFORM_HANDLE_FILE, PLATFORM_DIRECTION_MODEL_FILE].sort());
    // 唯一合法的手写方向三元在平台 helper graphHandlePositions 内部；节点代码不得再有。
    expect(directionTernaryViolations).toHaveLength(1);
    expect(directionTernaryViolations[0]!.startsWith(`${PLATFORM_DIRECTION_MODEL_FILE}:`)).toBe(true);
    expect(nodeDataDirectionViolations).toEqual([]);
  });
});
