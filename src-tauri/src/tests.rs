use super::*;
use crate::auth::Session;
use crate::mcp::Mcp;
use crate::wire::{Conversation, Report, Wire};
use reqwest::Client;
use std::{
    io::{BufRead, BufReader},
    process::{Child, Command, Stdio},
};
use tempfile::TempDir;
use url::Url;

struct Fixture {
    _dir: TempDir,
    child: Child,
    source: String,
    identity: Identity,
    http: Client,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
impl Fixture {
    fn start() -> Result<Self> {
        let temp = tempfile::tempdir()?;
        let identity = Identity::local(
            temp.path(),
            p256::ecdsa::SigningKey::random(&mut rand::rngs::OsRng)
                .to_bytes()
                .to_vec(),
        )?;
        Self::with_identity(temp, identity)
    }
    fn with_identity(temp: TempDir, identity: Identity) -> Result<Self> {
        let mut child = Command::new("node")
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../examples/company.mjs"
            ))
            .env("PORT", "0")
            .env("POPPY_FIXTURE_JWKS", temp.path().join("jwks.json"))
            .stdout(Stdio::piped())
            .spawn()?;
        let source = BufReader::new(child.stdout.take().unwrap())
            .lines()
            .next()
            .context("Test company failed to start")??;
        Ok(Self {
            _dir: temp,
            child,
            source,
            identity,
            http: http_client()?,
        })
    }
}
#[tokio::test]
async fn signed_conversations_and_mcp() -> Result<()> {
    let f = Fixture::start()?;
    let target = Target::load(&f.http, &f.source).await?;
    let pasted = Target::load(&f.http, &target.document.to_string()).await?;
    assert_eq!(target.origin, pasted.origin);
    let audience = pasted.audience(&f.http).await?;
    let mut session = Session::new();
    let report: Report = Arc::new(|_| {});
    let mut wire = Wire {
        http: &f.http,
        identity: &f.identity,
        session: &mut session,
        audience: &audience,
        report: &report,
    };
    let mut conversation = Conversation::default();
    let endpoint = target.conversations[0]["endpoint"].as_str().unwrap();
    for i in 1..=2 {
        let result = conversation
            .ask(endpoint, "What is the receipt?", &mut wire)
            .await?;
        let events = result["events"].as_array().unwrap();
        assert_eq!(events.len(), 1);
        assert!(events[0]["message"]["text"]
            .as_str()
            .unwrap()
            .contains(&format!("reply {i}")));
    }
    let url = Url::parse(target.mcps[0]["url"].as_str().unwrap())?;
    let mut server = Mcp::default();
    assert_eq!(
        server.list(&url, &mut wire).await?["tools"][0]["name"],
        "get_receipt"
    );
    assert!(server
        .call(&url, "get_receipt", &json!({}), &mut wire)
        .await?["content"][0]["text"]
        .as_str()
        .unwrap()
        .starts_with("POPPY-"));
    Ok(())
}

#[tokio::test]
async fn rejects_invalid_discovery() {
    let http = http_client().unwrap();
    for source in [
        "{",
        "{}",
        r#"{"protocol_version":"0.1","organization":{"name":"Old","domain":"example.com"},"web":{}}"#,
        r#"{"protocol_version":"1.0","organization":{"name":"A","domain":"example.com"},"apis":[{"type":"mcp","url":"file:///tmp/example"}]}"#,
    ] {
        assert!(Target::load(&http, source).await.is_err(), "{source}");
    }
}

#[tokio::test]
#[ignore = "calls the real model configured in the project .env"]
async fn live_model_round_trip() -> Result<()> {
    dotenvy::from_path(concat!(env!("CARGO_MANIFEST_DIR"), "/../.env"))?;
    let f = Fixture::start()?;
    let provider = Provider::load()?;
    let target = Target::load(&f.http, &f.source).await?;
    let mut chat = Chat::new(provider.model.clone(), target);
    let logs = Arc::new(Mutex::new(Vec::new()));
    let log = logs.clone();
    let reply = chat.turn("Ask the company agent for its current test receipt. Use the conversation tool, and reply with the exact receipt.",&f.http,&provider,&f.identity,Arc::new(move |v| log.lock().unwrap().push(v))).await?;
    let logs = logs.lock().unwrap();
    let text = logs
        .iter()
        .filter(|v| v["kind"] == "events")
        .find_map(|v| {
            v.pointer("/body/events/0/message/text")
                .and_then(Value::as_str)
        })
        .context("No real company conversation event")?;
    let receipt = text
        .split_whitespace()
        .find(|s| s.starts_with("POPPY-"))
        .unwrap()
        .trim_end_matches('.');
    assert!(reply.contains(receipt), "Model did not relay the receipt");
    Ok(())
}

#[tokio::test]
async fn cli_profiles_sign_verifiable_requests() -> Result<()> {
    // Use independently generated Node JWKs, including the RSA operator profile used by ACPM.
    for algorithm in ["ec", "rsa"] {
        let temp = tempfile::tempdir()?;
        let result = Command::new("node").current_dir(temp.path()).arg("-e").arg(r#"
            const crypto = require('node:crypto'), fs = require('node:fs');
            const alg = process.argv[1];
            const pair = crypto.generateKeyPairSync(alg,alg === 'rsa' ? {modulusLength:2048} : {namedCurve:'P-256'});
            const jwk = key => ({...key.export({format:'jwk'}),kid:'fixture-operator'});
            fs.writeFileSync('operator.jwk',JSON.stringify(jwk(pair.privateKey)),{mode:0o600});
            fs.writeFileSync('jwks.json',JSON.stringify({keys:[jwk(pair.publicKey)]}));
        "#).arg(algorithm).status()?;
        assert!(result.success());
        let profile = temp.path().join("fixture.json");
        std::fs::write(
            &profile,
            serde_json::to_vec(
                &json!({"name":"fixture","issuer":"https://agent.example/agent.json","key_path":temp.path().join("operator.jwk")}),
            )?,
        )?;
        let identity = Identity::from_profile(&profile, vec![7; 32])?;
        let f = Fixture::with_identity(temp, identity)?;
        let target = Target::load(&f.http, &f.source).await?;
        let mut session = Session::new();
        let report: Report = Arc::new(|_| {});
        let audience = target.audience(&f.http).await?;
        let mut wire = Wire {
            http: &f.http,
            identity: &f.identity,
            session: &mut session,
            audience: &audience,
            report: &report,
        };
        let result = Conversation::default()
            .ask(
                target.conversations[0]["endpoint"].as_str().unwrap(),
                "Test signed request",
                &mut wire,
            )
            .await?;
        assert!(result["events"].as_array().is_some_and(|e| !e.is_empty()));
    }
    Ok(())
}
