//! The crate embeds its own copy of the run schemas so it builds from its published package (the
//! v0.3.0-alpha.1 `cargo publish --dry-run` failed on an `include_str!` reaching outside the crate). The copy must
//! stay byte-identical to the published contract in `docs/schemas/`.

#[test]
fn release_packaged_run_schema_matches_docs() {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
    for version in [1, 2, 3] {
        let name = format!("velme-run-{version}.schema.json");
        let docs = std::fs::read(format!("{root}/docs/schemas/{name}")).expect("docs schema");
        let packaged =
            std::fs::read(format!("{}/schemas/{name}", env!("CARGO_MANIFEST_DIR"))).expect("packaged schema");
        assert_eq!(docs, packaged, "{name} differs from docs/schemas/");
    }
}
