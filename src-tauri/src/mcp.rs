use crate::{
    auth::id,
    wire::{json_response, Wire, MAX_BYTES},
};
use anyhow::{bail, ensure, Context, Result};
use reqwest::{Method, Response};
use serde_json::{json, Value};
use url::Url;

#[derive(Default)]
pub struct Mcp {
    transport_id: Option<String>,
    version: Option<String>,
    tools: Vec<Value>,
}

impl Mcp {
    async fn rpc(
        &mut self,
        url: &Url,
        method: &str,
        params: Value,
        wire: &mut Wire<'_>,
    ) -> Result<Value> {
        let mut body = json!({"jsonrpc":"2.0","method":method,"params":params});
        let id = id();
        let notification = method.starts_with("notifications/");
        if !notification {
            body["id"] = json!(id);
        }
        let mut req = wire
            .request(Method::POST, url)
            .header("Accept", "application/json, text/event-stream")
            .json(&body);
        if let Some(sid) = &self.transport_id {
            req = req.header("Mcp-Session-Id", sid);
        }
        if let Some(version) = &self.version {
            req = req.header("MCP-Protocol-Version", version);
        }
        let r = wire.send(req, method, Some(&body)).await?;
        if !r.status().is_success() {
            if r.status().as_u16() == 404 {
                *self = Self::default();
            }
            return json_response(r).await;
        }
        if notification {
            return Ok(Value::Null);
        }
        if method == "initialize" {
            self.transport_id = r
                .headers()
                .get("mcp-session-id")
                .map(|h| h.to_str().map(str::to_owned))
                .transpose()?;
        }
        let sse = r
            .headers()
            .get("content-type")
            .and_then(|h| h.to_str().ok())
            .is_some_and(|s| s.starts_with("text/event-stream"));
        let reply = if sse {
            read_sse(r, &id).await?
        } else {
            json_response(r).await?
        };
        ensure!(
            reply["id"] == id && reply["jsonrpc"] == "2.0",
            "Mismatched MCP response"
        );
        if let Some(err) = reply.get("error") {
            bail!("MCP {method}: {}", err["message"]);
        }
        reply.get("result").cloned().context("Missing MCP result")
    }

    pub async fn list(&mut self, url: &Url, wire: &mut Wire<'_>) -> Result<Value> {
        if self.version.is_none() {
            self.transport_id = None;
            let result = self.rpc(url,"initialize",json!({"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"poppy-harness","version":env!("CARGO_PKG_VERSION")}}),wire).await?;
            let v = result["protocolVersion"]
                .as_str()
                .context("Missing MCP protocol version")?;
            ensure!(
                matches!(v, "2025-06-18" | "2025-11-25"),
                "Unsupported MCP version {v}"
            );
            self.version = Some(v.into());
            if let Err(err) = self
                .rpc(url, "notifications/initialized", json!({}), wire)
                .await
            {
                *self = Self::default();
                return Err(err);
            }
        }
        let mut tools = Vec::new();
        let mut params = json!({});
        for _ in 0..20 {
            let result = self.rpc(url, "tools/list", params, wire).await?;
            tools.extend(
                result["tools"]
                    .as_array()
                    .context("Invalid MCP tools list")?
                    .iter()
                    .cloned(),
            );
            match result["nextCursor"].as_str().filter(|s| !s.is_empty()) {
                Some(next) => params = json!({"cursor":next}),
                None => {
                    self.tools = tools;
                    return Ok(json!({"tools":self.tools}));
                }
            }
        }
        bail!("MCP tool list exceeded 20 pages")
    }

    pub async fn call(
        &mut self,
        url: &Url,
        name: &str,
        args: &Value,
        wire: &mut Wire<'_>,
    ) -> Result<Value> {
        ensure!(
            self.tools.iter().any(|tool| tool["name"] == name),
            "List this server's tools first and choose an advertised name"
        );
        ensure!(args.is_object(), "MCP arguments must be an object");
        self.rpc(
            url,
            "tools/call",
            json!({"name":name,"arguments":args}),
            wire,
        )
        .await
    }
}

async fn read_sse(mut response: Response, id: &str) -> Result<Value> {
    let mut pending = Vec::new();
    let mut data = Vec::new();
    let mut count = 0;
    while let Some(chunk) = response.chunk().await? {
        count += chunk.len();
        ensure!(count <= MAX_BYTES, "MCP stream exceeds 1 MiB");
        pending.extend_from_slice(&chunk);
        while let Some(end) = pending.iter().position(|b| *b == b'\n') {
            let line: Vec<_> = pending.drain(..=end).collect();
            let line = std::str::from_utf8(&line)?.trim_end_matches(['\r', '\n']);
            if let Some(part) = line.strip_prefix("data:") {
                data.push(part.trim_start().to_owned());
            }
            if line.is_empty() && !data.is_empty() {
                let v: Value = serde_json::from_str(&data.join("\n"))?;
                if v["id"] == id {
                    return Ok(v);
                }
                data.clear();
            }
        }
    }
    bail!("MCP stream ended before its response")
}
