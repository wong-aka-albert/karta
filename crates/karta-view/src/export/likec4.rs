//! LikeC4 渲染:`specification { … } model { … } views { … }`。
//!
//! 本文件包含:
//! - [`render`] —把 [`Diagram`] 渲染成合法 `.c4` 文本。
//!
//! 口径:LikeC4 只有"组件 + 关系 + 视图"三元组,所以时序/类/ER 模式统一压平为
//! 组件图(节点用 `description` 带上成员/列摘要),这样任何视图都能进 C4 文档站点。
//! 分组用 `group '…' { … }` 表达;告警用 `style { color red }`。
//!
//! 纪律:标签经过 [`clean_label`](super::common::clean_label) 后再把单引号换成 `’`,
//! 保证 `'…'` 字符串永远不会被原始输入提前闭合。

use std::fmt::Write as _;

use super::common::{IdMap, clean_label, header};
use super::model::{Diagram, ExportFormat, ExportView, NodeShape};

/// 渲染一份 LikeC4 模型。
pub(crate) fn render(diagram: &Diagram, view: ExportView, format: ExportFormat) -> String {
    let mut out = header(diagram, view, format);
    let ids = IdMap::new(diagram);
    write_specification(&mut out);
    let _ = writeln!(out, "model {{");
    for (index, group) in diagram.groups.iter().enumerate() {
        let _ = writeln!(out, "  group {} {{", quote(&group.label));
        for node in diagram
            .nodes
            .iter()
            .filter(|node| node.group == Some(index))
        {
            write_element(node, &ids, &mut out, 4);
        }
        let _ = writeln!(out, "  }}");
    }
    for node in diagram.nodes.iter().filter(|node| node.group.is_none()) {
        write_element(node, &ids, &mut out, 2);
    }
    for edge in &diagram.edges {
        let (Some(src), Some(dst)) = (ids.get(&edge.src), ids.get(&edge.dst)) else {
            continue;
        };
        // 时序消息也压成关系:消费者/生产者之间的调用链。
        if edge.label.is_empty() {
            let _ = writeln!(out, "  {src} -> {dst}");
        } else {
            let _ = writeln!(out, "  {src} -> {dst} {}", quote(&edge.label));
        }
    }
    // 时序图没有 edges 只有 messages:补成关系,避免视图里只剩孤立组件。
    for message in &diagram.messages {
        let (Some(from), Some(to)) = (ids.get(&message.from), ids.get(&message.to)) else {
            continue;
        };
        let _ = writeln!(out, "  {from} -> {to} {}", quote(&message.label));
    }
    let _ = writeln!(out, "}}");
    let _ = writeln!(out, "views {{");
    let _ = writeln!(out, "  view {} {{", view.as_str());
    let _ = writeln!(out, "    title {}", quote(&diagram.title));
    let _ = writeln!(out, "    include *");
    let _ = writeln!(out, "    autoLayout LeftRight");
    let _ = writeln!(out, "  }}");
    let _ = writeln!(out, "}}");
    out
}

fn write_specification(out: &mut String) {
    let _ = writeln!(out, "specification {{");
    let _ = writeln!(out, "  element module");
    let _ = writeln!(out, "  element service");
    let _ = writeln!(out, "  element api");
    let _ = writeln!(out, "  element database");
    let _ = writeln!(out, "  element event");
    let _ = writeln!(out, "  element actor");
    // 不声明 relationship kind:model 里用的是裸 `->`(LikeC4 的默认关系),
    // 声明成 `relationship -> a, b` 不是合法语法(关系种类名不能以 `->` 开头)。
    let _ = writeln!(out, "}}");
}

fn element_kind(shape: NodeShape) -> &'static str {
    match shape {
        NodeShape::Api => "api",
        NodeShape::Database => "database",
        NodeShape::Event => "event",
        NodeShape::Actor => "actor",
        NodeShape::Service => "service",
        NodeShape::Box => "module",
    }
}

fn write_element(node: &super::DiagramNode, ids: &IdMap<'_>, out: &mut String, indent: usize) {
    let Some(id) = ids.get(&node.raw_id) else {
        return;
    };
    let padding = " ".repeat(indent);
    let _ = writeln!(
        out,
        "{padding}{id} = {} {} {{",
        element_kind(node.shape),
        quote(&node.label)
    );
    let has_detail = !node.members.is_empty() || !node.attributes.is_empty();
    if has_detail {
        let details: Vec<String> = node
            .members
            .iter()
            .chain(node.attributes.iter())
            .map(|line| clean_label(line))
            .collect();
        let _ = writeln!(
            out,
            "{padding}  description {}",
            quote(&details.join(" · "))
        );
    }
    if node.warning {
        let _ = writeln!(out, "{padding}  style {{");
        let _ = writeln!(out, "{padding}    color red");
        let _ = writeln!(out, "{padding}  }}");
    }
    let _ = writeln!(out, "{padding}}}");
}

/// LikeC4 字符串:`'…'` 里不允许再出现单引号。
fn quote(raw: &str) -> String {
    format!("'{}'", clean_label(raw).replace('\'', "’"))
}
