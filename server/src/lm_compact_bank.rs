#[derive(serde::Deserialize, serde::Serialize)]
struct CompactModel {
    id: serde_json::Value,
    display_name: serde_json::Value,
    family: serde_json::Value,
    family_name: serde_json::Value,
    response_count: serde_json::Value,
}

#[derive(serde::Deserialize, serde::Serialize)]
struct CompactBank {
    built_at: serde_json::Value,
    models: Vec<CompactModel>,
}

fn compact_unified_bank_bytes(raw: &[u8]) -> std::result::Result<Vec<u8>, serde_json::Error> {
    let bank: CompactBank = serde_json::from_slice(raw)?;
    serde_json::to_vec(&bank)
}
