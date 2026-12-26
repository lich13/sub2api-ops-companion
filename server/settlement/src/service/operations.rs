use super::*;
use crate::store::{all, optional};
use std::borrow::Cow;

fn positive_query(query: &BTreeMap<String, String>, key: &str, default: i64) -> Result<i64> {
    query.get(key).map_or(Ok(default), |s| {
        s.parse::<i64>()
            .ok()
            .filter(|v| *v > 0)
            .ok_or_else(|| Error::invalid("分页参数无效"))
    })
}

struct AuditFilter<'a> {
    before: i64,
    limit: i64,
    action: &'a str,
    from: Option<String>,
    to: Option<String>,
}

/// Neutralize formulas before CSV quoting, including whitespace-prefixed formulas.
fn csv_cell(value: &str) -> Cow<'_, str> {
    let first =
        value.trim_start_matches(|c: char| c.is_whitespace() || c.is_control() || c == '\u{feff}');
    if first.starts_with(['=', '+', '-', '@']) {
        Cow::Owned(format!("'{value}"))
    } else {
        Cow::Borrowed(value)
    }
}

fn write_csv_row<'a>(
    writer: &mut csv::Writer<Vec<u8>>,
    cells: impl IntoIterator<Item = &'a str>,
) -> Result<()> {
    for cell in cells {
        writer
            .write_field(csv_cell(cell).as_bytes())
            .map_err(|_| Error::unavailable())?;
    }
    writer
        .write_record(None::<&[u8]>)
        .map_err(|_| Error::unavailable())
}

pub fn csv_bytes(headers: &[&str], rows: impl IntoIterator<Item = Vec<String>>) -> Result<Vec<u8>> {
    let mut writer = csv::WriterBuilder::new()
        .terminator(csv::Terminator::CRLF)
        .from_writer(b"\xef\xbb\xbf".to_vec());
    writer
        .write_record(headers)
        .map_err(|_| Error::unavailable())?;
    for row in rows {
        write_csv_row(&mut writer, row.iter().map(String::as_str))?;
    }
    writer.into_inner().map_err(|_| Error::unavailable())
}

pub(super) fn unmatched_and_outside(result: &Value) -> impl Iterator<Item = (&Value, bool)> {
    crate::json::array(&result["unmatched"])
        .iter()
        .map(|row| (row, false))
        .chain(
            crate::json::array(&result["outside"])
                .iter()
                .map(|row| (row, true)),
        )
}

pub(super) fn unmatched_csv_reason(row: &Value, outside: bool) -> &'static str {
    if outside {
        "周期范围外"
    } else if row["reason"] == "ambiguous" {
        "存在歧义"
    } else {
        "未找到本地请求"
    }
}

impl Service {
    pub async fn unmatched_bill_csv(
        &self,
        actor: &Value,
        cycle_id: i64,
        preview_id: &str,
    ) -> Result<Vec<u8>> {
        admin(actor)?;
        let mut db = self.store.read().await?;
        let preview = store::one(
            &mut db,
            "SELECT * FROM bill_previews WHERE id=? AND cycle_id=? AND actor_id=?",
            &[json!(preview_id), json!(cycle_id), actor["id"].clone()],
            "账单预览不存在，请重新匹配",
        )
        .await?;
        if text(&preview, "expires_at") <= time::now().as_str() {
            return Err(Error::conflict("账单预览已过期，请重新匹配"));
        }
        let cycle = store::one(
            &mut db,
            "SELECT version,status FROM cycles WHERE id=?",
            &[json!(cycle_id)],
            "周期不存在",
        )
        .await?;
        let payload: Value = serde_json::from_str(text(&preview, "payload"))?;
        let result = &payload["result"];
        if cycle["status"] != "open" || cycle["version"] != result["version"] {
            return Err(Error::conflict("周期已修改或已出单，请重新匹配"));
        }
        csv_bytes(
            &[
                "CSV 行号",
                "请求时间（UTC）",
                "模型",
                "请求标识",
                "输入 Token",
                "输出 Token",
                "缓存读取 Token",
                "缓存创建 Token",
                "上游扣费（元，原始精度）",
                "未匹配原因",
            ],
            unmatched_and_outside(result).map(|(row, outside)| {
                vec![
                    int(row, "row").to_string(),
                    text(row, "created_at").to_owned(),
                    text(row, "model").to_owned(),
                    text(row, "request_id").to_owned(),
                    int(row, "input_tokens").to_string(),
                    int(row, "output_tokens").to_string(),
                    int(row, "cache_read_tokens").to_string(),
                    int(row, "cache_creation_tokens").to_string(),
                    text(row, "amount").to_owned(),
                    unmatched_csv_reason(row, outside).to_owned(),
                ]
            }),
        )
    }
    pub async fn audit_log(
        &self,
        actor: &Value,
        query: &BTreeMap<String, String>,
    ) -> Result<Value> {
        admin(actor)?;
        let f = Self::parse_audit_query(query, false)?;
        let mut db = self.store.conn().await?;
        let mut items = all(&mut db,
            "SELECT a.*,COALESCE(u.name,'用户 #'||a.actor_id) AS actor_name FROM audit a LEFT JOIN users u ON u.id=a.actor_id WHERE a.id<? AND (?='' OR a.action=?) AND (? IS NULL OR a.created_at>=?) AND (? IS NULL OR a.created_at<?) ORDER BY a.id DESC LIMIT ?",
            &[json!(f.before),json!(f.action),json!(f.action),json!(f.from),json!(f.from),json!(f.to),json!(f.to),json!(f.limit+1)]).await?;
        let more = items.len() > f.limit as usize;
        items.truncate(f.limit as usize);
        for item in &mut items {
            item["payload"] = serde_json::from_str(text(item, "payload"))?;
        }
        let next = if more {
            items.last().map(|v| v["id"].clone()).unwrap_or(Value::Null)
        } else {
            Value::Null
        };
        Ok(json!({"items":items,"next_before":next}))
    }
    fn parse_audit_query(
        query: &BTreeMap<String, String>,
        export: bool,
    ) -> Result<AuditFilter<'_>> {
        let before = positive_query(query, "before", i64::MAX)?;
        let limit = if export {
            100_000
        } else {
            positive_query(query, "limit", 50)?.min(200)
        };
        let action = query.get("action").map(String::as_str).unwrap_or("");
        if action.len() > 64
            || !action
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            return Err(Error::invalid("操作类型无效"));
        }
        let from = query.get("from").map(|v| time::instant(v)).transpose()?;
        let to = query.get("to").map(|v| time::instant(v)).transpose()?;
        if from.as_ref().zip(to.as_ref()).is_some_and(|(a, b)| a >= b) {
            return Err(Error::invalid("结束时间必须晚于开始时间"));
        }
        Ok(AuditFilter {
            before,
            limit,
            action,
            from,
            to,
        })
    }
    pub async fn audit_csv(
        &self,
        actor: &Value,
        query: &BTreeMap<String, String>,
    ) -> Result<Vec<u8>> {
        use futures_util::TryStreamExt;
        use sqlx::Row;
        admin(actor)?;
        let f = Self::parse_audit_query(query, true)?;
        let mut db = self.store.conn().await?;
        let mut writer = csv::WriterBuilder::new()
            .terminator(csv::Terminator::CRLF)
            .from_writer(b"\xef\xbb\xbf".to_vec());
        writer
            .write_record([
                "记录编号",
                "时间（UTC）",
                "操作人",
                "操作",
                "关联编号",
                "内容",
            ])
            .map_err(|_| Error::unavailable())?;
        let mut stream = sqlx::query(
            "SELECT a.id,a.created_at,COALESCE(u.name,'用户 #'||a.actor_id) AS actor_name,a.action,a.entity_id,a.payload \
             FROM audit a LEFT JOIN users u ON u.id=a.actor_id \
             WHERE a.id<? AND (?='' OR a.action=?) AND (? IS NULL OR a.created_at>=?) AND (? IS NULL OR a.created_at<?) \
             ORDER BY a.id DESC LIMIT ?",
        )
        .bind(f.before)
        .bind(f.action)
        .bind(f.action)
        .bind(&f.from)
        .bind(&f.from)
        .bind(&f.to)
        .bind(&f.to)
        .bind(f.limit + 1)
        .fetch(&mut *db);
        let mut count = 0usize;
        while let Some(r) = stream.try_next().await? {
            if count == f.limit as usize {
                return Err(Error::new(413, "记录超过十万条，请缩小导出时间范围"));
            }
            let id = r.try_get::<i64, _>(0)?.to_string();
            let created_at: &str = r.try_get(1)?;
            let actor_name: &str = r.try_get(2)?;
            let action: &str = r.try_get(3)?;
            let entity = r
                .try_get::<Option<i64>, _>(4)?
                .map_or_else(|| "null".to_owned(), |id| id.to_string());
            let payload: &str = r.try_get(5)?;
            write_csv_row(
                &mut writer,
                [
                    id.as_str(),
                    created_at,
                    actor_name,
                    action,
                    entity.as_str(),
                    payload,
                ],
            )?;
            count += 1;
        }
        writer.into_inner().map_err(|_| Error::unavailable())
    }
    pub async fn operation_status(&self, actor: &Value) -> Result<Value> {
        admin(actor)?;
        let accounts = self.inventory.state.read().await.state();
        let mut db = self.store.conn().await?;
        let checkpoint = optional(&mut db, "SELECT * FROM rust_sync_state WHERE id=1", &[]).await?;
        let jobs = store::one(
            &mut db,
            "SELECT COUNT(*) AS count FROM account_deletions WHERE status NOT IN ('done','cancelled')",
            &[],
            "删除任务状态不可用",
        )
        .await?;
        let (last_sync, sync_error) = self.sync_health(&mut db).await?;
        let upstream_sources = crate::upstream::status_list(&mut db).await?;
        let upstream_companion = self.upstream.companion_status();
        Ok(
            json!({"last_sync":last_sync,"sync_error":sync_error,"accounts":accounts,"checkpoint":checkpoint,"pending_deletions":jobs["count"],"upstream_sources":upstream_sources,"upstream_companion":upstream_companion}),
        )
    }
}

pub(super) fn manual_basis_csv(result: &Value) -> Result<Vec<u8>> {
    use crate::json::{array, flag};
    let local = array(&result["local_unmatched"]).iter().map(|r| {
        vec![
            "本地请求".into(),
            int(r, "usage_id").to_string(),
            int(r, "account_id").to_string(),
            text(r, "created_at").into(),
            text(r, "model").into(),
            text(r, "local_amount").into(),
            text(r, "rate").into(),
            text(r, "amount").into(),
            if r["reason"] == "ambiguous" {
                "匹配歧义"
            } else {
                "上游缺失"
            }
            .into(),
            if flag(r, "included") {
                "计入"
            } else {
                "排除"
            }
            .into(),
        ]
    });
    let upstream = unmatched_and_outside(result).map(|(r, outside)| {
        vec![
            "上游账单".into(),
            int(r, "row").to_string(),
            String::new(),
            text(r, "created_at").into(),
            text(r, "model").into(),
            String::new(),
            String::new(),
            text(r, "amount").into(),
            if outside {
                "周期范围外"
            } else if r["reason"] == "ambiguous" {
                "匹配歧义"
            } else {
                "本地缺失"
            }
            .into(),
            if outside || result["allocation_mode"] == "matched_only" {
                "排除"
            } else {
                "按比例分摊"
            }
            .into(),
        ]
    });
    csv_bytes(
        &[
            "来源",
            "记录编号",
            "母账号编号",
            "请求时间（UTC）",
            "模型",
            "本地原始消费",
            "倍率",
            "金额（元，原始精度）",
            "原因",
            "处理",
        ],
        local.chain(upstream),
    )
}
