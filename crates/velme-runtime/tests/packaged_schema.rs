//! The crate embeds its own copy of the velme-run/1 schema so it builds from its published package (the
//! v0.3.0-alpha.1 `cargo publish --dry-run` failed on an `include_str!` reaching outside the crate). The copy must
//! stay byte-identical to the published contract in `docs/schemas/`.

#[test]
fn release_packaged_run_schema_matches_docs() {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
    let docs = std::fs::read(format!("{root}/docs/schemas/velme-run-1.schema.json")).expect("docs schema");
    let packaged = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/schemas/velme-run-1.schema.json"))
        .expect("packaged schema");
    assert!(
        docs == packaged,
        "crates/velme-runtime/schemas/velme-run-1.schema.json differs from docs/schemas/: copy it over"
    );
}
