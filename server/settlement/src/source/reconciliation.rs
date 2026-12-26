use super::*;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

#[derive(serde::Serialize)]
struct CanonicalSourceRow<'a> {
    account_id: i64,
    amount: &'a str,
    cache_creation_tokens: Option<i64>,
    cache_read_tokens: Option<i64>,
    created_at: &'a str,
    id: i64,
    input_tokens: Option<i64>,
    model: Option<&'a str>,
    output_tokens: Option<i64>,
    request_id: Option<&'a str>,
    requested_model: Option<&'a str>,
    upstream_model: Option<&'a str>,
    upstream_request_id: Option<&'a str>,
    upstream_response_model: Option<&'a str>,
    user_id: i64,
}

struct ShaWriter(Sha256);
impl std::io::Write for ShaWriter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.update(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn add_mod_256(acc: &mut [u64; 4], digest: &[u8]) {
    let words = [
        u64::from_be_bytes(digest[0..8].try_into().unwrap()),
        u64::from_be_bytes(digest[8..16].try_into().unwrap()),
        u64::from_be_bytes(digest[16..24].try_into().unwrap()),
        u64::from_be_bytes(digest[24..32].try_into().unwrap()),
    ];
    let mut carry = false;
    for i in (0..4).rev() {
        let (s1, c1) = acc[i].overflowing_add(words[i]);
        let (s2, c2) = s1.overflowing_add(u64::from(carry));
        acc[i] = s2;
        carry = c1 || c2;
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fingerprint {
    pub account_id: i64,
    pub day: String,
    pub count: i64,
    pub amount: String,
    pub digest: String,
}

impl Snapshot {
    /// Daily reconciliation reads compact fingerprints in the same read-only
    /// snapshot as the subsequent cursor. Only changed buckets are transferred.
    pub async fn fingerprints(&mut self) -> Result<Vec<Fingerprint>> {
        match &mut self.kind {
            SnapshotKind::Pg(tx) => {
                sqlx::query("SET LOCAL statement_timeout=90000")
                    .execute(&mut **tx)
                    .await?;
                let rows = sqlx::query(r#"
                    WITH hashed AS (
                      SELECT account_id,created_at,total_cost,
                        encode(sha256(convert_to(jsonb_build_array(
                          id,account_id,user_id,total_cost::text,
                          to_char(created_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US'),
                          request_id,upstream_request_id,model,requested_model,upstream_model,
                          upstream_response_model,input_tokens,output_tokens,cache_read_tokens,
                          cache_creation_tokens)::text,'UTF8')),'hex') AS h
                      FROM usage_logs
                    )
                    SELECT account_id, (created_at AT TIME ZONE 'UTC')::date::text AS day,
                        count(*) AS count, sum(total_cost)::text AS amount,
                        encode(sha256(convert_to(concat('v1:',
                          sum(('x'||substr(h,1,16))::bit(64)::bigint::numeric),':',
                          sum(('x'||substr(h,17,16))::bit(64)::bigint::numeric),':',
                          sum(('x'||substr(h,33,16))::bit(64)::bigint::numeric),':',
                          sum(('x'||substr(h,49,16))::bit(64)::bigint::numeric)), 'UTF8')),'hex') AS digest
                    FROM hashed GROUP BY account_id,(created_at AT TIME ZONE 'UTC')::date
                    ORDER BY account_id,day
                "#).fetch_all(&mut **tx).await?;
                sqlx::query("SET LOCAL statement_timeout=15000")
                    .execute(&mut **tx)
                    .await?;
                rows.iter()
                    .map(|row| {
                        Ok(Fingerprint {
                            account_id: row.try_get("account_id")?,
                            day: row.try_get("day")?,
                            count: row.try_get("count")?,
                            amount: row.try_get("amount")?,
                            digest: row.try_get("digest")?,
                        })
                    })
                    .collect()
            }
            SnapshotKind::Fixture(stream) => {
                stream.unchanged()?;
                let mut input = FixtureStream::open(stream.path.clone(), Filter::Scopes(None))?;
                // Commutative record hashes keep memory proportional to buckets,
                // not usage count. These are rescan hints, never financial digests.
                type Bucket = (Decimal, i64, [u64; 4]);
                let mut buckets: BTreeMap<(i64, [u8; 10]), Bucket> = BTreeMap::new();
                while let Some(rows) = input.receiver.recv().await.transpose()? {
                    for row in rows {
                        let day_bytes: [u8; 10] = row
                            .created_at
                            .as_bytes()
                            .get(..10)
                            .and_then(|s| s.try_into().ok())
                            .ok_or_else(Error::unavailable)?;
                        let canonical = CanonicalSourceRow {
                            account_id: row.account_id,
                            amount: &row.amount,
                            cache_creation_tokens: row.detail.cache_creation_tokens,
                            cache_read_tokens: row.detail.cache_read_tokens,
                            created_at: &row.created_at,
                            id: row.id,
                            input_tokens: row.detail.input_tokens,
                            model: row.detail.model.as_deref(),
                            output_tokens: row.detail.output_tokens,
                            request_id: row.detail.request_id.as_deref(),
                            requested_model: row.detail.requested_model.as_deref(),
                            upstream_model: row.detail.upstream_model.as_deref(),
                            upstream_request_id: row.detail.upstream_request_id.as_deref(),
                            upstream_response_model: row.detail.upstream_response_model.as_deref(),
                            user_id: row.user_id,
                        };
                        let mut writer = ShaWriter(Sha256::new());
                        serde_json::to_writer(&mut writer, &canonical)
                            .expect("canonical source row is serializable");
                        let raw_hash = writer.0.finalize();
                        let bucket = buckets
                            .entry((row.account_id, day_bytes))
                            .or_insert_with(|| (Decimal::zero(), 0, [0u64; 4]));
                        bucket.0.add_str(&row.amount)?;
                        bucket.1 += 1;
                        add_mod_256(&mut bucket.2, &raw_hash);
                    }
                }
                input.unchanged()?;
                stream.unchanged()?;
                Ok(buckets
                    .into_iter()
                    .map(|((account_id, day_bytes), (sum, count, acc))| Fingerprint {
                        account_id,
                        day: String::from_utf8_lossy(&day_bytes).into_owned(),
                        count,
                        amount: sum.to_string(),
                        digest: format!(
                            "v1:{:016x}{:016x}{:016x}{:016x}",
                            acc[0], acc[1], acc[2], acc[3]
                        ),
                    })
                    .collect())
            }
        }
    }

    pub async fn restrict(&mut self, mut scopes: Vec<Scope>) -> Result<()> {
        for scope in &mut scopes {
            scope.start = time::instant(&scope.start)?;
            scope.end = time::instant(&scope.end)?;
            scope.known_ids.sort_unstable();
            scope.known_ids.dedup();
        }
        self.reset(Filter::Scopes(Some(scopes))).await
    }

    pub async fn unrestrict(&mut self) -> Result<()> {
        self.reset(Filter::Scopes(None)).await
    }

    async fn reset(&mut self, filter: Filter) -> Result<()> {
        match &mut self.kind {
            SnapshotKind::Pg(tx) => {
                sqlx::query("CLOSE settlement_usage")
                    .execute(&mut **tx)
                    .await?;
                declare_cursor(tx, &filter).await
            }
            SnapshotKind::Fixture(stream) => {
                stream.unchanged()?;
                *stream = FixtureStream::open(stream.path.clone(), filter)?;
                Ok(())
            }
        }
    }
}
