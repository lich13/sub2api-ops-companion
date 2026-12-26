//! Answers the bundled bank recognizes, from upstream's conformance cases.
/// What the bank names each of them, and the three together.
pub const SAMPLED: &str = "claude-haiku-4.5";

/// The answer of a group, from 0 to 2, long enough for any challenge.
pub fn sample(group: usize) -> String {
    let fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../../tests/contracts/lm-detector/analyze.json"
    ))
    .unwrap();
    let case = &fixture["cases"][0];
    assert_eq!(case["expected"]["prediction"], SAMPLED);
    case["outputs"][group]["text"].as_str().unwrap().into()
}
