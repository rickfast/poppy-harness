use anyhow::{bail, ensure, Context, Result};
use reqwest::{Client, Method, RequestBuilder, Response, StatusCode};
use serde_json::{json, Value};
use std::{sync::Arc, time::Duration};
use url::Url;

use crate::auth::{Identity, Session};

pub const MAX_BYTES: usize = 1024 * 1024;
pub type Report = Arc<dyn Fn(Value) + Send + Sync>;

pub fn http_client() -> Result<Client> {
    Ok(Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(12))
        .timeout(Duration::from_secs(90))
        .build()?)
}

pub fn is_local(url: &Url) -> bool {
    match url.host() {
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        Some(url::Host::Domain(name)) => name == "localhost",
        _ => false,
    }
}

pub fn endpoint(raw: &str, local: bool) -> Result<Url> {
    let u = Url::parse(raw).context("Expected an absolute URL")?;
    ensure!(
        u.has_host() && u.username().is_empty() && u.password().is_none() && u.fragment().is_none(),
        "Endpoint must have a host and no credentials or fragment"
    );
    ensure!(
        u.scheme() == "https" || (local && u.scheme() == "http" && is_local(&u)),
        "Use HTTPS, or HTTP on loopback for a local test"
    );
    ensure!(
        local || !is_local(&u),
        "A remote manifest cannot select a loopback endpoint"
    );
    Ok(u)
}

pub fn field<'a>(value: &'a Value, key: &str) -> Result<&'a str> {
    value[key]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .with_context(|| format!("Missing or invalid {key}"))
}

pub async fn bytes(mut response: Response) -> Result<Vec<u8>> {
    let mut buf = Vec::new();
    while let Some(part) = response.chunk().await? {
        ensure!(
            buf.len() + part.len() <= MAX_BYTES,
            "Response exceeds 1 MiB"
        );
        buf.extend(part);
    }
    Ok(buf)
}

pub async fn json_response(response: Response) -> Result<Value> {
    let status = response.status();
    let body = bytes(response).await?;
    let data = serde_json::from_slice::<Value>(&body);
    if !status.is_success() {
        let v = data.unwrap_or_default();
        let err = v["error"]
            .as_str()
            .or_else(|| v.pointer("/error/message").and_then(Value::as_str))
            .unwrap_or("");
        let desc = v["error_description"].as_str().unwrap_or("");
        if err == "invalid_session" {
            bail!("HTTP {status} · invalid_session. Check that the company accepts the signing identity and can resolve its public keys. {desc}");
        }
        bail!("HTTP {status} {err} {desc}");
    }
    data.context("Expected a JSON response")
}

#[derive(Clone)]
pub struct Target {
    pub document: Value,
    pub origin: Url,
    pub conversations: Vec<Value>,
    pub mcps: Vec<Value>,
}

impl Target {
    pub async fn load(http: &Client, source: &str) -> Result<Self> {
        ensure!(
            !source.trim().is_empty() && source.len() <= MAX_BYTES,
            "Enter a manifest URL or paste up to 1 MiB of JSON"
        );
        let (doc, fetched): (Value, Option<Url>) = if source.trim_start().starts_with('{') {
            (
                serde_json::from_str(source).context("Invalid poppy.json")?,
                None,
            )
        } else {
            let mut url = endpoint(source.trim(), true)?;
            if url.path() == "/" {
                url.set_path("/.well-known/poppy.json");
            }
            let local = is_local(&url);
            let mut redirects = 0;
            let response = loop {
                let r = http
                    .get(url.clone())
                    .send()
                    .await
                    .context("Could not fetch poppy.json")?;
                if !r.status().is_redirection() {
                    break r;
                }
                redirects += 1;
                ensure!(redirects <= 5, "Too many discovery redirects");
                let location = r
                    .headers()
                    .get("location")
                    .context("Redirect missing Location")?
                    .to_str()?;
                url = endpoint(url.join(location)?.as_str(), local)?;
                ensure!(
                    url.path() == "/.well-known/poppy.json" && url.query().is_none(),
                    "Unexpected redirect path for poppy.json"
                );
            };
            (json_response(response).await?, Some(url))
        };
        let org = &doc["organization"];
        field(org, "name").context("Expected organization.name")?;
        let domain = field(org, "domain").context("Expected organization.domain")?;
        let declared = Url::parse(&format!("https://{domain}"))?;
        ensure!(
            declared.path() == "/"
                && declared.query().is_none()
                && declared.fragment().is_none()
                && declared.username().is_empty()
                && declared.password().is_none()
                && declared.has_host()
                && !domain.contains('/'),
            "Invalid organization.domain"
        );
        let origin = if let Some(url) = fetched {
            ensure!(
                url.host() == declared.host(),
                "organization.domain differs from the discovery host"
            );
            Url::parse(&url.origin().ascii_serialization())?
        } else if is_local(&declared) {
            let sample = doc["agent"]["protocols"]
                .as_array()
                .and_then(|a| a.first())
                .and_then(|e| e["endpoint"].as_str())
                .or_else(|| {
                    doc["apis"]
                        .as_array()
                        .and_then(|a| a.first())
                        .and_then(|e| e["url"].as_str())
                });
            let local_origin = sample
                .and_then(|s| Url::parse(s).ok())
                .filter(|u| u.host() == declared.host());
            local_origin
                .map(|u| Url::parse(&u.origin().ascii_serialization()))
                .transpose()?
                .unwrap_or(declared)
        } else {
            declared
        };
        let version = field(&doc, "protocol_version")?;
        ensure!(
            version
                .split_once('.')
                .is_some_and(|(major, minor)| major == "1" && minor.parse::<u32>().is_ok()),
            "Unsupported Poppy version {version}. Load a Poppy 1.x manifest."
        );
        ensure!(
            doc["agent"].is_object() || doc["apis"].is_array() || doc["web"].is_object(),
            "Manifest must advertise agent, apis or web"
        );
        if let Some(agent) = doc.get("agent") {
            ensure!(
                agent["protocols"].as_array().is_some_and(|a| !a.is_empty()),
                "agent.protocols must be a nonempty array"
            );
        }
        if let Some(apis) = doc.get("apis") {
            ensure!(apis.is_array(), "apis must be an array");
        }
        let extract = |entries: &Value, kind: &str, key: &str| -> Result<Vec<Value>> {
            let mut supported = Vec::new();
            for entry in entries.as_array().into_iter().flatten() {
                let entry_type = field(entry, "type")?;
                field(entry, "description")?;
                let url = endpoint(field(entry, key)?, is_local(&origin))?;
                if entry_type == kind {
                    ensure!(
                        url.query().is_none() || key != "endpoint",
                        "Conversation endpoint must have no query"
                    );
                    supported.push(entry.clone());
                }
            }
            Ok(supported)
        };
        let conversations = extract(&doc["agent"]["protocols"], "poppy", "endpoint")?;
        let mcps = extract(&doc["apis"], "mcp", "url")?;
        Ok(Self {
            document: doc,
            origin,
            conversations,
            mcps,
        })
    }

    pub async fn audience(&self, http: &Client) -> Result<String> {
        let origin = self.origin.origin().ascii_serialization();
        let explicit = self
            .document
            .pointer("/auth/issuer")
            .and_then(Value::as_str);
        let response = http
            .get(self.origin.join("/.well-known/oauth-protected-resource")?)
            .send()
            .await
            .context("Could not discover the company issuer")?;
        let servers = if response.status() == StatusCode::NOT_FOUND {
            vec![]
        } else {
            let meta = json_response(response).await?;
            ensure!(
                meta["resource"] == origin,
                "Protected resource metadata names a different company"
            );
            serde_json::from_value::<Vec<String>>(
                meta.get("authorization_servers")
                    .cloned()
                    .unwrap_or(json!([])),
            )?
        };
        let issuer = match (explicit, servers.as_slice()) {
            (None, []) => return Ok(origin),
            (Some(iss), list) if list.iter().any(|s| s == iss) => iss,
            (None, [iss]) => iss,
            _ => bail!("auth.issuer and the company's protected resource metadata disagree"),
        };
        let mut metadata = endpoint(issuer, is_local(&self.origin))?;
        ensure!(metadata.query().is_none(), "Issuer cannot contain a query");
        let path = format!(
            "/.well-known/oauth-authorization-server{}",
            metadata.path().trim_end_matches('/')
        );
        metadata.set_path(&path);
        let doc = json_response(http.get(metadata).send().await?).await?;
        ensure!(
            doc["issuer"] == issuer
                && doc["protected_resources"]
                    .as_array()
                    .is_some_and(|a| a.iter().any(|r| r == &origin)),
            "Issuer metadata does not verify the company origin"
        );
        Ok(issuer.into())
    }
}

pub struct Wire<'a> {
    pub http: &'a Client,
    pub identity: &'a Identity,
    pub session: &'a mut Session,
    pub audience: &'a str,
    pub report: &'a Report,
}

impl Wire<'_> {
    pub fn request(&mut self, method: Method, url: &Url) -> RequestBuilder {
        let token = self
            .session
            .token(self.identity, self.audience, method.as_str(), url);
        self.http
            .request(method, url.clone())
            .header("Poppy-Version", "1.0")
            .header("Poppy-Session", token)
    }

    pub async fn send(
        &self,
        req: RequestBuilder,
        name: &str,
        body: Option<&Value>,
    ) -> Result<Response> {
        let req = req.build()?;
        let method = req.method().as_str().to_owned();
        let target = format!(
            "{}{}",
            req.url().origin().ascii_serialization(),
            req.url().path()
        );
        (self.report)(
            json!({"kind":"request","label":name,"method":method,"url":target,"body":body}),
        );
        let response = self
            .http
            .execute(req)
            .await
            .context("Poppy request failed")?;
        (self.report)(json!({"kind":"status","label":name,"status":response.status().as_u16()}));
        Ok(response)
    }
}

#[derive(Default)]
pub struct Conversation {
    remote: Option<String>,
    cursor: Option<String>,
    closed: bool,
    pending: Option<(Url, Value)>,
}

impl Conversation {
    pub async fn ask(
        &mut self,
        endpoint: &str,
        message: &str,
        wire: &mut Wire<'_>,
    ) -> Result<Value> {
        ensure!(
            !self.closed,
            "Company closed this conversation. Start a new chat."
        );
        let base = endpoint.trim_end_matches('/');
        let url = match &self.remote {
            Some(id) => format!("{base}/{id}/messages"),
            None => base.into(),
        };
        // Preserve the request ID across a lost response. Repeating the same message safely recovers it.
        if let Some((_, body)) = &self.pending {
            ensure!(body["message"]["text"] == message, "Previous delivery is uncertain. Retry the exact same company message to recover its result.");
        } else {
            let mut msg = json!({"author":{"type":"agent"},"text":message});
            if let Some(cursor) = &self.cursor {
                msg["as_of_cursor"] = json!(cursor);
            }
            self.pending = Some((
                Url::parse(&url)?,
                json!({"id":crate::auth::id(),"message":msg}),
            ));
        }
        let (url, body) = self.pending.as_ref().unwrap();
        let req = wire.request(Method::POST, url).json(body);
        let r = wire.send(req, "Send message", Some(body)).await?;
        if r.status().is_client_error() {
            self.pending = None;
        }
        let accepted = json_response(r).await?;
        let remote = field(&accepted, "conversation_id")?;
        ensure!(
            remote.len() <= 256
                && remote
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_')),
            "Invalid conversation_id"
        );
        ensure!(
            self.remote.as_deref().is_none_or(|id| id == remote),
            "Company returned a different conversation_id"
        );
        self.remote = Some(remote.into());
        self.pending = None;
        self.read(endpoint, wire).await
    }

    pub async fn read(&mut self, endpoint: &str, wire: &mut Wire<'_>) -> Result<Value> {
        let remote = self
            .remote
            .as_ref()
            .context("No conversation has started")?;
        let mut events = Vec::new();
        let start = std::time::Instant::now();
        for _ in 0..32 {
            let mut url = Url::parse(&format!(
                "{}/{remote}/events",
                endpoint.trim_end_matches('/')
            ))?;
            url.query_pairs_mut().append_pair("wait", "10");
            if let Some(cursor) = &self.cursor {
                url.query_pairs_mut().append_pair("cursor", cursor);
            }
            let req = wire
                .request(Method::GET, &url)
                .header("Accept", "application/json");
            let page = json_response(wire.send(req, "Read events", None).await?).await?;
            ensure!(
                page["conversation_id"] == *remote,
                "Events belong to another conversation"
            );
            let batch = page["events"]
                .as_array()
                .context("Expected an events array")?;
            let more = page["has_more"].as_bool().context("Expected has_more")?;
            let working = page["working"].as_bool().context("Expected working")?;
            self.closed = page["closed"].as_bool().context("Expected closed")?;
            let cursor = page["cursor"].as_str().map(str::to_owned);
            ensure!(
                !more || (cursor.is_some() && cursor != self.cursor),
                "Event cursor failed to advance"
            );
            if cursor.is_some() {
                self.cursor = cursor;
            }
            (wire.report)(json!({"kind":"events","label":"Company events","body":page}));
            events.extend(batch.iter().cloned());
            if (!more && (!working || self.closed)) || start.elapsed().as_secs() >= 40 {
                return Ok(
                    json!({"events":events,"working":working,"has_more":more,"closed":self.closed}),
                );
            }
            if batch.is_empty() {
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
        }
        Ok(json!({"events":events,"has_more":true}))
    }
}
