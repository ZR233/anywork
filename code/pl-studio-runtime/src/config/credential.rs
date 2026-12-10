pub(super) use pl_studio_config::credential::CredentialStore;
#[cfg(test)]
pub(super) use pl_studio_config::credential::{MemoryCredentialStore, SystemCredentialStore};

#[cfg(test)]
pub(super) use pl_studio_config::credential::BotProtectedCredentialStore;

#[cfg(test)]
mod startup_diagnostics {
    use super::*;
    use crate::StudioErrorCode;
    use crate::studio::startup::{StudioStartupError, StudioStartupErrorKind};

    #[test]
    fn startup_io_diagnostics_keep_the_system_code_without_error_text() {
        let io = std::io::Error::from_raw_os_error(13);
        let expected_kind = format!("{:?}", io.kind());
        let startup = StudioStartupError::new(
            "prepare_configuration",
            StudioStartupErrorKind::Environment,
            io,
        );
        let mapped = crate::error_mapping::studio_error_from_anyhow(startup.into());
        assert_eq!(mapped.code, StudioErrorCode::Storage);
        assert!(mapped.retryable);
        let public = serde_json::to_value(mapped).expect("Studio errors are serializable");
        assert_eq!(public["details"]["startupIoKind"], expected_kind);
        assert_eq!(public["details"]["startupOsCode"], 13);
        assert!(
            public["details"]
                .get("startupCredentialErrorKind")
                .is_none()
        );
    }
}
