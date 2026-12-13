//! MCP (Model Context Protocol) server surface for ferrite-ctl — and
//! the single operations layer the human CLI drives too.
//!
//! `ferrite-ctl mcp` speaks JSON-RPC over stdio. Each verb is
//! implemented exactly once as an `*_op` method on [`FerriteServer`]
//! that talks to a running `ferrited` over its REST API. Two thin
//! front-ends sit on top of those ops:
//!
//! - the MCP tools (`#[tool]` wrappers below) expose them to any
//!   MCP-enabled client (Claude Desktop / Code, the ferrite-ai sidecar
//!   via the Agent SDK's `mcpServers` config);
//! - the human CLI subcommands in `main.rs` call the same `*_op`
//!   methods directly and print the result.
//!
//! Because both paths funnel through one implementation, the CLI and
//! the MCP surface can't drift — a CLI verb *is* its MCP tool. Schemas
//! and descriptions for the tool args are derived from the request
//! structs via `schemars` (re-exported through `rmcp`).
//!
//! Activity logging: every mutating op stamps `x-ferrite-command`
//! (the verb) and an optional `x-ferrite-note` (the AI's "why") on the
//! request. The daemon's `ai_activity_layer` middleware turns those
//! into `ai::activity` log lines for the UI's transcript panel.
//! Read-only GETs are left untagged so polling doesn't flood the panel.
//!
//! Implementation note: stdin/stdout are reserved for the MCP
//! transport, so every message that isn't a protocol frame must go to
//! stderr (`tracing-subscriber` with `with_writer(stderr)` below). A
//! stray `println!` here corrupts the JSON-RPC stream.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::Result;
use reqwest::Client;
use rmcp::{
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{
        CallToolResult, Content, Implementation, ProtocolVersion, ServerCapabilities, ServerInfo,
    },
    schemars, tool, tool_handler, tool_router,
    transport::stdio,
    ErrorData as McpError, ServerHandler, ServiceExt,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use tracing_subscriber::EnvFilter;

/// Thin HTTP shim around the running `ferrited`. Carries the base URL
/// and an optional default activity note (the CLI's global `--note`,
/// or the note `ferrite-ctl --note … mcp` was launched with). Mutating
/// calls stamp `x-ferrite-command` + `x-ferrite-note`; reads don't.
#[derive(Clone)]
pub(crate) struct Http {
    pub(crate) client: Client,
    pub(crate) base: String,
    /// Applied as `x-ferrite-note` on mutating calls when the per-call
    /// note is `None`. `None` = no default annotation.
    default_note: Option<String>,
    /// `x-ferrite-via`: who is calling — `cli` (a person at a terminal)
    /// or `mcp` (an agent). Lets the UI label analyses and activity.
    via: &'static str,
}

impl Http {
    pub(crate) fn new(client: Client, base: String, default_note: Option<String>) -> Self {
        Self {
            client,
            base,
            default_note,
            via: "cli",
        }
    }

    /// The same shim, marked as driven by an agent over MCP.
    #[must_use]
    pub(crate) fn via_mcp(mut self) -> Self {
        self.via = "mcp";
        self
    }

    /// Read. Never logged to the activity panel (GET is filtered out by
    /// the daemon middleware regardless of headers).
    async fn get(&self, path: &str) -> Result<Value, McpError> {
        let resp = self
            .client
            .get(format!("{}{}", self.base, path))
            .send()
            .await
            .map_err(|e| http_err(&format!("GET {path}"), e.to_string()))?;
        api_response(resp, &format!("GET {path}")).await
    }

    /// Read a binary body (an image): bytes + content type.
    async fn get_bytes(&self, path: &str) -> Result<(Vec<u8>, String), McpError> {
        let ctx = format!("GET {path}");
        let resp = self
            .client
            .get(format!("{}{}", self.base, path))
            .send()
            .await
            .map_err(|e| http_err(&ctx, e.to_string()))?;
        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            return Err(http_err(&ctx, format!("{status}: {body}")));
        }
        let mime = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("application/octet-stream")
            .to_string();
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| http_err(&ctx, format!("read body: {e}")))?;
        Ok((bytes.to_vec(), mime))
    }

    /// Mutating POST, tagged with `cmd` (the verb kebab-id) + an
    /// optional per-call note so the daemon surfaces it under
    /// `ai::activity`.
    async fn post(
        &self,
        path: &str,
        body: Value,
        cmd: &str,
        note: Option<&str>,
    ) -> Result<Value, McpError> {
        let req = self
            .client
            .post(format!("{}{}", self.base, path))
            .json(&body);
        let resp = self
            .activity(req, cmd, note)
            .send()
            .await
            .map_err(|e| http_err(&format!("POST {path}"), e.to_string()))?;
        api_response(resp, &format!("POST {path}")).await
    }

    /// [`Self::post`] with its own timeout — for calls that do work on
    /// the daemon for longer than the default per-request limit.
    async fn post_slow(
        &self,
        path: &str,
        body: Value,
        cmd: &str,
        note: Option<&str>,
        timeout: Duration,
    ) -> Result<Value, McpError> {
        let req = self
            .client
            .post(format!("{}{}", self.base, path))
            .timeout(timeout)
            .json(&body);
        let resp = self
            .activity(req, cmd, note)
            .send()
            .await
            .map_err(|e| http_err(&format!("POST {path}"), e.to_string()))?;
        api_response(resp, &format!("POST {path}")).await
    }

    /// `POST /api/ai/prompt` — start a turn of the in-app AI (CLI only:
    /// an agent prompting the in-app agent is not a tool). `wait` holds
    /// the request until the turn ends.
    pub(crate) async fn ai_prompt(&self, body: Value, wait: bool) -> Result<Value, McpError> {
        let timeout = Duration::from_secs(if wait { 3600 } else { 120 });
        self.post_slow("/api/ai/prompt", body, "ai-prompt", None, timeout)
            .await
    }

    /// Mutating DELETE, tagged like [`Self::post`].
    async fn delete(&self, path: &str, cmd: &str, note: Option<&str>) -> Result<Value, McpError> {
        let req = self.client.delete(format!("{}{}", self.base, path));
        let resp = self
            .activity(req, cmd, note)
            .send()
            .await
            .map_err(|e| http_err(&format!("DELETE {path}"), e.to_string()))?;
        api_response(resp, &format!("DELETE {path}")).await
    }

    /// Mutating PATCH, tagged like [`Self::post`].
    async fn patch(
        &self,
        path: &str,
        body: Value,
        cmd: &str,
        note: Option<&str>,
    ) -> Result<Value, McpError> {
        let req = self
            .client
            .patch(format!("{}{}", self.base, path))
            .json(&body);
        let resp = self
            .activity(req, cmd, note)
            .send()
            .await
            .map_err(|e| http_err(&format!("PATCH {path}"), e.to_string()))?;
        api_response(resp, &format!("PATCH {path}")).await
    }

    /// Attach the activity headers. Header values reject CRLF / non-ASCII
    /// control chars, so a note that won't encode is silently skipped
    /// rather than failing the request.
    fn activity(
        &self,
        req: reqwest::RequestBuilder,
        cmd: &str,
        note: Option<&str>,
    ) -> reqwest::RequestBuilder {
        let mut req = req
            .header("x-ferrite-command", cmd)
            .header("x-ferrite-via", self.via);
        let note = note.or(self.default_note.as_deref());
        if let Some(n) = note {
            if let Ok(v) = reqwest::header::HeaderValue::from_str(n) {
                req = req.header("x-ferrite-note", v);
            }
        }
        req
    }
}

fn http_err(ctx: &str, msg: String) -> McpError {
    McpError::internal_error(format!("{ctx}: {msg}"), None)
}

/// One message off the event plane, as delivered to a `subscribe_records`
/// callback. `seq` is present for store deltas (not for log lines).
pub(crate) struct EventRecord {
    pub retain: bool,
    pub seq: Option<u64>,
    pub value: Value,
}

impl Http {
    /// Host part of `base` (`http://host:port` → `host`), for dialling the
    /// broker on the same machine as the daemon.
    fn host(&self) -> String {
        let s = self.base.split("://").nth(1).unwrap_or(&self.base);
        let s = s.split('/').next().unwrap_or(s);
        // IPv6 literal `[::1]:12001` → keep the brackets' content.
        if let Some(rest) = s.strip_prefix('[') {
            return rest.split(']').next().unwrap_or(rest).to_string();
        }
        s.rsplit_once(':').map_or(s, |(h, _)| h).to_string()
    }

    /// Subscribe to `ferrite/state/<kind>` (and its subtree) on the
    /// daemon's embedded broker and feed every message to `on_record`
    /// until it returns `false` or `timeout` elapses. Returns whether the
    /// timeout hit. The broker's TCP port comes from `GET /api/hello`.
    /// The daemon's MQTT TCP port, from `GET /api/hello`.
    async fn broker_port(&self) -> Result<u16, McpError> {
        let hello = self.get("/api/hello").await?;
        hello
            .pointer("/mqtt/tcp")
            .and_then(Value::as_str)
            .and_then(|a| a.rsplit_once(':').map(|(_, p)| p.to_string()))
            .and_then(|p| p.parse::<u16>().ok())
            .ok_or_else(|| {
                McpError::internal_error(
                    "ferrited has no event plane (started with --no-mqtt?)".to_string(),
                    None,
                )
            })
    }

    /// Publish raw events to `ferrite/ingest/<kind>` (the event plane's
    /// ingest door — the server folds each into the store). QoS 1 and
    /// waits for every ack, so a short-lived CLI process (a hook) can't
    /// exit before delivery.
    pub(crate) async fn publish_ingest(
        &self,
        kind: &str,
        events: &[Value],
    ) -> Result<usize, McpError> {
        use rumqttc::{AsyncClient, Event, MqttOptions, Packet, QoS};
        let port = self.broker_port().await?;
        let id = format!(
            "ferrite-ctl-pub-{}-{}",
            std::process::id(),
            now_ms() % 1_000_000
        );
        let mut opts = MqttOptions::new(id, self.host(), port);
        opts.set_keep_alive(Duration::from_secs(15));
        opts.set_max_packet_size(8 * 1024 * 1024, 8 * 1024 * 1024);
        let (client, mut eventloop) = AsyncClient::new(opts, events.len().max(1) + 4);
        let topic = format!("ferrite/ingest/{}", kind.trim_matches('/'));
        for ev in events {
            client
                .publish(topic.clone(), QoS::AtLeastOnce, false, ev.to_string())
                .await
                .map_err(|e| McpError::internal_error(format!("mqtt publish: {e}"), None))?;
        }
        let mut acked = 0usize;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while acked < events.len() {
            match tokio::time::timeout_at(deadline, eventloop.poll()).await {
                Ok(Ok(Event::Incoming(Packet::PubAck(_)))) => acked += 1,
                Ok(Ok(_)) => {}
                Ok(Err(e)) => {
                    return Err(McpError::internal_error(
                        format!("mqtt {}:{port}: {e}", self.host()),
                        None,
                    ))
                }
                Err(_) => {
                    return Err(McpError::internal_error(
                        format!("mqtt publish: only {acked}/{} acked in 5 s", events.len()),
                        None,
                    ))
                }
            }
        }
        let _ = client.disconnect().await;
        let _ = tokio::time::timeout(Duration::from_millis(200), eventloop.poll()).await;
        Ok(acked)
    }

    pub(crate) async fn subscribe_records(
        &self,
        kind: &str,
        timeout: Duration,
        mut on_record: impl FnMut(EventRecord) -> bool,
    ) -> Result<bool, McpError> {
        use rumqttc::{AsyncClient, Event, MqttOptions, Packet, QoS};
        let port = self.broker_port().await?;
        let host = self.host();
        let id = format!(
            "ferrite-ctl-{}-{}",
            std::process::id(),
            now_ms() % 1_000_000
        );
        let mut opts = MqttOptions::new(id, host, port);
        opts.set_keep_alive(Duration::from_secs(15));
        // rumqttc's 10 kB default refuses a job record carrying its
        // window's live decodes (a trunk capture's ran 13 kB).
        opts.set_max_packet_size(8 * 1024 * 1024, 8 * 1024 * 1024);
        let (client, mut eventloop) = AsyncClient::new(opts, 64);
        let kind = kind.trim_matches('/');
        let topic = format!("ferrite/state/{kind}");
        let deadline = tokio::time::Instant::now() + timeout;
        let mut subscribed = false;
        // Store seqs are unique per record across every kind. A keyed
        // upsert is published on both `<kind>` and `<kind>/<key>` (and a
        // broker may double-forward a retained publish on a new topic),
        // so dedup by seq — bounded, oldest evicted.
        let mut seen: std::collections::VecDeque<u64> = std::collections::VecDeque::new();
        loop {
            let ev = match tokio::time::timeout_at(deadline, eventloop.poll()).await {
                Ok(Ok(ev)) => ev,
                Ok(Err(e)) => {
                    return Err(McpError::internal_error(
                        format!("mqtt {}:{port}: {e}", self.host()),
                        None,
                    ))
                }
                Err(_) => return Ok(true),
            };
            match ev {
                Event::Incoming(Packet::ConnAck(_)) if !subscribed => {
                    subscribed = true;
                    client
                        // `<topic>/#` also matches `<topic>` itself (MQTT
                        // 3.1.1 §4.7.1.2); subscribing to both would deliver
                        // every record twice.
                        .subscribe(format!("{topic}/#"), QoS::AtMostOnce)
                        .await
                        .map_err(|e| {
                            McpError::internal_error(format!("mqtt subscribe: {e}"), None)
                        })?;
                }
                Event::Incoming(Packet::Publish(p)) => {
                    if p.payload.is_empty() {
                        continue; // a cleared retained entity
                    }
                    let value: Value = match serde_json::from_slice(&p.payload) {
                        Ok(v) => v,
                        Err(_) => Value::String(String::from_utf8_lossy(&p.payload).into_owned()),
                    };
                    let seq = value.get("seq").and_then(Value::as_u64);
                    if let Some(s) = seq {
                        if seen.contains(&s) {
                            continue;
                        }
                        seen.push_back(s);
                        if seen.len() > 4096 {
                            seen.pop_front();
                        }
                    }
                    let rec = EventRecord {
                        retain: p.retain,
                        seq,
                        value,
                    };
                    if !on_record(rec) {
                        let _ = client.disconnect().await;
                        return Ok(false);
                    }
                }
                _ => {}
            }
        }
    }
}

async fn api_response(resp: reqwest::Response, ctx: &str) -> Result<Value, McpError> {
    let status = resp.status();
    let text = resp
        .text()
        .await
        .map_err(|e| http_err(ctx, format!("read body: {e}")))?;
    if !status.is_success() {
        // Lead with the server's typed code + message so an agent can
        // branch on it (e.g. `RADIO_UNREACHABLE`) instead of parsing a
        // raw driver string; fall back to the raw body.
        let typed = serde_json::from_str::<Value>(&text).ok().and_then(|v| {
            let e = v.get("error")?;
            Some(format!(
                "{}: {}",
                e.get("code")?.as_str()?,
                e.get("message")?.as_str()?
            ))
        });
        return Err(http_err(
            ctx,
            typed.unwrap_or_else(|| format!("{status}: {text}")),
        ));
    }
    if text.is_empty() {
        return Ok(Value::Null);
    }
    serde_json::from_str(&text).map_err(|e| http_err(ctx, format!("parse JSON: {e}")))
}

fn ok_json(value: &Value) -> Result<CallToolResult, McpError> {
    let s = serde_json::to_string(value)
        .map_err(|e| McpError::internal_error(format!("serialize: {e}"), None))?;
    Ok(CallToolResult::success(vec![Content::text(s)]))
}

/// Percent-encode a query-string value (RFC 3986 unreserved kept).
fn urlencode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// [`ok_json`] plus an inline image — the agent sees the picture, and
/// the operator sees it on the tool's card in the AI tab.
fn ok_json_image(value: &Value, bytes: &[u8], mime: &str) -> Result<CallToolResult, McpError> {
    use base64::Engine as _;
    let s = serde_json::to_string(value)
        .map_err(|e| McpError::internal_error(format!("serialize: {e}"), None))?;
    let data = base64::engine::general_purpose::STANDARD.encode(bytes);
    Ok(CallToolResult::success(vec![
        Content::text(s),
        Content::image(data, mime.to_string()),
    ]))
}

/// The store's single-current slot key for `Replace`/`Merge` kinds —
/// matches `decoder_store::REPLACE_KEY` server-side.
const STORE_REPLACE_KEY: &str = "current";

/// Slice a single-current kind's payload out of a `GET /api/state`
/// snapshot (`kinds.<kind>.current.current.data`), or `Null` when the
/// kind has produced nothing.
fn store_current(snapshot: &Value, kind: &str) -> Value {
    snapshot
        .get("kinds")
        .and_then(|k| k.get(kind))
        .and_then(|k| k.get("current"))
        .and_then(|c| c.get(STORE_REPLACE_KEY))
        .and_then(|r| r.get("data"))
        .cloned()
        .unwrap_or(Value::Null)
}

// ─── tool request schemas ───────────────────────────────────────────────

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SelectDeviceArgs {
    /// Soapy device-args string identifying which SDR to bind to,
    /// e.g. `driver=rtlsdr,serial=00000001` or
    /// `driver=hackrf,serial=0000000000000000b74865dc2b4f1bd7`.
    /// Use `list_devices` to see what's enumerable.
    pub args: String,
    /// Optional "why" note surfaced in the UI's activity transcript.
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct LoadPresetArgs {
    /// Preset basename — matches `flowgraphs/<name>.json` on the
    /// daemon (e.g. `wbfm`, `nwr`, `adsb`, `rtl433-433`). Use
    /// `list_presets` to enumerate.
    pub name: String,
    /// Optional "why" note surfaced in the UI's activity transcript.
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct TuneArgs {
    /// Listen frequency in Hz (the operator-visible tune target). For
    /// zero-IF radios the server places the source LO off-target per
    /// the per-driver dodge ratio and pulls this freq back through
    /// the channelizer — see D29 in docs/09-decisions.md. Omit when
    /// giving `carrier_hz`.
    #[serde(default)]
    pub freq_hz: Option<f64>,
    /// Put this RF carrier on an audio tone instead of naming the dial:
    /// the daemon sets dial = carrier − tone (USB) / + tone (LSB) from
    /// the preset's SSB demod. Use for CW and digital modes — e.g. a CW
    /// carrier found with `spectrum` → `tune(carrier_hz=…)` lands it on
    /// the CW decoder's `rx_freq_hz`.
    #[serde(default)]
    pub carrier_hz: Option<f64>,
    /// Tone for `carrier_hz`, Hz. Omit to use the running decoder's own
    /// `rx_freq_hz` (CwDemod / fldigi blocks).
    #[serde(default)]
    pub tone_hz: Option<f64>,
    /// Optional sample-rate floor in Hz. When given and larger than
    /// the current source rate, the source rate is raised (the driver
    /// clamps to its rate ladder).
    #[serde(default)]
    pub span_hz: Option<f64>,
    /// DC-spike dodge ratio (fraction of the channelizer's
    /// `output_rate_hz`). **Omit it** — the daemon fills the per-driver
    /// default keyed on the bound SDR (HackRF / SDRplay 0.7, DC-tracking
    /// drivers 0), so you don't carry the table. Pass a value only to
    /// override: `0` forces no dodge; a non-zero override **must exceed
    /// 0.5**, or the spike sits inside the demodulated passband.
    #[serde(default)]
    pub offset_ratio: Option<f64>,
    /// Optional manual gain, dB (higher = louder on every driver).
    /// Applied to the source after the dodge-aware tune, folding
    /// `agc=false` in atomically so the manual value actually lands.
    /// Omit to leave gain / AGC untouched.
    #[serde(default)]
    pub gain_db: Option<f64>,
    /// Optional analog filter bandwidth, Hz. Omit to leave it alone (or
    /// to let an accompanying `sample_rate_hz` change auto-derive it
    /// from the per-driver ladder).
    #[serde(default)]
    pub bandwidth_hz: Option<f64>,
    /// Optional source sample rate, Hz. Distinct from `span_hz`: this
    /// sets the rate directly on the source. When set without
    /// `bandwidth_hz`, the bandwidth is auto-derived from the driver's
    /// rate→BW ladder so the IF filter tracks the new rate.
    #[serde(default)]
    pub sample_rate_hz: Option<f64>,
    /// Stay-in-span retune (opt-in). When the target is already inside the
    /// current digitised span, retune the channelizer only and leave the LO
    /// and graph in place — no source restart, so a node-side worker (e.g.
    /// whisper) doesn't reload and a wideband survey's centre stays fixed
    /// while you hop stations. Falls back to a normal LO-moving tune if the
    /// target is outside the span. Ideal for the `signals` → hop → listen loop.
    #[serde(default)]
    pub keep_lo: bool,
    /// The spectrum analyzer owns the radio while it runs: a tune then
    /// answers 409 RADIO_BUSY unless `force`, which leaves the analyzer
    /// (restoring the receiver preset) and tunes.
    #[serde(default)]
    pub force: bool,
    /// Optional "why" note surfaced in the UI's activity transcript.
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct BlockParamsArgs {
    /// Block id in the composed flowgraph (e.g. `src`, `chan`,
    /// `demod`, `audio_nr`). `list_blocks` (via `status` →
    /// `pipeline.blocks` or `GET /api/pipeline/blocks`) enumerates.
    pub block: String,
    /// JSON object of `{ param_key: new_value }` to PATCH onto the
    /// block. Live-tunable keys hot-apply; others rebuild the block.
    pub params: Value,
    /// Optional "why" note surfaced in the UI's activity transcript.
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct TranscribeArgs {
    /// `true` enables the VoiceTranscribe tap; `false` disables it.
    /// The pipeline rebuilds to splice the tap in/out.
    pub enabled: bool,
    /// Where transcription runs. `"node"` is **headless**: it sets the
    /// profile's audio split to `server`, pulling the whole audio chain
    /// (demod → resample → NR → transcribe) into `ferrited` so whisper.cpp
    /// runs with no browser — read results with `decodes(kind="transcribe")`
    /// or `await_events(kind="transcribe")`. `"browser"` sets the split to `browser`
    /// (in-browser whisper, needs a UI tab). Omit to leave the current
    /// split unchanged.
    #[serde(default)]
    pub placement: Option<String>,
    /// Optional "why" note surfaced in the UI's activity transcript.
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
pub struct ReferenceImageArgs {
    /// Preset name (`cw`, `ft8`, `pager`, … — see `list_presets`).
    pub preset: String,
}

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
pub struct DecodedImageArgs {
    /// Picture id (the `id` of a `kind=image` record). Omit for the newest.
    #[serde(default)]
    pub id: Option<String>,
    /// Only this mode (`wefax`, …) when picking the newest.
    #[serde(default)]
    pub mode: Option<String>,
}

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
pub struct SigwikiIdentifyArgs {
    /// The signal's frequency, Hz (a `spectrum` peak's `freq_hz`).
    pub freq_hz: f64,
    /// Its occupied bandwidth, Hz (`spectrum`'s `width_hz`, or read off
    /// a `spectrogram`).
    #[serde(default)]
    pub bandwidth_hz: Option<f64>,
    /// How it's received: `CW`, `USB`, `LSB`, `AM`, `NFM`, `WFM`, …
    /// (`keyed:true` from `spectrum` → `CW`).
    #[serde(default)]
    pub mode: Option<String>,
    /// What you saw: `OOK` (keyed carrier), `FSK`, `MFSK`, `PSK`,
    /// `AFSK`, `FM`, `OFDM`, `chirp`, `pulse`, …
    #[serde(default)]
    pub modulation: Option<String>,
    /// Candidates to return (default 10).
    #[serde(default)]
    pub limit: Option<usize>,
}

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
pub struct SigwikiSearchArgs {
    /// Words that must all appear (title, description, mode, modulation,
    /// location, categories): `olivia`, `russian radar`, `pager`.
    pub query: String,
    #[serde(default)]
    pub limit: Option<usize>,
}

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
pub struct SigwikiPageArgs {
    /// Signal page title (from `sigwiki_identify` / `sigwiki_search`).
    pub title: String,
}

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
pub struct SpotMapArgs {
    /// `ft8` (default), `ft4` or `wspr`.
    #[serde(default)]
    pub kind: Option<String>,
    /// How far back, minutes (default 30).
    #[serde(default)]
    pub minutes: Option<f64>,
    /// The receive station's Maidenhead grid (default: the station
    /// profile's `grid`, see `station`). Gives distances + bearings.
    #[serde(default)]
    pub rx_grid: Option<String>,
}

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
pub struct LogsArgs {
    /// Tracing-target prefix (default `decoder`; `ferrited` for the
    /// daemon itself, `decoder::ft8`, `driver`, …; `""` for everything).
    #[serde(default)]
    pub category: Option<String>,
    /// Only entries after this unix-ms watermark (pass back `now`).
    #[serde(default)]
    pub since_ms: Option<u64>,
    /// Only the last N seconds.
    #[serde(default)]
    pub lookback_secs: Option<f64>,
    /// Keep the newest N (after the level filter).
    #[serde(default)]
    pub limit: Option<usize>,
    /// Lowest level to keep: `ERROR`, `WARN`, `INFO` (default: all).
    #[serde(default)]
    pub min_level: Option<String>,
}

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
pub struct RecentDecodesArgs {
    /// Tracing-target prefix to filter on. Defaults to `decoder`
    /// (everything decoder-side). Examples: `decoder::rtl_433`,
    /// `decoder::pocsag`, `decoder::transcribe`, `decoder::ft8`.
    #[serde(default)]
    pub category: Option<String>,
    /// **Incremental polling cursor.** Return only entries strictly after
    /// this unix-ms watermark. Pass back the previous response's `now`
    /// field (which advances even through quiet stretches) to get exactly
    /// "what's new since I last looked" — no re-reading the whole buffer.
    /// Wins over `lookback_secs` when both are set.
    #[serde(default)]
    pub since_ms: Option<u64>,
    /// Relative window: only entries from the last N seconds. Convenient
    /// for a one-shot "what landed recently?"; for repeated polling prefer
    /// `since_ms`. Default (with no `since_ms`) is "all retained".
    #[serde(default)]
    pub lookback_secs: Option<f64>,
    /// `tail` — keep only the newest `limit` entries (0 / unset = no cap).
    /// Applied after the time filter, so `limit: 5` is "the last 5 lines".
    #[serde(default)]
    pub limit: Option<usize>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SetFlowgraphArgs {
    /// A complete flowgraph document (the shape `get_flowgraph` returns:
    /// `{name, blocks:{id:{type, params}}, wires:[[from, to]], …}`). The
    /// daemon validates it (port types, wiring) before swapping it in.
    pub doc: Value,
    /// Optional "why" note for the activity transcript.
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SwapBlockArgs {
    /// Block id in the running preset (e.g. `morse`, `demod`).
    pub block: String,
    /// New block type (see `list_block_types`). Its port names must
    /// match the old block's wiring or the daemon rejects the doc.
    #[serde(rename = "type")]
    pub type_name: String,
    /// Params for the new block (replaces the old block's params).
    #[serde(default)]
    pub params: Option<Map<String, Value>>,
    /// Optional "why" note for the activity transcript.
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SavePresetArgs {
    /// Name to save under (`[A-Za-z0-9_-]+`; can't be a shipped preset's).
    pub name: String,
    /// Label shown in the preset list (default: the current one + "(saved)").
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    /// Replace an existing saved preset of that name.
    #[serde(default)]
    pub overwrite: bool,
}

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
pub struct SnapshotArgs {
    /// Seconds of IQ to record (default 3, 0.5–15).
    #[serde(default)]
    pub secs: Option<f64>,
}

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
pub struct SpectrogramArgs {
    /// Analyse this kept snapshot (from `snapshot`); omit to take a fresh one.
    #[serde(default)]
    pub snapshot: Option<String>,
    /// Seconds for a fresh snapshot (default 3).
    #[serde(default)]
    pub secs: Option<f64>,
    pub lo_hz: f64,
    pub hi_hz: f64,
    /// Hz per column (default 10).
    #[serde(default)]
    pub res_hz: Option<f64>,
    /// ms per row (default 20).
    #[serde(default)]
    pub step_ms: Option<f64>,
}

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
pub struct EnvelopeArgs {
    #[serde(default)]
    pub snapshot: Option<String>,
    #[serde(default)]
    pub secs: Option<f64>,
    /// Signal frequency, Hz.
    pub freq_hz: f64,
    /// Bandwidth around it (default 200 Hz).
    #[serde(default)]
    pub bw_hz: Option<f64>,
    /// Integration window, ms (default 10).
    #[serde(default)]
    pub window_ms: Option<f64>,
}

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
pub struct SpectrumArgs {
    /// Analyse this kept snapshot (from `snapshot`); omit to take a fresh one.
    #[serde(default)]
    pub snapshot: Option<String>,
    /// Range start, Hz (≤ 400 kHz wide, inside the radio's current span).
    pub lo_hz: f64,
    /// Range end, Hz.
    pub hi_hz: f64,
    /// Seconds of IQ to analyse (default 3, 0.5–15). Longer catches more
    /// of an intermittent signal — a beacon slot, a QSO's overs.
    #[serde(default)]
    pub secs: Option<f64>,
    /// Target resolution, Hz/bin (default 10).
    #[serde(default)]
    pub res_hz: Option<f64>,
    /// Peaks to return, strongest first (default 25).
    #[serde(default)]
    pub max_peaks: Option<usize>,
    /// Points in the max-hold profile (default 120; 0 = none).
    #[serde(default)]
    pub profile_points: Option<usize>,
    /// Optional "why" note for the activity transcript.
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
pub struct SweepArgs {
    /// Range start, Hz. Omit to keep the analyzer's current range.
    #[serde(default)]
    pub lo_hz: Option<f64>,
    /// Range end, Hz. Any width — the radio steps ~7.6 MHz at a time
    /// (~55 ms/step: 88–108 MHz ≈ 0.2 s/pass, 30–300 MHz ≈ 2 s,
    /// 1–2000 MHz ≈ 15 s).
    #[serde(default)]
    pub hi_hz: Option<f64>,
    /// Resolution (bin spacing), Hz (default 2500).
    #[serde(default)]
    pub rbw_hz: Option<f64>,
    /// FFT frames averaged per step (default 16).
    #[serde(default)]
    pub averages: Option<u32>,
    /// Fresh passes to fold, 1–20 (default 1). More passes = max-hold
    /// catches bursts, and `duty` / `bursty` become meaningful.
    #[serde(default)]
    pub passes: Option<u32>,
    /// dB over the local floor for a bin to count as signal (default 10).
    #[serde(default)]
    pub threshold_db: Option<f32>,
    /// Peaks to return, strongest first (default 20).
    #[serde(default)]
    pub max_peaks: Option<usize>,
    /// Points in the max-hold profile (default 64; 0 = none).
    #[serde(default)]
    pub profile_points: Option<usize>,
    /// Antenna for the whole sweep (default: the station profile's per
    /// band, see `station`).
    #[serde(default)]
    pub antenna: Option<String>,
    /// Gain dial for the whole sweep, dB (default: the station profile's
    /// per band; a sweep is always AGC-off).
    #[serde(default)]
    pub gain_db: Option<f64>,
    /// `false` = ignore the station profile's band table (use the radio's
    /// current antenna / gain except where overridden). Default true.
    #[serde(default)]
    pub station: Option<bool>,
    /// Take the radio from a running receiver (409 RADIO_BUSY otherwise).
    #[serde(default)]
    pub force: bool,
    /// Put the receiver preset back afterwards.
    #[serde(default)]
    pub restore: bool,
    /// Give up after this many seconds (default 120).
    #[serde(default)]
    pub timeout_s: Option<f64>,
    /// Optional "why" note for the activity transcript.
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
pub struct EmittersArgs {
    /// `new` (not yet identified), `identified`, `ignored`, or `all`.
    /// Default: everything except ignored.
    #[serde(default)]
    pub status: Option<String>,
    /// Only emitters at or above this frequency, Hz.
    #[serde(default)]
    pub lo_hz: Option<f64>,
    /// Only emitters at or below this frequency, Hz.
    #[serde(default)]
    pub hi_hz: Option<f64>,
    /// Only emitters seen since this Unix time, ms.
    #[serde(default)]
    pub since_ms: Option<u64>,
    /// `level` (strongest first, default), `freq`, `recent`, `new`.
    #[serde(default)]
    pub sort: Option<String>,
    /// Max rows (default 50).
    #[serde(default)]
    pub limit: Option<usize>,
    /// Hide unlabelled emitters whose best SNR is below this, dB
    /// (default: the station's cutoff from `emitter_settings`).
    #[serde(default)]
    pub min_snr_db: Option<f32>,
    /// Also list tentative emitters (seen once, unlabelled — mostly noise
    /// peaks that expire unless seen again). Default false.
    #[serde(default)]
    pub tentative: bool,
}

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
pub struct InspectArgs {
    /// Emitter number (`id` from `emitters`) — its frequency and width.
    #[serde(default)]
    pub emitter_id: Option<u64>,
    /// Or a frequency, Hz.
    #[serde(default)]
    pub freq_hz: Option<f64>,
    /// Expected width, Hz (default: the emitter's; unknown → 25 kHz span).
    #[serde(default)]
    pub width_hz: Option<f64>,
    /// Seconds of IQ to record (default 3, 1–15). Longer for slow
    /// beacons / bursts.
    #[serde(default)]
    pub secs: Option<f64>,
    /// Measure an existing snapshot (`snapshot` id) instead of tuning.
    #[serde(default)]
    pub snapshot: Option<String>,
    /// Try up to three HF candidates offline on the same IQ. Results are unverified.
    #[serde(default)]
    pub try_decode: bool,
    /// Take the radio from the spectrum analyzer.
    #[serde(default)]
    pub force: bool,
    /// Give it back to the analyzer (same sweep range) afterwards.
    #[serde(default)]
    pub restore: bool,
    /// Optional "why" note for the activity transcript.
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
pub struct EmitterSettingsArgs {
    /// SNR cutoff, dB: detections below it found no emitter, and
    /// unlabelled emitters whose best SNR is below it are hidden.
    #[serde(default)]
    pub min_snr_db: Option<f32>,
    /// Drop an unlabelled emitter seen only once after this long, ms.
    #[serde(default)]
    pub tentative_ttl_ms: Option<u64>,
    /// Drop an unlabelled emitter not seen for this long, ms.
    #[serde(default)]
    pub forget_after_ms: Option<u64>,
    /// Prune now: delete unlabelled emitters below the cutoff, stale
    /// tentative ones, and forgotten ones (labelled / ignored are kept).
    #[serde(default)]
    pub prune: bool,
}

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
pub struct DecodeArgs {
    /// Decoder preset slug (`dsd-fme`, `dmr`, `rtl433-433`, `pager`,
    /// `adsb`, `ft8-ft8`, `wspr`, `cw`, `rtty-45-170`, …).
    pub preset: String,
    /// A kept snapshot id (`snap-…` from `snapshot` / `inspect`).
    #[serde(default)]
    pub snapshot: Option<String>,
    /// Or a `.cf32` capture path (its sidecar `.json` gives rate and
    /// centre) under the captures dir, `tests/modes/` or
    /// /tmp/ferrite-captures — what `start_capture_iq` writes.
    #[serde(default)]
    pub path: Option<String>,
    /// Channel to decode, Hz (default: the recording's centre).
    #[serde(default)]
    pub freq_hz: Option<f64>,
    /// Playback speed × real time (default 4).
    #[serde(default)]
    pub speed: Option<f64>,
    /// Replace private message bodies (pager) with `<redacted N chars>`.
    #[serde(default)]
    pub redact: bool,
    /// Also transcribe the audio (node-side sherpa): `transcribe`
    /// records come back with the decodes — how a voice channel (am,
    /// nbfm, usb, lsb, nwr) is proven from a capture.
    #[serde(default)]
    pub transcribe: bool,
}

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
pub struct ListenArgs {
    /// Frequency to listen at, Hz (the dial, as `tune`). Omit (0) when
    /// giving `carrier_hz`.
    #[serde(default)]
    pub freq_hz: f64,
    /// Or the signal's RF centre, Hz: the dial is derived so it lands on
    /// the preset decoder's `rx_freq_hz` (1500 Hz for the fldigi data
    /// modes, the tone for CW). Use this for RTTY / PSK / Olivia / MT63 /
    /// … — a signal you only know the RF frequency of.
    #[serde(default)]
    pub carrier_hz: Option<f64>,
    /// Preset slug (`nbfm`, `ft8-ft8`, `dsd-fme`, `rtl433-433`, …; see
    /// `list_presets`). Omit to keep the running receiver preset.
    #[serde(default)]
    pub preset: Option<String>,
    /// Antenna override (default: the station profile's row for the
    /// frequency).
    #[serde(default)]
    pub antenna: Option<String>,
    /// Gain dial override, dB (implies AGC off unless `agc` is given).
    #[serde(default)]
    pub gain_db: Option<f64>,
    #[serde(default)]
    pub agc: Option<bool>,
    /// `false` = don't apply the station profile's row.
    #[serde(default)]
    pub station: Option<bool>,
    /// Listen this long after tuning, then report decodes + decoder
    /// health + a verdict (default 0 = return once tuned; max 300).
    #[serde(default)]
    pub secs: Option<f64>,
    /// Leave the spectrum analyzer if it holds the radio.
    #[serde(default)]
    pub force: bool,
    /// Replace private message bodies (pager) with `<redacted N chars>`.
    #[serde(default)]
    pub redact: bool,
    /// Record the channel IQ (`.cf32` + sidecar) for exactly the listen
    /// window — the reply's decodes are then that capture's live proof
    /// (`decode` it later to check replay = live). E.g.
    /// `tests/modes/<slug>/capture.cf32`.
    #[serde(default)]
    pub capture_out: Option<String>,
    /// Stop early once this many decodes arrived (`secs` is the
    /// ceiling) — bursty channels: APRS, pagers, rtl_433.
    #[serde(default)]
    pub until: Option<u64>,
    /// Optional "why" note for the activity transcript.
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
pub struct TrunkArgs {
    /// `start` (enter trunk following — the `trunk-p25` preset, as the
    /// catalog loads it), `status` (default: the system picture) or
    /// `stop` (leave, restore the receiver).
    #[serde(default)]
    pub action: Option<String>,
    /// `start`: override the control channel, Hz (default: the preset's —
    /// SVRCS site 2, 774.20625 MHz).
    #[serde(default)]
    pub cc_hz: Option<f64>,
    /// `start`: override the window centre (the LO), Hz — voice channels
    /// must fall within ±3.8 MHz (default: the preset's, 772 MHz).
    #[serde(default)]
    pub center_hz: Option<f64>,
    /// `start`: front-end overrides (default: the station row for the
    /// window centre).
    #[serde(default)]
    pub antenna: Option<String>,
    #[serde(default)]
    pub gain_db: Option<f64>,
    /// `start`: follow voice on clear grants (default true).
    #[serde(default)]
    pub voice: Option<bool>,
    /// `start`: voice carriers followed at once (default 4).
    #[serde(default)]
    pub max_carriers: Option<usize>,
    /// `start`: take the radio from a running receiver / the analyzer.
    #[serde(default)]
    pub force: bool,
    /// `start`: follow a site from the trunked-system directory by name
    /// (substring, e.g. `"loma prieta"`) — its control channels and a
    /// window over its voice channels — instead of `cc_hz`.
    #[serde(default)]
    pub site: Option<String>,
    /// `start`: the directory system (RadioReference sid) when `site`
    /// matches in several.
    #[serde(default)]
    pub system: Option<String>,
    /// Optional "why" note for the activity transcript.
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
pub struct StationArgs {
    /// Set the receiver's Maidenhead grid (`CM87`); `""` clears it.
    #[serde(default)]
    pub grid: Option<String>,
    /// Set the station callsign; `""` clears it.
    #[serde(default)]
    pub callsign: Option<String>,
    /// Replace the per-band front-end table: `[{lo_hz, hi_hz, label?,
    /// antenna?, gain_db?, agc?}]`. The narrowest row containing a
    /// frequency wins; `gain_db` without `agc` means AGC off.
    #[serde(default)]
    pub bands: Option<Value>,
    /// Instead: which front-end row applies at this frequency, Hz.
    #[serde(default)]
    pub at_hz: Option<f64>,
}

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
pub struct LabelEmitterArgs {
    /// Emitter number (`id` from `emitters`).
    pub id: u64,
    /// What it is, e.g. "NOAA Weather Radio KEC49", "APRS digipeater",
    /// "local switching-supply spur". Empty clears the label.
    #[serde(default)]
    pub label: Option<String>,
    /// `identified` (set automatically with a label), `ignored` (spur /
    /// not interesting — hidden from lists), or `new`.
    #[serde(default)]
    pub status: Option<String>,
    /// 0–1: how sure you are.
    #[serde(default)]
    pub confidence: Option<f32>,
    /// What you based it on — decodes heard, measurements (width, keying,
    /// baud), sigwiki matches, band plan. Free-form JSON.
    #[serde(default)]
    pub evidence: Option<Value>,
    #[serde(default)]
    pub notes: Option<String>,
}

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
pub struct SignalsArgs {
    /// Freshness gate (ms). The watchlist is reported empty if the
    /// `SignalList` block hasn't emitted within this window — i.e. the
    /// preset has no detector or detection stalled. Default 2000. Set `0`
    /// to disable the gate and return the last retained emission at any
    /// age (useful right after stopping the pipeline).
    #[serde(default)]
    pub max_age_ms: Option<u64>,
}

#[derive(Default, Debug, Deserialize, schemars::JsonSchema)]
pub struct DecodesArgs {
    /// Decoder kind to fetch — `aprs`, `adsb`, `ais`, `ft8`, `wspr`,
    /// `pager`, `transcribe`, `signals`, `rds`, … Omit for the whole
    /// store (every kind at once).
    #[serde(default)]
    pub kind: Option<String>,
    /// With `kind`: return only the newest N `recent` records (default
    /// 100; 0 = all). The reply says `total` and `truncated`.
    #[serde(default)]
    pub limit: Option<usize>,
    /// With `kind`: only records folded at or after this Unix time (ms).
    #[serde(default)]
    pub since_ms: Option<u64>,
    /// With `kind`: only records with a `seq` above this (the last one
    /// you saw).
    #[serde(default)]
    pub since_seq: Option<u64>,
    /// Inclusive upper bound on recent records. Pair with listen's since_seq.
    #[serde(default)]
    pub through_seq: Option<u64>,
    /// With `kind`: only records whose JSON contains this text
    /// (case-insensitive) — `"engine 34"`, `"SJFD"`, `"veterans"`.
    #[serde(default)]
    pub query: Option<String>,
}

/// Narrow a kind's `recent` log to what `args` asks for (newest last),
/// noting `total` / `returned` / `truncated` beside it.
fn filter_recent(kind: &mut Value, args: &DecodesArgs) {
    let Some(recent) = kind.get_mut("recent").and_then(Value::as_array_mut) else {
        return;
    };
    let total = recent.len();
    let q = args
        .query
        .as_deref()
        .map(str::to_lowercase)
        .filter(|q| !q.is_empty());
    recent.retain(|r| {
        args.since_ms
            .is_none_or(|t| r["at_ms"].as_u64().is_some_and(|a| a >= t))
            && args
                .since_seq
                .is_none_or(|s| r["seq"].as_u64().is_some_and(|x| x > s))
            && args
                .through_seq
                .is_none_or(|s| r["seq"].as_u64().is_some_and(|x| x <= s))
            && q.as_ref()
                .is_none_or(|q| r["data"].to_string().to_lowercase().contains(q))
    });
    let matched = recent.len();
    let limit = args.limit.unwrap_or(DECODES_DEFAULT_LIMIT);
    if limit > 0 && matched > limit {
        recent.drain(..matched - limit);
    }
    let returned = recent.len();
    if let Some(o) = kind.as_object_mut() {
        o.insert("total".into(), json!(total));
        o.insert("matched".into(), json!(matched));
        o.insert("returned".into(), json!(returned));
        o.insert("truncated".into(), json!(returned < matched));
    }
}

/// `listen_foreign` arguments.
#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
pub struct ListenForeignArgs {
    /// Seconds of the current station to record (default 45, max 120).
    #[serde(default)]
    pub secs: Option<f64>,
    /// Proceed even if it would tear down an active transcription.
    #[serde(default)]
    pub force: bool,
    #[serde(default)]
    pub note: Option<String>,
}

/// `transcripts` arguments — the on-disk transcript log.
#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
pub struct TranscriptsArgs {
    /// `trunk_text` (per-call trunk transcripts, default) or `transcribe`
    /// (live voice transcripts).
    #[serde(default)]
    pub kind: Option<String>,
    /// Window start, Unix ms (default: 24 h before `until_ms`).
    #[serde(default)]
    pub since_ms: Option<u64>,
    /// Window end, Unix ms (default: now).
    #[serde(default)]
    pub until_ms: Option<u64>,
    /// Case-insensitive text to match in the record (`"veterans"`,
    /// `"SJFD Dispatch"`, `"engine 34"`).
    #[serde(default)]
    pub query: Option<String>,
    /// Newest N lines (default 200; 0 = all in the window).
    #[serde(default)]
    pub limit: Option<usize>,
}

/// Percent-encode a query-string value.
fn qs(v: &str) -> String {
    v.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// Records kept by `decodes` when no `limit` is given.
const DECODES_DEFAULT_LIMIT: usize = 100;

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct AwaitArgs {
    /// What to wait for, as a store kind or topic subtree under
    /// `ferrite/state/`: `adsb`, `aprs`, `pager`, `ft8`, `transcribe`,
    /// `signals`, `graph`, `activity`, `jobs`, `log/decoder` (every
    /// decoder log line), `log/decoder/pocsag`, … Keyed kinds also
    /// deliver their per-entity topics.
    pub kind: String,
    /// Return as soon as this many records have arrived (default 1).
    #[serde(default)]
    pub max: Option<usize>,
    /// Give up after this many seconds (default 30, max 300). A timeout is
    /// not an error: the response says `timed_out: true` with whatever
    /// arrived.
    #[serde(default)]
    pub timeout_s: Option<f64>,
    /// Only records with a store `seq` strictly greater than this — pass
    /// the last `seq` you saw to skip anything you already have.
    #[serde(default)]
    pub since_seq: Option<u64>,
    /// Also return the retained record (replace kinds: the current value;
    /// keyed kinds: every live entity) before waiting for new ones.
    /// Default false: only what arrives *after* you subscribe.
    #[serde(default)]
    pub include_retained: Option<bool>,
    /// Only records whose `data` matches every field here: a
    /// scalar must be equal, an array means "any of". E.g. wait for a
    /// capture to finish: `kind: "jobs/cap-3", include_retained: true,
    /// filter: {"status": ["done", "failed", "interrupted"]}`; or only
    /// APRS from one station: `kind: "aprs", filter: {"call": "WR6ABD"}`.
    #[serde(default)]
    pub filter: Option<serde_json::Map<String, Value>>,
}

/// One event-plane message as `await` hands it out: the store record's
/// fields at the top (`kind, seq, at_ms, data, ctx?, key?`), plus `op`
/// (`add` / `upsert` / `expire` / `reset`) and `retained` — instead of
/// the wire's `{topic, record: {kind, op, record: {…, data}}}` nesting.
#[must_use]
pub fn flatten_record(value: &Value, retained: bool) -> Value {
    // Log lines (`{target, level, message, at_ms}`) and other bare
    // payloads have no wrapper to lift.
    let mut out = match value.get("record").and_then(Value::as_object) {
        Some(r) => r.clone(),
        None => value.as_object().cloned().unwrap_or_default(),
    };
    for k in ["kind", "op", "key"] {
        if let Some(v) = value.get(k) {
            out.entry(k.to_string()).or_insert_with(|| v.clone());
        }
    }
    for k in ["seq", "epoch"] {
        if let Some(v) = value.get(k) {
            out.entry(k.to_string()).or_insert_with(|| v.clone());
        }
    }
    out.insert("retained".into(), Value::Bool(retained));
    Value::Object(out)
}

/// Does this event-plane payload's `record.data` (the wire shape, before
/// [`flatten_record`]) satisfy `filter`?
/// Records without data (resets, expiries) never match a non-empty one.
#[must_use]
pub fn record_matches(value: &Value, filter: &serde_json::Map<String, Value>) -> bool {
    if filter.is_empty() {
        return true;
    }
    let Some(data) = value.pointer("/record/data") else {
        return false;
    };
    filter.iter().all(|(k, want)| {
        let got = data.get(k);
        match want {
            Value::Array(any) => got.is_some_and(|g| any.contains(g)),
            w => got == Some(w),
        }
    })
}

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
pub struct ClearAiArgs {
    /// Optional "why" note surfaced in the UI's activity transcript.
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct DecodesResetArgs {
    /// Decoder kind to clear (e.g. `adsb`, `aprs`, `ft8`). Drops its
    /// accumulated records (log + keyed table) and bumps the store seq so
    /// mirrors clear too.
    pub kind: String,
    /// Optional "why" note surfaced in the UI's activity transcript.
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct PresetDetailArgs {
    /// Preset basename — matches `flowgraphs/<name>.json` on the
    /// daemon. Use `list_presets` to see what's loadable.
    pub name: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct BandAtArgs {
    /// Frequency in Hz to look up in the US allocation chart.
    pub freq_hz: f64,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ViewSnapshotArgs {
    /// Which canvas to snapshot: `wide-spectrum`, `wide-waterfall`,
    /// `channel-spectrum`, or `channel-waterfall`. The `channel-*`
    /// panes are only meaningful when the active preset has a
    /// Channelizer.
    pub pane: String,
}

#[derive(Debug, Default, Deserialize, Serialize, schemars::JsonSchema)]
pub struct StartCaptureArgs {
    /// Capture duration in seconds. The block's wall-clock cap inside
    /// ferrited stops the recording when this elapses; the job task
    /// also belt-and-braces clears `record_path` 0.5 s past `duration`
    /// to handle a missed tick.
    pub duration_s: f64,
    /// Optional retune target. When given, the task retunes through
    /// `/api/tune` (dodge ratio 0) first so the capture lands at the
    /// requested freq. Leave unset to capture wherever the pipeline is
    /// already tuned.
    #[serde(default)]
    pub freq_hz: Option<f64>,
    /// Output path. Defaults to
    /// `/tmp/ferrite-captures/<kind>-<unix_ms>-<freq>.<ext>` matching
    /// the CLI's convention (`cf32` for IQ, `bin` for FFT bytes).
    #[serde(default)]
    pub out: Option<String>,
    /// IQ only. `false` (default) = non-disruptive live narrowband
    /// record: tees the post-channelizer cf32 stream while the UI keeps
    /// running. `true` = full-rate wideband: swaps in the `capture_fm`
    /// preset for a `Source → FileIqSink` slice straight off the SDR
    /// (clobbers the live session). Wideband needs `freq_hz`.
    #[serde(default)]
    pub wideband: bool,
    /// Wideband IQ only. Source sample rate, Hz. Defaults to 2.0e6.
    #[serde(default)]
    pub sample_rate_hz: Option<f64>,
    /// Wideband IQ only. Analog bandwidth, Hz. Defaults to the rate.
    #[serde(default)]
    pub bandwidth_hz: Option<f64>,
    /// Wideband IQ only. Front-end gain, dB.
    #[serde(default)]
    pub gain_db: Option<f64>,
    /// Wideband IQ only. `cf32` (default) or `wav-s16`.
    #[serde(default)]
    pub format: Option<String>,
    /// Wideband IQ only. Proceed even when an active transcription session
    /// would be torn down by the preset swap (default false = refuse).
    /// Ignored by the non-disruptive live narrowband path.
    #[serde(default)]
    pub force: bool,
    /// Narrowband IQ only. Which channelizer to tee. Default: `chan`, or
    /// the preset's only channelizer. Needed on multi-channel presets
    /// without a `chan` (`ais`: `chan_a` = AIS-1, `chan_b` = AIS-2).
    #[serde(default)]
    pub block: Option<String>,
    /// Optional "why" note surfaced in the UI's activity transcript.
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Deserialize, Serialize, schemars::JsonSchema)]
pub struct StartCaptureAudioArgs {
    /// Centre frequency in Hz. Optional: omitted = record what the
    /// operator is hearing right now (the live audio tee, no retune, no
    /// preset swap). Given = retune to it first (still the live tee).
    #[serde(default)]
    pub freq_hz: Option<f64>,
    /// Capture duration in seconds. Default 10.
    #[serde(default)]
    pub duration_s: Option<f64>,
    /// Source sample rate, Hz. Default 2.4e6.
    #[serde(default)]
    pub sample_rate_hz: Option<f64>,
    /// Analog bandwidth, Hz. Defaults to the sample rate.
    #[serde(default)]
    pub bandwidth_hz: Option<f64>,
    /// Front-end gain, dB.
    #[serde(default)]
    pub gain_db: Option<f64>,
    /// Recording preset — must end in a `FileAudioSink`-shaped block.
    /// Default `fm-audio-record`; others: `am-audio-record`,
    /// `capture-aprs`, `capture-pager`.
    #[serde(default)]
    pub preset: Option<String>,
    /// Output path. Defaults to
    /// `/tmp/ferrite-captures/audio-<unix_ms>-<freq>mhz.wav`.
    #[serde(default)]
    pub out: Option<String>,
    /// Proceed even when an active transcription session would be torn
    /// down by the recording-preset swap (default false = refuse with a
    /// clear error, so a live transcribe graph isn't silently dropped).
    #[serde(default)]
    pub force: bool,
    /// Optional "why" note surfaced in the UI's activity transcript.
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ReplayCaptureArgs {
    /// Path of the sample to replay — the absolute server `path` (or the
    /// `samples/`-relative `rel`) from a `list_captures` entry. Arbitrary
    /// server paths work too; supply `kind` / `rate_hz_hint` for raw
    /// clips with no sidecar.
    pub path: String,
    /// `iq` (upmixed verbatim) or `audio` (re-modulated onto a carrier).
    /// Defaults to the capture entry's kind, else `audio`.
    #[serde(default)]
    pub kind: Option<String>,
    /// For `audio` replay: how to modulate the clip onto RF (`fm`, `am`,
    /// `usb`, `lsb`, `ssb`). Defaults to the entry's recorded modulation,
    /// else `fm`. Ignored for `iq`.
    #[serde(default)]
    pub modulation: Option<String>,
    /// Source sample-rate hint, Hz. Defaults to the entry's
    /// `sample_rate_hz`. 0 = let the block read it from the sidecar.
    #[serde(default)]
    pub rate_hz_hint: Option<f64>,
    /// Centre frequency the replay should claim, Hz (drives the band
    /// label + waterfall axis). Defaults to the entry's `center_freq_hz`.
    #[serde(default)]
    pub center_freq_hz: Option<f64>,
    /// Loop the clip when it reaches the end (default `true`) so a short
    /// sample keeps feeding the chain for the length of a test.
    #[serde(default)]
    pub loop_playback: Option<bool>,
    /// Optional "why" note surfaced in the UI's activity transcript.
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
pub struct SetViewStateArgs {
    /// The operator's main (wide, left) column: `"wide"` for the
    /// FFT/Waterfall, or one of the preset's left-pane views —
    /// `"transcript"`, `"ft8"`, `"adsb"`, `"aprs"`, `"fldigi"`,
    /// `"journal:<kind>"` (`"advanced"` = the first one). Unset = leave alone.
    #[serde(default)]
    pub main_pane: Option<String>,
    /// The narrow right column: `"off"`, `"channel"` (channel
    /// FFT/waterfall), `"signals"` (strongest-signal list), or a
    /// right-pane view — `"calls:dsd"` (digital-voice call log). Unset =
    /// leave alone.
    #[serde(default)]
    pub right_pane: Option<String>,
    /// Show/hide the channel-detail pane (the narrow FFT + waterfall
    /// column alongside whatever Main pane is up). Unset = leave alone.
    #[serde(default)]
    pub channel_detail_visible: Option<bool>,
    /// Reserved for future use (selecting the left-panel tab). Server
    /// currently routes this through to the browser but the browser
    /// hasn't been wired to act on it yet.
    #[serde(default)]
    pub left_tab: Option<String>,
    /// Optional "why" note surfaced in the UI's activity transcript.
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ChatPostArgs {
    /// Which side of the conversation this turn is: `user` (mirror an
    /// operator/agent prompt), `assistant` (a reply — auto-closed so the
    /// streaming spinner resolves), or `tool` (a tool-call card inside
    /// the currently-open assistant turn).
    pub role: String,
    /// Message text. Required for `user` / `assistant`; ignored for
    /// `tool` (use the `tool_*` fields).
    #[serde(default)]
    pub text: Option<String>,
    /// `tool` role only: the tool name shown on the card (e.g. `tune`).
    #[serde(default)]
    pub tool_name: Option<String>,
    /// `tool` role only: the tool input, rendered under the card.
    #[serde(default)]
    pub tool_input: Option<String>,
    /// `tool` role only: the tool result text, if any.
    #[serde(default)]
    pub tool_result: Option<String>,
    /// The driving session's id (e.g. Claude Code's `session_id`), so
    /// every panel groups this conversation's turns together. Default:
    /// one shared `headless` session.
    #[serde(default)]
    pub session: Option<String>,
    /// Who is talking (shown on the panel's turns). Default `claude-code`.
    #[serde(default)]
    pub source: Option<String>,
}

#[derive(Clone)]
pub struct FerriteServer {
    http: Http,
    // `tool_router` is consumed by the `#[tool_handler]`-expanded impl
    // below; rustc's dead-code pass can't see through the macro.
    #[allow(dead_code)]
    tool_router: ToolRouter<FerriteServer>,
}

fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

/// Read the current source, merge a params delta (dropping `null`
/// keys), and PATCH it back — preserving `type` and untouched params.
async fn patch_source_merge(
    http: &Http,
    delta: &Value,
    cmd: &str,
    note: Option<&str>,
) -> Result<Value, McpError> {
    let current = http.get("/api/source").await?;
    let type_name = current
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("SoapySource")
        .to_string();
    let mut params = current
        .get("params")
        .cloned()
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    if let Some(obj) = delta.as_object() {
        for (k, v) in obj {
            if v.is_null() {
                continue;
            }
            params.insert(k.clone(), v.clone());
        }
    }
    http.patch(
        "/api/source",
        json!({ "type": type_name, "params": Value::Object(params) }),
        cmd,
        note,
    )
    .await
}

// ─── operations layer ───────────────────────────────────────────────────
//
// One method per verb, the single source of truth shared by the MCP
// tool wrappers (below) and the human CLI (`main.rs`). Each returns the
// raw JSON the caller wants; the MCP wrappers `ok_json` it, the CLI
// pretty-prints it.

/// Longest one `await_events` call waits, seconds. Callers that need
/// longer (the CLI waiting out a long capture) wait in slices.
pub(crate) const AWAIT_MAX_S: f64 = 300.0;

impl FerriteServer {
    pub(crate) fn from_http(http: Http) -> Self {
        Self {
            http,
            tool_router: Self::tool_router(),
        }
    }

    /// The transport, for CLI paths that stream (`await --follow`).
    pub(crate) fn http(&self) -> &Http {
        &self.http
    }

    /// One-shot world snapshot: pipeline status, source config, the full
    /// active flowgraph, its name, UI sinks, and a hoisted `ready`
    /// boolean (pipeline running and, per `health.ready`, samples flowing).
    pub(crate) async fn status_op(&self) -> Result<Value, McpError> {
        let pipeline = self.http.get("/api/pipeline").await?;
        let source = self.http.get("/api/source").await.unwrap_or(Value::Null);
        let flowgraph = self.http.get("/api/flowgraph").await.unwrap_or(Value::Null);
        let ui_sinks = self.http.get("/api/ui-sinks").await.unwrap_or(Value::Null);
        // The `health` record: radio liveness, requested-vs-actual LO /
        // rate, listen frequency, decoder/driver warnings, and `issues`
        // in plain words — check `health.ok` before trusting a result.
        let health = self
            .http
            .get("/api/state")
            .await
            .map(|snap| store_current(&snap, "health"))
            .unwrap_or(Value::Null);
        let preset = flowgraph.get("name").cloned().unwrap_or(Value::Null);
        // `health.ready` = running *and* samples flowing (a just-restarted
        // radio reads false until its first sample); fall back to the bare
        // pipeline status against an older daemon without it.
        let running = pipeline.get("status").and_then(Value::as_str) == Some("running");
        let ready = health
            .get("ready")
            .and_then(Value::as_bool)
            .map_or(running, |r| r && running);
        // Explicit hardware-vs-software flag so a blind caller can't mistake
        // a SineSource/File (a restart's fallback, or a `param src args=` that
        // never changed the type) for real RF. Authority is the server's
        // source.type; this just surfaces it at the top level.
        let source_kind = match source.get("type").and_then(Value::as_str) {
            Some("SoapySource") => "hardware",
            Some(_) => "software",
            None => "unknown",
        };
        Ok(json!({
            "pipeline": pipeline,
            "source": source,
            "source_kind": source_kind,
            "flowgraph": flowgraph,
            "preset": preset,
            "ui_sinks": ui_sinks,
            "health": health,
            "ready": ready,
        }))
    }

    pub(crate) async fn list_devices_op(&self) -> Result<Value, McpError> {
        self.http.get("/api/devices").await
    }

    pub(crate) async fn source_capabilities_op(&self) -> Result<Value, McpError> {
        self.http.get("/api/source/capabilities").await
    }

    /// The entire server store (`GET /api/state`) — every live kind in one
    /// payload: decoder output, `signals`, the `ai` transcript, plus the
    /// folded `readback` / `flowdiag` snapshots. The single read path; the
    /// per-domain verbs below slice the kind they need out of this.
    pub(crate) async fn state_op(&self) -> Result<Value, McpError> {
        self.http.get("/api/state").await
    }

    /// Per-block flow diagnostics (sample throughput / process-time /
    /// ring fill) for the running pipeline, or `null` when stopped. The
    /// "are samples actually moving?" health check beyond `status.ready`.
    /// Sliced from the store's `flowdiag` kind.
    pub(crate) async fn flowdiag_op(&self) -> Result<Value, McpError> {
        Ok(store_current(&self.state_op().await?, "flowdiag"))
    }

    /// Latest driver readback (actual gain, AGC state, antenna, bandwidth
    /// as the hardware reports them) — confirms a `set_block_param` gain/AGC
    /// change really landed. `null` when stopped or non-Soapy. Sliced from
    /// the store's `readback` kind (folded by the pipeline diag tick).
    pub(crate) async fn source_readback_op(&self) -> Result<Value, McpError> {
        Ok(store_current(&self.state_op().await?, "readback"))
    }

    /// The curated `samples/` tree of replayable IQ/audio fixtures —
    /// path, kind, rate, centre freq, modulation. Feed a path to
    /// `replay_capture` to run a deterministic decode test without RF.
    pub(crate) async fn list_captures_op(&self) -> Result<Value, McpError> {
        self.http.get("/api/captures").await
    }

    /// Point the source at a recorded sample via `ModulatedFileSource`
    /// (audio fixtures get re-modulated, IQ upmixed — so the full RX
    /// chain runs). Resolves kind/rate/centre/modulation from the
    /// matching `list_captures` entry; explicit args override. Triggers a
    /// source restart, same as `select_device`.
    pub(crate) async fn replay_capture_op(
        &self,
        args: ReplayCaptureArgs,
    ) -> Result<Value, McpError> {
        // Look up the fixture so we can default the metadata from its
        // sidecar (matches the web SamplePicker). Match on absolute path
        // or the samples-relative `rel` for convenience.
        let captures = self.http.get("/api/captures").await.unwrap_or(Value::Null);
        let entry = captures.as_array().and_then(|arr| {
            arr.iter().find(|e| {
                let p = e.get("path").and_then(Value::as_str);
                let rel = e.get("rel").and_then(Value::as_str);
                p == Some(args.path.as_str()) || rel == Some(args.path.as_str())
            })
        });
        let field = |k: &str| entry.and_then(|e| e.get(k)).cloned();
        let entry_str = |k: &str| field(k).and_then(|v| v.as_str().map(str::to_owned));
        let entry_f64 = |k: &str| field(k).and_then(|v| v.as_f64());

        // Prefer the entry's absolute path when matched by `rel`.
        let path = entry_str("path").unwrap_or_else(|| args.path.clone());
        let kind = args
            .kind
            .or_else(|| entry_str("kind"))
            .unwrap_or_else(|| "audio".into());
        let modulation = args
            .modulation
            .or_else(|| entry_str("modulation"))
            .unwrap_or_else(|| "fm".into());
        let rate = args
            .rate_hz_hint
            .or_else(|| entry_f64("sample_rate_hz"))
            .unwrap_or(0.0);
        let center = args
            .center_freq_hz
            .or_else(|| entry_f64("center_freq_hz"))
            .unwrap_or(0.0);
        let loop_playback = args.loop_playback.unwrap_or(true);
        // The block takes `ssb` + a `sideband`; the verb also accepts the
        // sideband itself (`usb` / `lsb`), which it used to pass through
        // verbatim and the block rejected at start.
        let (modulation, sideband) = match modulation.to_ascii_lowercase().as_str() {
            "usb" => ("ssb".to_string(), Some("usb")),
            "lsb" => ("ssb".to_string(), Some("lsb")),
            other => (other.to_string(), None),
        };

        // Only the keys we resolve; the rest (offset_hz, deviation_hz,
        // mod_depth, output_rate_hz) fall back to the block's
        // `#[serde(default)]`.
        let mut params = json!({
            "path": path,
            "kind": kind,
            "modulation": modulation,
            "rate_hz_hint": rate,
            "center_freq_hz": center,
            "loop_playback": loop_playback,
            // Play at the file's own rate, like a radio would deliver it.
            "realtime": true,
        });
        if let Some(sb) = sideband {
            params["sideband"] = json!(sb);
        }
        self.http
            .patch(
                "/api/source",
                json!({ "type": "ModulatedFileSource", "params": params }),
                "replay-capture",
                args.note.as_deref(),
            )
            .await
    }

    pub(crate) async fn list_blocks_op(&self) -> Result<Value, McpError> {
        self.http.get("/api/pipeline/blocks").await
    }

    pub(crate) async fn list_block_types_op(&self) -> Result<Value, McpError> {
        self.http.get("/api/blocks").await
    }

    pub(crate) async fn reload_drivers_op(&self) -> Result<Value, McpError> {
        self.http
            .post("/api/devices/reload", json!({}), "device-reload", None)
            .await
    }

    pub(crate) async fn select_device_op(&self, args: SelectDeviceArgs) -> Result<Value, McpError> {
        // Send only the args; the server fills driver-appropriate
        // defaults. Cross-source-type param carryover is a footgun (a
        // SineSource's 100 MHz centre would mis-tune the new SDR), so we
        // deliberately do NOT preserve the previous source's params.
        self.http
            .patch(
                "/api/source",
                json!({ "type": "SoapySource", "params": { "args": args.args } }),
                "device-select",
                args.note.as_deref(),
            )
            .await
    }

    pub(crate) async fn list_presets_op(&self) -> Result<Value, McpError> {
        self.http.get("/api/presets").await
    }

    pub(crate) async fn preset_detail_op(&self, args: PresetDetailArgs) -> Result<Value, McpError> {
        self.http.get(&format!("/api/presets/{}", args.name)).await
    }

    pub(crate) async fn band_at_op(&self, args: BandAtArgs) -> Result<Value, McpError> {
        self.http
            .get(&format!("/api/band-plan/at?hz={}", args.freq_hz))
            .await
    }

    /// Current strongest-signal watchlist — the live ranked list from the
    /// `SignalList` block at the wideband FFT, not a history. Each row's
    /// `freq_hz` feeds straight into `tune`. Sliced from the store's
    /// `signals` kind; `max_age_ms` (default 2000) gates on the record's
    /// `at_ms` so a stale list (pipeline stopped / no `SignalList`) reports
    /// empty rather than frozen. `max_age_ms=0` disables the gate.
    pub(crate) async fn spectrum_op(&self, args: SpectrumArgs) -> Result<Value, McpError> {
        let secs = args.secs.unwrap_or(3.0).clamp(0.5, 15.0);
        self.http
            .post_slow(
                "/api/analysis/spectrum",
                json!({
                    "snapshot": args.snapshot,
                    "lo_hz": args.lo_hz,
                    "hi_hz": args.hi_hz,
                    "secs": secs,
                    "res_hz": args.res_hz,
                    "max_peaks": args.max_peaks,
                    "profile_points": args.profile_points,
                }),
                "spectrum",
                args.note.as_deref(),
                Duration::from_secs_f64(secs + 30.0),
            )
            .await
    }

    /// The emitter list (`GET /api/emitters`).
    pub(crate) async fn emitters_op(&self, args: EmittersArgs) -> Result<Value, McpError> {
        let mut q: Vec<String> = Vec::new();
        if let Some(v) = &args.status {
            q.push(format!("status={v}"));
        }
        if let Some(v) = args.lo_hz {
            q.push(format!("lo_hz={v}"));
        }
        if let Some(v) = args.hi_hz {
            q.push(format!("hi_hz={v}"));
        }
        if let Some(v) = args.since_ms {
            q.push(format!("since_ms={v}"));
        }
        if let Some(v) = &args.sort {
            q.push(format!("sort={v}"));
        }
        if let Some(v) = args.min_snr_db {
            q.push(format!("min_snr_db={v}"));
        }
        if args.tentative {
            q.push("tentative=true".into());
        }
        q.push(format!("limit={}", args.limit.unwrap_or(50)));
        self.http
            .get(&format!("/api/emitters?{}", q.join("&")))
            .await
    }

    /// Characterise one signal (`POST /api/inspect`).
    pub(crate) async fn inspect_op(&self, args: InspectArgs) -> Result<Value, McpError> {
        let secs = args.secs.unwrap_or(3.0).clamp(1.0, 15.0);
        self.http
            .post_slow(
                "/api/inspect",
                json!({
                    "emitter_id": args.emitter_id, "freq_hz": args.freq_hz,
                    "width_hz": args.width_hz, "secs": secs, "snapshot": args.snapshot, "try_decode":args.try_decode,
                    "force": args.force, "restore": args.restore,
                }),
                "inspect",
                args.note.as_deref(),
                Duration::from_secs_f64(secs + 60.0),
            )
            .await
    }

    /// Read / change the emitter-list policy, optionally prune
    /// (`/api/emitters/config`, `/api/emitters/prune`).
    pub(crate) async fn emitter_settings_op(
        &self,
        args: EmitterSettingsArgs,
    ) -> Result<Value, McpError> {
        let mut patch = serde_json::Map::new();
        if let Some(v) = args.min_snr_db {
            patch.insert("min_snr_db".into(), json!(v));
        }
        if let Some(v) = args.tentative_ttl_ms {
            patch.insert("tentative_ttl_ms".into(), json!(v));
        }
        if let Some(v) = args.forget_after_ms {
            patch.insert("forget_after_ms".into(), json!(v));
        }
        let config = if patch.is_empty() {
            self.http.get("/api/emitters/config").await?
        } else {
            self.http
                .post(
                    "/api/emitters/config",
                    Value::Object(patch),
                    "emitter-settings",
                    None,
                )
                .await?
        };
        let mut out = json!({ "config": config });
        if args.prune {
            out["pruned"] = self
                .http
                .post("/api/emitters/prune", json!({}), "prune-emitters", None)
                .await?;
        }
        Ok(out)
    }

    /// Run a decoder preset over a recording (`POST /api/decode`).
    pub(crate) async fn decode_op(&self, args: DecodeArgs) -> Result<Value, McpError> {
        self.http
            .post_slow(
                "/api/decode",
                json!({
                    "preset": args.preset, "snapshot": args.snapshot, "path": args.path,
                    "freq_hz": args.freq_hz, "speed": args.speed, "redact": args.redact,
                    "transcribe": args.transcribe,
                }),
                "decode",
                None,
                Duration::from_secs(180),
            )
            .await
    }

    /// Preset + front end + tune + start, then optionally listen and
    /// report (`POST /api/listen`).
    pub(crate) async fn listen_op(&self, args: ListenArgs) -> Result<Value, McpError> {
        let secs = args.secs.unwrap_or(0.0).clamp(0.0, 300.0);
        self.http
            .post_slow(
                "/api/listen",
                json!({
                    "freq_hz": args.freq_hz, "carrier_hz": args.carrier_hz,
                    "preset": args.preset,
                    "antenna": args.antenna, "gain_db": args.gain_db, "agc": args.agc,
                    "station": args.station, "secs": secs, "force": args.force,
                    "redact": args.redact, "capture_out": args.capture_out, "until": args.until,
                }),
                "listen",
                args.note.as_deref(),
                Duration::from_secs_f64(secs + 90.0),
            )
            .await
    }

    /// Trunk following (`/api/trunk`): enter on a control channel, read
    /// the system picture, or leave.
    pub(crate) async fn trunk_op(&self, args: TrunkArgs) -> Result<Value, McpError> {
        match args.action.as_deref().unwrap_or("status") {
            "status" => self.http.get("/api/trunk").await,
            "systems" => self.http.get("/api/trunk/systems").await,
            "stop" => {
                self.http
                    .delete("/api/trunk", "trunk-stop", args.note.as_deref())
                    .await
            }
            "start" => {
                let cc = args.cc_hz.unwrap_or(0.0);
                self.http
                    .post_slow(
                        "/api/trunk",
                        json!({
                            "cc_hz": cc, "center_hz": args.center_hz,
                            "antenna": args.antenna, "gain_db": args.gain_db,
                            "force": args.force,
                            "voice": args.voice, "max_carriers": args.max_carriers,
                            "site": args.site, "system": args.system,
                        }),
                        "trunk-start",
                        args.note.as_deref(),
                        Duration::from_secs(60),
                    )
                    .await
            }
            other => Err(McpError::invalid_params(
                format!("trunk action must be start, status, systems or stop (got {other:?})"),
                None,
            )),
        }
    }

    /// Read / change the station profile (`/api/station`), or look up the
    /// front-end row for one frequency (`/api/station/at`).
    pub(crate) async fn station_op(&self, args: StationArgs) -> Result<Value, McpError> {
        if let Some(hz) = args.at_hz {
            return self
                .http
                .get(&format!("/api/station/at?freq_hz={hz}"))
                .await;
        }
        let mut patch = serde_json::Map::new();
        let clearable = |v: String| {
            if v.trim().is_empty() {
                Value::Null
            } else {
                json!(v.trim())
            }
        };
        if let Some(g) = args.grid {
            patch.insert("grid".into(), clearable(g));
        }
        if let Some(c) = args.callsign {
            patch.insert("callsign".into(), clearable(c));
        }
        if let Some(b) = args.bands {
            patch.insert("bands".into(), b);
        }
        if patch.is_empty() {
            self.http.get("/api/station").await
        } else {
            self.http
                .post("/api/station", Value::Object(patch), "station", None)
                .await
        }
    }

    /// Label / ignore an emitter (`POST /api/emitters/:id`).
    pub(crate) async fn label_emitter_op(&self, args: LabelEmitterArgs) -> Result<Value, McpError> {
        self.http
            .post(
                &format!("/api/emitters/{}", args.id),
                json!({
                    "label": args.label, "status": args.status,
                    "confidence": args.confidence, "evidence": args.evidence,
                    "notes": args.notes,
                }),
                "label-emitter",
                None,
            )
            .await
    }

    /// Spectrum-analyzer sweep summary (`POST /api/sweep`).
    pub(crate) async fn sweep_op(&self, args: SweepArgs) -> Result<Value, McpError> {
        let timeout = args.timeout_s.unwrap_or(120.0).clamp(5.0, 600.0);
        self.http
            .post_slow(
                "/api/sweep",
                json!({
                    "lo_hz": args.lo_hz, "hi_hz": args.hi_hz,
                    "rbw_hz": args.rbw_hz, "averages": args.averages,
                    "passes": args.passes, "threshold_db": args.threshold_db,
                    "max_peaks": args.max_peaks, "profile_points": args.profile_points,
                    "force": args.force, "restore": args.restore, "timeout_s": timeout,
                    "antenna": args.antenna, "gain_db": args.gain_db, "station": args.station,
                }),
                "sweep",
                args.note.as_deref(),
                Duration::from_secs_f64(timeout + 60.0),
            )
            .await
    }

    pub(crate) async fn snapshot_op(&self, args: SnapshotArgs) -> Result<Value, McpError> {
        let secs = args.secs.unwrap_or(3.0).clamp(0.5, 15.0);
        self.http
            .post_slow(
                "/api/analysis/snapshot",
                json!({ "secs": secs }),
                "snapshot",
                None,
                Duration::from_secs_f64(secs + 30.0),
            )
            .await
    }

    /// Spectrogram; the reply drops the raw pixels (`cells_b64` — the UI
    /// draws them from the `analysis` record) and keeps the text view.
    pub(crate) async fn spectrogram_op(&self, args: SpectrogramArgs) -> Result<Value, McpError> {
        let secs = args.secs.unwrap_or(3.0).clamp(0.5, 15.0);
        let mut v = self
            .http
            .post_slow(
                "/api/analysis/spectrogram",
                json!({
                    "snapshot": args.snapshot, "secs": secs,
                    "lo_hz": args.lo_hz, "hi_hz": args.hi_hz,
                    "res_hz": args.res_hz, "step_ms": args.step_ms,
                }),
                "spectrogram",
                None,
                Duration::from_secs_f64(secs + 60.0),
            )
            .await?;
        if let Some(o) = v.as_object_mut() {
            o.remove("cells_b64");
        }
        Ok(v)
    }

    /// Envelope; the reply drops the per-window power series (the UI
    /// draws it) and keeps segments + the text strip.
    pub(crate) async fn envelope_op(&self, args: EnvelopeArgs) -> Result<Value, McpError> {
        let secs = args.secs.unwrap_or(3.0).clamp(0.5, 15.0);
        let mut v = self
            .http
            .post_slow(
                "/api/analysis/envelope",
                json!({
                    "snapshot": args.snapshot, "secs": secs,
                    "freq_hz": args.freq_hz, "bw_hz": args.bw_hz, "window_ms": args.window_ms,
                }),
                "envelope",
                None,
                Duration::from_secs_f64(secs + 60.0),
            )
            .await?;
        if let Some(r) = v.get_mut("result").and_then(Value::as_object_mut) {
            r.remove("power_db");
            if let Some(Value::Array(seg)) = r.get_mut("segments") {
                seg.truncate(300);
            }
        }
        Ok(v)
    }

    pub(crate) async fn signals_op(&self, args: SignalsArgs) -> Result<Value, McpError> {
        let snapshot = self.state_op().await?;
        let rec = snapshot
            .get("kinds")
            .and_then(|k| k.get("signals"))
            .and_then(|k| k.get("current"))
            .and_then(|c| c.get(STORE_REPLACE_KEY));
        let max_age = args.max_age_ms.unwrap_or(2000);
        if let Some(rec) = rec {
            if max_age > 0 {
                let at = rec.get("at_ms").and_then(Value::as_u64).unwrap_or(0);
                if now_ms().saturating_sub(u128::from(at)) > u128::from(max_age) {
                    return Ok(json!({ "signals": [], "stale": true }));
                }
            }
            return Ok(rec.get("data").cloned().unwrap_or(Value::Null));
        }
        Ok(json!({ "signals": [] }))
    }

    /// The whole store, or one kind (`kinds.<kind>`) when `kind` is set.
    pub(crate) async fn decodes_op(&self, args: DecodesArgs) -> Result<Value, McpError> {
        let snapshot = self.state_op().await?;
        let Some(k) = &args.kind else {
            return Ok(snapshot);
        };
        let mut kind = snapshot
            .get("kinds")
            .and_then(|m| m.get(k))
            .cloned()
            .unwrap_or(Value::Null);
        filter_recent(&mut kind, &args);
        Ok(kind)
    }

    /// Language ID + native transcript of the current station
    /// (`POST /api/transcribe/foreign`).
    pub(crate) async fn listen_foreign_op(
        &self,
        args: ListenForeignArgs,
    ) -> Result<Value, McpError> {
        let secs = args.secs.unwrap_or(45.0).clamp(5.0, 120.0);
        self.http
            .post_slow(
                "/api/transcribe/foreign",
                json!({"secs": secs, "force": args.force}),
                "listen-foreign",
                args.note.as_deref(),
                Duration::from_secs_f64(secs + 180.0),
            )
            .await
    }

    /// The on-disk transcript log (`GET /api/transcripts`).
    pub(crate) async fn transcripts_op(&self, args: TranscriptsArgs) -> Result<Value, McpError> {
        let mut q = vec![format!(
            "kind={}",
            qs(args.kind.as_deref().unwrap_or("trunk_text"))
        )];
        if let Some(v) = args.since_ms {
            q.push(format!("since_ms={v}"));
        }
        if let Some(v) = args.until_ms {
            q.push(format!("until_ms={v}"));
        }
        if let Some(v) = args.query.as_deref().filter(|v| !v.is_empty()) {
            q.push(format!("query={}", qs(v)));
        }
        if let Some(v) = args.limit {
            q.push(format!("limit={v}"));
        }
        self.http
            .get(&format!("/api/transcripts?{}", q.join("&")))
            .await
    }

    /// Block until `max` records arrive on the event plane for `kind`
    /// (or the timeout). The subscription form of `decodes`: an agent
    /// says "wake me when the next ADS-B frame / pager message /
    /// transcript segment lands" instead of polling.
    pub(crate) async fn await_op(&self, args: AwaitArgs) -> Result<Value, McpError> {
        let max = args.max.unwrap_or(1).max(1);
        let timeout =
            Duration::from_secs_f64(args.timeout_s.unwrap_or(30.0).clamp(0.0, AWAIT_MAX_S));
        let since = args.since_seq.unwrap_or(0);
        let include_retained = args.include_retained.unwrap_or(false);
        let filter = args.filter.clone().unwrap_or_default();
        let started = std::time::Instant::now();
        let mut records = Vec::new();
        let timed_out = self
            .http
            .subscribe_records(&args.kind, timeout, |rec| {
                if rec.retain && !include_retained {
                    return true;
                }
                if rec.seq.is_some_and(|s| s <= since) {
                    return true;
                }
                if !record_matches(&rec.value, &filter) {
                    return true;
                }
                records.push(flatten_record(&rec.value, rec.retain));
                records.len() < max
            })
            .await?;
        Ok(json!({
            "kind": args.kind,
            "count": records.len(),
            "timed_out": timed_out,
            "waited_ms": started.elapsed().as_millis(),
            "records": records,
        }))
    }

    pub(crate) async fn decodes_reset_op(&self, args: DecodesResetArgs) -> Result<Value, McpError> {
        self.http
            .post(
                &format!("/api/state/{}/reset", args.kind),
                json!({}),
                "decodes-reset",
                args.note.as_deref(),
            )
            .await
    }

    /// Clear the AI transcript (`POST /api/state/ai/reset`).
    pub(crate) async fn clear_ai_op(&self, args: ClearAiArgs) -> Result<Value, McpError> {
        self.http
            .post(
                "/api/state/ai/reset",
                json!({}),
                "clear-ai-transcript",
                args.note.as_deref(),
            )
            .await
    }

    /// The running preset doc (live params folded in).
    pub(crate) async fn get_flowgraph_op(&self) -> Result<Value, McpError> {
        self.http.get("/api/flowgraph").await
    }

    /// Replace the running preset doc wholesale (validated server-side).
    pub(crate) async fn set_flowgraph_op(&self, args: SetFlowgraphArgs) -> Result<Value, McpError> {
        self.http
            .patch(
                "/api/flowgraph",
                args.doc,
                "flowgraph-set",
                args.note.as_deref(),
            )
            .await
    }

    /// Swap one block's type (+ params), keeping its id and wiring.
    pub(crate) async fn swap_block_op(&self, args: SwapBlockArgs) -> Result<Value, McpError> {
        let mut doc = self.get_flowgraph_op().await?;
        let block = doc
            .get_mut("blocks")
            .and_then(|b| b.get_mut(&args.block))
            .and_then(Value::as_object_mut)
            .ok_or_else(|| {
                McpError::invalid_params(
                    format!("no block {:?} in the running preset", args.block),
                    None,
                )
            })?;
        let old = block.get("type").cloned().unwrap_or(Value::Null);
        block.insert("type".into(), Value::from(args.type_name.clone()));
        block.insert(
            "params".into(),
            Value::Object(args.params.clone().unwrap_or_default()),
        );
        let reply = self
            .http
            .patch(
                "/api/flowgraph",
                doc,
                "flowgraph-swap",
                Some(args.note.as_deref().unwrap_or(&format!(
                    "{}: {} → {}",
                    args.block,
                    old.as_str().unwrap_or("?"),
                    args.type_name
                ))),
            )
            .await?;
        Ok(json!({ "block": args.block, "from": old, "to": args.type_name, "reconfigure": reply }))
    }

    /// Save the running graph as a user preset.
    pub(crate) async fn save_preset_op(&self, args: SavePresetArgs) -> Result<Value, McpError> {
        self.http
            .post(
                &format!("/api/presets/{}", args.name),
                json!({ "label": args.label, "description": args.description, "overwrite": args.overwrite }),
                "preset-save",
                None,
            )
            .await
    }

    pub(crate) async fn load_preset_op(&self, args: LoadPresetArgs) -> Result<Value, McpError> {
        self.http
            .post(
                "/api/preset",
                json!({ "name": args.name }),
                "preset-load",
                args.note.as_deref(),
            )
            .await
    }

    /// Dodge-aware tune (POST /api/tune) plus, when supplied, a source
    /// PATCH folding in `gain_db` (+ `agc=false`), `bandwidth_hz`, and
    /// `sample_rate_hz`. The freq itself rides the dodge path, so the
    /// source PATCH never touches `center_freq_hz`.
    ///
    /// Bandwidth + SDRplay broadcast notches are now derived **server-side**
    /// at the `patch_source` choke point (see ferrited's `source_policy`),
    /// so every path — including a bare `--span` rate bump that never sets
    /// `sample_rate_hz` here — gets the right anti-alias BW and notch state.
    /// The client-side BW derive below is kept as harmless, idempotent
    /// belt-and-suspenders for the explicit `--sample-rate` path.
    pub(crate) async fn tune_op(&self, args: TuneArgs) -> Result<Value, McpError> {
        let note = args.note.as_deref();
        let tune = self
            .http
            .post(
                "/api/tune",
                json!({
                    "freq_hz": args.freq_hz,
                    "carrier_hz": args.carrier_hz,
                    "tone_hz": args.tone_hz,
                    "span_hz": args.span_hz,
                    // Pass the Option through: `null` lets the daemon apply
                    // the per-driver dodge default; `Some` overrides it.
                    "offset_ratio": args.offset_ratio,
                    "keep_lo": args.keep_lo,
                    "force": args.force,
                }),
                "tune",
                note,
            )
            .await?;

        if args.gain_db.is_none() && args.bandwidth_hz.is_none() && args.sample_rate_hz.is_none() {
            return Ok(json!({ "tune": tune, "source": Value::Null }));
        }

        // Build the source delta. The daemon derives the anti-alias
        // bandwidth from the rate (`server/src/source_policy.rs`) when we
        // send `sample_rate_hz` without an explicit `bandwidth_hz`, so the
        // CLI no longer carries an IF-filter ladder of its own.
        let mut delta = Map::new();
        if let Some(r) = args.sample_rate_hz {
            delta.insert("sample_rate_hz".into(), json!(r));
        }
        if let Some(b) = args.bandwidth_hz {
            delta.insert("bandwidth_hz".into(), json!(b));
        }
        if let Some(g) = args.gain_db {
            delta.insert("gain_db".into(), json!(g));
            // Manual gain intent — fold AGC off so SDRplay et al. stop
            // ignoring the IFGR write.
            delta.insert("agc".into(), json!(false));
        }
        let source = patch_source_merge(&self.http, &Value::Object(delta), "tune", note).await?;
        Ok(json!({ "tune": tune, "source": source }))
    }

    pub(crate) async fn set_block_param_op(
        &self,
        args: BlockParamsArgs,
    ) -> Result<Value, McpError> {
        self.http
            .post(
                &format!("/api/pipeline/blocks/{}/params", args.block),
                args.params,
                "param",
                args.note.as_deref(),
            )
            .await
    }

    pub(crate) async fn start_op(&self) -> Result<Value, McpError> {
        self.http
            .post("/api/pipeline/start", json!({}), "pipeline-start", None)
            .await
    }

    pub(crate) async fn stop_op(&self) -> Result<Value, McpError> {
        self.http
            .post("/api/pipeline/stop", json!({}), "pipeline-stop", None)
            .await
    }

    pub(crate) async fn transcribe_op(&self, args: TranscribeArgs) -> Result<Value, McpError> {
        // GET /api/profile, merge the transcribe flag (forcing audio on
        // when enabling — the tap rides the audio chain), set the
        // placement when asked, PATCH back.
        let current = self.http.get("/api/profile").await.unwrap_or(Value::Null);
        let mut profile = current.as_object().cloned().unwrap_or_default();
        profile.insert("transcribe".into(), Value::Bool(args.enabled));
        if args.enabled {
            profile.insert("audio".into(), Value::Bool(true));
        }
        // The audio split chooses headless (server) vs in-browser. Map
        // the verb's node/browser to the split's server/browser. Only
        // touch it when given, so we don't clobber a split the operator
        // already picked.
        if let Some(p) = args.placement.as_deref() {
            let split = match p {
                "node" => "server",
                "browser" => "browser",
                other => {
                    return Err(McpError::invalid_params(
                        format!("placement must be \"node\" or \"browser\", got {other:?}"),
                        None,
                    ))
                }
            };
            profile.insert("audio_split".into(), Value::String(split.to_string()));
        }
        self.http
            .patch(
                "/api/profile",
                Value::Object(profile),
                "transcribe",
                args.note.as_deref(),
            )
            .await
    }

    pub(crate) async fn recent_decodes_op(
        &self,
        args: RecentDecodesArgs,
    ) -> Result<Value, McpError> {
        let mut q = vec![format!(
            "category={}",
            args.category.as_deref().unwrap_or("decoder")
        )];
        if let Some(since) = args.since_ms {
            q.push(format!("since={since}"));
        }
        if let Some(lb) = args.lookback_secs {
            q.push(format!("lookback={lb}"));
        }
        if let Some(lim) = args.limit {
            if lim > 0 {
                q.push(format!("limit={lim}"));
            }
        }
        self.http
            .get(&format!("/api/decoder/recent?{}", q.join("&")))
            .await
    }

    /// Snapshot a UI canvas to `/tmp/ferrite-views/<pane>-<ms>.png` and
    /// return `{path, bytes, pane}`. Validates the pane locally.
    pub(crate) async fn view_snapshot_op(&self, args: ViewSnapshotArgs) -> Result<Value, McpError> {
        const KNOWN_PANES: &[&str] = &[
            "wide-spectrum",
            "wide-waterfall",
            "channel-spectrum",
            "channel-waterfall",
        ];
        if !KNOWN_PANES.contains(&args.pane.as_str()) {
            return Err(McpError::invalid_params(
                format!(
                    "unknown pane {:?}; expected one of {KNOWN_PANES:?}",
                    args.pane
                ),
                None,
            ));
        }
        let (bytes, _) = self.view_png(&args.pane).await?;
        let dir = std::path::PathBuf::from("/tmp/ferrite-views");
        std::fs::create_dir_all(&dir)
            .map_err(|e| http_err("mkdir /tmp/ferrite-views", e.to_string()))?;
        let out_path = dir.join(format!("{}-{}.png", args.pane, now_ms()));
        std::fs::write(&out_path, &bytes)
            .map_err(|e| http_err(&format!("write {}", out_path.display()), e.to_string()))?;
        Ok(json!({
            "path": out_path.display().to_string(),
            "bytes": bytes.len(),
            "pane": args.pane,
        }))
    }

    /// One UI canvas as PNG bytes (`GET /api/ui-views/<pane>`).
    async fn view_png(&self, pane: &str) -> Result<(Vec<u8>, String), McpError> {
        self.http.get_bytes(&format!("/api/ui-views/{pane}")).await
    }

    /// A decoded picture (`kind=image` record → its PNG).
    pub(crate) async fn decoded_image_op(
        &self,
        args: DecodedImageArgs,
    ) -> Result<(Value, Vec<u8>, String), McpError> {
        let kind = self
            .decodes_op(DecodesArgs {
                kind: Some("image".into()),
                limit: Some(0),
                ..DecodesArgs::default()
            })
            .await?;
        let mut pics: Vec<Value> = kind
            .get("current")
            .and_then(Value::as_object)
            .map(|m| m.values().filter_map(|r| r.get("data").cloned()).collect())
            .unwrap_or_default();
        pics.retain(|p| {
            args.id.as_deref().is_none_or(|id| p["id"] == id)
                && args.mode.as_deref().is_none_or(|m| p["mode"] == m)
                && p["path"].is_string()
        });
        pics.sort_by_key(|p| {
            p["id"]
                .as_str()
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(0)
        });
        let Some(pic) = pics.pop() else {
            return Err(McpError::invalid_params(
                "no decoded picture yet (kind=image has none with a file) — run an image preset (`wefax`) through a chart first",
                None,
            ));
        };
        let file = pic["path"]
            .as_str()
            .and_then(|p| p.rsplit('/').next())
            .unwrap_or_default()
            .to_string();
        let mode = pic["mode"].as_str().unwrap_or("wefax").to_string();
        let (bytes, mime) = self
            .http
            .get_bytes(&format!("/api/images/{mode}/{file}"))
            .await?;
        Ok((pic, bytes, mime))
    }

    /// `GET /api/presets/<name>` refs + the reference image bytes.
    pub(crate) async fn reference_image_op(
        &self,
        args: ReferenceImageArgs,
    ) -> Result<(Value, Vec<u8>, String), McpError> {
        let doc = self
            .http
            .get(&format!("/api/presets/{}", args.preset))
            .await?;
        let (bytes, mime) = self
            .http
            .get_bytes(&format!("/api/presets/{}/reference-image", args.preset))
            .await?;
        let info = json!({
            "preset": args.preset,
            "label": doc.get("label"),
            "signal_wiki_url": doc.get("signal_wiki_url"),
            "image": doc.get("signal_wiki_image"),
            "bytes": bytes.len(),
        });
        Ok((info, bytes, mime))
    }

    pub(crate) async fn sigwiki_identify_op(
        &self,
        args: SigwikiIdentifyArgs,
    ) -> Result<Value, McpError> {
        let mut q = vec![format!("freq_hz={}", args.freq_hz)];
        if let Some(b) = args.bandwidth_hz {
            q.push(format!("bw_hz={b}"));
        }
        if let Some(m) = &args.mode {
            q.push(format!("mode={}", urlencode(m)));
        }
        if let Some(m) = &args.modulation {
            q.push(format!("modulation={}", urlencode(m)));
        }
        if let Some(n) = args.limit {
            q.push(format!("limit={n}"));
        }
        self.http
            .get(&format!("/api/sigwiki/identify?{}", q.join("&")))
            .await
    }

    pub(crate) async fn sigwiki_search_op(
        &self,
        args: SigwikiSearchArgs,
    ) -> Result<Value, McpError> {
        let limit = args.limit.unwrap_or(20);
        self.http
            .get(&format!(
                "/api/sigwiki/search?q={}&limit={limit}",
                urlencode(&args.query)
            ))
            .await
    }

    /// The page, plus its picture when it has one (bytes, mime).
    pub(crate) async fn sigwiki_page_op(
        &self,
        args: SigwikiPageArgs,
    ) -> Result<(Value, Option<(Vec<u8>, String)>), McpError> {
        let v = self
            .http
            .get(&format!(
                "/api/sigwiki/page?title={}",
                urlencode(&args.title)
            ))
            .await?;
        let picture = v
            .pointer("/result/signal/picture")
            .and_then(Value::as_str)
            .map(str::to_string);
        let image = match picture {
            Some(f) => self
                .http
                .get_bytes(&format!(
                    "/api/sigwiki/image?file={}&width=640",
                    urlencode(&f)
                ))
                .await
                .ok(),
            None => None,
        };
        Ok((v, image))
    }

    pub(crate) async fn spot_map_op(&self, args: SpotMapArgs) -> Result<Value, McpError> {
        self.http
            .post(
                "/api/analysis/spot_map",
                json!({ "kind": args.kind, "minutes": args.minutes, "rx_grid": args.rx_grid }),
                "spot-map",
                None,
            )
            .await
    }

    pub(crate) async fn view_state_op(&self) -> Result<Value, McpError> {
        self.http.get("/api/view").await
    }

    pub(crate) async fn set_view_state_op(
        &self,
        args: SetViewStateArgs,
    ) -> Result<Value, McpError> {
        let mut body = Map::new();
        if let Some(p) = args.main_pane {
            body.insert("main_pane".into(), Value::String(p));
        }
        if let Some(p) = args.right_pane {
            body.insert("right_pane".into(), Value::String(p));
        }
        if let Some(b) = args.channel_detail_visible {
            body.insert("channel_detail_visible".into(), Value::Bool(b));
        }
        if let Some(t) = args.left_tab {
            body.insert("left_tab".into(), Value::String(t));
        }
        self.http
            .post(
                "/api/ui-view/set",
                Value::Object(body),
                "set-view-state",
                args.note.as_deref(),
            )
            .await
    }

    /// Publish a headless conversation turn onto the AI session bus
    /// (`ferrite/ingest/ai` → the `ai` store kind). Every AI panel —
    /// open now or later, the log persists — renders it grouped by
    /// `session`, alongside the in-browser assistant's sessions.
    pub(crate) async fn chat_post_op(&self, args: ChatPostArgs) -> Result<Value, McpError> {
        let t = now_ms();
        let session = args.session.unwrap_or_else(|| "headless".into());
        let source = args.source.unwrap_or_else(|| "claude-code".into());
        let rec = |extra: Value| {
            let mut base = json!({ "session": session, "source": source, "t": t });
            if let (Some(b), Some(e)) = (base.as_object_mut(), extra.as_object()) {
                b.extend(e.clone());
            }
            base
        };
        // The `ai` session-bus vocabulary (see docs/02-protocol.md): one
        // record per user prompt / text block / tool use / tool result /
        // turn end, grouped by `session` on every panel.
        let events: Vec<Value> = match args.role.as_str() {
            "user" => vec![rec(
                json!({ "type": "user", "text": args.text.unwrap_or_default() }),
            )],
            "assistant" => vec![
                rec(json!({ "type": "text", "text": args.text.unwrap_or_default() })),
                rec(json!({ "type": "turn_end", "status": "done" })),
            ],
            "tool" => {
                let id = format!("inj-{t}");
                let mut evs = vec![rec(json!({
                    "type": "tool_use",
                    "tool_id": id,
                    "name": args.tool_name.unwrap_or_else(|| "tool".into()),
                    "input": args.tool_input.unwrap_or_default(),
                }))];
                if let Some(result) = args.tool_result {
                    evs.push(rec(json!({
                        "type": "tool_result",
                        "tool_id": id,
                        "text": result,
                        "is_error": false,
                    })));
                }
                evs
            }
            other => {
                return Err(McpError::invalid_params(
                    format!("unknown chat role {other:?}; expected user|assistant|tool"),
                    None,
                ));
            }
        };
        let published = self.http.publish_ingest("ai", &events).await?;
        Ok(json!({ "published": published }))
    }

    pub(crate) async fn start_capture_iq_op(
        &self,
        args: StartCaptureArgs,
    ) -> Result<Value, McpError> {
        self.post_capture("/api/capture/iq", "capture-iq", &args, args.note.as_deref())
            .await
    }

    pub(crate) async fn start_capture_fft_op(
        &self,
        args: StartCaptureArgs,
    ) -> Result<Value, McpError> {
        self.post_capture(
            "/api/capture/fft",
            "capture-fft",
            &args,
            args.note.as_deref(),
        )
        .await
    }

    pub(crate) async fn start_capture_audio_op(
        &self,
        args: StartCaptureAudioArgs,
    ) -> Result<Value, McpError> {
        self.post_capture(
            "/api/capture/audio",
            "capture-audio",
            &args,
            args.note.as_deref(),
        )
        .await
    }

    /// Serialize a capture request and POST it to ferrited, which owns the
    /// job registry + the capture state machines. The `note` rides the
    /// activity header (surfaced in the UI transcript); it is harmlessly
    /// present in the body too and ignored server-side.
    async fn post_capture<T: Serialize>(
        &self,
        path: &str,
        cmd: &str,
        args: &T,
        note: Option<&str>,
    ) -> Result<Value, McpError> {
        let body = serde_json::to_value(args)
            .map_err(|e| McpError::internal_error(format!("serialize capture args: {e}"), None))?;
        self.http.post(path, body, cmd, note).await
    }
}

// ─── MCP tool wrappers ──────────────────────────────────────────────────
//
// Each is a thin `ok_json(&self.<verb>_op(args).await?)` over the ops
// layer above. The `description` strings are the AI-facing docs.

#[tool_router]
impl FerriteServer {
    #[tool(
        description = "Publish a conversation turn onto the AI session bus (the `ai` \
                       store kind) so an agent driving ferrited headlessly (CLI / MCP) \
                       shows its prompts, tool calls and replies in every AI panel \
                       alongside the in-browser assistant — live, and in the persisted \
                       history. `role`: `user` (a prompt), `assistant` (a reply — ends \
                       the turn), or `tool` (a tool card; use `tool_name` / \
                       `tool_input` / `tool_result`). `session` groups the turns (pass \
                       your session id); `source` labels them (default `claude-code`). \
                       No browser tab needed."
    )]
    async fn chat_post(
        &self,
        Parameters(args): Parameters<ChatPostArgs>,
    ) -> Result<CallToolResult, McpError> {
        ok_json(&self.chat_post_op(args).await?)
    }

    #[tool(
        description = "One-shot snapshot of the running ferrited: pipeline status (running/stopped) with a hoisted `ready` boolean (true only once samples flow — false for a few seconds after any source restart; wait for it before measuring), the active source config (driver/freq/rate/gain), the full active flowgraph + its `preset` name, the set of UI sinks, and `health` — `health.ok` / `health.issues` say in plain words whether you are getting what you asked for (radio lost/recovering, preset-declared vs configured vs actual sample rate, requested vs actual LO, decoder/driver warnings such as a rate mismatch), with `health.tuning.listen_hz` the real listen frequency. Check `health.ok` before trusting an empty decode result. Cheap; call this first."
    )]
    async fn status(&self) -> Result<CallToolResult, McpError> {
        ok_json(&self.status_op().await?)
    }

    #[tool(
        description = "List every SoapySDR device the daemon currently sees. Returns the cached capability schema (driver, label, serial, sample-rate/freq/bandwidth ranges, gains, antennas) — same payload the source dialog uses."
    )]
    async fn list_devices(&self) -> Result<CallToolResult, McpError> {
        ok_json(&self.list_devices_op().await?)
    }

    #[tool(
        description = "Capability schema of the currently-bound source — antennas (port names), Soapy settings (filters, bias-T, AGC tuners — every key the driver lets you patch via `set_block_param(block='src', params={settings: {...}})`), gain ladder, sample-rate / bandwidth / frequency ranges. Use this before swapping antennas or flipping driver-specific knobs so you know what's actually settable on the bound SDR. Tagged response: `kind='hardware'|'software'|'unavailable'`."
    )]
    async fn source_capabilities(&self) -> Result<CallToolResult, McpError> {
        ok_json(&self.source_capabilities_op().await?)
    }

    #[tool(
        description = "Per-block flow diagnostics for the running pipeline — sample throughput, process-time, and ring-buffer fill for every block, or `null` when stopped. Per-block detail behind `status.ready` (which says whether the source delivers at all): after `start`, poll this to confirm the source is delivering frames downstream before you wait on a decode."
    )]
    async fn flowdiag(&self) -> Result<CallToolResult, McpError> {
        ok_json(&self.flowdiag_op().await?)
    }

    #[tool(
        description = "Latest 1 Hz driver readback — the actual gain, AGC state, antenna, and bandwidth as the *hardware* reports them (not the values you asked for). Use to confirm a `set_block_param`/`tune` gain or AGC change really landed (SDRplay silently ignores manual IFGR while AGC is on, so the readback is how you catch it). `null` when the pipeline is stopped or the source isn't a SoapySource."
    )]
    async fn source_readback(&self) -> Result<CallToolResult, McpError> {
        ok_json(&self.source_readback_op().await?)
    }

    #[tool(
        description = "List the curated `samples/` tree of replayable IQ/audio fixtures — each entry has the server `path`, `rel`, `kind` (iq/audio), `sample_rate_hz`, `center_freq_hz`, and `modulation`. Feed a `path` to `replay_capture` to run a deterministic decode/transcribe test against a known signal with no SDR attached."
    )]
    async fn list_captures(&self) -> Result<CallToolResult, McpError> {
        ok_json(&self.list_captures_op().await?)
    }

    #[tool(
        description = "Point the source at a recorded sample (from `list_captures`) so the full RX chain runs against a known signal — no SDR needed. Routes through `ModulatedFileSource`: `audio` fixtures are re-modulated onto a carrier (`modulation` fm/am/usb/lsb), `iq` captures are upmixed verbatim. kind/rate/centre/modulation default from the matching capture entry's sidecar; pass them explicitly for a raw clip. Loops by default. Triggers a source restart — follow with `start` (and `load_preset` for the matching demod), then `await_events` on the decoder's kind (or read `decodes` / `flowdiag`). The deterministic counterpart to `select_device` + `tune` for testing decoders."
    )]
    async fn replay_capture(
        &self,
        Parameters(args): Parameters<ReplayCaptureArgs>,
    ) -> Result<CallToolResult, McpError> {
        ok_json(&self.replay_capture_op(args).await?)
    }

    #[tool(
        description = "Every block in the currently-composed preset, including the resolved source and any auto-inserted bridges. Each entry has the block's id, type_name, full BlockSpec (param keys, kinds, defaults, ranges, ai_notes), current values, and placement. Use to introspect the active pipeline's topology before guessing block ids — `chan` exists in some presets, `audio_nr` in voice-mode presets, `rds` in WBFM, etc. The `src` block now surfaces the full SDR knob set (gain, agc, antenna, bandwidth_hz, dc_offset_correction). Pairs with `set_block_param(block=<id>, params={...})`."
    )]
    async fn list_blocks(&self) -> Result<CallToolResult, McpError> {
        ok_json(&self.list_blocks_op().await?)
    }

    #[tool(
        description = "Every registered block type's schema (sorted by `type_name`). Static — doesn't depend on the active preset. Each entry has the type_name, the BlockSpec (param keys, kinds, defaults, ranges, ai_notes), and the reconfig_scope (`self` / `downstream` / `sourceRestart`) so you know whether a param hot-applies or rebuilds. Use to look up the exact param key for a block before patching it (saves a guess-then-retry round)."
    )]
    async fn list_block_types(&self) -> Result<CallToolResult, McpError> {
        ok_json(&self.list_block_types_op().await?)
    }

    #[tool(
        description = "Recover from an in-process SoapySDR driver wedge (external `SoapySDRUtil --find` works but our enumerate hangs / misses devices). Tears down + re-loads every Soapy driver module via the soapysdr-sys C ABI. Refuses with 409 when the pipeline is running — call `stop` first. Service-process drivers (notably SDRplay) usually wedge on the service side, not in the module; `systemctl restart sdrplay` is the right hammer there."
    )]
    async fn reload_drivers(&self) -> Result<CallToolResult, McpError> {
        ok_json(&self.reload_drivers_op().await?)
    }

    #[tool(
        description = "Switch the active source to the SDR identified by the supplied Soapy args string (e.g. `driver=hackrf,serial=…`). Source params reset to the driver's defaults — the previous source's centre freq / rate / gain do NOT carry over (a SineSource centre of 100 MHz would have been meaningless on the SDR anyway). Always follow up with `tune` to set the listen frequency and `set_block_param` for gain / antenna / AGC. Triggers a source restart."
    )]
    async fn select_device(
        &self,
        Parameters(args): Parameters<SelectDeviceArgs>,
    ) -> Result<CallToolResult, McpError> {
        ok_json(&self.select_device_op(args).await?)
    }

    #[tool(
        description = "List every preset flowgraph the daemon can load. Returned entries carry name + label + description so the AI can pick the right one (e.g. `nwr` for NOAA weather, `adsb` for aircraft, `rtl433-433` for ISM telemetry)."
    )]
    async fn list_presets(&self) -> Result<CallToolResult, McpError> {
        ok_json(&self.list_presets_op().await?)
    }

    #[tool(
        description = "Full JSON of one preset by name: `label`, `description`, `ai_notes` (the operator notes the prompt-builder embeds for the *active* preset; this gets them for any other), the block graph (which decoders, channelizer width, audio chain), `signal_wiki_url`, `signal_wiki_image`, `sample_path`. Use this when picking between candidate presets — `list_presets` gives a one-liner each, this gives the gotchas + canonical frequencies."
    )]
    async fn preset_detail(
        &self,
        Parameters(args): Parameters<PresetDetailArgs>,
    ) -> Result<CallToolResult, McpError> {
        ok_json(&self.preset_detail_op(args).await?)
    }

    #[tool(
        description = "What US frequency-allocation band(s) contain `freq_hz`. Returns every matching band in the embedded `bandplan-usa.json` (Arrin Clark KN1E's CC0 plan, same chart the spectrum's ribbon overlay uses). Multiple matches are common (a primary allocation + a sub-band carving inside it); the narrowest is usually the most informative name. Returns an empty list when `freq_hz` falls outside any allocation. Use to answer 'what band am I tuned to?' without hard-coding the boundaries in prompts (e.g. 144.39 → 'Amateur 2 m', 162.55 → 'NOAA Weather Radio', 433.92 → 'ISM Region 1')."
    )]
    async fn band_at(
        &self,
        Parameters(args): Parameters<BandAtArgs>,
    ) -> Result<CallToolResult, McpError> {
        ok_json(&self.band_at_op(args).await?)
    }

    #[tool(
        description = "The current strongest-signal watchlist, auto-detected at the wideband FFT by the `SignalList` block. Returns a *snapshot* (not history): `{signals:[{id, freq_hz, power_db, bw_hz, snr_db, first_seen_frame, last_seen_frame}], total, top_k, center_freq_hz, span_hz, frame, noise_floor_dbfs, threshold_dbfs, at_ms, now}`, ranked strongest-first. `signals` holds the strongest `top_k` (default 48); `total` is every tracked signal before that cap — use `total`, not the list length, as the band-occupancy count (raise `top_k` on the `signals` block to see more rows). The two-step survey workflow is `signals` → pick a row → `tune` its `freq_hz`. Empty `signals` means either no signal clears the detector or the active preset has no `SignalList` (only the wideband presets wire it — e.g. `wbfm`). `at_ms` is when the list was emitted; if `now - at_ms` is large the list is stale (detection stalled). `max_age_ms` gates that staleness (default 2000)."
    )]
    async fn signals(
        &self,
        Parameters(args): Parameters<SignalsArgs>,
    ) -> Result<CallToolResult, McpError> {
        ok_json(&self.signals_op(args).await?)
    }

    #[tool(
        description = "The running preset document with every live param edit folded in: `{name, label, blocks:{id:{type, params}}, wires:[[\"a.out\",\"b.in\"]], ai_notes, …}`. Read it before `swap_block` / `set_flowgraph`."
    )]
    async fn get_flowgraph(&self) -> Result<CallToolResult, McpError> {
        ok_json(&self.get_flowgraph_op().await?)
    }

    #[tool(
        description = "Replace one block in the running preset — same id, same wires — with another type and params, e.g. swap the multimon `MorseDemod` for fldigi's `CwDemod`. Port names must match the old block's wiring (the daemon validates and rejects otherwise; a rate change upstream is a separate `set_block_param`). Live: the graph rebuilds in place. Follow with `save_preset` to keep it."
    )]
    async fn swap_block(
        &self,
        Parameters(args): Parameters<SwapBlockArgs>,
    ) -> Result<CallToolResult, McpError> {
        ok_json(&self.swap_block_op(args).await?)
    }

    #[tool(
        description = "Replace the running preset with a complete flowgraph document (from `get_flowgraph`, edited) — for changes `swap_block` can't express (adding blocks, rewiring). Validated server-side before it goes live."
    )]
    async fn set_flowgraph(
        &self,
        Parameters(args): Parameters<SetFlowgraphArgs>,
    ) -> Result<CallToolResult, McpError> {
        ok_json(&self.set_flowgraph_op(args).await?)
    }

    #[tool(
        description = "Save the running graph (live params included) as a user preset `name` — it then appears in `list_presets` (flagged `user`) and loads with `load_preset` like a shipped one. Won't shadow a shipped preset; `overwrite` replaces an earlier save."
    )]
    async fn save_preset(
        &self,
        Parameters(args): Parameters<SavePresetArgs>,
    ) -> Result<CallToolResult, McpError> {
        ok_json(&self.save_preset_op(args).await?)
    }

    #[tool(
        description = "Record a few seconds of live IQ (no retune — a tap on the source, full span on hardware) and keep it by id. Then run `spectrum` / `spectrogram` / `envelope` on the same `snapshot` so every measurement looks at the same moment of radio. The last 4 are kept. Returns `{id, center_hz, rate_hz, start_ms (UTC ms), secs, tapped}`."
    )]
    async fn snapshot(
        &self,
        Parameters(args): Parameters<SnapshotArgs>,
    ) -> Result<CallToolResult, McpError> {
        ok_json(&self.snapshot_op(args).await?)
    }

    #[tool(
        description = "Time × frequency picture of a range (≤ 400 kHz; for a single signal use a few kHz around it). The operator sees it drawn in the AI tab; you get `text` — a character-cell spectrogram (time downward, ' .:-=+*#%@' = weak→strong) — plus `result {f0_hz, df_hz, dt_s, rows, cols, floor_dbfs}`. Read modes off it: RTTY = two alternating vertical stripes ~170 Hz apart; Olivia/MFSK = one short dash at a time hopping among evenly spaced tones; CW = dashes on one line; PSK31 = one thin steady line; FT8 = 8 tones over ~50 Hz in 13-s bursts on 15-s boundaries. Use a `snapshot` id to look at the same moment as a `spectrum`."
    )]
    async fn spectrogram(
        &self,
        Parameters(args): Parameters<SpectrogramArgs>,
    ) -> Result<CallToolResult, McpError> {
        ok_json(&self.spectrogram_op(args).await?)
    }

    #[tool(
        description = "On/off power timeline at one frequency (default 200 Hz bandwidth, 10 ms windows): `result.segments` [{start_s, end_s}] from the snapshot start (`snapshot.start_ms` is UTC ms), `duty`, `swing_db`, `keyed`, and `text` — a '#'/'.' strip, 100 windows per line. Morse by eye, beacon slot timing (NCDXF: 10-s slots in a 3-min cycle), burst detection. The operator sees it drawn in the AI tab."
    )]
    async fn envelope(
        &self,
        Parameters(args): Parameters<EnvelopeArgs>,
    ) -> Result<CallToolResult, McpError> {
        ok_json(&self.envelope_op(args).await?)
    }

    #[tool(
        description = "A few-Hz-resolution look at a frequency range (≤ 400 kHz, inside the current span) over `secs` of live IQ — without retuning or interrupting the session. Returns `{res_hz, floor_dbfs, frames, peaks:[{freq_hz, avg_db, peak_db, duty, width_hz, keyed}], profile:[[freq_hz, maxhold_db]], tapped}`: `freq_hz` is interpolated to a fraction of a bin; `*_db` are over the range's noise floor; `keyed` marks on/off signals (CW, beacon slots) from a 20 ms envelope and `duty` their on-fraction. Use it where `signals` is too coarse (~146 Hz bins, fixed threshold): find CW / digital carriers, then `tune(carrier_hz=freq_hz)` to land one on the decoder's tone. For an intermittent signal give `secs` long enough to cover it (NCDXF beacons: 10-s slots every 3 min)."
    )]
    async fn spectrum(
        &self,
        Parameters(args): Parameters<SpectrumArgs>,
    ) -> Result<CallToolResult, McpError> {
        ok_json(&self.spectrum_op(args).await?)
    }

    #[tool(
        description = "Spectrum analyzer: sweep the radio across ANY range (wider than one span — it retunes in ~7.6 MHz steps, ~55 ms each) and get a summary instead of raw bins: `{range_hz, rbw_hz, steps, passes, floor_dbfs, floor_range_dbfs, total_peaks, returned_peaks, truncated, peaks:[{freq_hz, center_hz, level_dbfs, peak_db, avg_db, width_hz, duty, bursty, possible_artifact?}], profile:[[freq_hz, maxhold_dbfs]], front_end:[{lo_hz, hi_hz, antenna, gain_db}], complete, text}`. If truncated, raise max_peaks or narrow the range. Repeat an overlapping sweep within five minutes at the same RBW with a shifted center and multiple passes. A possible_artifact warning means a persistent peak followed the receiver tuning. Each step is measured on the station profile's antenna / gain for its band (see `station`) — so an HF sweep uses the HF antenna without you setting it; `antenna` / `gain_db` override for the whole sweep, `station:false` ignores the profile. `front_end` says what measured which range. `peak_db`/`avg_db` are over the *local* (per-step) floor and `width_hz` is the occupied span above the threshold, so the radio's gain-band steps don't read as signals; `floor_range_dbfs` shows that spread. Use `passes` ≥ 3 to catch intermittent transmitters (max-hold) and get `duty`/`bursty`. This takes the radio: if a receiver preset is running it answers 409 RADIO_BUSY unless `force=true`; pass `restore=true` to restore the receiver and its running or stopped state after success, failure or client cancellation. Concurrent sweeps return RADIO_BUSY. The sweep is visible in the UI (Spectrum tool) and the summary lands in the AI panel. Then `tune(freq_hz)` (force if the analyzer is still up) or `spectrum` for a few-Hz look inside the span."
    )]
    async fn sweep(
        &self,
        Parameters(args): Parameters<SweepArgs>,
    ) -> Result<CallToolResult, McpError> {
        ok_json(&self.sweep_op(args).await?)
    }

    #[tool(
        description = "The emitter list — every transmitter this station has seen, from the receiver's strongest-signal detector and from spectrum-analyzer sweeps alike, merged into numbered emitters and persisted across restarts: `{count, emitters:[{id, freq_hz, width_hz, level_dbfs, peak_dbfs, snr_db, band, first_seen_ms, last_seen_ms, seen, sources, status, label, notes, ident}]}`. `status` is `new` (unidentified — your queue), `identified` (labelled), or `ignored` (spurs, hidden by default). Filter by `status`, `lo_hz`/`hi_hz`, `since_ms` (what's new since yesterday), `sort` (`level`/`freq`/`recent`/`new`); unlabelled emitters below the station's SNR cutoff are hidden (`min_snr_db` overrides, see `emitter_settings`), and so are tentative ones seen only once (`tentative:true` shows them). Each also carries `peak_snr_db` (best SNR ever seen). Feed it by running `sweep` over a range (or just letting the receiver run); then investigate the `new` ones and record what you found with `label_emitter`."
    )]
    async fn emitters(
        &self,
        Parameters(args): Parameters<EmittersArgs>,
    ) -> Result<CallToolResult, McpError> {
        ok_json(&self.emitters_op(args).await?)
    }

    #[tool(
        description = "Characterise ONE signal. For HF, pass width_hz and try_decode=true to run up to three candidate decoders concurrently on the same snapshot. Results are ranked by unverified text evidence. Treat word groups as tentative. This is the step between finding it (`sweep` / `emitters`) and naming it. Points the receiver at `emitter_id` (or `freq_hz`), records `secs` of IQ (default 3), and measures what an operator reads off a waterfall: refined centre (`freq_hz`, `offset_hz`), 99 % occupied width, peak / power / floor / SNR, distinct spectral lines (`tones`, with how often each dominates) → `fsk_shift_hz` when two take turns (MFSK when more), keying (`keyed`, `duty`, `bursts` count / on-ms / gap / regular `period_s`), envelope periodicity (`envelope_period_s` — catches fast pulse trains), `envelope_cv` / `constant_envelope` (FM / FSK / PSK flat vs AM / SSB / OFDM / noise), and a one-line `hint`. Returns the spectrogram of the span as an IMAGE (time runs down, frequency left → right) — look at it. The result is an `analysis` card in the AI panel and its headline is stored on the emitter (`emitters` shows `inspect`). Lease like `tune`: while the spectrum analyzer runs it's `RADIO_BUSY` unless `force`; `restore:true` goes back to the sweep after. Then: `sigwiki_identify` with the measured width / shift / keying, a decoder preset + `await_events` if it's a known mode, and `label_emitter` with the features as evidence."
    )]
    async fn inspect(
        &self,
        Parameters(args): Parameters<InspectArgs>,
    ) -> Result<CallToolResult, McpError> {
        use base64::Engine as _;
        let mut v = self.inspect_op(args).await?;
        let png = v
            .as_object_mut()
            .and_then(|o| o.remove("png_b64"))
            .and_then(|p| p.as_str().map(str::to_string))
            .and_then(|p| base64::engine::general_purpose::STANDARD.decode(p).ok());
        match png {
            Some(bytes) => ok_json_image(&v, &bytes, "image/png"),
            None => ok_json(&v),
        }
    }

    #[tool(
        description = "The emitter list's hygiene policy: `min_snr_db` (the SNR cutoff — weaker detections found no emitter and unlabelled emitters whose best SNR is below it are hidden; default 15 dB, the operator can also set it in the UI), `tentative_ttl_ms` (an unlabelled emitter seen only once is dropped after this; default 10 min), `forget_after_ms` (unlabelled emitters not seen for this long are dropped; default 7 days). No args reads it; any arg changes it for every viewer. `prune:true` deletes, now, the unlabelled emitters below the cutoff plus the stale and forgotten ones — labelled and ignored emitters (the station's knowledge) are never pruned. Returns `{config, pruned?:{removed, remaining}}`."
    )]
    async fn emitter_settings(
        &self,
        Parameters(args): Parameters<EmitterSettingsArgs>,
    ) -> Result<CallToolResult, McpError> {
        ok_json(&self.emitter_settings_op(args).await?)
    }

    #[tool(
        description = "Run a decoder preset over recorded IQ instead of the live radio — a kept `snapshot` (from `snapshot` / `inspect`) or a capture `path` (`start_capture_iq` output). Capture once, then try decoder after decoder on the same seconds (dsd-fme, dmr, rtl433-433, pager, packet, adsb, ais, …) without retuning or waiting for the next burst. `freq_hz` picks the channel inside a wideband recording (default its centre). Returns `{decodes:{count, by_kind, records:[{kind, data}]}, health, verdict}` like `listen`. The live receiver keeps running untouched. FT8 / FT4 / WSPR replay on the recording's own UTC timeline (its sidecar `start_unix_ms`, which `start_capture_iq` stamps), so capture from before a slot boundary to past the next one (≥ 16 s FT8, ≥ 2.5 min WSPR). fldigi modes (cw, rtty, psk31, navtex, …) run in a separate process. `path` may also point into `tests/modes/`."
    )]
    async fn decode(
        &self,
        Parameters(args): Parameters<DecodeArgs>,
    ) -> Result<CallToolResult, McpError> {
        ok_json(&self.decode_op(args).await?)
    }

    #[tool(
        description = "Listen at a frequency with a decoder. Counts are events, not verified messages. If decodes.truncated, call decodes(kind, since_seq, through_seq, limit=0) using the returned bounds while records are retained. This tool loads `preset` (if it changes), sets antenna / gain / AGC from the station profile's row for the frequency (give the dial as `freq_hz`, or — for the SSB data modes — the signal's RF centre as `carrier_hz` and the dial is derived from the decoder's `rx_freq_hz`; overrides: `antenna`, `gain_db`, `agc`; `station:false` skips the profile), tunes, starts. With `secs`, it then listens and reports `{decodes:{count, by_kind, recent:[{kind, seq, at_ms, data}]}, health:{block_id: {...}}, verdict, readback}` — `health` is what each decoder saw over the window (input level, sync / candidate / pulse counts, decodes; `_cum` counters as deltas) and `verdict` says which case you're in: decoding, nothing above the floor, a signal the decoder can't sync, or syncs that never decode (e.g. a DMR control channel: dsd-fme syncs, CSBKs, and the network's `system` identity, but no calls). FT8 needs `secs` ≥ 16 (one slot). Proof in one call: `capture_out` records the channel IQ for the whole window (reply's `capture` has path + sidecar), `until` stops early after N decodes — so the decodes returned are exactly what that capture contains. Use instead of load_preset + set_block_param + tune + start + await_events. While the spectrum analyzer holds the radio: 409 RADIO_BUSY unless `force`."
    )]
    async fn listen(
        &self,
        Parameters(args): Parameters<ListenArgs>,
    ) -> Result<CallToolResult, McpError> {
        ok_json(&self.listen_op(args).await?)
    }

    #[tool(
        description = "Trunk following. Status includes health.control (locked, acquiring, hunting, lost, pending, stale, inactive or stopped), last_valid_age_s, valid/bad control blocks, skipped-call counters and health.workers (disabled, idle, running or degraded). Locked with zero calls can be quiet. A radio-owning mode like the spectrum analyzer: the radio takes a full 9.6 MS/s window over a P25 trunked system and its control channel is decoded natively. `action:\"start\"` with `cc_hz` (the control channel) and `center_hz` (the window's LO; voice channels must fall within ±3.8 MHz of it — default 1 MHz below the CC) enters it, using the station profile's antenna / gain for the CC (overrides: `antenna`, `gain_db`); a running receiver needs `force`. `action:\"status\"` (default) returns `{active, cc_hz, center_hz, window_hz, system:{wacn, sysid, nac, rfss, site}, idens:[channel plan], sites:[adjacent / secondary CCs], calls:[in progress: tg, src, freq_hz, slot (Phase II, 0-based), enc, in_window], recent_calls:[ended, with duration_s], talkgroups:[{tg, calls, airtime_s, enc}]}`. `action:\"stop\"` leaves and restores the receiver preset and source. `action:\"systems\"` lists the trunked-system directory (the operator's RadioReference exports): per system `{sid, p25, followable, bound, talkgroups, agencies, sites:[{name, county, lat, lon, control_hz}]}`; `start` with `site` (a site name substring, plus `system` = sid if ambiguous) follows that site — its listed control channels (the follower hunts to the live one) and a window over its voice channels. Talkgroup / site names on records (`tg_name`, `tg_group`, `site_name`) come from the system whose control channel is followed (`status.directory`). Priority: call / end records carry `tier` (0 emergency, 1, 2, 3 = all else) or `lockout:true`; a better tier interrupts the call playing. Transcripts: every recorded clear call is transcribed whole by the daemon (Parakeet, when the sidecar's offline model is provisioned) into the `trunk_text` kind — `decodes(kind=\"trunk_text\")` → `{file, tg, tg_name, tg_group, tier, started_ms, duration_s, text, segments}`, a second or so after each call ends; overlapping calls are transcribed separately. The rules are the follower block's params — `param trunk priority_1=<regex> priority_2=<regex> lockout=<regex> play_tier3=false` (case-insensitive, matched against alpha tag | description | tag | agency; defaults: priority_1 `dispatch`, priority_2 ems/fire/police/sheriff/law/medical/hospital/ambulance/rescue). While active, `tune` / `listen` answer 409 RADIO_BUSY unless forced. Voice: every clear grant inside the window is followed (a DDC + dsd-fme helper per carrier, up to `max_carriers`, Phase II slots routed to their calls); its speech plays on the operator's audio and is saved per call — `recent_calls[].path` (WAV, 8 kHz) and `voiced_s`. `voice:false` = metadata only. Encrypted calls are flagged `enc` and never decoded. Live call records also stream on the `trunk` store kind (`await_events(kind=\"trunk\")`)."
    )]
    async fn trunk(
        &self,
        Parameters(args): Parameters<TrunkArgs>,
    ) -> Result<CallToolResult, McpError> {
        ok_json(&self.trunk_op(args).await?)
    }

    #[tool(
        description = "The station profile — where the receiver is and how to set its front end per band: `{grid?, callsign?, bands:[{lo_hz, hi_hz, label?, antenna?, gain_db?, agc?}]}`. `listen` and `sweep` apply the matching row automatically (narrowest range containing the frequency; `gain_db` without `agc` means AGC off), and `spot_map` measures from `grid`. No args reads it; `grid` / `callsign` / `bands` change it for every surface (`bands` replaces the whole table; `\"\"` clears grid / callsign). `at_hz` instead answers which row applies at one frequency: `{freq_hz, band, src}`."
    )]
    async fn station(
        &self,
        Parameters(args): Parameters<StationArgs>,
    ) -> Result<CallToolResult, McpError> {
        ok_json(&self.station_op(args).await?)
    }

    #[tool(
        description = "Record what an emitter is: `label` (sets status `identified`), or `status:\"ignored\"` for a spur / birdie / not interesting (hidden from lists). Give `confidence` (0–1) and `evidence` (decodes heard, width / keying / baud measured, sigwiki match, band plan) — the operator sees the label on the emitter panel and the panorama, and it persists as the station's knowledge. Use the `id` from `emitters`."
    )]
    async fn label_emitter(
        &self,
        Parameters(args): Parameters<LabelEmitterArgs>,
    ) -> Result<CallToolResult, McpError> {
        ok_json(&self.label_emitter_op(args).await?)
    }

    #[tool(
        description = "Structured decoder output from the server-side DecoderStore — the single home for every event-emitting demod (APRS, ADS-B, AIS, FT8, WSPR, pager, transcribe, signals, RDS, …). With `kind` returns that kind as `{recent:[…], current:{…}, total, matched, returned, truncated}`: `recent` is a time-ordered append log — the newest `limit` (default 100; 0 = all) of those matching `since_ms` / `since_seq` / `through_seq` / `query` (case-insensitive text match, e.g. `kind='trunk_text', query='engine 34'`), so long logs like `trunk_text` are read in pages rather than all at once; (ft8/wspr/pager/transcribe/…); `current` is a keyed table (adsb by icao, aprs by call, ais by mmsi) or the single latest snapshot (signals/rds/rssi). Omit `kind` for the whole store `{seq, kinds:{…}}`. This is the same structured state the advanced UI views paint — captured server-side, so it works headless. Records carry `{seq, epoch, at_ms, key?, data, ctx?}`: `data` is the decoder's JSON (pager/EAS/AIS add parsed fields — address/capcode + message, SAME event + locations, mmsi + position + name — next to the raw `text`), `ctx` is where the radio was listening (`listen_hz`, `lo_hz`, `preset`). Also reads bookkeeping kinds: `jobs` (captures), `activity`, `health`. Driver/decoder warnings live in `status().health.warnings`."
    )]
    async fn decodes(
        &self,
        Parameters(args): Parameters<DecodesArgs>,
    ) -> Result<CallToolResult, McpError> {
        ok_json(&self.decodes_op(args).await?)
    }

    #[tool(
        description = "What a foreign-language station is saying. Records `secs` (default 45, max 120) of whatever the radio is playing now — tune it first (`listen` / `tune`); nothing is retuned — and runs it through multilingual Whisper: returns `{language (ISO code), language_name, text, segments:[{t0, t1, lang, text}]}` with the text in the station's own language and script. Translate it yourself for the user. Use it when `transcribe` gives English-sounding gibberish on a station that isn't in English (San Jose's AM band has Chinese and Vietnamese stations). Music comes back as [Music] or lyrics."
    )]
    async fn listen_foreign(
        &self,
        Parameters(args): Parameters<ListenForeignArgs>,
    ) -> Result<CallToolResult, McpError> {
        ok_json(&self.listen_foreign_op(args).await?)
    }

    #[tool(
        description = "Speech quality is unverified triage. quality_counts covers all matches before the limit. The full on-disk transcript history — every per-call trunk transcript (`kind='trunk_text'`, default) or live voice transcript (`kind='transcribe'`) ever made, not just the store's last 512 that `decodes` holds. A window (`since_ms` / `until_ms`, default the last 24 h), a case-insensitive `query` (`'veterans'`, `'SJFD Dispatch'`, `'engine 34'`), and `limit` (newest N, default 200; 0 = all). Returns `{in_window, matched, returned, truncated, records:[{at_ms, data:{tg, tg_name, tg_group, tier, started_ms, duration_s, text, segments, …}, ctx}]}` oldest first. For a night's summary: query by agency or keyword, or page through with since/until."
    )]
    async fn transcripts(
        &self,
        Parameters(args): Parameters<TranscriptsArgs>,
    ) -> Result<CallToolResult, McpError> {
        ok_json(&self.transcripts_op(args).await?)
    }

    #[tool(
        description = "Wait for the next record(s) of a kind on the event plane instead of polling. Subscribes to `ferrite/state/<kind>` on the daemon's embedded MQTT broker and returns once `max` records arrived (default 1) or `timeout_s` elapsed (default 30; `timed_out: true` with whatever came, never an error). `kind` is any store kind (`adsb`, `aprs`, `pager`, `ft8`, `transcribe`, `signals`, `activity`, `jobs`, `graph`, `status`) or a log subtree (`log/decoder`, `log/decoder/pocsag`). Each record is flat: `{kind, seq, at_ms, op, key?, data, ctx?, retained}` (`data` is the decoder's own JSON, `ctx` the RF context it was heard in); log lines are `{target, level, message, at_ms, retained}`. Pass `since_seq` (the last `seq` you saw) to skip anything already known; `include_retained: true` to also get the current value first. Typical loop: `tune` → `await_events(kind='pager', max=5, timeout_s=60)` → read `records[*].data`."
    )]
    async fn await_events(
        &self,
        Parameters(args): Parameters<AwaitArgs>,
    ) -> Result<CallToolResult, McpError> {
        ok_json(&self.await_op(args).await?)
    }

    #[tool(
        description = "Clear one decoder kind in the DecoderStore — drops its accumulated records (the recent log + the keyed table) and bumps the store seq so browser mirrors clear too. Use after retuning to a new band/channel so stale ADS-B aircraft / APRS stations / decode lines don't linger, or to start a clean capture. Kinds reset themselves automatically on preset load / graph rebuild; this is the explicit on-demand path."
    )]
    async fn reset_decodes(
        &self,
        Parameters(args): Parameters<DecodesResetArgs>,
    ) -> Result<CallToolResult, McpError> {
        ok_json(&self.decodes_reset_op(args).await?)
    }

    #[tool(
        description = "Clear the AI transcript — the conversation log every AI panel shows (store kind `ai`). Every open panel empties at once and stays empty across reloads and restarts; the shared activity and analysis logs are kept, just hidden from the timeline before the clear. Use it when the operator asks for a clean slate, or before a fresh session. ⚠️ The in-app assistant rebuilds its conversation context from this log, so clearing it mid-conversation also wipes that assistant's memory of the conversation so far."
    )]
    async fn clear_ai_transcript(
        &self,
        Parameters(args): Parameters<ClearAiArgs>,
    ) -> Result<CallToolResult, McpError> {
        ok_json(&self.clear_ai_op(args).await?)
    }

    #[tool(
        description = "Load a preset flowgraph by name. The daemon preserves the live source's centre freq across the swap, so a load-then-tune is two distinct steps. Match a name from `list_presets`."
    )]
    async fn load_preset(
        &self,
        Parameters(args): Parameters<LoadPresetArgs>,
    ) -> Result<CallToolResult, McpError> {
        ok_json(&self.load_preset_op(args).await?)
    }

    #[tool(
        description = "Tune the radio to listen at `freq_hz`. Routes through POST /api/tune so the per-driver DC-spike dodge applies (the operator-visible listen freq stays at the requested value; the source LO may move so the spike doesn't land in the demodulated channel). The daemon owns the dodge: it picks the right ratio for the bound SDR automatically, so leave `offset_ratio` unset (pass it only to override — `0` disables the dodge). `span_hz` raises the source rate if larger than current. Optionally fold in `gain_db` (manual gain — folds `agc=false` so it lands), `bandwidth_hz`, and `sample_rate_hz` (auto-derives BW from the driver ladder when set without `bandwidth_hz`) in the same call. Set `keep_lo:true` to hop *within the current span* by retuning the channelizer only — no LO move, no graph restart (so a running transcribe worker doesn't reload and the survey centre stays put); it falls back to a normal tune when the target is outside the span. Use it for the `signals` → hop → listen loop."
    )]
    async fn tune(
        &self,
        Parameters(args): Parameters<TuneArgs>,
    ) -> Result<CallToolResult, McpError> {
        ok_json(&self.tune_op(args).await?)
    }

    #[tool(
        description = "PATCH a parameter delta onto one block in the running pipeline — the **advanced/direct** control surface. `block` is the block id (e.g. `src`, `chan`, `demod`, `audio_nr`); `params` is a JSON object of key→new_value pairs. Live-tunable keys hot-apply (no rebuild); others rebuild the block. The src block aliases to PATCH /api/source — its settable keys include gain_db, gain_mode, gain_elements, agc, antenna, bandwidth_hz, dc_offset_correction, and the driver-specific `settings` map (discover via `source_capabilities`; it merges per key — `null` removes a key, a value the radio already has is skipped without a restart, and the reply's `changes` / `notes` say what happened). Unknown src keys are rejected with the valid list. Same surface the UI's <BlockParams> component uses.\n\n⚠️ PREFER THE CONVENIENCE PATHS where one exists — they apply smart composition this raw PATCH skips, so a direct param can silently misbehave:\n- **Frequency:** use the `tune` tool, NOT `param src center_freq_hz` or `param chan freq_shift_hz`. `tune` applies the per-driver DC-spike dodge (offsets the LO so the carrier doesn't land on DC) and sets the channelizer shift together; setting center_freq_hz directly parks the carrier on the DC spike on a zero-IF radio (HackRF) and it won't decode.\n- **Gain:** use the single `gain_db` auto dial (it splits across stages footgun-free on HackRF), NOT `gain_mode=manual` + `gain_elements` — reach for manual per-stage only when you specifically need it.\nOnly drop to the raw param when there's no convenience equivalent (driver `settings`, decoder knobs, etc.) or you deliberately want the un-composed behaviour."
    )]
    async fn set_block_param(
        &self,
        Parameters(args): Parameters<BlockParamsArgs>,
    ) -> Result<CallToolResult, McpError> {
        ok_json(&self.set_block_param_op(args).await?)
    }

    #[tool(
        description = "Start the pipeline (instantiates blocks if it was stopped). Idempotent — calling on an already-running pipeline is a no-op."
    )]
    async fn start(&self) -> Result<CallToolResult, McpError> {
        ok_json(&self.start_op().await?)
    }

    #[tool(
        description = "Stop the running pipeline. The source device is released so a subsequent `select_device` / `reload_drivers` / preset change can claim it cleanly."
    )]
    async fn stop(&self) -> Result<CallToolResult, McpError> {
        ok_json(&self.stop_op().await?)
    }

    #[tool(
        description = "Toggle the speech-to-text tap on a voice preset. Splices a VoiceTranscribe block before the AudioSink (`transcribe` implies `audio`). `placement: \"node\"` is **headless** — whisper.cpp runs in `ferrited`, no browser needed (sets the audio split to `server`, pulling the whole audio chain node-side); `\"browser\"` runs whisper in a connected UI tab. Either way read the transcript with `decodes(kind=\"transcribe\")` or wait for lines with `await_events(kind=\"transcribe\")`. Use a *listen* preset (`wbfm`, `nbfm`, `usb`, `lsb`, `wbam`), not a headless `*-record` preset."
    )]
    async fn transcribe(
        &self,
        Parameters(args): Parameters<TranscribeArgs>,
    ) -> Result<CallToolResult, McpError> {
        ok_json(&self.transcribe_op(args).await?)
    }

    #[tool(
        description = "Snapshot one of the four spectrum/waterfall canvases the browser is currently rendering and return it as an image (you see it; so does the operator, on this tool's card) — band-plan overlay, VFO marker, contrast, pause state, and zoom are all baked in (no re-render from raw FFT). Also saved under `/tmp/ferrite-views/`. Requires a UI tab connected to /ws/ui-views; 503 when none. Note: `wide-*` panes are only rendered while `main_pane=wide`; `channel-*` panes only when the active preset has a Channelizer AND `channel_detail_visible=true`. Check via `view_state` if a snapshot returns 404 (canvas not mounted)."
    )]
    async fn view_snapshot(
        &self,
        Parameters(args): Parameters<ViewSnapshotArgs>,
    ) -> Result<CallToolResult, McpError> {
        let pane = args.pane.clone();
        let info = self.view_snapshot_op(args).await?;
        let (bytes, mime) = self.view_png(&pane).await?;
        ok_json_image(&info, &bytes, &mime)
    }

    #[tool(
        description = "The daemon's recent log lines for a tracing-target prefix (default `decoder`; e.g. `decoder::ft8`, `decoder::cw`, `ferrited` for the daemon itself) — raw decoder output and diagnostics, oldest first: `{entries:[{at_ms, target, level, message}], now}`. The ring holds the last 4096 lines (the signal list logs several a second, so it reaches back minutes, not hours). `lookback_secs` for a recent window, `since_ms` (pass back `now`) for exactly what's new, `limit` for the last N, `min_level: \"WARN\"` for just the trouble. Structured decodes are better read with `decodes` / `await_events`; this is for what the daemon *said* — errors, warnings, raw decoder text."
    )]
    async fn logs(
        &self,
        Parameters(args): Parameters<LogsArgs>,
    ) -> Result<CallToolResult, McpError> {
        let rank = |l: &str| match l.to_ascii_uppercase().as_str() {
            "ERROR" => 0,
            "WARN" => 1,
            "INFO" => 2,
            "DEBUG" => 3,
            _ => 4,
        };
        let floor = args.min_level.as_deref().map(rank);
        let mut v = self
            .recent_decodes_op(RecentDecodesArgs {
                category: args.category,
                since_ms: args.since_ms,
                lookback_secs: args.lookback_secs,
                // The level filter runs here, so cap after it.
                limit: if floor.is_some() { None } else { args.limit },
            })
            .await?;
        if let (Some(floor), Some(entries)) =
            (floor, v.get_mut("entries").and_then(Value::as_array_mut))
        {
            entries.retain(|e| rank(e.get("level").and_then(Value::as_str).unwrap_or("")) <= floor);
            if let Some(n) = args.limit.filter(|n| *n > 0 && entries.len() > *n) {
                entries.drain(..entries.len() - n);
            }
        }
        ok_json(&v)
    }

    #[tool(
        description = "A picture an image decoder made — a WEFAX weather chart (the `wefax` preset), later SSTV — returned as an image you can read (isobars, fronts, H/L centres, the title block), with its record: `{id, mode, event (start/phased/progress/end), lines, width, ioc, lpm, slant_ppm, path}`. Newest by default; `id` picks one, `mode` filters. A chart still painting returns what's painted so far. List them with `decodes kind=image`."
    )]
    async fn decoded_image(
        &self,
        Parameters(args): Parameters<DecodedImageArgs>,
    ) -> Result<CallToolResult, McpError> {
        let (info, bytes, mime) = self.decoded_image_op(args).await?;
        ok_json_image(&info, &bytes, &mime)
    }

    #[tool(
        description = "A preset's reference picture — the sigidwiki waterfall of the signal it decodes (CW dashes, FT8 tone blocks, POCSAG bursts, RTTY's two tones…) — returned as an image (you see it; the operator sees it on this tool's card), with the sigidwiki page URL. Compare against `spectrogram` / `view_snapshot` to identify a signal by eye. Presets without one: 404."
    )]
    async fn reference_image(
        &self,
        Parameters(args): Parameters<ReferenceImageArgs>,
    ) -> Result<CallToolResult, McpError> {
        let (info, bytes, mime) = self.reference_image_op(args).await?;
        ok_json_image(&info, &bytes, &mime)
    }

    #[tool(
        description = "What could this signal be? Ranks the Signal Identification Guide (sigidwiki.com, ~600 signals: amateur modes, utilities, military modems, radars, beacons, numbers stations, jammers, satellites…) against what you measured: `freq_hz` gates (in the page's range, or on one of its listed channels), then `bandwidth_hz`, `mode` and `modulation` rank — pass everything you know (from `spectrum`: `freq_hz`, `width_hz`, `keyed` → mode `CW`/modulation `OOK`; from `spectrogram`: FSK / MFSK / PSK / chirp…), and the band plan adds context (amateur bands favour amateur modes). Returns `result.candidates` [{title, score, why, freq_min/max, bw_min/max, mode, modulation, description, picture, url}] and a `text` table; the operator sees the candidates as a card. Follow up with `sigwiki_page` on the best few and compare their pictures with your `spectrogram`."
    )]
    async fn sigwiki_identify(
        &self,
        Parameters(args): Parameters<SigwikiIdentifyArgs>,
    ) -> Result<CallToolResult, McpError> {
        ok_json(&self.sigwiki_identify_op(args).await?)
    }

    #[tool(
        description = "Search the Signal Identification Guide (sigidwiki.com) by words — every term must appear in a signal's title, description, mode, modulation, location or categories (`olivia`, `russian radar`, `pager`, `weather balloon`). Returns titles with frequency range, bandwidth, mode/modulation and a short description; open one with `sigwiki_page`."
    )]
    async fn sigwiki_search(
        &self,
        Parameters(args): Parameters<SigwikiSearchArgs>,
    ) -> Result<CallToolResult, McpError> {
        ok_json(&self.sigwiki_search_op(args).await?)
    }

    #[tool(
        description = "One Signal Identification Guide entry: description, frequency range / listed channels, bandwidth, mode, modulation, location, categories, the page URL — and its waterfall picture returned as an image (you see it; the operator sees it on the card, with the page's sample audio to play). Compare the picture with your `spectrogram` / `view_snapshot` to confirm an identification."
    )]
    async fn sigwiki_page(
        &self,
        Parameters(args): Parameters<SigwikiPageArgs>,
    ) -> Result<CallToolResult, McpError> {
        let (v, image) = self.sigwiki_page_op(args).await?;
        match image {
            Some((bytes, mime)) => ok_json_image(&v, &bytes, &mime),
            None => ok_json(&v),
        }
    }

    #[tool(
        description = "Where the stations an FT8 / FT4 / WSPR decoder heard are: one spot per callsign over the last `minutes` (default 30) — grid → lat/lon, distance (km) and bearing from the receive grid (`rx_grid`, default the station profile's `grid`), latest SNR, decode count; farthest first. The operator sees it drawn as a world map in the AI tab; you get `result.spots` and a `text` table. Needs decodes with grids — run the `ft8` / `wspr` preset for a few slots first."
    )]
    async fn spot_map(
        &self,
        Parameters(args): Parameters<SpotMapArgs>,
    ) -> Result<CallToolResult, McpError> {
        ok_json(&self.spot_map_op(args).await?)
    }

    #[tool(
        description = "Read the browser's authored UI chrome state — which Main tab is active (FFT/Waterfall or the per-preset advanced view), channel-detail visibility, per-pane zoom + pause. Lets the AI tailor responses to what the operator is actually looking at, without round-tripping through a PNG. 503 when no UI tab is connected."
    )]
    async fn view_state(&self) -> Result<CallToolResult, McpError> {
        ok_json(&self.view_state_op().await?)
    }

    #[tool(
        description = "Start an async IQ capture — both shapes are live tees, so the operator's UI session keeps running. Default (`wideband=false`) tees the post-channelizer cf32 stream (block `chan`, or the preset's only channelizer; on a multi-channel preset without one — `ais` — name it with `block`, e.g. `chan_a` = AIS-1): the narrow slice the demod sees. `wideband=true` tees the raw full-span cf32 straight off the SDR (block `src`, before DC block / channelizer) at the live source rate — 8 bytes × rate per second of disk (16 MB/s at 2 MS/s); the cap is exact in samples. Optional `freq_hz` retunes first (visible to the operator, like a `tune`). `sample_rate_hz`/`bandwidth_hz`/`gain_db` are NOT applied by the wideband tee — change the live source with `set_block_param(block='src', …)` first if you need a different rate. **Returns immediately** with a `job_id`; wait for it with `await_events(kind=\"jobs/<job_id>\", include_retained=true, filter={\"status\":[\"done\",\"failed\",\"interrupted\"]})` — the record carries `output_path` and the sidecar JSON (`sample_rate_hz`, `center_freq_hz`, `samples_written`). Defaults `out` to `/tmp/ferrite-captures/iq-<unix_ms>-<freq>mhz.cf32`. Wideband needs a hardware (SoapySDR) source; against a software/test source it falls back to the old preset-swap recording only with `force:true` + `freq_hz` (session restored afterwards). Start and completion both appear on the operator's AI activity transcript. The finished job also carries `live_decodes` — `{count, by_kind, records}` of what the live decoders emitted during the recording (pager bodies redacted) — so `decode` on the capture can be checked against what was heard live in one step. Its sidecar records `start_unix_ms` and the `capture_source` (antenna, gain)."
    )]
    async fn start_capture_iq(
        &self,
        Parameters(args): Parameters<StartCaptureArgs>,
    ) -> Result<CallToolResult, McpError> {
        ok_json(&self.start_capture_iq_op(args).await?)
    }

    #[tool(
        description = "Start an async FFT-byte-stream capture against the post-`logmag` u8 spectrum (block `logmag`). Non-disruptive — the UI's waterfall keeps painting while the byte stream side-tees to `output_path`. **Returns immediately** with a `job_id`; wait for it with `await_events(kind=\"jobs/<job_id>\", include_retained=true, filter={\"status\":[\"done\",\"failed\",\"interrupted\"]})` — the record carries `output_path` and the sidecar. Same live args / defaults as `start_capture_iq` (no wideband) but writes raw `u8` frame bytes (`bin`) plus a sidecar JSON — a recording for offline tools, not something to read here: to *look* at the spectrum use `snapshot` + `spectrum` / `spectrogram` (drawn in the AI tab) or `view_snapshot`."
    )]
    async fn start_capture_fft(
        &self,
        Parameters(args): Parameters<StartCaptureArgs>,
    ) -> Result<CallToolResult, McpError> {
        ok_json(&self.start_capture_fft_op(args).await?)
    }

    #[tool(
        description = "Record what the operator is hearing to a 48 kHz mono WAV — a live tee of the node→browser audio bridge, so the UI session keeps running untouched (no preset swap). When the running preset demodulates in the browser (only channel IQ crosses), the audio chain is moved node-side for the recording (`audio_split` = server — same demod and NR, still heard in the browser) and moved back when it ends. Omit `freq_hz` to record the current session as-is; give it to retune first (the operator's waterfall + audio follow, same as a `tune`). **Returns immediately** with a `job_id`; wait for it with `await_events(kind=\"jobs/<job_id>\", include_retained=true, filter={\"status\":[\"done\",\"failed\",\"interrupted\"]})` — the record carries `output_path` and the sidecar (`sample_rate_hz` 48000, `samples_written`, `source_rate_hz`). `duration_s` defaults to 10. Defaults `out` to `/tmp/ferrite-captures/audio-<unix_ms>-<freq>mhz.wav`. Only when the running preset has no browser audio at all (a headless `*-record` graph) does it fall back to the old preset-swap recording — that path needs `freq_hz`, refuses against a software source unless `force:true`, and restores the session when done. Start and completion both appear on the operator's AI activity transcript."
    )]
    async fn start_capture_audio(
        &self,
        Parameters(args): Parameters<StartCaptureAudioArgs>,
    ) -> Result<CallToolResult, McpError> {
        ok_json(&self.start_capture_audio_op(args).await?)
    }

    #[tool(
        description = "Push a chrome-state patch to the operator's browser. Use this to put them on the right view for what's happening. The wide left column (`main_pane`) is `wide` (FFT/Waterfall) or one of the preset's left views: `transcript` (speech, coloured by speaker), `ft8`, `adsb`, `aprs`, `fldigi` (Journal), `journal:<kind>` (pager / eas / rtl_433) — `advanced` picks the first. The narrow right column (`right_pane`) is `off`, `channel` (channel FFT/waterfall), `signals` (strongest signals) or a right view: `calls:dsd` (digital-voice call log). DMR, for example: `main_pane='transcript', right_pane='calls:dsd'`. `channel_detail_visible` is the older on/off for the right column. Unset fields are left alone. 503 when no UI tab is connected — the patch needs a viewer to land on."
    )]
    async fn set_view_state(
        &self,
        Parameters(args): Parameters<SetViewStateArgs>,
    ) -> Result<CallToolResult, McpError> {
        ok_json(&self.set_view_state_op(args).await?)
    }
}

/// What a client learns on connect (`initialize.instructions`): what
/// Ferrite is, how to work it, and every tool by purpose. A test keeps
/// it naming every registered tool.
const INSTRUCTIONS: &str = r#"Ferrite is a software-defined radio: a running `ferrited` daemon drives a real SDR (or a recorded/test source) through a preset flowgraph of DSP blocks — source → channelizer → demod → decoders → audio/UI. These tools are its whole control and measurement surface; they wrap ferrited's REST API, act on the live session the operator is watching, and show up in the operator's AI tab (activity lines, analysis cards, images on tool cards). Nothing here needs a shell.

Orient
- `status` — first call: pipeline state + `ready`, source (driver/freq/rate/gain/antenna), active preset, `health` (radio liveness, rate/LO mismatches, decoder warnings).
- Radio tools own the SDR, one at a time: the **receiver** (any streaming preset — tune, demodulate, decode), the **spectrum analyzer** (preset `panorama` — steps the radio across a wide range) and **trunk following** (preset `trunk-p25`, see `trunk`). The operator switches them in the UI; `sweep` switches to the analyzer. While the analyzer runs, `tune` answers 409 `RADIO_BUSY` unless `force` (which puts the receiver preset back, then tunes).
- `view_state` — what the operator is looking at; `view_snapshot` — a picture of a spectrum/waterfall canvas as they see it; `set_view_state` — put them on the right pane.
- `band_at` — which allocation (ham sub-band, broadcast, aviation, …) a frequency is in.

Set up the radio
- `list_devices` → `select_device`; `source_capabilities` (antennas, gain ladder, driver settings); `source_readback` (what the hardware actually applied); `reload_drivers` (recover a wedged SoapySDR).
- `list_presets` / `preset_detail` (ai_notes, block graph, canonical frequencies) → `load_preset`; `start` / `stop`.
- `tune` — move the listen frequency (dodge-aware; `carrier_hz` lands a CW/digital carrier on the decoder's tone; also gain/bw/rate; `force` leaves the spectrum analyzer first).
- `set_block_param` — any live block parameter (`src` gain/antenna/AGC/settings, demod, filters, decoders).

Find and measure signals — every result is drawn in the AI tab
- `signals` — coarse strongest-signal watchlist over the whole span (live, ~146 Hz bins).
- `snapshot` — record a few seconds of live IQ, kept by id, so several measurements look at the same moment.
- `spectrum` — Hz-accurate peaks over a ≤400 kHz range: level over the floor, width, duty, `keyed`.
- `sweep` — spectrum analyzer over ANY range (steps the radio ~7.6 MHz at a time): per-step floor, emitters (freq, level, width, duty, bursty), max-hold profile. Takes the radio: `force` to preempt a running receiver, `restore` to give it back; `tune(force=true)` leaves it.
- `inspect` — characterise one emitter / frequency: tunes the receiver there, records a few seconds, returns the feature bundle (centre, occupied width, SNR, tones + FSK shift, keying / bursts / period, constant-envelope) with a one-line hint AND the spectrogram as an image. The measurement between "found it" and "named it"; its headline is stored on the emitter.
- `listen` — the one-call way to hear something: preset + station front end + tune + start, and with `secs` the decodes, each decoder's health and a verdict (silence vs can't-sync vs syncs-but-no-decodes). Prefer it to chaining load_preset / set_block_param / tune / await_events.
- `decode` — run a decoder over a snapshot / capture instead of live RF: capture a burst once, then try dsd-fme, dmr, rtl433, pager, … on the same seconds.
- `trunk` — trunk following, a radio-owning mode like the analyzer (also the catalog preset `trunk-p25`, SVRCS site 2 by default): `start` takes a 9.6 MS/s window over a P25 system, decodes its control channel and follows every clear call (audio + a WAV per call); `status` = system, channel plan, calls on air and recent (talkgroup, source unit, enc, voice); `stop` gives the radio back. Encrypted calls are metadata only.
- `station` — the station profile: receiver `grid` (spot-map origin) and the per-band front-end table (antenna / gain / AGC) that `listen` and `sweep` apply on their own; `at_hz` shows the row for one frequency.
- `emitters` / `label_emitter` — the station's memory of the band: every transmitter the receiver's detector or a sweep has seen, merged, numbered and persisted (band, level, width, first/last seen, status new / identified / ignored). Your work queue is `emitters(status="new")`; record what you find with `label_emitter` (label + confidence + evidence), and ignore spurs so they stop coming back. `emitter_settings` reads / sets the SNR cutoff and prunes the noise (never labelled ones).
- `spectrogram` — time × frequency of a range: read the mode off its shape (CW dashes, RTTY's two tones, FT8 tone blocks, PSK31's thin line).
- `envelope` — on/off timeline at one frequency: Morse elements, beacon slots, bursts.
- `reference_image` — a preset's sigidwiki reference waterfall, to compare by eye.

Identify — the Signal Identification Guide (sigidwiki.com, ~600 signals), cached locally
- `sigwiki_identify` — rank candidates for what you measured (freq, bandwidth, mode, modulation); drawn as a card.
- `sigwiki_search` — find signals by words (name, description, location).
- `sigwiki_page` — one entry: description, frequencies, bandwidth, modes, its waterfall picture inline, sample audio on the card.

Decode
- `decodes` — structured decoder output by kind (ft8, wspr, aprs, adsb, ais, pager, cw, fldigi, rds, transcribe, trunk_text, …), newest 100 by default — page long logs with `limit` / `since_ms` / `query`; `reset_decodes` after retuning.
- `transcripts` — the on-disk history of every trunk-call (`trunk_text`) and live voice (`transcribe`) transcript, beyond what `decodes` holds: a time window + text `query` ("what happened overnight").
- `decoded_image` — a picture an image decoder made (WEFAX chart from the `wefax` preset), returned as an image you can read; list them with `decodes kind=image`.
- `await_events` — block until the next record of a kind lands (event plane; no polling or sleeping); also `jobs/<id>` for captures.
- `spot_map` — where FT8/FT4/WSPR stations heard are: map card + distance/bearing table.
- `transcribe` — speech-to-text on a voice preset (English).
- `listen_foreign` — a station that isn't in English: records the current audio, returns its language and transcript in its own script (multilingual Whisper); translate it for the user.
- `logs` — the daemon's recent log lines (raw decoder text, warnings, errors) by target.

Change the graph
- `list_blocks` (the running blocks, specs, live values) / `list_block_types` (every block type) / `get_flowgraph` → `swap_block` (replace one block in place) or `set_flowgraph` (any edit); `save_preset` keeps the result as a user preset.
- `flowdiag` — per-block throughput and ring fill: are samples actually moving?

Record and replay
- `start_capture_iq` / `start_capture_fft` / `start_capture_audio` — live-tee recordings; phase is preparing until recording starts. Wait for completion with `await_events(kind="jobs/<job_id>", include_retained=true, filter={"status":["done","failed","interrupted"]})`.
- `list_captures` → `replay_capture` — run the full chain on a recorded fixture (deterministic; no SDR).

Conversation
- `chat_post` — mirror a headless agent's turn into the operator's AI panel.
- `clear_ai_transcript` — empty the AI panel's conversation log for every viewer (also resets the in-app assistant's context).

Wideband search (wider than one span): `sweep(lo_hz, hi_hz, passes=3, force, restore)` → `emitters(status="new", lo_hz, hi_hz)` → for the interesting ones `inspect(emitter_id, force=true)` (features + spectrogram image; dig deeper with `snapshot` + `spectrum` / `spectrogram` / `envelope`, or a decoder preset + `await_events`) → `sigwiki_identify` → `label_emitter(id, label, confidence, evidence)`. Ask before taking the radio from an operator who is listening.

Habits: `status` before acting; `snapshot` once, then measure it several ways; unknown signal → `spectrum` + `spectrogram` → `sigwiki_identify` with everything you measured → `sigwiki_page` on the best candidates; tune with `carrier_hz` from a `spectrum` peak; confirm hardware changes with `source_readback`; wait with `await_events`, never sleep. Source: tools/ferrite-ctl/src/mcp.rs; REST in docs/02-protocol.md."#;

#[tool_handler]
impl ServerHandler for FerriteServer {
    fn get_info(&self) -> ServerInfo {
        ServerInfo::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::from_build_env())
            .with_protocol_version(ProtocolVersion::V_2025_03_26)
            .with_instructions(INSTRUCTIONS.to_string())
    }
}

/// Entry point — wires stdio to the tool-router and runs until the
/// client closes. Logs go to stderr; stdout is reserved for the MCP
/// JSON-RPC stream and a stray print here would corrupt the protocol.
pub async fn serve(http: Http) -> Result<()> {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .try_init();

    tracing::info!(base = %http.base, "ferrite-ctl mcp: serving on stdio");
    let server = FerriteServer::from_http(http);
    let service = server
        .serve(stdio())
        .await
        .map_err(|e| anyhow::anyhow!("mcp serve: {e}"))?;
    service.waiting().await.ok();
    Ok(())
}

#[cfg(test)]
mod instructions_tests {
    use super::*;

    /// The connect-time overview names every tool, so a new tool can't
    /// ship undiscoverable.
    #[test]
    fn instructions_name_every_tool() {
        let server =
            FerriteServer::from_http(Http::new(Client::new(), "http://127.0.0.1:1".into(), None));
        let missing: Vec<String> = server
            .tool_router
            .list_all()
            .into_iter()
            .map(|t| t.name.to_string())
            .filter(|n| !INSTRUCTIONS.contains(&format!("`{n}`")))
            .collect();
        assert!(
            missing.is_empty(),
            "tools missing from INSTRUCTIONS: {missing:?}"
        );
    }

    /// Shell-only tooling the in-app agent must never be pointed at: it
    /// has no shell, and the offline analysis package
    /// (`tools/analysis`, `ferrite-analyze`) is for operators / CI /
    /// Claude Code — the agent gets the same numbers from `spectrum`.
    const SHELL_ONLY: &[&str] = &[
        "`Read`",
        "Read tool",
        "Bash",
        "python",
        "fft_to_png",
        "fft_peaks",
        "ferrite-analyze",
        "ferrite_analyze",
        "tools/analysis",
    ];

    /// The agent has no shell: no tool may tell it to use one.
    #[test]
    fn no_tool_points_at_a_shell() {
        let server =
            FerriteServer::from_http(Http::new(Client::new(), "http://127.0.0.1:1".into(), None));
        for t in server.tool_router.list_all() {
            let d = t.description.as_deref().unwrap_or_default();
            for bad in SHELL_ONLY {
                assert!(!d.contains(bad), "tool {} mentions {bad}", t.name);
            }
        }
    }

    /// Nor may the server instructions (the agent's tool primer).
    #[test]
    fn instructions_never_point_at_shell_tooling() {
        for bad in SHELL_ONLY {
            assert!(!INSTRUCTIONS.contains(bad), "INSTRUCTIONS mention {bad}");
        }
    }
}

#[cfg(test)]
mod await_tests {
    use super::flatten_record;
    use serde_json::json;

    #[test]
    fn flatten_record_lifts_the_store_record_and_keeps_bare_payloads() {
        let wire = json!({
            "kind": "ft8", "seq": 7, "epoch": 3, "op": "add",
            "record": { "seq": 7, "epoch": 3, "at_ms": 100,
                        "data": { "msg": "CQ K1ABC FN42" },
                        "ctx": { "listen_hz": 7_074_000.0 } }
        });
        let flat = flatten_record(&wire, false);
        assert_eq!(flat["kind"], "ft8");
        assert_eq!(flat["op"], "add");
        assert_eq!(flat["seq"], 7);
        assert_eq!(flat["data"]["msg"], "CQ K1ABC FN42");
        assert_eq!(flat["ctx"]["listen_hz"], 7_074_000.0);
        assert_eq!(flat["retained"], false);
        let log = json!({ "target": "decoder::ft8", "level": "INFO", "message": "m", "at_ms": 1 });
        let flat = flatten_record(&log, true);
        assert_eq!(flat["message"], "m");
        assert_eq!(flat["retained"], true);
    }
}

#[cfg(test)]
mod listen_window_tests {
    use super::*;
    #[test]
    fn reads_only_retained_events_inside_listen_bounds() {
        let mut kind = json!({"recent":[{"seq":10},{"seq":11},{"seq":12},{"seq":13}]});
        filter_recent(
            &mut kind,
            &DecodesArgs {
                since_seq: Some(10),
                through_seq: Some(12),
                limit: Some(0),
                ..Default::default()
            },
        );
        assert_eq!(kind["recent"], json!([{"seq":11},{"seq":12}]));
        assert_eq!(kind["truncated"], false);
    }
}
