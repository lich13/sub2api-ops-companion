//! Offline ledger commands, shared by `sub2ops-server settlement …` and this
//! crate's own binary. Results go to stdout; stop the service before a command
//! that takes the ledger lock.
use crate::{
    backup,
    config::Config,
    error::{Error, Result},
    keys::{self, LedgerLock},
    service::verify,
    store::{Store, migrations},
    upstream,
};
use std::path::Path;

pub async fn cli(config: &Config, arguments: &[String]) -> Result<()> {
    let ledger = config.data_dir.join("settlement.sqlite3");
    let arguments = arguments.iter().map(String::as_str).collect::<Vec<_>>();
    match arguments.as_slice() {
        ["backup", "--output", output] => {
            backup::create(&ledger, Path::new(output)).await?;
            println!("{{\"status\":\"backed_up\",\"integrity\":\"ok\"}}");
        }
        ["backup", ..] => {
            return Err(Error::invalid("用法：settlement backup --output FILE"));
        }
        ["migrate"] => {
            let _lock = LedgerLock::acquire(&config.data_dir)?;
            Store::open(&ledger).await?.close().await;
            println!("{{\"status\":\"migrated\"}}");
        }
        ["migrate", "--check"] => {
            println!(
                "{}",
                serde_json::to_string(&migrations::inspect(&ledger).await?)?
            );
        }
        ["migrate", ..] => return Err(Error::invalid("用法：settlement migrate [--check]")),
        ["rotate-session-key", "--id", id] => {
            let _lock = LedgerLock::acquire(&config.data_dir)?;
            let store = Store::open(&ledger).await?;
            keys::rotate(&config.data_dir, &store, id).await?;
            store.close().await;
            println!("{{\"status\":\"rotated\"}}");
        }
        ["rotate-session-key", ..] => {
            return Err(Error::invalid(
                "用法：settlement rotate-session-key --id KEY_ID",
            ));
        }
        // The report on stdout is the result; a mismatch only sets the exit status.
        ["verify-digests", ledger] => {
            if !verify::run(Path::new(ledger)).await? {
                std::process::exit(1);
            }
        }
        ["verify-digests", ..] => {
            return Err(Error::invalid("用法：settlement verify-digests LEDGER"));
        }
        ["upstream-import", options @ ..] => upstream_import(config, &ledger, options).await?,
        _ => {
            return Err(Error::invalid(
                "命令无效，可用命令：backup、migrate、rotate-session-key、upstream-import、verify-digests",
            ));
        }
    }
    Ok(())
}

const UPSTREAM_IMPORT_USAGE: &str = "用法：settlement upstream-import --account-id ID --file PATH [--utc-offset +08:00] [--covered-from TIME] [--covered-until TIME]";

/// Import a new-api console CSV export while the service is stopped.
async fn upstream_import(config: &Config, ledger: &Path, arguments: &[&str]) -> Result<()> {
    let usage = || Error::invalid(UPSTREAM_IMPORT_USAGE);
    let mut options = std::collections::BTreeMap::new();
    for pair in arguments.chunks(2) {
        let [flag, value] = *pair else {
            return Err(usage());
        };
        if !matches!(
            flag,
            "--account-id" | "--file" | "--utc-offset" | "--covered-from" | "--covered-until"
        ) || options.insert(flag, value).is_some()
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
    let offset = upstream::parse_utc_offset(options.get("--utc-offset").unwrap_or(&"+08:00"))?;
    if config.read_only {
        return Err(Error::new(403, "当前实例仅用于只读核验"));
    }
    let unreadable = || Error::invalid("无法读取导入文件");
    let size = std::fs::metadata(file).map_err(|_| unreadable())?.len();
    if size > upstream::MAX_IMPORT_BYTES {
        return Err(Error::invalid("CSV 不能超过 64 MiB"));
    }
    let mut bytes = Vec::new();
    std::io::Read::read_to_end(
        &mut std::io::Read::take(
            std::fs::File::open(file).map_err(|_| unreadable())?,
            upstream::MAX_IMPORT_BYTES + 1,
        ),
        &mut bytes,
    )
    .map_err(|_| unreadable())?;
    let _lock = LedgerLock::acquire(&config.data_dir)?;
    let store = Store::open(ledger).await?;
    let result = upstream::import_csv(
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
