use crate::agent::Provider;
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{env, fs, path::Path};
use url::Url;

#[derive(Clone, Serialize, Deserialize)]
pub struct ModelSettings {
    pub model: String,
    base_url: String,
    // None uses the matching environment key. An empty ID means the user explicitly removed it.
    key_id: Option<String>,
}

pub fn completions_url(raw: &str) -> Result<Url> {
    let mut url = Url::parse(raw.trim()).context("Enter an absolute API base URL")?;
    ensure!(
        matches!(url.scheme(), "http" | "https")
            && url.has_host()
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none(),
        "Use an HTTP or HTTPS base URL without credentials, a query, or a fragment"
    );
    let path = url.path().trim_end_matches('/');
    if !path.ends_with("/chat/completions") {
        url.set_path(&format!("{path}/chat/completions"));
    } else {
        let path = path.to_string();
        url.set_path(&path);
    }
    Ok(url)
}

impl ModelSettings {
    pub fn environment() -> Self {
        Self {
            model: env::var("MODEL").unwrap_or_default(),
            base_url: env::var("MODEL_BASE_URL")
                .unwrap_or_else(|_| "https://api.deepseek.com/v1".into()),
            key_id: None,
        }
    }

    pub fn load(dir: &Path) -> Result<Self> {
        match fs::read(dir.join("model.json")) {
            Ok(data) => {
                Ok(serde_json::from_slice(&data).context("Could not read saved model settings")?)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::environment()),
            Err(e) => Err(e.into()),
        }
    }

    fn env_key(&self) -> Option<String> {
        let url = completions_url(&self.base_url).ok()?;
        let default = completions_url(&Self::environment().base_url).ok()?;
        if url != default {
            return None;
        }
        env::var("MODEL_API_KEY")
            .or_else(|_| env::var("DEEPSEEK_API_KEY"))
            .ok()
            .filter(|v| !v.is_empty())
    }

    pub fn info(&self) -> Value {
        let has_key = match &self.key_id {
            None => self.env_key().is_some(),
            Some(id) => !id.is_empty(),
        };
        json!({"model":self.model,"baseUrl":self.base_url,"hasKey":has_key})
    }

    pub fn provider(&self) -> Result<Provider> {
        ensure!(
            !self.model.trim().is_empty(),
            "Choose a model in the sidebar"
        );
        let api_key = match self.key_id.as_deref() {
            Some("") => None,
            Some(id) => Some(
                keychain::get(id)
                    .context("Could not read the model API key. Re-enter it in Model settings.")?,
            ),
            None => self.env_key(),
        };
        Ok(Provider {
            model: self.model.clone(),
            url: completions_url(&self.base_url)?,
            api_key,
        })
    }

    fn key_for_endpoint(&self, url: &Url) -> Option<String> {
        if completions_url(&self.base_url).is_ok_and(|old| &old == url) {
            self.key_id.clone()
        } else {
            None
        }
    }

    pub fn save(&self, dir: &Path, model: &str, base_url: &str, key: Option<&str>) -> Result<Self> {
        let model = model.trim();
        ensure!(!model.is_empty(), "Enter a model name");
        let url = completions_url(base_url)?;
        let mut next = Self {
            model: model.into(),
            base_url: base_url.trim().trim_end_matches('/').into(),
            key_id: self.key_for_endpoint(&url),
        };
        fs::create_dir_all(dir)?;
        let mut temp = tempfile::NamedTempFile::new_in(dir)?;
        let mut added = None;
        if let Some(key) = key {
            let key = key.trim();
            if key.is_empty() {
                next.key_id = Some(String::new());
            } else {
                let id = crate::auth::id();
                keychain::set(&id, key).context("Could not save the model API key")?;
                next.key_id = Some(id.clone());
                added = Some(id);
            }
        }
        let persist = || -> Result<()> {
            serde_json::to_writer_pretty(temp.as_file_mut(), &next)?;
            temp.persist(dir.join("model.json"))?;
            Ok(())
        };
        if let Err(e) = persist() {
            if let Some(id) = added {
                keychain::remove(&id);
            }
            return Err(e);
        }
        if self.key_id != next.key_id {
            if let Some(id) = self.key_id.as_deref().filter(|s| !s.is_empty()) {
                keychain::remove(id);
            }
        }
        Ok(next)
    }
}

#[cfg(target_os = "macos")]
mod keychain {
    use anyhow::Result;
    use security_framework::passwords::{
        delete_generic_password, get_generic_password, set_generic_password,
    };
    const SERVICE: &str = "dev.poppy.harness.model";
    pub fn get(id: &str) -> Result<String> {
        Ok(String::from_utf8(get_generic_password(SERVICE, id)?)?)
    }
    pub fn set(id: &str, key: &str) -> Result<()> {
        Ok(set_generic_password(SERVICE, id, key.as_bytes())?)
    }
    pub fn remove(id: &str) {
        let _ = delete_generic_password(SERVICE, id);
    }
}
#[cfg(not(target_os = "macos"))]
mod keychain {
    use anyhow::{bail, Result};
    pub fn get(_: &str) -> Result<String> {
        bail!("Set MODEL_API_KEY in .env on this platform")
    }
    pub fn set(_: &str, _: &str) -> Result<()> {
        bail!("Set MODEL_API_KEY in .env on this platform")
    }
    pub fn remove(_: &str) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_model_and_endpoint_work_without_environment_credentials() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let initial = ModelSettings {
            model: String::new(),
            base_url: String::new(),
            key_id: None,
        };
        let base = "http://127.0.0.1:8001/v1";
        initial.save(dir.path(), " local-model ", base, Some(""))?;
        let restored = ModelSettings::load(dir.path())?;
        assert_eq!(
            restored.info(),
            json!({"model":"local-model","baseUrl":base,"hasKey":false})
        );
        let provider = restored.provider()?;
        assert_eq!(provider.model, "local-model");
        assert_eq!(provider.url.as_str(), format!("{base}/chat/completions"));
        assert!(provider.api_key.is_none());
        assert!(restored
            .save(dir.path(), "", "https://example.org", None)
            .is_err());
        assert!(restored
            .save(dir.path(), "another", "file:///tmp/model", None)
            .is_err());
        assert_eq!(ModelSettings::load(dir.path())?.info(), restored.info());
        Ok(())
    }

    #[test]
    fn key_is_scoped_to_its_model_endpoint() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let previous = ModelSettings {
            model: "old".into(),
            base_url: "https://models.example/v1".into(),
            key_id: Some("test-key-reference".into()),
        };
        let renamed = previous.save(dir.path(), "new", "https://models.example/v1/", None)?;
        assert_eq!(renamed.key_id, previous.key_id);
        assert!(renamed
            .key_for_endpoint(&completions_url("https://other.example/v1")?)
            .is_none());
        assert_eq!(renamed.info()["hasKey"], true);
        assert!(renamed.info().get("key_id").is_none());
        assert_eq!(
            completions_url("https://models.example/v1/chat/completions/")?,
            completions_url(&previous.base_url)?
        );
        assert!(completions_url("https://user:password@models.example/v1").is_err());
        assert!(completions_url("https://models.example/v1?token=test").is_err());
        Ok(())
    }
}
