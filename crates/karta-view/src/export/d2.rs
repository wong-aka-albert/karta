//! D2 渲染:嵌套容器、形状、虚线跨边界与 RED 告警样式。
//!
//! 本文件包含:
//! - [`render`] —把 [`Diagram`] 渲染成 D2 文本(注释头 + 容器 + 边样式)。
//!
//! 纪律:容器/节点/边顺序完全沿用中间图;ID 来自 [`IdMap`](super::common::IdMap),
//! 标签统一经过 [`clean_label`](super::common::clean_label)。

use std::collections::BTreeMap;
use std::fmt::Write as _;

use super::common::{IdMap, clean_label, header};
use super::model::{Diagram, DiagramMode, ExportFormat, ExportView, NodeShape};

/// 渲染一份 D2 图。
pub(crate) fn render(diagram: &Diagram, view: ExportView, format: ExportFormat) -> String {
    let mut out = header(diagram, view, format);
    let ids = IdMap::new(diagram);
    match diagram.mode {
        DiagramMode::Flow => render_flow(diagram, &ids, &mut out),
        DiagramMode::Sequence => render_sequence(diagram, &ids, &mut out),
        DiagramMode::Class => render_class(diagram, &ids, &mut out),
        DiagramMode::Er => render_er(diagram, &ids, &mut out),
    }
    out
}

fn shape_of(shape: NodeShape) -> &'static str {
    match shape {
        NodeShape::Api => "hexagon",
        NodeShape::Database => "cylinder",
        NodeShape::Event => "hexagon",
        NodeShape::Actor => "person",
        NodeShape::Service => "cloud",
        NodeShape::Box => "rectangle",
    }
}

fn render_flow(diagram: &Diagram, ids: &IdMap<'_>, out: &mut String) {
    for (index, group) in diagram.groups.iter().enumerate() {
        let _ = writeln!(out, "g{index}: \"{}\" {{", clean_label(&group.label));
        for node in diagram
            .nodes
            .iter()
            .filter(|node| node.group == Some(index))
        {
            write_node(node, ids, out, 2);
        }
        let _ = writeln!(out, "}}");
    }
    for node in diagram.nodes.iter().filter(|node| node.group.is_none()) {
        write_node(node, ids, out, 0);
    }
    // 节点定义在 `gN { … }` 容器里,跨容器连边必须带容器路径(`g0.n0 -> g1.n1`);
    // 只写 `n0 -> n1` 会被 D2 当成容器外新建的孤立节点。
    let group_of: BTreeMap<&str, usize> = diagram
        .nodes
        .iter()
        .filter_map(|node| node.group.map(|group| (node.raw_id.as_str(), group)))
        .collect();
    let endpoint = |raw: &str| -> Option<String> {
        let id = ids.get(raw)?;
        match group_of.get(raw) {
            Some(group) => Some(format!("g{group}.{id}")),
            None => Some(id.to_string()),
        }
    };
    for edge in &diagram.edges {
        let (Some(src), Some(dst)) = (endpoint(&edge.src), endpoint(&edge.dst)) else {
            continue;
        };
        let label = clean_label(&edge.label);
        if edge.label.is_empty() && !edge.dashed && !edge.warning {
            let _ = writeln!(out, "{src} -> {dst}");
            continue;
        }
        if !edge.dashed && !edge.warning {
            if label.is_empty() {
                let _ = writeln!(out, "{src} -> {dst}");
            } else {
                let _ = writeln!(out, "{src} -> {dst}: \"{label}\"");
            }
            continue;
        }
        let _ = writeln!(out, "{src} -> {dst}: \"{label}\" {{");
        if edge.dashed {
            let _ = writeln!(out, "  style.stroke-dash: 4");
        }
        if edge.warning {
            let _ = writeln!(out, "  style.stroke: red");
            let _ = writeln!(out, "  style.stroke-width: 3");
        }
        let _ = writeln!(out, "}}");
    }
}

fn write_node(node: &super::DiagramNode, ids: &IdMap<'_>, out: &mut String, indent: usize) {
    let Some(id) = ids.get(&node.raw_id) else {
        return;
    };
    // D2 的键不能是数字开头以外的任意符号:nX 已经安全,展示名放值里。
    let padding = " ".repeat(indent);
    let _ = writeln!(out, "{padding}{id}: \"{}\" {{", clean_label(&node.label));
    let _ = writeln!(out, "{padding}  shape: {}", shape_of(node.shape));
    if node.warning {
        let _ = writeln!(out, "{padding}  style.stroke: red");
        let _ = writeln!(out, "{padding}  style.stroke-width: 3");
    }
    for attribute in &node.attributes {
        let _ = writeln!(out, "{padding}  \"{}\": \"\"", clean_label(attribute));
    }
    let _ = writeln!(out, "{padding}}}");
}

fn render_sequence(diagram: &Diagram, ids: &IdMap<'_>, out: &mut String) {
    let _ = writeln!(out, "seq: {{");
    let _ = writeln!(out, "  shape: sequence_diagram");
    for node in &diagram.nodes {
        let Some(id) = ids.get(&node.raw_id) else {
            continue;
        };
        let _ = writeln!(out, "  {id}: \"{}\"", clean_label(&node.label));
    }
    for message in &diagram.messages {
        let (Some(from), Some(to)) = (ids.get(&message.from), ids.get(&message.to)) else {
            continue;
        };
        let _ = writeln!(out, "  {from} -> {to}: \"{}\"", clean_label(&message.label));
    }
    let _ = writeln!(out, "}}");
}

fn render_class(diagram: &Diagram, ids: &IdMap<'_>, out: &mut String) {
    for node in &diagram.nodes {
        let Some(id) = ids.get(&node.raw_id) else {
            continue;
        };
        let _ = writeln!(out, "{id}: \"{}\" {{", clean_label(&node.label));
        let _ = writeln!(out, "  shape: class");
        if node.warning {
            let _ = writeln!(out, "  style.stroke: red");
        }
        for member in &node.members {
            let _ = writeln!(out, "  \"{}\": \"\"", clean_label(member));
        }
        let _ = writeln!(out, "}}");
    }
    for edge in &diagram.edges {
        let (Some(src), Some(dst)) = (ids.get(&edge.src), ids.get(&edge.dst)) else {
            continue;
        };
        let label = clean_label(&edge.label);
        if edge.dashed {
            let _ = writeln!(out, "{src} -> {dst}: \"{label}\" {{");
            let _ = writeln!(out, "  style.stroke-dash: 4");
            let _ = writeln!(out, "}}");
        } else {
            let _ = writeln!(out, "{src} -> {dst}: \"{label}\"");
        }
    }
}

fn render_er(diagram: &Diagram, ids: &IdMap<'_>, out: &mut String) {
    for node in &diagram.nodes {
        let Some(id) = ids.get(&node.raw_id) else {
            continue;
        };
        let _ = writeln!(out, "{id}: \"{}\" {{", clean_label(&node.label));
        let _ = writeln!(out, "  shape: sql_table");
        if node.warning {
            let _ = writeln!(out, "  style.stroke: red");
            let _ = writeln!(out, "  style.stroke-width: 3");
        }
        for (index, attribute) in node.attributes.iter().enumerate() {
            let _ = writeln!(out, "  c{index}: \"{}\"", clean_label(attribute));
        }
        let _ = writeln!(out, "}}");
    }
    for edge in &diagram.edges {
        let (Some(src), Some(dst)) = (ids.get(&edge.src), ids.get(&edge.dst)) else {
            continue;
        };
        let label = clean_label(&edge.label);
        if edge.dashed {
            let _ = writeln!(out, "{src} -> {dst}: \"{label}\" {{");
            let _ = writeln!(out, "  style.stroke-dash: 4");
            let _ = writeln!(out, "}}");
        } else {
            let _ = writeln!(out, "{src} -> {dst}: \"{label}\"");
        }
    }
}
