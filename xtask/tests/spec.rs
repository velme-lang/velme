//! Cross-check accepted decisions against their RFC wording.

#[test]
fn d_283_rfc_replay_agrees_with_the_decision_ledger() {
    let rfc = include_str!("../../rfc/0007-outbound-action.md");
    let (_, replay) = rfc.split_once("\n### 8. ").expect("RFC 0007 replay section");
    let (replay, _) = replay.split_once("\n### 9. ").expect("end of the replay section");
    let rule = replay
        .lines()
        .find(|line| line.contains("D-283"))
        .expect("D-283 replay rule");
    let ledger = include_str!("../../docs/spec/reference/92-decisions-questions.md");
    let decision = ledger
        .lines()
        .find(|line| line.starts_with("| **D-283**"))
        .expect("accepted D-283");
    for text in [rule, decision] {
        assert!(
            text.contains("digest-only reads") && text.contains("audit-only"),
            "{text}"
        );
    }
}
