//! Sanitized application metadata and health check services (`DEV-01-07`).

use ae_domain::app::{AppInfo, HealthCheck};
use ae_domain::identity::SCHEME_VERSION;

/// Returns sanitized desktop/Core metadata without environment or credential fields.
pub fn get_app_info() -> AppInfo {
    AppInfo {
        name: "TrailTerm",
        version: env!("CARGO_PKG_VERSION"),
        schema_version: 1,
        identity_scheme_version: SCHEME_VERSION,
        capabilities: vec![
            "domain.identity_v2",
            "domain.text_utf16",
            "core.document_service",
            "migrations.v1",
        ],
    }
}

/// Returns sanitized health status for Core.
pub fn health_check() -> HealthCheck {
    HealthCheck {
        ok: true,
        component: "ae-core",
        version: env!("CARGO_PKG_VERSION"),
        schema_version: 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_info_and_health_are_clean_and_fixed() {
        let info = get_app_info();
        assert_eq!(info.name, "TrailTerm");
        assert_eq!(info.schema_version, 1);
        assert_eq!(info.identity_scheme_version, 2);
        assert!(!info.capabilities.is_empty());

        let health = health_check();
        assert!(health.ok);
        assert_eq!(health.component, "ae-core");
    }
}
