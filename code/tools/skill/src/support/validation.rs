use pl_skill_core::SkillCoreError;
pub use pl_skill_core::category_path;

pub fn validate_name(name: &str) -> Result<(), SkillCoreError> {
    pl_skill_core::validate_document_name(name)
}
pub fn validate_document(
    text: &str,
    expected: Option<&str>,
) -> Result<pl_skill_core::SkillFrontmatter, SkillCoreError> {
    pl_skill_core::decode_document(text, expected, pl_skill_core::DocumentPolicy::Skill)
        .map(|document| document.frontmatter)
}
