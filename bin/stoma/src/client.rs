use anyhow::Result;
use reqwest::Client;
use serde::de::DeserializeOwned;

pub struct ApiClient {
    pub base_url: String,
    client: Client,
    token: Option<String>,
}

impl ApiClient {
    /// Builds a client, reading the bearer credential from `STOMATOPOD_TOKEN`
    /// (falling back to `~/.config/stomatopod/credentials`). For agent/CLI use
    /// this should be a read-scoped API key (`rk_...`) minted in the dashboard;
    /// a signed session token also works but is tied to a login.
    pub fn new(base_url: String) -> Self {
        let token = std::env::var("STOMATOPOD_TOKEN").ok().or_else(|| {
            let path = dirs_path();
            std::fs::read_to_string(path)
                .ok()?
                .trim()
                .to_string()
                .into()
        });
        Self {
            base_url,
            client: Client::new(),
            token,
        }
    }

    pub async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T> {
        let url = format!("{}{}", self.base_url, path);
        let mut req = self.client.get(&url);
        if let Some(token) = &self.token {
            req = req.bearer_auth(token);
        }
        let resp = req.send().await?;
        if !resp.status().is_success() {
            anyhow::bail!("API error {}: {}", resp.status(), resp.text().await?);
        }
        Ok(resp.json().await?)
    }

    pub async fn post<T: DeserializeOwned>(
        &self,
        path: &str,
        body: &serde_json::Value,
    ) -> Result<T> {
        let url = format!("{}{}", self.base_url, path);
        let mut req = self.client.post(&url).json(body);
        if let Some(token) = &self.token {
            req = req.bearer_auth(token);
        }
        let resp = req.send().await?;
        if !resp.status().is_success() {
            anyhow::bail!("API error {}: {}", resp.status(), resp.text().await?);
        }
        Ok(resp.json().await?)
    }

    pub async fn patch<T: DeserializeOwned>(
        &self,
        path: &str,
        body: &serde_json::Value,
    ) -> Result<T> {
        let url = format!("{}{}", self.base_url, path);
        let mut req = self.client.patch(&url).json(body);
        if let Some(token) = &self.token {
            req = req.bearer_auth(token);
        }
        let resp = req.send().await?;
        if !resp.status().is_success() {
            anyhow::bail!("API error {}: {}", resp.status(), resp.text().await?);
        }
        Ok(resp.json().await?)
    }

    pub async fn put<T: DeserializeOwned>(
        &self,
        path: &str,
        body: &serde_json::Value,
    ) -> Result<T> {
        let url = format!("{}{}", self.base_url, path);
        let mut req = self.client.put(&url).json(body);
        if let Some(token) = &self.token {
            req = req.bearer_auth(token);
        }
        let resp = req.send().await?;
        if !resp.status().is_success() {
            anyhow::bail!("API error {}: {}", resp.status(), resp.text().await?);
        }
        Ok(resp.json().await?)
    }

    /// GET with query-string pairs (repeat a key to send it more than once).
    pub async fn get_query<T: DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, String)],
    ) -> Result<T> {
        let url = format!("{}{}", self.base_url, path);
        let mut req = self.client.get(&url).query(query);
        if let Some(token) = &self.token {
            req = req.bearer_auth(token);
        }
        let resp = req.send().await?;
        if !resp.status().is_success() {
            anyhow::bail!("API error {}: {}", resp.status(), resp.text().await?);
        }
        Ok(resp.json().await?)
    }

    /// POST a raw body with an explicit bearer (ingest keys differ from the
    /// read credential this client otherwise uses).
    pub async fn post_raw(
        &self,
        path: &str,
        query: &[(&str, String)],
        bearer: &str,
        content_type: &str,
        body: Vec<u8>,
    ) -> Result<serde_json::Value> {
        let url = format!("{}{}", self.base_url, path);
        let resp = self
            .client
            .post(&url)
            .query(query)
            .bearer_auth(bearer)
            .header(reqwest::header::CONTENT_TYPE, content_type)
            .body(body)
            .send()
            .await?;
        if !resp.status().is_success() {
            anyhow::bail!("API error {}: {}", resp.status(), resp.text().await?);
        }
        Ok(resp.json().await?)
    }

    /// DELETE a resource; succeeds on any 2xx (the API returns 204 No Content).
    pub async fn delete(&self, path: &str) -> Result<()> {
        let url = format!("{}{}", self.base_url, path);
        let mut req = self.client.delete(&url);
        if let Some(token) = &self.token {
            req = req.bearer_auth(token);
        }
        let resp = req.send().await?;
        if !resp.status().is_success() {
            anyhow::bail!("API error {}: {}", resp.status(), resp.text().await?);
        }
        Ok(())
    }
}

fn dirs_path() -> std::path::PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
    std::path::PathBuf::from(home)
        .join(".config")
        .join("stomatopod")
        .join("credentials")
}
