use async_trait::async_trait;
use serde_json::json;
use stomatopod_core::domain::{
    alert_channel::{AlertChannel, AlertChannelKind},
    incident::{Incident, IncidentTrigger},
};

use super::ssrf::validate_outbound_url;

/// Outbound destination for an incident notification.
#[async_trait]
pub trait AlertSink: Send + Sync {
    async fn dispatch(&self, channel: &AlertChannel, incident: &Incident) -> anyhow::Result<()>;
}

/// Build an HTTP client for alert delivery: short timeout, no redirects
/// (redirects to private IPs would bypass pre-flight SSRF checks).
pub fn alert_http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(5))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap_or_default()
}

/// Generic webhook: POST application/json with an HMAC-blake3 signature
/// header when the channel has a secret configured. Receivers can
/// verify by re-hashing the body with the same key.
pub struct WebhookSink {
    pub client: reqwest::Client,
}

impl WebhookSink {
    pub fn new(client: reqwest::Client) -> Self {
        Self { client }
    }
}

#[async_trait]
impl AlertSink for WebhookSink {
    async fn dispatch(&self, channel: &AlertChannel, incident: &Incident) -> anyhow::Result<()> {
        validate_outbound_url(&channel.url).map_err(anyhow::Error::msg)?;
        let body = incident_payload(incident);
        let bytes = serde_json::to_vec(&body)?;
        let mut req = self
            .client
            .post(&channel.url)
            .header("content-type", "application/json");
        if let Some(secret) = &channel.secret {
            let sig = sign_blake3(secret.as_bytes(), &bytes);
            req = req.header("x-stomatopod-signature", sig);
        }
        let resp = req.body(bytes).send().await?;
        if !resp.status().is_success() {
            anyhow::bail!("webhook returned {}", resp.status());
        }
        Ok(())
    }
}

/// Slack incoming webhook formatter. Slack ignores extra headers and
/// expects a specific `blocks` shape; we keep it minimal and readable.
pub struct SlackSink {
    pub client: reqwest::Client,
}

impl SlackSink {
    pub fn new(client: reqwest::Client) -> Self {
        Self { client }
    }
}

#[async_trait]
impl AlertSink for SlackSink {
    async fn dispatch(&self, channel: &AlertChannel, incident: &Incident) -> anyhow::Result<()> {
        validate_outbound_url(&channel.url).map_err(anyhow::Error::msg)?;
        let trigger_line = format_trigger(&incident.trigger);
        let body = json!({
            "blocks": [
                {
                    "type": "header",
                    "text": {"type": "plain_text", "text": "Stomatopod Alert"}
                },
                {
                    "type": "section",
                    "fields": [
                        {"type": "mrkdwn", "text": format!("*Source:* `{}`", incident.source)},
                        {"type": "mrkdwn", "text": format!("*Trigger:* {trigger_line}")},
                        {"type": "mrkdwn", "text": format!("*Opened:* {}", incident.opened_at.to_rfc3339())},
                        {"type": "mrkdwn", "text": "*Status:* open"}
                    ]
                }
            ]
        });
        let resp = self.client.post(&channel.url).json(&body).send().await?;
        if !resp.status().is_success() {
            anyhow::bail!("slack returned {}", resp.status());
        }
        Ok(())
    }
}

/// Telegram bot sink. The channel's `url` holds the chat id and `secret`
/// holds the bot token; we POST to the Bot API `sendMessage` method.
pub struct TelegramSink {
    pub client: reqwest::Client,
}

impl TelegramSink {
    pub fn new(client: reqwest::Client) -> Self {
        Self { client }
    }
}

#[async_trait]
impl AlertSink for TelegramSink {
    async fn dispatch(&self, channel: &AlertChannel, incident: &Incident) -> anyhow::Result<()> {
        let token = channel
            .secret
            .as_deref()
            .ok_or_else(|| anyhow::anyhow!("telegram channel missing bot token"))?;
        let chat_id = &channel.url;
        // Plain text - no `parse_mode`. Trigger/source strings can contain
        // Markdown metacharacters (e.g. `_` in event names), which the
        // Telegram entity parser rejects with a 400.
        let text = format!(
            "Stomatopod alert\nSource: {}\nTrigger: {}\nStatus: open",
            incident.source,
            format_trigger(&incident.trigger),
        );
        let api = format!("https://api.telegram.org/bot{token}/sendMessage");
        let body = json!({ "chat_id": chat_id, "text": text });
        let resp = self.client.post(api).json(&body).send().await?;
        let status = resp.status();
        if !status.is_success() {
            // Surface Telegram's `description` so config errors are diagnosable.
            let detail = resp.text().await.unwrap_or_default();
            anyhow::bail!("telegram returned {status}: {detail}");
        }
        Ok(())
    }
}

pub fn select_sink(
    channel: &AlertChannel,
    webhook: &WebhookSink,
    slack: &SlackSink,
) -> &'static str {
    let _ = (webhook, slack);
    match channel.kind {
        AlertChannelKind::Webhook => "webhook",
        AlertChannelKind::Slack => "slack",
        AlertChannelKind::Telegram => "telegram",
    }
}

/// Deliver a free-form notification (analytics digests, etc.) through an
/// already-configured alert channel. Shared by digest dispatch and any other
/// non-incident outbound message.
pub async fn deliver_text(
    channel: &AlertChannel,
    title: &str,
    body: &str,
    client: &reqwest::Client,
) -> anyhow::Result<()> {
    match channel.kind {
        AlertChannelKind::Webhook => {
            validate_outbound_url(&channel.url).map_err(anyhow::Error::msg)?;
            let payload = json!({
                "type": "digest",
                "title": title,
                "text": body,
            });
            let bytes = serde_json::to_vec(&payload)?;
            let mut req = client
                .post(&channel.url)
                .header("content-type", "application/json");
            if let Some(secret) = &channel.secret {
                let sig = sign_blake3(secret.as_bytes(), &bytes);
                req = req.header("x-stomatopod-signature", sig);
            }
            let resp = req.body(bytes).send().await?;
            if !resp.status().is_success() {
                anyhow::bail!("webhook returned {}", resp.status());
            }
        }
        AlertChannelKind::Slack => {
            validate_outbound_url(&channel.url).map_err(anyhow::Error::msg)?;
            // Slack section text max is 3000 chars; truncate body if needed.
            let section = if body.len() > 2800 {
                format!("{}…", &body[..2800])
            } else {
                body.to_string()
            };
            let payload = json!({
                "blocks": [
                    {
                        "type": "header",
                        "text": {"type": "plain_text", "text": title, "emoji": true}
                    },
                    {
                        "type": "section",
                        "text": {"type": "mrkdwn", "text": section}
                    }
                ]
            });
            let resp = client.post(&channel.url).json(&payload).send().await?;
            if !resp.status().is_success() {
                anyhow::bail!("slack returned {}", resp.status());
            }
        }
        AlertChannelKind::Telegram => {
            let token = channel
                .secret
                .as_deref()
                .ok_or_else(|| anyhow::anyhow!("telegram channel missing bot token"))?;
            let chat_id = &channel.url;
            // Plain text - no parse_mode (same rationale as incident alerts).
            let text = format!("{title}\n\n{body}");
            let api = format!("https://api.telegram.org/bot{token}/sendMessage");
            let payload = json!({ "chat_id": chat_id, "text": text });
            let resp = client.post(api).json(&payload).send().await?;
            let status = resp.status();
            if !status.is_success() {
                let detail = resp.text().await.unwrap_or_default();
                anyhow::bail!("telegram returned {status}: {detail}");
            }
        }
    }
    Ok(())
}

pub fn incident_payload(incident: &Incident) -> serde_json::Value {
    json!({
        "id": incident.id.to_string(),
        "site_id": incident.site_id.to_string(),
        // Wire key kept as `agent_id` for existing webhook consumers.
        "agent_id": incident.source,
        "trigger": format_trigger(&incident.trigger),
        "trigger_kind": incident.trigger.kind_str(),
        "status": "open",
        "opened_at": incident.opened_at.to_rfc3339(),
    })
}

fn format_trigger(t: &IncidentTrigger) -> String {
    match t {
        IncidentTrigger::AnalyticsAlert {
            alert_type,
            value,
            threshold,
            summary,
        } => match summary {
            Some(s) => format!("{alert_type}: {s} (value {})", fmt_value(*value)),
            None => format!("{alert_type} (value {value:.1}, threshold {threshold:.1})"),
        },
    }
}

/// Up to three decimals, without trailing zeros (`1234`, `0.125`, `99.5`).
fn fmt_value(v: f64) -> String {
    let s = format!("{v:.3}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" {
        "0".into()
    } else {
        s.to_string()
    }
}

fn sign_blake3(key: &[u8], body: &[u8]) -> String {
    // Derive a 32-byte key from the user-supplied secret (allows
    // arbitrary length secrets) then keyed-hash the body.
    let derived = blake3::derive_key("stomatopod alert signing v1", key);
    blake3::keyed_hash(&derived, body).to_hex().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use ulid::Ulid;

    fn mock_incident() -> Incident {
        Incident {
            id: Ulid::new(),
            site_id: Ulid::new(),
            source: "analytics".into(),
            trigger: IncidentTrigger::AnalyticsAlert {
                alert_type: "traffic_spike".into(),
                summary: None,
                value: 200.0,
                threshold: 100.0,
            },
            opened_at: Utc::now(),
        }
    }

    #[test]
    fn payload_contains_essentials() {
        let inc = mock_incident();
        let p = incident_payload(&inc);
        assert_eq!(p["agent_id"], "analytics");
        assert_eq!(p["trigger_kind"], "analytics_alert");
        assert!(p["trigger"].as_str().unwrap().contains("traffic_spike"));
    }

    #[test]
    fn summary_reads_as_a_sentence() {
        let mut inc = mock_incident();
        inc.trigger = IncidentTrigger::AnalyticsAlert {
            alert_type: "metric_threshold".into(),
            summary: Some("avg of cpu.usage over 5 min above 90".into()),
            value: 93.25,
            threshold: 90.0,
        };
        assert_eq!(
            incident_payload(&inc)["trigger"],
            "metric_threshold: avg of cpu.usage over 5 min above 90 (value 93.25)"
        );
        assert_eq!(fmt_value(1234.0), "1234");
        assert_eq!(fmt_value(-0.0001), "0");
    }

    #[test]
    fn signature_deterministic() {
        let s1 = sign_blake3(b"shh", b"hello");
        let s2 = sign_blake3(b"shh", b"hello");
        assert_eq!(s1, s2);
        let s3 = sign_blake3(b"different", b"hello");
        assert_ne!(s1, s3);
    }
}
