#[cfg(test)]
pub(super) use pl_studio_migration::config::document_wire::*;

#[cfg(test)]
#[test]
fn omitted_project_doc_limit_matches_current_default() {
    let missing = toml::from_str::<InstructionsConfig>("").expect("legacy instructions");
    let expected = crate::config::InstructionsConfig::default().project_doc_max_bytes;
    assert_eq!(missing.project_doc_max_bytes, expected);
    assert_eq!(
        InstructionsConfig::default().project_doc_max_bytes,
        expected
    );
}
