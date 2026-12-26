use crate::config::AppConfig;

use anyhow::{anyhow, bail, Result};

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

use std::fs;

use std::io::prelude::*;

use std::path::PathBuf;

use crate::mastodon::{CLIENT_NAME, CLIENT_WEBSITE, OAUTH_SCOPES, REDIRECT_URI_OOB};

#[derive(Default, Serialize, Deserialize, Debug, Clone)]
pub struct InstanceConfig {
    pub host: String,
    pub client_id: Option<String>,
    pub client_secret: Option<String>,
    pub vapid_key: Option<String>,
    pub access_token: Option<String>,
    pub created_at: Option<u32>,
}
impl InstanceConfig {
    pub fn new(instance: &str) -> Self {
        InstanceConfig {
            host: instance.to_owned(),
            ..Default::default()
        }
    }
}

fn build_instance_config_path(config: &AppConfig, instance: &String) -> Result<PathBuf> {
    // The instance name is embedded verbatim in the filename, so reject any
    // separators or traversal that could escape data_path or yield an invalid
    // filename. Real Mastodon hostnames never contain these.
    // todo: hash the instance domain string rather than using it verbatim?
    if instance.contains(['/', '\\']) || instance.contains("..") {
        bail!("invalid instance name (path traversal): {instance:?}");
    }
    Ok(config
        .data_path
        .join(format!("config-instance-{instance}.toml")))
}

pub fn load_instance_config(config: &AppConfig, instance: &String) -> Result<InstanceConfig> {
    let config_path = build_instance_config_path(config, instance)?;
    trace!(
        "Loading {} instance config file from {:?}",
        instance,
        config_path
    );
    if config_path.exists() {
        let instance_config_file = fs::read_to_string(config_path)?;
        Ok(toml::from_str(instance_config_file.as_str())?)
    } else {
        Ok(InstanceConfig::new(instance))
    }
}

pub fn save_instance_config(
    config: &AppConfig,
    instance: &String,
    instance_config: &InstanceConfig,
) -> Result<()> {
    let config_path = build_instance_config_path(config, instance)?;
    trace!(
        "Saving {} instance config file to {:?}",
        instance,
        config_path
    );
    let instance_config_str = toml::to_string_pretty(&instance_config)?;
    let mut file = fs::File::create(config_path)?;
    file.write_all(instance_config_str.as_bytes())?;
    Ok(())
}

#[derive(Serialize, Deserialize, Debug)]
struct AppRegistrationResult {
    client_id: String,
    client_secret: String,
    vapid_key: String,
}

pub async fn register_client_app(
    instance: &String,
    instance_config: &mut InstanceConfig,
) -> Result<()> {
    let mut params = HashMap::new();
    params.insert("client_name", CLIENT_NAME);
    params.insert("website", CLIENT_WEBSITE);
    params.insert("redirect_uris", REDIRECT_URI_OOB);
    params.insert("scopes", OAUTH_SCOPES);

    let url = format!("https://{instance}/api/v1/apps");
    // A dead instance must fail fast rather than stall `link` forever (#61).
    let client = reqwest::ClientBuilder::new()
        .timeout(std::time::Duration::from_secs(30))
        .connect_timeout(std::time::Duration::from_secs(10))
        .build()?;

    debug!("Registering new app with instance {}", instance);
    let res = client.post(url).json(&params).send().await?;

    if res.status() == reqwest::StatusCode::OK {
        let result: AppRegistrationResult = res.json().await?;
        instance_config.client_id = Some(result.client_id);
        instance_config.client_secret = Some(result.client_secret);
        instance_config.vapid_key = Some(result.vapid_key);
        Ok(())
    } else {
        let status = res.status();
        let body = res.text().await.unwrap_or_default();
        Err(anyhow!("failed to register app: {status} - {body}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_config(data: &std::path::Path) -> AppConfig {
        AppConfig {
            data_path: data.to_path_buf(),
            ..Default::default()
        }
    }

    #[test]
    fn save_then_load_round_trips() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let config = test_config(dir.path());
        let host = "example.social".to_string();

        let mut original = InstanceConfig::new(&host);
        original.client_id = Some("client-id".into());
        original.client_secret = Some("client-secret".into());
        original.vapid_key = Some("vapid".into());
        original.access_token = Some("token".into());
        original.created_at = Some(1234);

        save_instance_config(&config, &host, &original)?;
        let loaded = load_instance_config(&config, &host)?;

        // InstanceConfig isn't PartialEq, so compare field-by-field.
        assert_eq!(loaded.host, original.host);
        assert_eq!(loaded.client_id, original.client_id);
        assert_eq!(loaded.client_secret, original.client_secret);
        assert_eq!(loaded.vapid_key, original.vapid_key);
        assert_eq!(loaded.access_token, original.access_token);
        assert_eq!(loaded.created_at, original.created_at);
        Ok(())
    }

    #[test]
    fn load_missing_returns_new_default() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let config = test_config(dir.path());

        let loaded = load_instance_config(&config, &"absent.example".to_string())?;

        assert_eq!(loaded.host, "absent.example");
        assert!(loaded.client_id.is_none());
        assert!(loaded.access_token.is_none());
        Ok(())
    }

    #[test]
    fn rejects_instance_name_with_path_traversal() {
        let dir = tempfile::tempdir().unwrap();
        let config = test_config(dir.path());
        for evil in ["../evil", "a/b", "..\\evil", ".."] {
            let err = load_instance_config(&config, &evil.to_string()).unwrap_err();
            assert!(
                err.to_string().contains("path traversal"),
                "expected {evil:?} to be rejected, got: {err}"
            );
        }
    }
}
