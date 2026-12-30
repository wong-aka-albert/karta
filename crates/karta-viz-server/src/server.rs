//! `tiny_http` 同步运行层；绑定、请求大小限制与测试服务器生命周期。

use std::io::Read;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpListener};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use tiny_http::{Header, Response, Server, StatusCode};

use crate::bridge::{ApiResponse, Bridge, BridgeError};

const MAX_BODY_BYTES: u64 = 1024 * 1024;

/// 一个绑定回环地址的后台服务器。
pub struct ServerHandle {
    address: SocketAddr,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl ServerHandle {
    /// 实际监听地址。
    pub fn local_addr(&self) -> SocketAddr {
        self.address
    }

    /// HTTP 根 URL。
    pub fn url(&self) -> String {
        format!("http://{}", self.address)
    }

    /// 阻塞到服务循环结束（通常由进程终止）。
    pub fn wait(mut self) -> Result<(), BridgeError> {
        let Some(thread) = self.thread.take() else {
            return Ok(());
        };
        thread
            .join()
            .map_err(|_| BridgeError::Http("HTTP 线程异常退出".into()))
    }
}

impl Drop for ServerHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Bridge {
    /// 仅绑定 `127.0.0.1`；`port=0` 自动选择空闲端口并阻塞服务。
    pub fn serve(self, port: u16) -> Result<(), BridgeError> {
        serve(self, port)
    }

    /// 在后台线程启动；调用方可用 [`ServerHandle::wait`] 阻塞或让 Drop 关闭。
    pub fn spawn(self, port: u16) -> Result<ServerHandle, BridgeError> {
        spawn(self, port)
    }
}

pub(super) fn serve(bridge: Bridge, port: u16) -> Result<(), BridgeError> {
    let (server, _) = bind(port)?;
    run_loop(bridge, server, Arc::new(AtomicBool::new(false)));
    Ok(())
}

pub(super) fn spawn(bridge: Bridge, port: u16) -> Result<ServerHandle, BridgeError> {
    let (server, address) = bind(port)?;
    let stop = Arc::new(AtomicBool::new(false));
    let thread_stop = Arc::clone(&stop);
    let thread = std::thread::Builder::new()
        .name("karta-http".into())
        .spawn(move || run_loop(bridge, server, thread_stop))?;
    Ok(ServerHandle {
        address,
        stop,
        thread: Some(thread),
    })
}

fn bind(port: u16) -> Result<(Server, SocketAddr), BridgeError> {
    let listener = TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, port))?;
    let address = listener.local_addr()?;
    let server = Server::from_listener(listener, None)
        .map_err(|error| BridgeError::Http(error.to_string()))?;
    Ok((server, address))
}

fn run_loop(bridge: Bridge, server: Server, stop: Arc<AtomicBool>) {
    while !stop.load(Ordering::Relaxed) {
        let Ok(Some(mut request)) = server.recv_timeout(Duration::from_millis(100)) else {
            continue;
        };
        let method = request.method().as_str().to_string();
        let target = request.url().to_string();
        let if_match = request
            .headers()
            .iter()
            .find(|header| header.field.equiv("If-Match"))
            .map(|header| header.value.as_str().to_string());
        let mut body = String::new();
        let read_result = request
            .as_reader()
            .take(MAX_BODY_BYTES + 1)
            .read_to_string(&mut body);
        let response = if body.len() as u64 > MAX_BODY_BYTES {
            ApiResponse::json(413, serde_json::json!({"error": "请求体超过 1 MiB 上限"}))
        } else if let Err(error) = read_result {
            ApiResponse::json(
                400,
                serde_json::json!({"error": format!("请求体读取失败: {error}")}),
            )
        } else {
            // 惰性热重载与整代快照克隆都在 `handle_with_headers` 内部(路由前)完成:
            // 服务循环只转发请求,自己不触碰图数据,也不会读到跨代的图/清单。
            bridge.handle_with_headers(&method, &target, &body, if_match.as_deref())
        };
        // 写出移出顺序循环：一个读不动的大响应（比如数 MB 的 graph.json）会把 socket
        // 写阻塞在对端接收窗口上，若在这里同步写，整个只读服务会一起停摆（/api/status 也不应答）。
        // 路由与图读取仍在当前线程顺序执行，视图口径不变；只把可能阻塞的写出交给独立线程。
        // 线程实在建不起来时，tiny_http 会在 Request 析构时自动回 500，不会静默丢请求。
        let _ = std::thread::Builder::new()
            .name("karta-http-write".into())
            .spawn(move || {
                if let Err(error) = respond(request, response) {
                    // 库层不打印；客户端断开等单请求 I/O 错误不能终止整个只读服务。
                    let _ = error;
                }
            });
    }
}

fn respond(request: tiny_http::Request, response: ApiResponse) -> std::io::Result<()> {
    let mut outgoing =
        Response::from_data(response.body).with_status_code(StatusCode(response.status));
    if let Ok(header) = Header::from_bytes("Content-Type", response.content_type) {
        outgoing.add_header(header);
    }
    if let Ok(header) = Header::from_bytes("Cache-Control", "no-store") {
        outgoing.add_header(header);
    }
    if let Ok(header) = Header::from_bytes("X-Content-Type-Options", "nosniff") {
        outgoing.add_header(header);
    }
    if let Some(generation) = response.generation
        && let Ok(header) = Header::from_bytes("X-Karta-Generation", generation.to_string())
    {
        outgoing.add_header(header);
    }
    // 每个响应独立写出后关闭连接：同一连接上不会出现两个写线程并发写字节
    // （HTTP/1.1 pipelining 被排除），回环上新建连接的成本可忽略。
    if let Ok(header) = Header::from_bytes("Connection", "close") {
        outgoing.add_header(header);
    }
    request.respond(outgoing)
}
