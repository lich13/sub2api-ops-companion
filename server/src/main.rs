use sub2ops_server::{
    error::{Error, Result},
    runtime::Runtime,
    settings::Settings,
};

#[tokio::main]
async fn main() {
    sub2ops_server::error::install_panic_redaction();
    if let Err(error) = run().await {
        // Never format nested SQL/HTTP/config errors or connection arguments.
        eprintln!(
            "Sub2Ops startup or shutdown failed ({})",
            error.status.as_u16()
        );
        std::process::exit(1);
    }
}
async fn run() -> Result<()> {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    if args.first().is_some_and(|s| s == "config-host") {
        return sub2ops_server::sub2api_config::host::run(&args[1..]).await;
    }
    if args.first().is_some_and(|s| s == "healthcheck") {
        return run_healthcheck(&args[1..]).await;
    }
    if args.first().is_some_and(|s| s == "settlement") {
        if let Err(error) = sub2ops_server::settlement::cli(&args[1..]).await {
            eprintln!("{}", error.message);
            std::process::exit(1);
        }
        return Ok(());
    }
    if args.iter().any(|arg| arg == "--version") {
        println!(
            "Sub2Ops {} rust {}",
            sub2ops_server::VERSION,
            sub2ops_server::BUILD_REVISION
        );
        return Ok(());
    }
    if args.iter().any(|arg| arg == "--help") {
        println!("sub2ops-server [serve] [--host ADDRESS] [--port PORT]");
        println!("sub2ops-server healthcheck [--url URL] [--timeout SECONDS]");
        println!("sub2ops-server settlement backup --output FILE");
        println!("sub2ops-server settlement migrate [--check]");
        println!("sub2ops-server settlement rotate-session-key --id KEY_ID");
        println!("sub2ops-server settlement verify-digests LEDGER");
        println!("sub2ops-server settlement upstream-import --account-id ID --file PATH [--utc-offset +08:00] [--covered-from TIME] [--covered-until TIME]");
        return Ok(());
    }
    let mut settings = Settings::load()?;
    let mut host = None;
    let mut port = None;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "serve" => {}
            "--host" | "--port" => {
                let option = &args[index];
                index += 1;
                let value = args.get(index).ok_or_else(Error::invalid)?;
                if option == "--host" {
                    host = Some(value.clone());
                } else {
                    port = Some(value.parse::<u16>().map_err(|_| Error::invalid())?);
                }
            }
            _ => return Err(Error::invalid()),
        }
        index += 1;
    }
    if host.is_some() || port.is_some() {
        let current = settings
            .bind
            .parse::<std::net::SocketAddr>()
            .map_err(|_| Error::invalid())?;
        let host = host.unwrap_or_else(|| current.ip().to_string());
        let ip = host
            .parse::<std::net::IpAddr>()
            .map_err(|_| Error::invalid())?;
        settings.bind = std::net::SocketAddr::new(ip, port.unwrap_or(current.port())).to_string();
    }
    let address = settings.bind.clone();
    let runtime = Runtime::new(settings).await?;
    let listener = tokio::net::TcpListener::bind(address).await?;
    let bound = listener.local_addr()?;
    let scope = if bound.ip().is_unspecified() {
        "all_interfaces"
    } else if bound.ip().is_loopback() {
        "loopback"
    } else {
        "configured_address_redacted"
    };
    eprintln!("Sub2Ops listening scope={scope} port={}", bound.port());
    runtime.serve(listener, shutdown()).await
}
async fn shutdown() {
    #[cfg(unix)]
    {
        if let Ok(mut signal) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            tokio::select! {_=tokio::signal::ctrl_c()=>{},_=signal.recv()=>{}}
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}

async fn run_healthcheck(args: &[String]) -> Result<()> {
    let mut url = "http://127.0.0.1:18081/healthz".to_owned();
    let mut timeout_secs: u64 = 2;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--help" => {
                println!("sub2ops-server healthcheck [--url URL] [--timeout SECONDS]");
                return Ok(());
            }
            "--url" => {
                index += 1;
                url = args.get(index).ok_or_else(Error::invalid)?.clone();
            }
            "--timeout" => {
                index += 1;
                timeout_secs = args
                    .get(index)
                    .ok_or_else(Error::invalid)?
                    .parse::<u64>()
                    .ok()
                    .filter(|v| *v > 0 && *v <= 60)
                    .ok_or_else(Error::invalid)?;
            }
            _ => return Err(Error::invalid()),
        }
        index += 1;
    }
    let body = probe_healthz(&url, std::time::Duration::from_secs(timeout_secs)).await?;
    println!("{body}");
    Ok(())
}

async fn probe_healthz(url: &str, timeout: std::time::Duration) -> Result<String> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let parsed = reqwest::Url::parse(url).map_err(|_| Error::invalid())?;
    if parsed.scheme() != "http"
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.fragment().is_some()
    {
        return Err(Error::invalid());
    }
    let host = parsed.host_str().ok_or_else(Error::invalid)?;
    let port = parsed.port_or_known_default().unwrap_or(80);
    let mut path = parsed.path().to_owned();
    if path.is_empty() {
        path.push('/');
    }
    if let Some(query) = parsed.query() {
        path.push('?');
        path.push_str(query);
    }
    let connect_host = if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    };
    let host_header = if parsed.port().is_some() {
        connect_host.clone()
    } else {
        host.to_owned()
    };

    tokio::time::timeout(timeout, async {
        let mut stream = tokio::net::TcpStream::connect(&connect_host)
            .await
            .map_err(|_| Error::new(503, "healthcheck connect failed"))?;
        let request = format!(
            "GET {path} HTTP/1.1\r\nHost: {host_header}\r\nAccept: application/json\r\nConnection: close\r\n\r\n"
        );
        stream
            .write_all(request.as_bytes())
            .await
            .map_err(|_| Error::new(503, "healthcheck write failed"))?;
        let mut raw = Vec::with_capacity(512);
        let mut buf = [0u8; 4096];
        loop {
            let n = stream
                .read(&mut buf)
                .await
                .map_err(|_| Error::new(503, "healthcheck read failed"))?;
            if n == 0 {
                break;
            }
            if raw.len() + n > 65536 {
                return Err(Error::new(502, "healthcheck response too large"));
            }
            raw.extend_from_slice(&buf[..n]);
        }
        let split = raw
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .ok_or_else(|| Error::new(502, "invalid HTTP response"))?;
        let head = std::str::from_utf8(&raw[..split])
            .map_err(|_| Error::new(502, "invalid HTTP header"))?;
        let mut lines = head.split("\r\n");
        let status_line = lines
            .next()
            .ok_or_else(|| Error::new(502, "missing HTTP status line"))?;
        let status = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|code| code.parse::<u16>().ok())
            .ok_or_else(|| Error::new(502, "invalid HTTP status"))?;
        if status != 200 {
            return Err(Error::new(503, "unhealthy status"));
        }
        let chunked = lines.any(|line| {
            line.split_once(':').is_some_and(|(k, v)| {
                k.eq_ignore_ascii_case("transfer-encoding")
                    && v.to_ascii_lowercase().contains("chunked")
            })
        });
        let raw_body = &raw[split + 4..];
        let body_bytes = if chunked {
            decode_chunked(raw_body)?
        } else {
            raw_body.to_vec()
        };
        let body_str =
            String::from_utf8(body_bytes).map_err(|_| Error::new(502, "invalid UTF-8 body"))?;
        let parsed_body: serde_json::Value =
            serde_json::from_str(&body_str).map_err(|_| Error::new(502, "invalid health JSON"))?;
        if parsed_body["status"] != "ok" {
            return Err(Error::new(503, "health status not ok"));
        }
        Ok(body_str)
    })
    .await
    .map_err(|_| Error::new(504, "healthcheck timed out"))?
}

fn decode_chunked(mut input: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let Some(pos) = input.windows(2).position(|w| w == b"\r\n") else {
            return Err(Error::new(502, "invalid chunked encoding"));
        };
        let size_hex = std::str::from_utf8(&input[..pos])
            .map_err(|_| Error::new(502, "invalid chunk size"))?
            .split(';')
            .next()
            .unwrap_or("")
            .trim();
        let size = usize::from_str_radix(size_hex, 16)
            .map_err(|_| Error::new(502, "invalid chunk hex"))?;
        input = &input[pos + 2..];
        if size == 0 {
            return Ok(out);
        }
        if input.len() < size + 2 || &input[size..size + 2] != b"\r\n" {
            return Err(Error::new(502, "truncated chunk"));
        }
        out.extend_from_slice(&input[..size]);
        input = &input[size + 2..];
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    async fn serve_once(response: &'static str) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            if let Ok((mut stream, _)) = listener.accept().await {
                let mut req = [0u8; 512];
                let _ = stream.read(&mut req).await;
                let _ = stream.write_all(response.as_bytes()).await;
            }
        });
        format!("http://{addr}/healthz")
    }

    #[tokio::test]
    async fn healthcheck_accepts_200_ok_json_and_chunked_and_rejects_unhealthy() {
        let ok_url = serve_once(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 15\r\n\r\n{\"status\":\"ok\"}",
        )
        .await;
        let body = probe_healthz(&ok_url, std::time::Duration::from_secs(2))
            .await
            .unwrap();
        assert_eq!(body, "{\"status\":\"ok\"}");

        let chunked_url = serve_once(
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nf\r\n{\"status\":\"ok\"}\r\n0\r\n\r\n",
        )
        .await;
        let body = probe_healthz(&chunked_url, std::time::Duration::from_secs(2))
            .await
            .unwrap();
        assert_eq!(body, "{\"status\":\"ok\"}");

        let bad_status = serve_once(
            "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 15\r\n\r\n{\"status\":\"ok\"}",
        )
        .await;
        assert!(
            probe_healthz(&bad_status, std::time::Duration::from_secs(2))
                .await
                .is_err()
        );

        let bad_json =
            serve_once("HTTP/1.1 200 OK\r\nContent-Length: 20\r\n\r\n{\"status\":\"degraded\"}")
                .await;
        assert!(probe_healthz(&bad_json, std::time::Duration::from_secs(2))
            .await
            .is_err());
    }
}
