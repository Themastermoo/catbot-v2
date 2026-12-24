//! Out-of-process Catbot expansion SDK (`expansion.v2`).
//!
//! Backward-compatible with Catbot V1 `expansion.toml` manifests while adding additive V2
//! capability declarations (`gpu_lease`, `team_bind`, `asset_bus`, `stream_events`).
//! Preserves the Apache-2.0 vs. AGPL/GPL/LGPL out-of-process license firewall.

pub use semver;
use semver::{Version, VersionReq};
use serde::{Deserialize, Serialize};
use thiserror::Error;

pub const CONTRACT: &str = "expansion.v2";
pub const MANIFEST_FILE: &str = "expansion.toml";

/// Loopback protocol environment variables and headers exchanged between Catbot and an expansion.
pub mod protocol {
    pub const LISTEN_ENV: &str = "CATBOT_EXPANSION_LISTEN";
    pub const KEY_ENV: &str = "CATBOT_EXPANSION_KEY";
    pub const KEY_HEADER: &str = "x-catbot-expansion-key";
    pub const DATA_ENV: &str = "CATBOT_EXPANSION_DATA";
    pub const CATBOT_VERSION_ENV: &str = "CATBOT_VERSION";
    pub const CATBOT_URL_ENV: &str = "CATBOT_URL";
    pub const TOKEN_ENV: &str = "CATBOT_EXPANSION_TOKEN";
    pub const TOKEN_HEADER: &str = "x-catbot-expansion-token";
    pub const PREFIX_HEADER: &str = "x-catbot-prefix";
    pub const DEVICE_HEADER: &str = "x-catbot-device";
    pub const HEALTH_PATH: &str = "/health";
    pub const TOOLS_PATH: &str = "/tools";
    pub const EVENTS_PATH: &str = "/events";
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct V2Capabilities {
    #[serde(default)]
    pub gpu_lease: bool,
    #[serde(default)]
    pub team_bind: bool,
    #[serde(default)]
    pub asset_bus: bool,
    #[serde(default)]
    pub stream_events: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExpansionManifest {
    pub id: String,
    pub name: String,
    pub version: Version,
    pub licence: String,
    pub works_with: VersionReq,
    pub summary: Option<String>,
    pub engine: Option<String>,
    pub capabilities: V2Capabilities,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ManifestError {
    #[error("cannot read {MANIFEST_FILE}: {0}")]
    ParseToml(String),
    #[error("invalid expansion id '{0}': use 1..=32 lowercase letters, digits, or '-'")]
    InvalidId(String),
    #[error("expansion name must be 1..=60 characters")]
    InvalidName,
    #[error("invalid semver version '{0}'")]
    InvalidVersion(String),
    #[error("invalid works_with semver requirement '{0}'")]
    InvalidWorksWith(String),
    #[error("expansion licence must be declared")]
    MissingLicence,
    #[error("engine path '{0}' must stay inside the expansion directory")]
    UnsafeEnginePath(String),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawManifest {
    id: String,
    name: String,
    version: String,
    licence: String,
    works_with: String,
    #[serde(default)]
    summary: Option<String>,
    #[serde(default)]
    engine: Option<String>,
    #[serde(default)]
    capabilities: V2Capabilities,
}

impl ExpansionManifest {
    pub fn parse(text: &str) -> Result<Self, ManifestError> {
        let raw: RawManifest =
            toml::from_str(text).map_err(|e| ManifestError::ParseToml(e.message().to_string()))?;

        if !id_ok(&raw.id) {
            return Err(ManifestError::InvalidId(raw.id));
        }
        let name = raw.name.trim();
        if name.is_empty() || name.chars().count() > 60 {
            return Err(ManifestError::InvalidName);
        }
        let version = Version::parse(raw.version.trim())
            .map_err(|_| ManifestError::InvalidVersion(raw.version))?;
        let works_with = VersionReq::parse(raw.works_with.trim())
            .map_err(|_| ManifestError::InvalidWorksWith(raw.works_with))?;
        let licence = raw.licence.trim();
        if licence.is_empty() {
            return Err(ManifestError::MissingLicence);
        }
        let engine = raw
            .engine
            .map(|e| e.trim().to_string())
            .filter(|e| !e.is_empty());
        if let Some(ref path) = engine
            && !engine_path_ok(path)
        {
            return Err(ManifestError::UnsafeEnginePath(path.clone()));
        }

        Ok(Self {
            id: raw.id,
            name: name.to_string(),
            version,
            licence: licence.to_string(),
            works_with,
            summary: raw
                .summary
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            engine,
            capabilities: raw.capabilities,
        })
    }

    pub fn fits(&self, catbot_version: &str) -> bool {
        Version::parse(catbot_version).is_ok_and(|v| self.works_with.matches(&v))
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolDescriptor {
    pub name: String,
    pub description: String,
    pub input_schema: serde_json::Value,
}

pub fn id_ok(id: &str) -> bool {
    (1..=32).contains(&id.len())
        && !id.starts_with('-')
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

fn engine_path_ok(path: &str) -> bool {
    let p = std::path::Path::new(path);
    !p.is_absolute()
        && !path.starts_with(['/', '\\'])
        && !path.contains(':')
        && p.components()
            .all(|c| matches!(c, std::path::Component::Normal(_)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_v1_and_v2_manifests_and_blocks_escape_paths() {
        let v1 = r#"
            id = "studio"
            name = "Catbot Studio"
            version = "0.1.0"
            licence = "AGPL-3.0-or-later"
            works_with = ">=0.1.0-alpha.0, <1.0.0"
            engine = "studio-engine"
        "#;
        let m1 = ExpansionManifest::parse(v1).unwrap();
        assert_eq!(m1.id, "studio");
        assert!(!m1.capabilities.gpu_lease);
        assert!(m1.fits("0.1.0-alpha.0"));

        let v2 = r#"
            id = "cad-studio"
            name = "Catbot CAD Studio"
            version = "0.2.0"
            licence = "LGPL-2.1-or-later"
            works_with = ">=0.1.0-alpha.0, <1.0.0"
            engine = "bin/cad-engine"

            [capabilities]
            gpu_lease = true
            team_bind = true
            asset_bus = true
            stream_events = true
        "#;
        let m2 = ExpansionManifest::parse(v2).unwrap();
        assert!(m2.capabilities.gpu_lease);
        assert!(m2.capabilities.asset_bus);

        let escape = v1.replace("studio-engine", "../outside");
        assert!(matches!(
            ExpansionManifest::parse(&escape),
            Err(ManifestError::UnsafeEnginePath(_))
        ));
    }
}
