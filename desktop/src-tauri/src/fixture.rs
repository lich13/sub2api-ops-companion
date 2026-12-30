//! Loopback servers for the tests of connections that misbehave.

use std::sync::{Arc, Mutex};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    sync::watch,
};

/// How a request is treated; one for the capabilities is answered in full.
#[derive(Clone, Copy)]
pub(crate) enum Reply {
    Full,
    NotModified,
    Unavailable,
    /// Half a body, while PING keeps being answered.
    Stall,
    /// Nothing any more, PING included.
    Dead,
}

fn body(route: &str) -> String {
    match route {
        "/capabilities" => serde_json::json!({
            "api_version": 1, "platforms": [], "service": "sub2ops", "version": "0.0.0",
            "implementation": "fixture", "build_revision": "fixture",
            "upstream_connection": {"state": "ok", "endpoint": "verify", "http_status": 200,
                "message": "", "retryable": false, "checked_at": null},
            "settlement": true,
        }),
        "/snapshot" => serde_json::json!({"observed_at": "2026-09-25T00:00:00Z", "accounts": [],
            "groups": [], "errors": [], "recoveries": []}),
        _ => serde_json::json!({"message": "ok"}),
    }
    .to_string()
}

fn route(path: &str) -> &str {
    path.strip_prefix("/api/desktop/v1").unwrap_or(path)
}

pub(crate) type Requests = Arc<Mutex<Vec<String>>>;

/// HTTP/2 without TLS. `script[n]` treats the requests of connection `n` in turn;
/// they are listed as `<connection> <route>`.
pub(crate) async fn http2(script: &'static [&'static [Reply]]) -> (String, Requests) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let requests = Requests::default();
    let log = requests.clone();
    tokio::spawn(async move {
        for (number, script) in script.iter().enumerate() {
            let (socket, _) = listener.accept().await.unwrap();
            let log = log.clone();
            tokio::spawn(async move {
                let mut connection = h2::server::handshake(socket).await.unwrap();
                let mut script = script.iter();
                let mut unfinished = Vec::new();
                while let Some(Ok((request, mut respond))) = connection.accept().await {
                    let route = route(request.uri().path()).to_owned();
                    log.lock().unwrap().push(format!("{number} {route}"));
                    let reply = match route.as_str() {
                        "/capabilities" => Reply::Full,
                        _ => *script.next().expect("a scripted reply"),
                    };
                    if matches!(reply, Reply::Dead) {
                        // The connection stays open, but nobody looks after it.
                        std::future::pending::<()>().await;
                    }
                    let head = tauri::http::Response::builder()
                        .status(match reply {
                            Reply::NotModified => 304,
                            Reply::Unavailable => 503,
                            _ => 200,
                        })
                        .header("content-type", "application/json")
                        .header("etag", "W/\"fixture\"")
                        .body(())
                        .unwrap();
                    if matches!(reply, Reply::NotModified) {
                        respond.send_response(head, true).unwrap();
                        continue;
                    }
                    let body = body(&route);
                    let mut stream = respond.send_response(head, false).unwrap();
                    if matches!(reply, Reply::Stall) {
                        let half = body[..body.len() / 2].to_owned();
                        stream.send_data(half.into(), false).unwrap();
                        unfinished.push(stream);
                    } else {
                        stream.send_data(body.into(), true).unwrap();
                    }
                }
            });
        }
    });
    (base, requests)
}

/// An HTTP/1.1 instance that holds its answers back until `open` turns true.
pub(crate) struct Instance {
    pub base: String,
    pub open: watch::Sender<bool>,
    requests: Requests,
}

impl Instance {
    pub async fn new(open: bool) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let instance = Self {
            base: format!("http://{}", listener.local_addr().unwrap()),
            open: watch::channel(open).0,
            requests: Requests::default(),
        };
        let (log, open) = (instance.requests.clone(), instance.open.subscribe());
        tokio::spawn(async move {
            loop {
                let (socket, _) = listener.accept().await.unwrap();
                let (log, mut open) = (log.clone(), open.clone());
                tokio::spawn(async move {
                    let mut socket = BufReader::new(socket);
                    let mut head = String::new();
                    while socket.read_line(&mut head).await.unwrap() > 2 {}
                    let path = head.split(' ').nth(1).unwrap().to_owned();
                    log.lock().unwrap().push(route(&path).to_owned());
                    open.wait_for(|open| *open).await.unwrap();
                    let body = body(route(&path));
                    let reply = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = socket.write_all(reply.as_bytes()).await;
                });
            }
        });
        instance
    }

    pub fn requests(&self) -> Vec<String> {
        self.requests.lock().unwrap().clone()
    }

    /// Returns once `count` requests are waiting for their answer.
    pub async fn reached(&self, count: usize) {
        while self.requests().len() < count {
            tokio::time::sleep(std::time::Duration::from_millis(2)).await;
        }
    }
}
