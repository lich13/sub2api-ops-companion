use futures_util::FutureExt;
use settlement::{config::Config, error::Result, http::App};
use std::{
    io::{Read, Write},
    net::{SocketAddr, TcpStream},
    panic::AssertUnwindSafe,
    time::Duration,
};
use tokio::sync::watch;

// Large bill results cross async and blocking workers. Share reclaimed pages
// across those workers instead of retaining a separate allocation high-water
// mark for each thread during repeated imports.
#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[tokio::main]
async fn main() {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| "settlement=info".into());
    let log = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false);
    // `verify-digests` prints a diffable report on stdout; its logs go to stderr.
    if std::env::args().nth(1).as_deref() == Some("verify-digests") {
        log.with_writer(std::io::stderr).init();
    } else {
        log.init();
    }
    if let Err(e) = run().await {
        tracing::error!(status = e.status, reason = %e.message, "service stopped");
        std::process::exit(1);
    }
}

fn tcp_healthcheck(bind: SocketAddr) -> Result<()> {
    let target = if bind.ip().is_unspecified() {
        SocketAddr::new(
            if bind.is_ipv6() {
                std::net::IpAddr::V6(std::net::Ipv6Addr::LOCALHOST)
            } else {
                std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)
            },
            bind.port(),
        )
    } else {
        bind
    };
    let timeout = Duration::from_secs(3);
    let mut stream = TcpStream::connect_timeout(&target, timeout)
        .map_err(|_| settlement::error::Error::unavailable())?;
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));
    stream
        .write_all(
            b"GET /settlement/healthz HTTP/1.0\r\nHost: localhost\r\nConnection: close\r\n\r\n",
        )
        .map_err(|_| settlement::error::Error::unavailable())?;
    let mut head = [0u8; 64];
    let mut filled = 0;
    while filled < head.len() {
        match stream.read(&mut head[filled..]) {
            Ok(0) => break,
            Ok(n) => {
                filled += n;
                if head[..filled].contains(&b'\n') {
                    break;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return Err(settlement::error::Error::unavailable()),
        }
    }
    let has_line = head[..filled].contains(&b'\n') || filled == head.len();
    let raw_line = head[..filled].split(|&b| b == b'\n').next().unwrap_or(&[]);
    let status_line = raw_line.strip_suffix(b"\r").unwrap_or(raw_line);
    let ok = has_line
        && (status_line.starts_with(b"HTTP/1.1 200") || status_line.starts_with(b"HTTP/1.0 200"))
        && matches!(status_line.get(12), None | Some(b' '));
    if !ok {
        return Err(settlement::error::Error::unavailable());
    }
    Ok(())
}

async fn wait_stop(mut rx: watch::Receiver<bool>) {
    let _ = rx.wait_for(|stopped| *stopped).await;
}

async fn run() -> Result<()> {
    let config = Config::env()?;
    let arguments = std::env::args().collect::<Vec<_>>();
    let ledger = config.data_dir.join("settlement.sqlite3");
    if arguments.get(1).is_some_and(|command| command == "backup") {
        if arguments.len() != 4 || arguments[2] != "--output" {
            return Err(settlement::error::Error::invalid(
                "用法：settlement backup --output FILE",
            ));
        }
        settlement::backup::create(&ledger, std::path::Path::new(&arguments[3])).await?;
        println!("{{\"status\":\"backed_up\",\"integrity\":\"ok\"}}");
        return Ok(());
    }
    if arguments.get(1).is_some_and(|command| command == "migrate") {
        if arguments.len() == 3 && arguments[2] == "--check" {
            println!(
                "{}",
                serde_json::to_string(&settlement::store::migrations::inspect(&ledger).await?)?
            );
        } else if arguments.len() == 2 {
            let _lock = settlement::keys::LedgerLock::acquire(&config.data_dir)?;
            let store = settlement::store::Store::open(&ledger).await?;
            store.close().await;
            println!("{{\"status\":\"migrated\"}}");
        } else {
            return Err(settlement::error::Error::invalid(
                "用法：settlement migrate [--check]",
            ));
        }
        return Ok(());
    }
    if arguments.get(1).map(String::as_str) == Some("rotate-session-key") {
        if arguments.len() != 4 || arguments[2] != "--id" {
            return Err(settlement::error::Error::invalid(
                "用法：settlement rotate-session-key --id KEY_ID",
            ));
        }
        let _lock = settlement::keys::LedgerLock::acquire(&config.data_dir)?;
        let store = settlement::store::Store::open(&ledger).await?;
        settlement::keys::rotate(&config.data_dir, &store, &arguments[3]).await?;
        store.close().await;
        println!("{{\"status\":\"rotated\"}}");
        return Ok(());
    }
    if arguments.get(1).map(String::as_str) == Some("upstream-import") {
        return upstream_import(&config, &ledger, &arguments[2..]).await;
    }
    if arguments.get(1).map(String::as_str) == Some("healthcheck") {
        return tcp_healthcheck(config.bind);
    }
    if arguments.get(1).map(String::as_str) == Some("verify-digests") {
        if arguments.len() != 3 {
            return Err(settlement::error::Error::invalid(
                "用法：settlement verify-digests LEDGER",
            ));
        }
        // The report on stdout is the result; a mismatch only sets the exit status.
        if !settlement::service::verify::run(std::path::Path::new(&arguments[2])).await? {
            std::process::exit(1);
        }
        return Ok(());
    }
    if arguments.len() != 1 {
        return Err(settlement::error::Error::invalid(
            "命令无效，可用命令：healthcheck、backup、migrate、rotate-session-key、upstream-import、verify-digests",
        ));
    }
    let app = App::new(config).await?;
    app.recover_deletions().await?;
    app.reminders.recover(&app).await?;
    let _ = app.service.sync(true).await;
    let (cancel_tx, cancel_rx) = watch::channel(false);
    let mut tasks = tokio::task::JoinSet::new();
    if app.config.background {
        app.service.inventory.set_background_running(true);
    }
    for kind in [
        "sync",
        "accounts",
        "deletions",
        "reminders",
        "upstream",
        "discovery",
    ] {
        if kind == "reminders" && !app.reminders.enabled() {
            continue;
        }
        if matches!(kind, "upstream" | "discovery") && (app.config.read_only || app.config.test) {
            continue;
        }
        if kind == "discovery" && app.service.upstream.companion().is_none() {
            continue;
        }
        if kind != "deletions" && !app.config.background {
            continue;
        }
        let app = app.clone();
        let cancel = cancel_rx.clone();
        tasks.spawn(async move {
            let mut failures = 0;
            loop {
                if kind == "deletions" {
                    tokio::select! {
                        _ = wait_stop(cancel.clone()) => break,
                        _ = app.deletion_wake.notified() => {},
                        _ = tokio::time::sleep(Duration::from_secs(60)), if app.config.background => {},
                    }
                }
                let began = std::time::Instant::now();
                let tick = AssertUnwindSafe(async {
                    match kind {
                        "sync" => app.service.sync(false).await,
                        "accounts" => {
                            if app.service.inventory.refresh_background().await["error"].is_null() { Ok(()) }
                            else { Err(settlement::error::Error::unavailable()) }
                        },
                        "reminders" => app.reminders.tick(&app).await,
                        "upstream" => app.service.upstream_tick().await,
                        "discovery" => app.service.upstream_discover().await,
                        _ => app.pending_deletions().await,
                    }
                }).catch_unwind().await;
                let ok = matches!(tick, Ok(Ok(())));
                if tick.is_err() {
                    tracing::error!(task=kind, status="restarting");
                    if kind == "deletions"
                        && let Err(err) = app.recover_deletions().await
                    {
                        tracing::warn!(error = %err, "recover_deletions after panic failed");
                    }
                }
                failures = if ok { 0 } else { (failures + 1).min(4) };
                tracing::debug!(task=kind, failures, request_capacity=app.requests.available_permits(), calculation_capacity=app.service.cpu.available_permits());
                if kind != "deletions" {
                    let delay = match kind {
                        "sync" | "reminders" => 60 + failures * 5,
                        // Sources keep their own schedules and backoff.
                        "upstream" => 10,
                        // Companion credentials are read at start-up and then every five
                        // minutes counted from each start (a long probing round does not
                        // push the next one back); a failed read (e.g. Sub2Ops still
                        // starting) is retried sooner.
                        "discovery" => if failures == 0 {
                            300_u64.saturating_sub(began.elapsed().as_secs()).max(1)
                        } else {
                            30 * failures
                        },
                        _ => 5,
                    };
                    tokio::select! {
                        _ = wait_stop(cancel.clone()) => break,
                        _ = tokio::time::sleep(Duration::from_secs(delay)) => {},
                    }
                }
            }
        });
    }
    let listener = tokio::net::TcpListener::bind(app.config.bind).await?;
    let stop = cancel_tx.clone();
    let server = axum::serve(
        listener,
        app.router()
            .into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .with_graceful_shutdown(async move {
        shutdown_signal().await;
        let _ = stop.send(true);
    });
    let result = server.await;
    let _ = cancel_tx.send(true);
    while let Some(result) = tasks.join_next().await {
        if result.is_err() {
            tracing::error!(task = "background", status = "stopped");
        }
    }
    if let Err(err) = app.service.flush_sync_state().await {
        tracing::warn!(error = %err, "flush_sync_state during shutdown failed");
    }
    app.service.source.close().await;
    app.service.store.close().await;
    result?;
    Ok(())
}

const UPSTREAM_IMPORT_USAGE: &str = "用法：settlement upstream-import --account-id ID --file PATH [--utc-offset +08:00] [--covered-from TIME] [--covered-until TIME]";

/// Import a new-api console CSV export while the service is stopped.
async fn upstream_import(
    config: &Config,
    ledger: &std::path::Path,
    arguments: &[String],
) -> Result<()> {
    let usage = || settlement::error::Error::invalid(UPSTREAM_IMPORT_USAGE);
    let mut options = std::collections::BTreeMap::new();
    for pair in arguments.chunks(2) {
        let [flag, value] = pair else {
            return Err(usage());
        };
        if !matches!(
            flag.as_str(),
            "--account-id" | "--file" | "--utc-offset" | "--covered-from" | "--covered-until"
        ) || options.insert(flag.as_str(), value.as_str()).is_some()
        {
            return Err(usage());
        }
    }
    let account_id = options
        .get("--account-id")
        .and_then(|v| v.parse::<i64>().ok())
        .filter(|v| *v > 0)
        .ok_or_else(usage)?;
    let file = options.get("--file").ok_or_else(usage)?;
    let offset =
        settlement::upstream::parse_utc_offset(options.get("--utc-offset").unwrap_or(&"+08:00"))?;
    if config.read_only {
        return Err(settlement::error::Error::new(403, "当前实例仅用于只读核验"));
    }
    let unreadable = || settlement::error::Error::invalid("无法读取导入文件");
    let size = std::fs::metadata(file).map_err(|_| unreadable())?.len();
    if size > settlement::upstream::MAX_IMPORT_BYTES {
        return Err(settlement::error::Error::invalid("CSV 不能超过 64 MiB"));
    }
    let mut bytes = Vec::new();
    std::io::Read::read_to_end(
        &mut std::io::Read::take(
            std::fs::File::open(file).map_err(|_| unreadable())?,
            settlement::upstream::MAX_IMPORT_BYTES + 1,
        ),
        &mut bytes,
    )
    .map_err(|_| unreadable())?;
    let _lock = settlement::keys::LedgerLock::acquire(&config.data_dir)?;
    let store = settlement::store::Store::open(ledger).await?;
    let result = settlement::upstream::import_csv(
        &store,
        account_id,
        &bytes,
        offset,
        options.get("--covered-from").copied(),
        options.get("--covered-until").copied(),
    )
    .await;
    store.close().await;
    println!("{}", serde_json::to_string(&result?)?);
    Ok(())
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("signal registration");
        tokio::select! {_=tokio::signal::ctrl_c()=>{},_=term.recv()=>{}}
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    fn serve_dripped_response(chunks: Vec<Vec<u8>>) -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().expect("local_addr");
        std::thread::spawn(move || {
            if let Ok((mut conn, _)) = listener.accept() {
                let mut req_buf = [0u8; 256];
                let _ = conn.read(&mut req_buf);
                for chunk in chunks {
                    if conn.write_all(&chunk).is_err() {
                        break;
                    }
                    let _ = conn.flush();
                    std::thread::sleep(Duration::from_millis(2));
                }
            }
        });
        addr
    }

    #[test]
    fn tcp_healthcheck_handles_short_reads_truncated_utf8_body_and_non_200_responses() {
        let mut ok_chunks: Vec<Vec<u8>> = b"HTTP/1.1 200 OK\r\n".iter().map(|&b| vec![b]).collect();
        // Trailing split UTF-8 bytes after `\n` must not break ASCII status-line verification.
        ok_chunks.push(vec![0xe6, 0xb6]);
        let ok_addr = serve_dripped_response(ok_chunks);
        tcp_healthcheck(ok_addr).expect("dripped HTTP/1.1 200 succeeds");

        let http10_chunks: Vec<Vec<u8>> = b"HTTP/1.0 200\n".chunks(2).map(|c| c.to_vec()).collect();
        tcp_healthcheck(serve_dripped_response(http10_chunks))
            .expect("dripped HTTP/1.0 200 succeeds");

        for bad in [
            b"HTTP/1.1 503 Service Unavailable\r\n".to_vec(),
            b"HTTP/1.1 2000 Weird\r\n".to_vec(),
            b"HTTP/1.1 200".to_vec(),
            b"HTTP/1.1 20".to_vec(),
            vec![b'X'; 80],
            Vec::new(),
        ] {
            let chunks = if bad.is_empty() {
                vec![]
            } else {
                bad.chunks(3).map(|c| c.to_vec()).collect()
            };
            assert!(
                tcp_healthcheck(serve_dripped_response(chunks)).is_err(),
                "expected failure for non-200 or truncated response"
            );
        }
    }
}
