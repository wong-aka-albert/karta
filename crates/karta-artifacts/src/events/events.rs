//! 异步事件提取:AsyncAPI 权威通道 + 跨语言发布/订阅调用。
//!
//! 本文件包含:
//! - [`EventExtractor`] —事件提取器(`ArtifactExtractor` 实现,注册名 `events`);
//! - [`extract_asyncapi`] —白名单 AsyncAPI JSON → 权威 `event:<broker>:<topic>` 节点;
//! - [`scan`] —源码里的 `publishes_event` / `subscribes_event` 未解析引用;
//! - [`top_level_literals`] —同文件顶层/类级字符串常量表(1 跳折叠用);
//! - [`UI_EVENTS`] —前端 UI / Node 流事件黑名单。
//!
//! 四项已锁定的边界(宁可漏边,绝不误报):
//! 1. **首批只覆盖**:AsyncAPI JSON、Kafka、RabbitMQ(AMQP)、NATS、Redis Pub/Sub、
//!    以及语义明确的事件总线;SQS/SNS/Pulsar/RocketMQ 暂不识别;
//! 2. **UI 噪声硬性排除**:裸 `.on(...)`/`.emit(...)` 不认,只有接收者名里含
//!    `bus`/`eventBus`/`event_bus`/`broker`/`pubsub` 才认,且事件名不得落入
//!    [`UI_EVENTS`];动态拼接一律丢弃;
//! 3. **协议家族归一**:`<broker>` 段只写 `kafka`/`amqp`/`nats`/`redis`/`bus`,
//!    SDK 名绝不进 ID;
//! 4. **常量 1 跳折叠**:只折叠同文件顶层/类级纯字面量常量;跨文件、函数参数、
//!    环境变量、属性表达式与字符串拼接一律保守跳过。

use std::collections::BTreeMap;

use karta_index::{
    ArtifactExtractor, ArtifactFileKind, FileFragment, SourceFile, canonical_event_broker,
    canonical_event_topic, event_channel_id,
};
use karta_model::{KartaError, Language, NodeKind, Relation, Result};
use serde_json::Value;

use crate::support::builder::{Builder, Handler};
use crate::support::text;

/// 接收者名里出现这些片段才当成"事件总线"(不区分大小写)。
///
/// 这是决策 2 的硬门槛:没有它,`element.emit("click")` 会被当成发布业务事件。
const BUS_RECEIVER_HINTS: [&str; 5] = ["bus", "broker", "pubsub", "pub_sub", "eventemitter"];

/// 前端 UI / DOM / Node 流保留事件名(小写精确匹配)。
///
/// 命中即丢弃:这些名字几乎必然来自浏览器回调或流式 API,而不是业务消息。
pub const UI_EVENTS: [&str; 48] = [
    "click",
    "dblclick",
    "change",
    "input",
    "submit",
    "reset",
    "focus",
    "blur",
    "focusin",
    "focusout",
    "keydown",
    "keyup",
    "keypress",
    "resize",
    "scroll",
    "load",
    "unload",
    "beforeunload",
    "data",
    "end",
    "error",
    "warning",
    "close",
    "open",
    "message",
    "drain",
    "finish",
    "pipe",
    "connect",
    "disconnect",
    "ready",
    "mount",
    "unmount",
    "update",
    "destroy",
    "init",
    "online",
    "offline",
    "activate",
    "deactivate",
    "select",
    "toggle",
    "hover",
    "mouseenter",
    "mouseleave",
    "mousedown",
    "mouseup",
    "touchstart",
];

/// 单文件上限:AsyncAPI 文档再大也不该拖垮索引。
const MAX_ASYNCAPI_BYTES: usize = 4 * 1024 * 1024;

/// 异步事件提取器。
///
/// 无状态、可 `Send + Sync`;注册名 `events` 参与增量缓存口径,改名会强制全量重建。
#[derive(Debug, Default, Clone, Copy)]
pub struct EventExtractor;

impl EventExtractor {
    /// 稳定注册名(进清单 `extractor` 字段)。
    pub const NAME: &'static str = "events";

    /// 新建提取器。
    pub fn new() -> Self {
        Self
    }
}

impl ArtifactExtractor for EventExtractor {
    fn name(&self) -> &'static str {
        Self::NAME
    }

    /// 只认领 AsyncAPI JSON;其它制品种类留给契约/数据提取器。
    fn detect_artifact(&self, path: &str) -> Option<ArtifactFileKind> {
        matches!(
            ArtifactFileKind::from_path(path),
            Some(ArtifactFileKind::AsyncApiJson)
        )
        .then_some(ArtifactFileKind::AsyncApiJson)
    }

    fn extract_artifact(&self, path: &str, source: &str) -> Result<FileFragment> {
        match ArtifactFileKind::from_path(path) {
            Some(ArtifactFileKind::AsyncApiJson) => extract_asyncapi(path, source),
            _ => Err(KartaError::Unsupported(format!(
                "{path}: 不是 AsyncAPI 制品文件"
            ))),
        }
    }

    fn enrich_source(
        &self,
        file: &SourceFile<'_>,
        existing: &FileFragment,
    ) -> Result<FileFragment> {
        // 先遮蔽多行字符串/块注释:测试夹具与文档里的 `publish("x")` 不是真实事件。
        let masked = crate::support::mask::mask(file.language, file.source);
        let masked_file = SourceFile {
            path: file.path,
            source: masked.as_ref(),
            language: file.language,
        };
        let mut builder = Builder::new(file.path, &existing.nodes);
        scan(&masked_file, &mut builder);
        Ok(builder.finish())
    }
}

/// 解析白名单 AsyncAPI JSON:每个 channel 产出一个权威事件通道节点。
///
/// 协议家族取自 `servers.<name>.protocol`(按名字字典序取首个可识别的),
/// 一个都没有时诚实落到 `bus`,而不是猜一个具体中间件。
pub(crate) fn extract_asyncapi(path: &str, source: &str) -> Result<FileFragment> {
    if source.len() > MAX_ASYNCAPI_BYTES {
        return Err(KartaError::Unsupported(format!(
            "{path}: AsyncAPI 文档超过 {MAX_ASYNCAPI_BYTES} 字节上限,已跳过"
        )));
    }
    let document: Value = serde_json::from_str(source)?;
    let broker = asyncapi_broker(&document);
    let mut builder = Builder::new(path, &[]);
    let Some(channels) = document.get("channels").and_then(Value::as_object) else {
        return Ok(builder.finish());
    };
    let physical: Vec<&str> = text::lines(source).map(|(_, line)| line).collect();
    let mut entries: Vec<(&String, &Value)> = channels.iter().collect();
    entries.sort_by(|left, right| left.0.cmp(right.0));
    for (topic, channel) in entries {
        let Some(line) = locate_channel_line(&physical, topic) else {
            continue;
        };
        let Some(id) = event_channel_id(broker, topic) else {
            continue;
        };
        let signature = asyncapi_signature(channel);
        builder.event_channel(&id, line, signature.as_deref());
    }
    Ok(builder.finish())
}

/// 从 `servers` 里推导协议家族(按服务名稳定排序)。
fn asyncapi_broker(document: &Value) -> &'static str {
    let Some(servers) = document.get("servers").and_then(Value::as_object) else {
        return "bus";
    };
    let mut names: Vec<&String> = servers.keys().collect();
    names.sort();
    for name in names {
        let Some(protocol) = servers[name].get("protocol").and_then(Value::as_str) else {
            continue;
        };
        if let Some(broker) = canonical_event_broker(protocol) {
            return broker;
        }
    }
    "bus"
}

/// 通道 `signature`:AsyncAPI 里声明了哪些方向(`publish`/`subscribe`)。
fn asyncapi_signature(channel: &Value) -> Option<String> {
    let mut operations = Vec::new();
    for operation in ["publish", "subscribe"] {
        if channel.get(operation).is_some() {
            operations.push(operation);
        }
    }
    (!operations.is_empty()).then(|| operations.join(","))
}

/// 从 JSON 文本里定位 channel 键 `"<topic>":` 的首个出现行(1 基)。
fn locate_channel_line(physical: &[&str], topic: &str) -> Option<u32> {
    let needle = format!("\"{topic}\"");
    for (index, line) in physical.iter().enumerate() {
        let Some(at) = line.find(&needle) else {
            continue;
        };
        let after = line.get(at + needle.len()..).unwrap_or("").trim_start();
        if after.starts_with(':') {
            return Some(u32::try_from(index.saturating_add(1)).unwrap_or(u32::MAX));
        }
    }
    None
}

/// 扫描一个源码文件里的发布/订阅调用。
pub(crate) fn scan(file: &SourceFile<'_>, builder: &mut Builder<'_>) {
    let constants = top_level_literals(file.source);
    let listener_classes = event_listener_classes(file.source);
    let logical = text::logical_lines(file.source);
    // 注解型订阅(Spring)要把消费者落到注解下方的方法上。
    for (base, line) in &logical {
        // `@EventListener` 没有参数,`calls()` 看不见它:单独按注解行处理一次。
        if line.trim_start().starts_with("@EventListener")
            && let Some(class) = listener_classes.get(base)
            && let Some(topic) = event_class_topic(class)
            && let Some(id) = event_channel_id("bus", &topic)
        {
            builder.subscribes_event(&id, *base, Handler::Next);
        }
        for call in text::calls(line) {
            let Some(args) = text::split_args(line, call.open) else {
                continue;
            };
            let line_no = text::line_of_offset(line, *base, call.open);
            let receiver = call
                .receiver_tail()
                .map(str::to_ascii_lowercase)
                .unwrap_or_default();
            let receiver_chain = call
                .receiver
                .as_deref()
                .map(str::to_ascii_lowercase)
                .unwrap_or_default();
            let language = file.language;
            let call_name = call.name.as_str();
            if let Some((broker, topic, direction)) =
                classify(language, call_name, &receiver, &receiver_chain, line, &args)
            {
                // `@EventListener` 自己不带参数,事件类名写在下方方法的参数上。
                let topics: Vec<String> = if call_name == "EventListener" {
                    listener_classes
                        .get(&line_no)
                        .and_then(|class| event_class_topic(class))
                        .into_iter()
                        .collect()
                } else {
                    resolve_topics(line, &args, &constants, topic)
                };
                for topic in topics {
                    // UI 回调黑名单在常量折叠之后统一判定:解析出来的名字同样不能当业务事件。
                    if is_ui_event(&topic) {
                        continue;
                    }
                    let Some(id) = event_channel_id(broker, &topic) else {
                        continue;
                    };
                    match direction {
                        Direction::Publish => builder.publishes_event(&id, line_no),
                        Direction::Subscribe => {
                            builder.subscribes_event(&id, line_no, Handler::Next)
                        }
                        Direction::SubscribeHere => {
                            // `.on("topic", handler)` 的具名回调就是消费者;其余落到所属函数。
                            let handler = second_ident(line, &args).map(|name| Handler::Named {
                                qualifier: "",
                                name,
                            });
                            builder.subscribes_event(
                                &id,
                                line_no,
                                handler.unwrap_or(Handler::Inline),
                            );
                        }
                    }
                }
            }
        }
    }
}

/// 事件方向。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Direction {
    /// 当前文件/函数发布。
    Publish,
    /// 注解下方的方法消费(Spring `@KafkaListener` 等)。
    Subscribe,
    /// 当前所属函数就是消费者(回调/内联)。
    SubscribeHere,
}

/// 一次调用的分类结果:协议家族、topic 取值方式与方向。
#[derive(Debug, Clone, Copy)]
enum Topic {
    /// 第一个参数就是 topic。
    First,
    /// 第一个参数里的 `topic:`/`topics:`/`subject:`/`channel:` 字段。
    Object,
    /// 第一个参数里的字符串数组(`subscribe(["a","b"])`)。
    Array,
    /// AMQP:第二个参数是 routing key,空则退回 exchange(第一个参数)。
    RoutingKey,
    /// 事件类名(`publishEvent(new OrderCreatedEvent(...))`)。
    ClassName,
}

/// 按语言/接收者/方法名判定这是不是一次事件发布或订阅。
///
/// 返回 `None` 时必须保守:多半是普通业务调用,不是消息。
#[allow(clippy::too_many_arguments)]
fn classify(
    language: Language,
    name: &str,
    receiver: &str,
    receiver_chain: &str,
    line: &str,
    args: &[(usize, usize)],
) -> Option<(&'static str, Topic, Direction)> {
    let first_arg = args.first().copied();
    let arg_text = first_arg.map(|(start, end)| line.get(start..end).unwrap_or(""));
    // 1) AsyncAPI 之外的框架注解。
    if name == "KafkaListener" && contains_any(line, &["topics", "topicPattern", "topic"]) {
        return Some(("kafka", Topic::Object, Direction::Subscribe));
    }
    if name == "RabbitListener" && line.contains("queues") {
        return Some(("amqp", Topic::Object, Direction::Subscribe));
    }
    if name == "EventListener" {
        return Some(("bus", Topic::ClassName, Direction::Subscribe));
    }
    // 2) Spring 事件总线。
    if name == "publishEvent" && receiver.contains("publisher") {
        return Some(("bus", Topic::ClassName, Direction::Publish));
    }
    // 3) 各语言的队列客户端。
    match language {
        Language::Rust => classify_rust(name, receiver, line, args),
        Language::TypeScript | Language::JavaScript => {
            classify_js(name, receiver, receiver_chain, arg_text, args)
        }
        Language::Python => classify_python(name, receiver, arg_text, args),
        Language::Go => classify_go(name, receiver, line, args),
        Language::Java => classify_java(name, receiver, line, args),
        _ => classify_generic(name, receiver, arg_text),
    }
}

/// Rust:`FutureRecord::to("topic")` / `consumer.subscribe(&["topic"])`。
fn classify_rust(
    name: &str,
    receiver: &str,
    line: &str,
    args: &[(usize, usize)],
) -> Option<(&'static str, Topic, Direction)> {
    let _ = args;
    if name == "to" && contains_any(line, &["FutureRecord", "BaseRecord"]) {
        return Some(("kafka", Topic::First, Direction::Publish));
    }
    if name == "subscribe" && receiver.contains("consumer") {
        return Some(("kafka", Topic::Array, Direction::SubscribeHere));
    }
    None
}

/// JS/TS:kafkajs `producer.send({ topic })`、`consumer.subscribe({ topic })` 与总线。
fn classify_js(
    name: &str,
    receiver: &str,
    receiver_chain: &str,
    arg_text: Option<&str>,
    args: &[(usize, usize)],
) -> Option<(&'static str, Topic, Direction)> {
    let _ = args;
    if name == "send" && receiver == "producer" {
        return Some(("kafka", Topic::Object, Direction::Publish));
    }
    if name == "subscribe" && receiver == "consumer" {
        return Some(("kafka", Topic::Object, Direction::SubscribeHere));
    }
    // Redis:ioredis/redis 的 publish/subscribe。
    if name == "publish" && receiver == "redis" {
        return Some(("redis", Topic::First, Direction::Publish));
    }
    if name == "subscribe" && receiver == "redis" {
        return Some(("redis", Topic::Array, Direction::SubscribeHere));
    }
    // NATS.js。
    if matches!(name, "publish" | "subscribe")
        && (receiver.contains("nats") || receiver_chain.contains("nats"))
    {
        let direction = if name == "publish" {
            Direction::Publish
        } else {
            Direction::SubscribeHere
        };
        return Some(("nats", Topic::First, direction));
    }
    // 显式事件总线(决策 2)。
    if !BUS_RECEIVER_HINTS
        .iter()
        .any(|hint| receiver.contains(hint))
    {
        return None;
    }
    let topic = arg_text?;
    // 总线事件名可能是字面量,也可能是同文件常量:`UI_EVENTS` 黑名单与字面量判定统一留到
    // `resolve_topics` 之后(见 `is_ui_event`),否则 `eventBus.emit(ORDER_EVENT)` 会被提前丢掉。
    if topic.trim().is_empty() {
        return None;
    }
    match name {
        "emit" | "publish" | "dispatch" => Some(("bus", Topic::First, Direction::Publish)),
        "on" | "subscribe" | "once" => Some(("bus", Topic::First, Direction::SubscribeHere)),
        _ => None,
    }
}

/// Python:confluent/aiokafka、pika、redis。
fn classify_python(
    name: &str,
    receiver: &str,
    arg_text: Option<&str>,
    args: &[(usize, usize)],
) -> Option<(&'static str, Topic, Direction)> {
    let _ = args;
    if matches!(name, "send" | "send_and_wait") && receiver.contains("producer") {
        return Some(("kafka", Topic::First, Direction::Publish));
    }
    if name == "subscribe" && receiver.contains("consumer") {
        return Some(("kafka", Topic::Array, Direction::SubscribeHere));
    }
    if name == "basic_publish" {
        return Some(("amqp", Topic::RoutingKey, Direction::Publish));
    }
    if matches!(
        name,
        "basic_consume" | "consume" | "queue_bind" | "bind_queue"
    ) {
        return Some(("amqp", Topic::Object, Direction::SubscribeHere));
    }
    if name == "publish" && receiver == "redis" {
        return Some(("redis", Topic::First, Direction::Publish));
    }
    if name == "subscribe" && receiver == "redis" {
        return Some(("redis", Topic::Array, Direction::SubscribeHere));
    }
    if matches!(name, "publish" | "subscribe") && receiver.contains("nats") {
        let direction = if name == "publish" {
            Direction::Publish
        } else {
            Direction::SubscribeHere
        };
        return Some(("nats", Topic::First, direction));
    }
    if !BUS_RECEIVER_HINTS
        .iter()
        .any(|hint| receiver.contains(hint))
    {
        return None;
    }
    let topic = arg_text?;
    if topic.trim().is_empty() {
        return None;
    }
    match name {
        "publish" | "emit" | "dispatch" => Some(("bus", Topic::First, Direction::Publish)),
        "subscribe" | "on" => Some(("bus", Topic::First, Direction::SubscribeHere)),
        _ => None,
    }
}

/// Go:sarama `ProducerMessage{Topic:}`、`SubscribeTopics`、NATS/Redis。
fn classify_go(
    name: &str,
    receiver: &str,
    line: &str,
    args: &[(usize, usize)],
) -> Option<(&'static str, Topic, Direction)> {
    let _ = args;
    if name == "SendMessage" && line.contains("ProducerMessage") {
        return Some(("kafka", Topic::Object, Direction::Publish));
    }
    // sarama 消费者:方法名必须对得上。`consumer.Close("graceful")` 之类不是订阅,
    // 只按接收者名字判定会造出一条 `event:kafka:graceful` 的假通道。
    let kafka_consumer = match name {
        "SubscribeTopics" | "ConsumePartition" => true,
        "Subscribe" | "Consume" => receiver == "consumer",
        _ => false,
    };
    if kafka_consumer {
        return Some(("kafka", Topic::Array, Direction::SubscribeHere));
    }
    if name == "Publish" && receiver.contains("nats") {
        return Some(("nats", Topic::First, Direction::Publish));
    }
    if name == "Subscribe" && receiver.contains("nats") {
        return Some(("nats", Topic::First, Direction::SubscribeHere));
    }
    if name == "Publish" && receiver.contains("redis") {
        return Some(("redis", Topic::First, Direction::Publish));
    }
    if name == "Subscribe" && receiver.contains("redis") {
        return Some(("redis", Topic::First, Direction::SubscribeHere));
    }
    None
}

/// Java:`KafkaTemplate.send`、`RabbitTemplate.convertAndSend`、`@KafkaListener` 已在上层处理。
fn classify_java(
    name: &str,
    receiver: &str,
    line: &str,
    args: &[(usize, usize)],
) -> Option<(&'static str, Topic, Direction)> {
    let _ = (line, args);
    if name == "send" && receiver.contains("kafka") {
        return Some(("kafka", Topic::First, Direction::Publish));
    }
    // 只认 Rabbit/AMQP 的模板:`restTemplate.send`、`jmsTemplate.convertAndSend` 与消息无关,
    // 按 `receiver.contains("template")` 一刀切会把它们全变成 AMQP 发布。
    let amqp = receiver.contains("rabbit") || receiver.contains("amqp");
    if amqp && matches!(name, "convertAndSend" | "send") {
        return Some(("amqp", Topic::RoutingKey, Direction::Publish));
    }
    None
}

/// 其它语言:只认显式总线接收者。
fn classify_generic(
    name: &str,
    receiver: &str,
    arg_text: Option<&str>,
) -> Option<(&'static str, Topic, Direction)> {
    if !BUS_RECEIVER_HINTS
        .iter()
        .any(|hint| receiver.contains(hint))
    {
        return None;
    }
    let topic = arg_text?;
    if topic.trim().is_empty() {
        return None;
    }
    match name {
        "publish" | "emit" => Some(("bus", Topic::First, Direction::Publish)),
        "subscribe" | "on" => Some(("bus", Topic::First, Direction::SubscribeHere)),
        _ => None,
    }
}

/// UI 事件黑名单:只在 topic 解析完成之后判定(常量折叠出来的名字同样要挡)。
fn is_ui_event(topic: &str) -> bool {
    UI_EVENTS.contains(&topic.to_ascii_lowercase().as_str())
}

/// 把"参数/字段"解析成最终 topic 文本(一个调用可能声明多个静态 topic)。
fn resolve_topics(
    line: &str,
    args: &[(usize, usize)],
    constants: &BTreeMap<String, String>,
    kind: Topic,
) -> Vec<String> {
    let Some(span) = args.first().copied() else {
        return Vec::new();
    };
    match kind {
        Topic::First => argument_topic(line, span, constants).into_iter().collect(),
        Topic::RoutingKey => args
            .get(1)
            .and_then(|second| argument_topic(line, *second, constants))
            .or_else(|| argument_topic(line, span, constants))
            .into_iter()
            .collect(),
        Topic::Array => array_topics(line, span, constants),
        Topic::Object => object_topic(line, span, constants).into_iter().collect(),
        Topic::ClassName => class_name_topic(line, span).into_iter().collect(),
    }
}

/// 数组参数:`["a","b"]`、`&[ORDER_TOPIC]`、`["a", ORDER_CONST]`。
///
/// 逐个元素折叠(字面量直取、标识符查同文件常量),按源码顺序返回多个静态 topic;
/// 只有动态拼接的元素会被跳过。
fn array_topics(
    line: &str,
    span: (usize, usize),
    constants: &BTreeMap<String, String>,
) -> Vec<String> {
    let Some(raw) = line.get(span.0..span.1) else {
        return Vec::new();
    };
    let mut topics: Vec<String> = Vec::new();
    for piece in raw.split(',') {
        if let Some(literal) = text::string_literals(piece).into_iter().next() {
            if let Some(topic) = canonical_event_topic(&literal) {
                topics.push(topic);
            }
            continue;
        }
        let ident = piece
            .trim()
            .trim_matches(|ch: char| !ch.is_ascii_alphanumeric() && ch != '_');
        if let Some(topic) = constants
            .get(ident)
            .and_then(|value| canonical_event_topic(value))
        {
            topics.push(topic);
        }
    }
    topics.dedup();
    topics
}

/// 单参数:字面量直接取,标识符按同文件常量折叠。
fn argument_topic(
    line: &str,
    span: (usize, usize),
    constants: &BTreeMap<String, String>,
) -> Option<String> {
    // 关键字参数(`routing_key="x"` / `topic: "x"`):剥掉左侧,只解析值。
    let raw = line.get(span.0..span.1)?;
    if let Some((_, value)) = raw.split_once('=') {
        let offset = span.0 + (raw.len() - value.len());
        return argument_topic(line, (offset, span.1), constants);
    }
    if let Some(literal) = text::literal_arg(line, span) {
        return canonical_event_topic(&literal);
    }
    let raw = line.get(span.0..span.1)?.trim();
    let ident = raw
        .trim_start_matches('&')
        .trim_start_matches("TOPIC_")
        .trim();
    let ident = if constants.contains_key(ident) {
        ident
    } else {
        raw.trim_start_matches('&').trim()
    };
    constants
        .get(ident)
        .and_then(|value| canonical_event_topic(value))
}

/// 对象字段:`topic:`/`topics:`/`subject:`/`channel:`/`queue:`/`queues:`/`routing_key:`。
fn object_topic(
    line: &str,
    span: (usize, usize),
    constants: &BTreeMap<String, String>,
) -> Option<String> {
    let raw = line.get(span.0..span.1)?;
    for key in [
        "topic",
        "topics",
        "subject",
        "channel",
        "queue",
        "queues",
        "routing_key",
        "routingKey",
        "topics =",
        "queues =",
    ] {
        let needle = key;
        let mut from = 0usize;
        while let Some(offset) = raw[from..].find(needle) {
            let at = from + offset;
            from = at + needle.len();
            let after = &raw[from..];
            let after = after
                .trim_start()
                .trim_start_matches(':')
                .trim_start_matches('=')
                .trim_start();
            if after.len() == raw.len() - from {
                continue;
            }
            // 左侧必须是字段起点(避免 `my_topic` 命中 `topic`)。
            let before = raw[..at].chars().next_back();
            if before.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_') {
                continue;
            }
            if let Some(value) = value_at(line, span.0 + (raw.len() - after.len()), constants) {
                return Some(value);
            }
        }
    }
    None
}

/// 从某个字节位置读值:字符串字面量 / 字符串数组 / 常量标识符。
fn value_at(line: &str, start: usize, constants: &BTreeMap<String, String>) -> Option<String> {
    let rest = line.get(start..)?;
    if rest.starts_with('[') {
        let close = rest.find(']')?;
        return text::string_literals(&rest[..=close])
            .into_iter()
            .find_map(|literal| canonical_event_topic(&literal));
    }
    if rest.starts_with(['"', '\'', '`']) {
        let literal = text::read_string_literal(rest, 0)?;
        return canonical_event_topic(&literal.value);
    }
    let mut word = String::new();
    for ch in rest.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            word.push(ch);
        } else {
            break;
        }
    }
    constants
        .get(&word)
        .and_then(|value| canonical_event_topic(value))
}

/// 事件类名 → topic:`new OrderCreatedEvent(...)` / `(OrderCreatedEvent event)`。
///
/// 去掉 `Event` 后缀并转小写:`OrderCreatedEvent` → `ordercreated`。两端用同一规则,
/// 所以发布方与 `@EventListener` 的消费方一定汇合到同一个通道。
fn class_name_topic(line: &str, span: (usize, usize)) -> Option<String> {
    let raw = line.get(span.0..span.1)?;
    let word = raw
        .trim()
        .trim_start_matches("new ")
        .trim()
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .next()?;
    event_class_topic(word)
}

/// 事件类名 → topic:`OrderCreatedEvent` → `ordercreated`(去掉 `Event` 后缀)。
fn event_class_topic(word: &str) -> Option<String> {
    let word = word.trim();
    if !word.ends_with("Event") {
        return None;
    }
    let stripped = word.trim_end_matches("Event");
    if stripped.is_empty() {
        return None;
    }
    canonical_event_topic(stripped)
}

/// `@EventListener` 注解行 → 下方方法参数里的事件类名。
///
/// 只往下看 2 行:注解与方法签名之间通常只隔别的注解;更远的地方属于别的方法,
/// 猜错比漏掉更糟。
fn event_listener_classes(source: &str) -> BTreeMap<u32, String> {
    let physical: Vec<&str> = text::lines(source).map(|(_, line)| line).collect();
    let mut classes = BTreeMap::new();
    for (index, line) in physical.iter().enumerate() {
        let trimmed = line.trim_start();
        if !trimmed.starts_with("@EventListener") {
            continue;
        }
        for candidate in physical.iter().skip(index + 1).take(2) {
            let text = candidate.trim();
            if text.starts_with('@') || text.starts_with("//") {
                continue;
            }
            let Some(open) = text.find('(') else {
                continue;
            };
            let Some(close) = text[open..].find(')') else {
                continue;
            };
            let params = &text[open + 1..open + close];
            for param in params.split(',') {
                for word in param.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')) {
                    if word.ends_with("Event") && word.len() > "Event".len() {
                        let line_no = u32::try_from(index.saturating_add(1)).unwrap_or(u32::MAX);
                        classes.insert(line_no, word.to_string());
                        break;
                    }
                }
            }
            break;
        }
    }
    classes
}

/// 同文件顶层/类级纯字符串字面量常量表。
///
/// 识别这些形态(不支持的一律不写进表):
/// - `const NAME: &str = "x";` / `static NAME = 'x'`;
/// - `export const NAME = "x";` / `pub const NAME = "x";`
/// - `final String NAME = "x";` / `public static final String NAME = "x";`
/// - Python 模块级 `NAME = "x"`(名字全大写/下划线)。
pub(crate) fn top_level_literals(source: &str) -> BTreeMap<String, String> {
    let mut table = BTreeMap::new();
    for (_, line) in text::lines(source) {
        if let Some((name, value)) = constant_declaration(line) {
            table.entry(name).or_insert(value);
        }
    }
    table
}

/// 解析一行常量声明;不是常量返回 `None`。
fn constant_declaration(line: &str) -> Option<(String, String)> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with("//") || trimmed.starts_with('#') {
        return None;
    }
    let indented = line.starts_with([' ', '\t']);
    let mut rest = trimmed;
    for modifier in [
        "pub(crate) ",
        "pub(super) ",
        "pub ",
        "export ",
        "public ",
        "private ",
        "protected ",
        "static ",
        "final ",
        "const ",
    ] {
        while let Some(stripped) = rest.strip_prefix(modifier) {
            rest = stripped.trim_start();
        }
    }
    let (mut name, mut ident_end) = text::read_ident(rest, 0)?;
    if name.is_empty() {
        return None;
    }
    // `final String ORDER_TOPIC = ...`:第一个标识符是类型,真正的常量名在后面。
    let mut tail: &str = rest.get(ident_end..)?.trim_start();
    if !tail.starts_with(':') && !tail.starts_with('=') {
        let (next, next_end) = text::read_ident(tail, 0)?;
        name = next;
        ident_end = ident_end + (rest[ident_end..].len() - tail.len()) + next_end;
        tail = rest.get(ident_end..)?.trim_start();
    }
    let declared = trimmed != rest;
    if !declared {
        // Python 常量约定:全大写/数字/下划线,且必须在行首(模块级)。
        if indented
            || !name
                .chars()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
        {
            return None;
        }
    }
    let mut rest: &str = tail;
    // 可选的类型标注:`: &str` / `: String` / `: string`
    if let Some(stripped) = rest.strip_prefix(':') {
        let end = stripped
            .find('=')
            .or_else(|| stripped.find(';'))
            .unwrap_or(stripped.len());
        rest = stripped.get(end..)?.trim_start();
    }
    let rest = rest.strip_prefix('=')?.trim_start();
    let literal = text::read_string_literal(rest, 0)?;
    let tail = rest.get(literal.end..)?.trim_start();
    if !matches!(tail, "" | ";" | ",") {
        return None;
    }
    Some((name.to_string(), literal.value))
}

/// 第二个参数是纯标识符时返回它(`.on("topic", handler)` 的 `handler`)。
fn second_ident<'a>(line: &'a str, args: &[(usize, usize)]) -> Option<&'a str> {
    let (start, end) = *args.get(1)?;
    let raw = line.get(start..end)?.trim();
    if raw.is_empty() || !text::is_ident(raw) {
        return None;
    }
    Some(raw)
}

/// 顺序查找包含任一关键字的调用行(用于 `FutureRecord` 这类跨行结构)。
fn contains_any(line: &str, needles: &[&str]) -> bool {
    needles.iter().any(|needle| line.contains(needle))
}

/// 让 `NodeKind`/`Relation` 的意图在本模块可读(仅文档用途,编译器会消除)。
const _: Option<NodeKind> = Some(NodeKind::EventChannel);
const _: Option<Relation> = Some(Relation::PublishesEvent);

#[cfg(test)]
mod tests {
    use super::*;

    fn scan_source(path: &str, language: Language, source: &str) -> FileFragment {
        let file = SourceFile {
            path,
            source,
            language,
        };
        let mut builder = Builder::new(path, &[]);
        scan(&file, &mut builder);
        builder.finish()
    }

    fn event_uses(fragment: &FileFragment) -> Vec<(String, String, u32)> {
        let mut uses: Vec<(String, String, u32)> = fragment
            .unresolved
            .iter()
            .filter(|reference| {
                matches!(
                    reference.relation,
                    Relation::PublishesEvent | Relation::SubscribesEvent
                )
            })
            .map(|reference| {
                (
                    reference.relation.as_str().to_string(),
                    if reference.relation == Relation::PublishesEvent {
                        reference.name.clone()
                    } else {
                        reference.src.clone()
                    },
                    reference.line,
                )
            })
            .collect();
        uses.sort();
        uses
    }

    #[test]
    fn asyncapi_channels_are_authoritative_and_sorted() {
        let source = r#"{
  "asyncapi": "2.6.0",
  "servers": { "prod": { "protocol": "kafka" } },
  "channels": {
    "order.created": { "publish": { "message": {} } },
    "order.cancelled": { "subscribe": { "message": {} } }
  }
}"#;
        let fragment = extract_asyncapi("docs/asyncapi.json", source).expect("解析 AsyncAPI");
        let mut ids: Vec<&str> = fragment.nodes.iter().map(|node| node.id.as_str()).collect();
        ids.sort();
        assert_eq!(
            ids,
            ["event:kafka:order.cancelled", "event:kafka:order.created"]
        );
        let node = fragment
            .nodes
            .iter()
            .find(|node| node.id == "event:kafka:order.created")
            .expect("通道节点");
        assert_eq!(node.kind, NodeKind::EventChannel);
        assert_eq!(node.label, "kafka:order.created");
        assert_eq!(node.signature.as_deref(), Some("publish"));
        assert!(node.line > 0, "行号必须可核实");
    }

    #[test]
    fn asyncapi_without_servers_falls_back_to_bus() {
        let source = r#"{"channels": {"audit.log": {}}}"#;
        let fragment = extract_asyncapi("asyncapi.json", source).expect("解析 AsyncAPI");
        assert_eq!(fragment.nodes.len(), 1);
        assert_eq!(fragment.nodes[0].id, "event:bus:audit.log");
        assert_eq!(fragment.nodes[0].signature, None);
    }

    #[test]
    fn kafka_publishers_and_consumers_meet_on_the_same_channel() {
        let rust = scan_source(
            "src/producer.rs",
            Language::Rust,
            "fn publish() {\n    producer.send(FutureRecord::to(\"order.created\"), 0);\n}\n",
        );
        let ts = scan_source(
            "web/producer.ts",
            Language::TypeScript,
            "function send() {\n  producer.send({ topic: \"Order.Created\", messages: [] });\n}\n",
        );
        assert_eq!(
            event_uses(&rust),
            [(
                "publishes_event".to_string(),
                "event:kafka:order.created".to_string(),
                2
            )]
        );
        assert_eq!(
            event_uses(&ts),
            [(
                "publishes_event".to_string(),
                "event:kafka:order.created".to_string(),
                2
            )]
        );

        let consumer = scan_source(
            "src/consumer.rs",
            Language::Rust,
            "fn run(consumer: StreamConsumer) {\n    consumer.subscribe(&[\"order.created\"]);\n}\n",
        );
        let uses = event_uses(&consumer);
        assert_eq!(uses.len(), 1);
        assert_eq!(uses[0].0, "subscribes_event");
        assert_eq!(uses[0].1, "event:kafka:order.created");
        assert_eq!(uses[0].2, 2);
    }

    #[test]
    fn ui_events_are_never_treated_as_business_events() {
        let fragment = scan_source(
            "web/button.tsx",
            Language::TypeScript,
            "function bind(element: EventBus) {\n  element.on(\"click\", () => {});\n  element.emit(\"change\");\n  window.addEventListener(\"resize\", () => {});\n}\n",
        );
        assert!(fragment.unresolved.is_empty(), "{:#?}", fragment.unresolved);
        // 裸 .on/.emit(接收者不是总线)同样不认。
        let plain = scan_source(
            "web/socket.ts",
            Language::TypeScript,
            "function wire(socket: Socket) {\n  socket.on(\"message\", () => {});\n  socket.emit(\"data\");\n}\n",
        );
        assert!(plain.unresolved.is_empty(), "{:#?}", plain.unresolved);
    }

    #[test]
    fn explicit_bus_with_business_event_is_kept() {
        let fragment = scan_source(
            "src/orders.ts",
            Language::TypeScript,
            "function place(order: Order) {\n  eventBus.emit(\"order.placed\", order);\n}\n",
        );
        let uses = event_uses(&fragment);
        assert_eq!(
            uses,
            [(
                "publishes_event".to_string(),
                "event:bus:order.placed".to_string(),
                2
            )]
        );
    }

    #[test]
    fn same_file_constant_is_folded_once() {
        let fragment = scan_source(
            "src/topics.rs",
            Language::Rust,
            "const ORDER_TOPIC: &str = \"order.paid\";\n\nfn publish() {\n    producer.send(FutureRecord::to(ORDER_TOPIC), 0);\n}\n",
        );
        let uses = event_uses(&fragment);
        assert_eq!(
            uses,
            [(
                "publishes_event".to_string(),
                "event:kafka:order.paid".to_string(),
                4
            )]
        );
    }

    #[test]
    fn explicit_bus_folds_constants_and_still_drops_ui_names() {
        // 常量折叠发生在黑名单之前:`eventBus.emit(ORDER_EVENT)` 必须能进图。
        let folded = scan_source(
            "src/bus.ts",
            Language::TypeScript,
            "const ORDER_EVENT = \"order.placed\";\n\nexport function place(order: Order) {\n  eventBus.emit(ORDER_EVENT, order);\n}\n",
        );
        let uses = event_uses(&folded);
        assert_eq!(uses.len(), 1, "{uses:#?}");
        assert_eq!(uses[0].1, "event:bus:order.placed");

        // 折叠出来的名字命中 UI 黑名单:仍然丢弃。
        let ui = scan_source(
            "web/bus.ts",
            Language::TypeScript,
            "const CLICK = \"click\";\n\nfunction bind(element: EventBus) {\n  element.emit(CLICK);\n}\n",
        );
        assert!(ui.unresolved.is_empty(), "{:#?}", ui.unresolved);
    }

    #[test]
    fn array_subscriptions_fold_constants_and_split_topics() {
        let fragment = scan_source(
            "src/consumer.rs",
            Language::Rust,
            "const ORDER_TOPIC: &str = \"order.paid\";\n\nfn run(consumer: StreamConsumer) {\n    consumer.subscribe(&[ORDER_TOPIC, \"billing.invoice\"]);\n}\n",
        );
        let channels: Vec<String> = event_uses(&fragment)
            .into_iter()
            .map(|use_| use_.1)
            .collect();
        assert_eq!(
            channels,
            [
                "event:kafka:billing.invoice".to_string(),
                "event:kafka:order.paid".to_string()
            ]
        );
    }

    #[test]
    fn go_and_java_negative_calls_stay_out_of_the_graph() {
        // sarama 的 `consumer.Close("graceful")` 不是订阅。
        let closed = scan_source(
            "go/consumer.go",
            Language::Go,
            "func run(consumer sarama.Consumer) {\n\tconsumer.Close(\"graceful\")\n}\n",
        );
        assert!(closed.unresolved.is_empty(), "{:#?}", closed.unresolved);
        let partition = scan_source(
            "go/consumer.go",
            Language::Go,
            "func run(consumer sarama.Consumer) {\n\tconsumer.ConsumePartition(\"orders\", 0, 0)\n}\n",
        );
        assert_eq!(
            event_uses(&partition).len(),
            1,
            "{:#?}",
            event_uses(&partition)
        );

        // restTemplate / jmsTemplate 的 send 与消息中间件无关。
        for source in [
            "public void call() {\n    restTemplate.convertAndSend(\"/api\", body);\n}\n",
            "public void mail(JmsTemplate jmsTemplate) {\n    jmsTemplate.convertAndSend(\"mail\", body);\n}\n",
        ] {
            let java = scan_source("java/Service.java", Language::Java, source);
            assert!(
                java.unresolved.is_empty(),
                "{source} => {:#?}",
                java.unresolved
            );
        }
        let rabbit = scan_source(
            "java/Service.java",
            Language::Java,
            "public void send() {\n    rabbitTemplate.convertAndSend(\"orders\", \"order.paid\", body);\n}\n",
        );
        let uses = event_uses(&rabbit);
        assert_eq!(uses.len(), 1, "{uses:#?}");
        assert_eq!(uses[0].1, "event:amqp:order.paid");
    }

    #[test]
    fn dynamic_topics_are_dropped() {
        let fragment = scan_source(
            "src/topics.rs",
            Language::Rust,
            "fn publish(topic: &str) {\n    producer.send(FutureRecord::to(topic), 0);\n    producer.send(FutureRecord::to(format!(\"{}-{}\", a, b)), 0);\n}\n",
        );
        assert!(fragment.unresolved.is_empty(), "{:#?}", fragment.unresolved);
    }

    #[test]
    fn spring_annotations_and_event_classes_are_recognized() {
        let fragment = scan_source(
            "src/Listener.java",
            Language::Java,
            "@KafkaListener(topics = \"order.created\")\npublic void onCreated(OrderCreatedEvent event) {\n}\n",
        );
        let uses = event_uses(&fragment);
        assert_eq!(uses.len(), 1);
        assert_eq!(uses[0].0, "subscribes_event");
        assert_eq!(uses[0].1, "event:kafka:order.created");

        let publisher = scan_source(
            "src/Publish.java",
            Language::Java,
            "public void place() {\n    publisher.publishEvent(new OrderCreatedEvent(order));\n}\n",
        );
        assert_eq!(
            event_uses(&publisher),
            [(
                "publishes_event".to_string(),
                "event:bus:ordercreated".to_string(),
                2
            )]
        );

        let listener = scan_source(
            "src/Listen.java",
            Language::Java,
            "@EventListener\npublic void on(OrderCreatedEvent event) {\n}\n",
        );
        // 边锚在注解开(第 1 行);审计的 ±2 行窗口足够覆盖下面的方法签名。
        assert_eq!(
            event_uses(&listener),
            [(
                "subscribes_event".to_string(),
                "event:bus:ordercreated".to_string(),
                1
            )]
        );
    }

    #[test]
    fn amqp_routing_key_prefers_specific_key() {
        let fragment = scan_source(
            "src/publish.py",
            Language::Python,
            "def publish(channel):\n    channel.basic_publish(exchange='orders', routing_key='orders.created', body=body)\n",
        );
        let uses = event_uses(&fragment);
        assert_eq!(
            uses,
            [(
                "publishes_event".to_string(),
                "event:amqp:orders.created".to_string(),
                2
            )]
        );
    }

    #[test]
    fn top_level_constants_cover_rust_ts_java_and_python() {
        let table = top_level_literals(
            "const RUST_TOPIC: &str = \"rust.topic\";\nexport const TS_TOPIC = 'ts.topic';\nprivate static final String JAVA_TOPIC = \"java.topic\";\nPY_TOPIC = \"py.topic\"\nlet local = \"local\";\n",
        );
        assert_eq!(
            table.get("RUST_TOPIC").map(String::as_str),
            Some("rust.topic")
        );
        assert_eq!(table.get("TS_TOPIC").map(String::as_str), Some("ts.topic"));
        assert_eq!(
            table.get("JAVA_TOPIC").map(String::as_str),
            Some("java.topic")
        );
        assert_eq!(table.get("PY_TOPIC").map(String::as_str), Some("py.topic"));
        assert_eq!(table.get("local"), None);
    }

    #[test]
    fn dynamic_constant_is_not_folded() {
        let table = top_level_literals("const TOPIC = format!(\"{}-{}\", a, b);\n");
        assert!(table.is_empty(), "{table:#?}");
    }

    #[test]
    fn channel_topic_matches_the_id_protocol() {
        assert_eq!(
            karta_index::event_topic_from_id("event:kafka:order.created"),
            Some("order.created")
        );
        assert_eq!(karta_index::event_topic_from_id("table:users"), None);
    }
}
