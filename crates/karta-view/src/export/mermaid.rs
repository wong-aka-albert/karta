//! Mermaid 渲染:flowchart / sequenceDiagram / classDiagram / erDiagram。
//!
//! 本文件包含:
//! - [`render`] —把 [`Diagram`] 渲染成 Mermaid 文本(带注释头与截断说明)。
//!
//! 纪律:只消费中间图的节点/分组/边顺序;ID 全部来自 [`IdMap`](super::common::IdMap),
//! 标签统一经过 [`clean_label`](super::common::clean_label),不把原始输入拼进结构边界。

use std::fmt::Write as _;

use super::common::{IdMap, clean_label, header};
use super::model::{Diagram, DiagramMode, ExportFormat, ExportView, NodeShape};

/// 渲染一份 Mermaid 图。
pub(crate) fn render(diagram: &Diagram, view: ExportView, format: ExportFormat) -> String {
    let mut out = header(diagram, view, format);
    let ids = IdMap::new(diagram);
    match diagram.mode {
        DiagramMode::Flow => render_flow(diagram, view, &ids, &mut out),
        DiagramMode::Sequence => render_sequence(diagram, &ids, &mut out),
        DiagramMode::Class => render_class(diagram, &ids, &mut out),
        DiagramMode::Er => render_er(diagram, &ids, &mut out),
    }
    out
}

fn direction(view: ExportView) -> &'static str {
    match view {
        ExportView::Architecture | ExportView::Dsm | ExportView::Treemap => "TB",
        _ => "LR",
    }
}

fn render_flow(diagram: &Diagram, view: ExportView, ids: &IdMap<'_>, out: &mut String) {
    let _ = writeln!(out, "flowchart {}", direction(view));
    // 分组必须「开 → 本组节点 → 关」:先开全部 subgraph 会让后一个嵌进前一个。
    for (index, group) in diagram.groups.iter().enumerate() {
        let _ = writeln!(
            out,
            "  subgraph g{index}[\"{}\"]",
            clean_label(&group.label)
        );
        for node in diagram
            .nodes
            .iter()
            .filter(|node| node.group == Some(index))
        {
            write_flow_node(node, ids, out, 4);
        }
        let _ = writeln!(out, "  end");
    }
    for node in diagram.nodes.iter().filter(|node| node.group.is_none()) {
        write_flow_node(node, ids, out, 2);
    }
    for edge in &diagram.edges {
        let (Some(src), Some(dst)) = (ids.get(&edge.src), ids.get(&edge.dst)) else {
            continue;
        };
        let arrow = if edge.warning {
            "==>"
        } else if edge.dashed {
            "-.->"
        } else {
            "-->"
        };
        if edge.label.is_empty() {
            let _ = writeln!(out, "  {src} {arrow} {dst}");
        } else {
            let _ = writeln!(out, "  {src} {arrow}|{}| {dst}", clean_label(&edge.label));
        }
    }
}

fn write_flow_node(node: &super::DiagramNode, ids: &IdMap<'_>, out: &mut String, indent: usize) {
    let Some(id) = ids.get(&node.raw_id) else {
        return;
    };
    let label = clean_label(&node.label);
    let padding = " ".repeat(indent);
    match node.shape {
        NodeShape::Api => {
            let _ = writeln!(out, "{padding}{id}([\"{label}\"])");
        }
        NodeShape::Database => {
            let _ = writeln!(out, "{padding}{id}[(\"{label}\")]");
        }
        NodeShape::Event => {
            let _ = writeln!(out, "{padding}{id}{{{{\"{label}\"}}}}");
        }
        NodeShape::Actor => {
            let _ = writeln!(out, "{padding}{id}(\"{label}\")");
        }
        NodeShape::Service | NodeShape::Box => {
            let _ = writeln!(out, "{padding}{id}[\"{label}\"]");
        }
    }
}

fn render_sequence(diagram: &Diagram, ids: &IdMap<'_>, out: &mut String) {
    let _ = writeln!(out, "sequenceDiagram");
    for node in &diagram.nodes {
        let Some(id) = ids.get(&node.raw_id) else {
            continue;
        };
        let _ = writeln!(out, "  participant {id} as {}", clean_label(&node.label));
    }
    for message in &diagram.messages {
        let (Some(from), Some(to)) = (ids.get(&message.from), ids.get(&message.to)) else {
            continue;
        };
        let _ = writeln!(out, "  {from}->>{to}: {}", clean_label(&message.label));
    }
    for hint in &diagram.hints {
        let _ = writeln!(out, "  %% note: {}", clean_label(hint));
    }
}

fn render_class(diagram: &Diagram, ids: &IdMap<'_>, out: &mut String) {
    let _ = writeln!(out, "classDiagram");
    for node in &diagram.nodes {
        let Some(id) = ids.get(&node.raw_id) else {
            continue;
        };
        let _ = writeln!(out, "  class {id}[\"{}\"] {{", clean_label(&node.label));
        for member in &node.members {
            let _ = writeln!(out, "    +{}", clean_label(member));
        }
        let _ = writeln!(out, "  }}");
    }
    for edge in &diagram.edges {
        let (Some(src), Some(dst)) = (ids.get(&edge.src), ids.get(&edge.dst)) else {
            continue;
        };
        let arrow = if edge.dashed { "..>" } else { "-->" };
        let _ = writeln!(out, "  {src} {arrow} {dst} : {}", clean_label(&edge.label));
    }
}

fn render_er(diagram: &Diagram, ids: &IdMap<'_>, out: &mut String) {
    let _ = writeln!(out, "erDiagram");
    for node in &diagram.nodes {
        let Some(id) = ids.get(&node.raw_id) else {
            continue;
        };
        // Mermaid 的实体名必须是标识符:展示名放注释,列摘要也放注释(不伪造类型)。
        let _ = writeln!(out, "  %% {} ({})", clean_label(&node.label), node.raw_id);
        if node.attributes.is_empty() {
            let _ = writeln!(out, "  {id} {{");
            let _ = writeln!(out, "  }}");
        } else {
            let _ = writeln!(out, "  {id} {{");
            for (index, attribute) in node.attributes.iter().enumerate() {
                let _ = writeln!(out, "    string c{index} \"{}\"", clean_label(attribute));
            }
            let _ = writeln!(out, "  }}");
        }
    }
    for edge in &diagram.edges {
        let (Some(src), Some(dst)) = (ids.get(&edge.src), ids.get(&edge.dst)) else {
            continue;
        };
        let _ = writeln!(
            out,
            "  {src} ||--o{{ {dst} : \"{}\"",
            clean_label(&edge.label)
        );
    }
}
