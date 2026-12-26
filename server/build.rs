use flate2::{write::GzEncoder, Compression};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{env, fs, io::Write, path::PathBuf};

include!("src/lm_compact_bank.rs");

fn gzip_bytes(raw: &[u8]) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::best());
    encoder.write_all(raw).expect("gzip write");
    encoder.finish().expect("gzip finish")
}

fn main() {
    let output = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo output directory"));
    let root = PathBuf::from("resources/lm-detector");
    println!("cargo:rerun-if-changed=resources/lm-detector/manifest.json");
    println!("cargo:rerun-if-changed=src/lm_compact_bank.rs");
    let manifest: Value =
        serde_json::from_slice(&fs::read(root.join("manifest.json")).expect("LM manifest"))
            .expect("valid LM manifest");
    let mut compact_bank_bytes = Vec::new();
    let mut lm_built_at = String::new();
    let mut lm_tokenizer_built_at = String::new();
    for name in [
        "unified_bank.json",
        "shared_detector.bin",
        "tokenizer_bank.json",
    ] {
        println!("cargo:rerun-if-changed=resources/lm-detector/{name}");
        let bytes = fs::read(root.join(name)).expect("LM source data");
        let expected = &manifest["files"][format!("data/{name}")];
        assert_eq!(
            expected["bytes"].as_u64(),
            Some(bytes.len() as u64),
            "{name} size"
        );
        assert_eq!(
            expected["sha256"].as_str(),
            Some(format!("{:x}", Sha256::digest(&bytes)).as_str()),
            "{name} checksum"
        );
        match name {
            "unified_bank.json" => {
                // These are exactly the fields consumed by the offline SDK's Bank/BankModel.
                // Keep the original file and its hashes as the public source identity.
                compact_bank_bytes = compact_unified_bank_bytes(&bytes).expect("LM reference bank");
                let parsed: Value =
                    serde_json::from_slice(&compact_bank_bytes).expect("LM compact bank JSON");
                lm_built_at = parsed["built_at"].as_str().expect("LM built_at").to_owned();
                // What the manifest says of the data is what the data says of itself.
                assert_eq!(
                    manifest["built_at"].as_str(),
                    Some(lm_built_at.as_str()),
                    "LM manifest built_at"
                );
                let models: Vec<Value> = parsed["models"]
                    .as_array()
                    .expect("LM models")
                    .iter()
                    .map(|model| serde_json::json!({"id":model["id"],"name":model["display_name"]}))
                    .collect();
                assert_eq!(
                    manifest["models"],
                    Value::Array(models),
                    "LM manifest models"
                );
            }
            "shared_detector.bin" => {
                fs::write(output.join("shared_detector.bin.gz"), gzip_bytes(&bytes))
                    .expect("shared_detector.bin.gz output");
            }
            "tokenizer_bank.json" => {
                let parsed: Value = serde_json::from_slice(&bytes).expect("LM tokenizer_bank.json");
                lm_tokenizer_built_at = parsed["generated_at"]
                    .as_str()
                    .expect("LM tokenizer generated_at")
                    .to_owned();
                fs::write(output.join("tokenizer_bank.json.gz"), gzip_bytes(&bytes))
                    .expect("tokenizer_bank.json.gz output");
            }
            _ => unreachable!(),
        }
    }
    fs::write(
        output.join("lm-detector-bank.sha256"),
        format!("{:x}", Sha256::digest(&compact_bank_bytes)),
    )
    .expect("LM metadata checksum");
    fs::write(
        output.join("lm-detector-bank.json.gz"),
        gzip_bytes(&compact_bank_bytes),
    )
    .expect("LM metadata gzip output");
    fs::write(
        output.join("lm-detector-meta.rs"),
        format!(
            "const REVISION: &str = {:?};\nconst BUNDLED_LM_BUILT_AT: &str = {lm_built_at:?};\nconst BUNDLED_LM_TOKENIZER_BUILT_AT: &str = {lm_tokenizer_built_at:?};\n",
            manifest["revision"].as_str().expect("LM revision")
        ),
    )
    .expect("lm-detector-meta.rs output");

    println!("cargo:rerun-if-changed=resources/modeltrace/manifest.json");
    println!("cargo:rerun-if-changed=resources/modeltrace/unified_bank.json");
    let mt_manifest: Value = serde_json::from_slice(
        &fs::read("resources/modeltrace/manifest.json").expect("ModelTrace manifest"),
    )
    .expect("valid ModelTrace manifest");
    let mt_raw =
        fs::read("resources/modeltrace/unified_bank.json").expect("ModelTrace unified_bank.json");
    let mt_sha256 = format!("{:x}", Sha256::digest(&mt_raw));
    assert_eq!(
        mt_manifest["files"]["bank"]["sha256"].as_str(),
        Some(mt_sha256.as_str()),
        "ModelTrace unified_bank.json checksum"
    );
    let mt_parsed: Value =
        serde_json::from_slice(&mt_raw).expect("valid ModelTrace unified_bank.json");
    assert_eq!(
        mt_parsed["schema"].as_str(),
        Some("robust-number-fingerprint-bank"),
        "ModelTrace schema"
    );
    let mt_built_at = mt_parsed["built_at"].as_str().expect("ModelTrace built_at");
    fs::write(
        output.join("modeltrace-unified-bank.json.gz"),
        gzip_bytes(&mt_raw),
    )
    .expect("modeltrace-unified-bank.json.gz output");
    fs::write(
        output.join("modeltrace-meta.rs"),
        format!(
            "const BUNDLED_MODELTRACE_SHA256: &str = {mt_sha256:?};\nconst BUNDLED_MODELTRACE_BUILT_AT: &str = {mt_built_at:?};\n"
        ),
    )
    .expect("modeltrace-meta.rs output");

    println!("cargo:rerun-if-changed=resources/sub2api-config.json");
    let config_raw =
        fs::read("resources/sub2api-config.json").expect("sub2api-config.json resource");
    let catalog: Value =
        serde_json::from_slice(&config_raw).expect("valid sub2api-config.json catalogue");
    let compact_catalog = serde_json::to_vec(&catalog).expect("compact sub2api-config.json");
    let catalog_sha256 = format!("{:x}", Sha256::digest(&compact_catalog));
    let mut encoder = GzEncoder::new(Vec::new(), Compression::best());
    encoder
        .write_all(&compact_catalog)
        .expect("compress sub2api-config.json");
    let compressed_catalog = encoder.finish().expect("finish sub2api-config.json gzip");
    fs::write(
        output.join("sub2api-config.compact.json.gz"),
        compressed_catalog,
    )
    .expect("sub2api-config.compact.json.gz output");

    let fields = catalog["fields"]
        .as_array()
        .expect("sub2api-config.json fields");
    let mut editable_paths: Vec<String> = fields
        .iter()
        .filter(|f| f["editable"] == Value::Bool(true))
        .filter_map(|f| f["path"].as_str().map(str::to_owned))
        .collect();
    editable_paths.sort();
    editable_paths.dedup();
    let mut generated = format!(
        "pub(crate) const CATALOG_SHA256: &str = {catalog_sha256:?};\nconst CATALOG_FIELD_COUNT: usize = {};\nstatic EDITABLE_CONFIG_PATHS: &[&str] = &[\n",
        fields.len()
    );
    for path in &editable_paths {
        generated.push_str(&format!("    {path:?},\n"));
    }
    generated.push_str("];\n");
    fs::write(output.join("sub2api-config-paths.rs"), generated)
        .expect("sub2api-config-paths.rs output");
}
