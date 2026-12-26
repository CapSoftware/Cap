#[path = "../../src/upload_health/controller.rs"]
pub mod controller;
#[path = "../../src/upload_health/policy.rs"]
pub mod policy;
#[path = "../../src/upload_health/probe.rs"]
pub mod probe;
#[path = "../../src/upload_health/quality.rs"]
pub mod quality;
#[path = "../../src/upload_health/service.rs"]
pub mod service;

#[test]
fn shipped_upload_indicator_catalogs_generate_without_missing_translations() {
    let catalogs = cap_i18n_build::read_catalogs(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../locales"),
    )
    .unwrap();
    let borrowed: Vec<(&str, &str)> = catalogs
        .iter()
        .map(|(code, text)| (code.as_str(), text.as_str()))
        .collect();
    let generated = cap_i18n_build::generate(&borrowed, true).unwrap();
    assert!(generated.warnings.is_empty(), "{:?}", generated.warnings);
    assert!(generated.code.contains("pub mod upload_health"));
}
