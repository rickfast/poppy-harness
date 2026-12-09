// The profile format and JOSE wire format follow eg-sandbox/poppy-cli (2d24efd).
use anyhow::{anyhow, bail, ensure, Context, Result};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD as B64, Engine};
use hmac::{Hmac, Mac};
use p256::ecdsa::{signature::Signer, Signature, SigningKey};
use rand::rngs::OsRng;
use rsa::{
    pss::BlindedSigningKey,
    signature::{RandomizedSigner, SignatureEncoding},
    BigUint, RsaPrivateKey,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256, Sha384};
use std::{
    env, fs,
    io::Write,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};
use url::Url;
use uuid::Uuid;

pub fn id() -> String {
    Uuid::new_v4().to_string()
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn public(key: &SigningKey) -> (Value, String) {
    let point = key.verifying_key().to_encoded_point(false);
    let x = B64.encode(point.x().unwrap());
    let y = B64.encode(point.y().unwrap());
    let canonical = format!(r#"{{"crv":"P-256","kty":"EC","x":"{x}","y":"{y}"}}"#);
    let kid = B64.encode(Sha256::digest(canonical.as_bytes()));
    (json!({"kty":"EC","crv":"P-256","x":x,"y":y}), kid)
}

enum Operator {
    Ec(SigningKey),
    Rsa(Box<RsaPrivateKey>),
}

impl Operator {
    fn algorithm(&self) -> &str {
        match self {
            Self::Ec(_) => "ES256",
            Self::Rsa(_) => "PS384",
        }
    }
    fn sign(&self, input: &[u8]) -> Vec<u8> {
        match self {
            Self::Ec(key) => {
                let sig: Signature = key.sign(input);
                sig.to_bytes().to_vec()
            }
            Self::Rsa(key) => BlindedSigningKey::<Sha384>::new((**key).clone())
                .sign_with_rng(&mut OsRng, input)
                .to_vec(),
        }
    }
}

fn jwt(header: Value, claims: Value, sign: impl FnOnce(&[u8]) -> Vec<u8>) -> String {
    let input = format!(
        "{}.{}",
        B64.encode(header.to_string()),
        B64.encode(claims.to_string())
    );
    let signature = B64.encode(sign(input.as_bytes()));
    format!("{input}.{signature}")
}

fn load_operator(path: &Path) -> Result<(Operator, String)> {
    let data: Value = serde_json::from_slice(
        &fs::read(path).context("Cannot read the Poppy profile signing key")?,
    )
    .context("Invalid Poppy profile JWK")?;
    let part = |name: &str| -> Result<Vec<u8>> {
        Ok(B64.decode(
            data[name]
                .as_str()
                .context("Missing private JWK component")?,
        )?)
    };
    let kid = data["kid"]
        .as_str()
        .filter(|s| !s.is_empty())
        .context("Profile key needs a kid")?
        .into();
    let key = match data["kty"].as_str() {
        Some("EC") if data["crv"] == "P-256" => Operator::Ec(SigningKey::from_slice(&part("d")?)?),
        Some("RSA") => {
            let num = |k| -> Result<BigUint> { Ok(BigUint::from_bytes_be(&part(k)?)) };
            let key = RsaPrivateKey::from_components(
                num("n")?,
                num("e")?,
                num("d")?,
                vec![num("p")?, num("q")?],
            )?;
            key.validate()?;
            Operator::Rsa(Box::new(key))
        }
        _ => bail!("The CLI profile needs an EC P-256 or RSA signing key"),
    };
    Ok((key, kid))
}

pub struct Identity {
    operator: Operator,
    kid: String,
    issuer: String,
    seed: Vec<u8>,
    pub label: String,
}

impl Identity {
    pub fn load(app_data: &Path) -> Result<Self> {
        fs::create_dir_all(app_data)?;
        let path = app_data.join("install.key");
        if !path.exists() {
            // Publish a fully written key atomically, including when two windows start together.
            let mut temp = tempfile::NamedTempFile::new_in(app_data)?;
            temp.write_all(&SigningKey::random(&mut OsRng).to_bytes())?;
            if let Err(e) = temp.persist_noclobber(&path) {
                if e.error.kind() != std::io::ErrorKind::AlreadyExists {
                    return Err(e.error.into());
                }
            }
        }
        let seed = fs::read(path)?;
        let profiles = env::var_os("POPPY_HOME")
            .map(PathBuf::from)
            .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".config/poppy-cli")))
            .map(|p| p.join("profiles"));
        let mut available = Vec::new();
        if let Some(dir) = profiles.filter(|p| p.is_dir()) {
            for entry in fs::read_dir(dir)? {
                let path = entry?.path();
                if path.extension().is_some_and(|ext| ext == "json") {
                    available.push(path);
                }
            }
        }
        let selected = if let Ok(name) = env::var("POPPY_PROFILE") {
            Some(
                available
                    .iter()
                    .find(|p| p.file_stem().is_some_and(|s| s == name.as_str()))
                    .ok_or_else(|| anyhow!("Poppy CLI profile ‘{name}’ was not found"))?,
            )
        } else if available.len() == 1 {
            available.first()
        } else {
            None
        };
        if let Some(profile) = selected {
            return Self::from_profile(profile, seed);
        }
        Self::local(app_data, seed)
    }

    pub(super) fn from_profile(profile: &Path, seed: Vec<u8>) -> Result<Self> {
        let p: Value = serde_json::from_slice(&fs::read(profile)?)?;
        let issuer = p["issuer"].as_str().context("CLI profile has no issuer")?;
        ensure!(
            Url::parse(issuer)?.scheme() == "https",
            "CLI issuer must use HTTPS"
        );
        let (operator, kid) = load_operator(Path::new(
            p["key_path"]
                .as_str()
                .context("CLI profile has no key_path")?,
        ))?;
        Ok(Self {
            operator,
            kid,
            issuer: issuer.into(),
            seed,
            label: format!(
                "CLI profile · {}",
                profile.file_stem().unwrap().to_string_lossy()
            ),
        })
    }

    pub(super) fn local(app_data: &Path, seed: Vec<u8>) -> Result<Self> {
        let key = SigningKey::from_slice(&seed)?;
        let (mut jwk, kid) = public(&key);
        jwk["kid"] = json!(kid);
        let issuer = env::var("POPPY_CLIENT_ID")
            .unwrap_or_else(|_| "https://poppy-harness.invalid/agent.json".into());
        let url = Url::parse(&issuer)?;
        ensure!(url.scheme() == "https", "POPPY_CLIENT_ID must use HTTPS");
        let metadata = json!({"client_id":issuer, "client_name":"Poppy Harness","jwks_uri":url.join("jwks.json")?.as_str(),"redirect_uris":[],"token_endpoint_auth_method":"private_key_jwt"});
        fs::write(
            app_data.join("agent.json"),
            serde_json::to_vec_pretty(&metadata)?,
        )?;
        fs::write(
            app_data.join("jwks.json"),
            serde_json::to_vec_pretty(&json!({"keys":[jwk]}))?,
        )?;
        Ok(Self {
            operator: Operator::Ec(key),
            kid,
            issuer,
            seed,
            label: "Harness test identity".into(),
        })
    }
}

pub struct Session {
    pub sid: String,
    key: SigningKey,
    kid: String,
    delegation: String,
    expires: u64,
}

impl Session {
    pub fn new() -> Self {
        let key = SigningKey::random(&mut OsRng);
        let (_, kid) = public(&key);
        Self {
            sid: id(),
            key,
            kid,
            delegation: String::new(),
            expires: 0,
        }
    }

    pub fn token(
        &mut self,
        identity: &Identity,
        audience: &str,
        method: &str,
        url: &Url,
    ) -> String {
        let time = now();
        if time + 300 >= self.expires {
            self.expires = time + 3600;
            self.delegation = jwt(
                json!({"typ":"poppy-delegation+jwt","alg":identity.operator.algorithm(),"kid":identity.kid}),
                json!({"iss":identity.issuer,"iat":time,"exp":self.expires,"jti":id(),"cnf":{"jwk": public(&self.key).0}}),
                |input| identity.operator.sign(input),
            );
        }
        let mut hash =
            Hmac::<Sha256>::new_from_slice(&identity.seed).expect("HMAC accepts any key length");
        hash.update(audience.as_bytes());
        let sub = B64.encode(hash.finalize().into_bytes());
        let mut target = url.clone();
        target.set_query(None);
        target.set_fragment(None);
        jwt(
            json!({"typ":"poppy-session+jwt","alg":"ES256","kid":self.kid,"poppy_dlg":self.delegation}),
            json!({"iss":identity.issuer,"sub":sub,"sid":self.sid,"aud":audience,"htm":method,"htu":target.as_str(),"iat":time,"jti":id()}),
            |input| {
                let sig: Signature = self.key.sign(input);
                sig.to_bytes().to_vec()
            },
        )
    }
}
