//! Common syntax validation before a backend-specific input is admitted.
use anyhow::{Result, bail};
use pl_studio_protocol::StudioPromptInput;

pub fn validate_prompt_content(input: &StudioPromptInput) -> Result<()> {
    crate::composer_staging::validate_operation_id(&input.input_id)?;
    if input.text.trim().is_empty() && input.attachments.is_empty() {
        bail!("prompt is empty");
    }
    Ok(())
}
