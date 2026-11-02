//! Flowgraph JSON document — serde shape.
//!
//! This serde shape *is* the stable on-disk preset contract: the same
//! JSON file must parse identically in the native and browser builds,
//! so changing a field name/shape here breaks every existing preset.
//! Keys stay snake-ish lowercase (`environments`, `blocks`, `wires`) so
//! serde's default needs no `#[serde(rename)]` on this struct.

use serde::{
    de::{Error as _, SeqAccess, Visitor},
    ser::SerializeSeq,
    Deserialize, Deserializer, Serialize, Serializer,
};
use std::collections::BTreeMap;
use std::fmt;

// Wire is serialized as a JSON array `[src, dst]` for TS/JSON
// compatibility with the existing preset files, but the Rust type is a
// struct so call sites can use named field access and grow the type
// later without touching every consumer.

/// Where a flowgraph (or half of one) runs.
///
/// `Browser` = WASM runtime in the browser. `Node` = native runtime
/// (`ferrited`); the `node` wire value is historical and kept for
/// preset-file compatibility — renaming it to `native` is a preset
/// migration, not a code-only change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Environment {
    Browser,
    Node,
}

/// One block instance inside a flowgraph doc. `type` names a block type
/// in the registry; `params` is whatever JSON the block's `ParamSpec`
/// accepts.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BlockInstanceDecl {
    /// Type name, matches a `BlockSpec::type_name` in the registry.
    #[serde(rename = "type")]
    pub type_name: String,
    /// Raw params blob — deserialised per-block at instantiation time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<serde_json::Value>,
    /// Hard-override params for the source placeholder. Unlike
    /// `params` (which act as **hints** that *lose* to the live
    /// `SourceConfig` during `compose_source`), `force_params` *win*
    /// over the live state. Use sparingly — only when the preset
    /// genuinely demands a specific source setting (e.g. `wbam`
    /// needs `agc=false` to dodge the AGC-pumping pathology
    /// on AM envelopes regardless of what the operator had set
    /// before). Ignored on non-source blocks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub force_params: Option<serde_json::Value>,
    /// Per-instance environment override. Pins a block with
    /// [`Placement::Either`](ferrite_blocks::Placement::Either) to one
    /// side of a cross-env split; required for such blocks in any doc
    /// that [`split_for_environment`](crate::env_split::split_for_environment)
    /// will carve. Omitted for hardware-pinned blocks (their
    /// `BlockSpec::placement` already decides).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placement: Option<Environment>,
    /// Optional gate for [`apply_profile`](crate::apply_profile). When
    /// present, every `(key, expected)` pair must match the
    /// corresponding well-known field on the active `Profile` or this
    /// block — together with every wire touching it — is dropped from
    /// the doc before env_split runs. Unknown keys are treated as
    /// non-gating (forward-compat). Today the only well-known key is
    /// `"audio"` (bool); tag audio-chain blocks with
    /// `"when": { "audio": true }` so a profile with `audio: false`
    /// strips them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<std::collections::BTreeMap<String, serde_json::Value>>,
    /// Optional semantic tag marking a block on the audio spine for
    /// [`apply_profile`](crate::apply_profile)'s `audio_split` cut.
    /// Well-known roles: `"demod"`, `"audio"` (audio-rate resample),
    /// `"nr"` (noise reduction), `"transcribe"` (the STT tap). The split
    /// moves every tagged block to the same side, keeping the
    /// node↔browser boundary a single monotonic crossing — no preset
    /// JSON edit needed to run the chain headless or fully in-browser.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placement_role: Option<String>,
}

/// Wire — `src → dst`, each endpoint a `"block_id.port"` string.
///
/// Serialized as a JSON array `["src.out", "dst.in"]` for TS
/// compatibility. The struct form gives Rust callers named field access
/// and leaves room to grow (e.g. future metadata) without touching every
/// consumer.
///
/// The `dst` string can also carry a `"ui:<name>"` sentinel marking a
/// UI-terminal sink: the split pass inserts a `WsBridgeTx` on the
/// producing side and drops the wire on the consuming side. See
/// [`Wire::ui_sink_name`] and `env_split::split_for_environment`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wire {
    pub src: String,
    pub dst: String,
}

impl Wire {
    /// Build a wire from two endpoints.
    #[must_use]
    pub fn new(src: impl Into<String>, dst: impl Into<String>) -> Self {
        Self {
            src: src.into(),
            dst: dst.into(),
        }
    }

    /// `Some(name)` if `dst` is a `"ui:<name>"` UI-terminal sink.
    #[must_use]
    pub fn ui_sink_name(&self) -> Option<&str> {
        self.dst.strip_prefix("ui:")
    }
}

impl Serialize for Wire {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let mut seq = s.serialize_seq(Some(2))?;
        seq.serialize_element(&self.src)?;
        seq.serialize_element(&self.dst)?;
        seq.end()
    }
}

impl<'de> Deserialize<'de> for Wire {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct WireVisitor;

        impl<'de> Visitor<'de> for WireVisitor {
            type Value = Wire;

            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a JSON array [src, dst]")
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Wire, A::Error> {
                let src: String = seq
                    .next_element()?
                    .ok_or_else(|| A::Error::invalid_length(0, &self))?;
                let dst: String = seq
                    .next_element()?
                    .ok_or_else(|| A::Error::invalid_length(1, &self))?;
                if seq.next_element::<serde_json::Value>()?.is_some() {
                    return Err(A::Error::invalid_length(3, &self));
                }
                Ok(Wire { src, dst })
            }
        }

        d.deserialize_seq(WireVisitor)
    }
}

/// One catalog variant of a base flowgraph (see
/// `docs/14-fldigi-catalog-variants.md`, D-V1). A variant shares the
/// base's sample / thumbnail / sigwiki ref and overlays `patch` —
/// `block_id → { param_key: value, … }` — onto the base blocks. The
/// resolved slug is `${doc.name}-${id}` (hard cut, no bare fallback).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VariantDecl {
    /// Stable per-variant id; slug suffix. Unique within the doc.
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Exactly one variant per doc is the default; its resolved params
    /// must equal the base's inline `blocks.*.params` (validator D-V5).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub default: bool,
    /// `block_id → { param_key: value }` overlaid on the base blocks.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub patch: BTreeMap<String, serde_json::Value>,
}

/// Top-level flowgraph document. Use [`FlowgraphDoc::from_json`] to load
/// from a slice.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FlowgraphDoc {
    #[serde(rename = "$schema", default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<String>,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Plain-prose preset-level note for ferrite-ai. Answers "when
    /// would I pick this preset? what signal does it expect? any
    /// gotchas?" Injected into the system prompt when this preset is
    /// active. 3–6 sentences. Empty during the schema rollout
    /// (see `docs/13-ai-notes-migration.md`); a vitest assertion will
    /// require non-empty once the backfill finishes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ai_notes: Option<String>,
    pub environments: Vec<Environment>,
    /// Catalog grouping key (2-level catalog, D-V6). Optional during
    /// rollout; the validator will require it on catalog-visible docs
    /// in Phase 2.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    /// Catalog variants (D-V1). Empty = a singleton preset (no
    /// expansion). When non-empty, exactly one carries `default: true`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub variants: Vec<VariantDecl>,
    /// Repo-relative path to the audio sample surfaced in the catalog.
    /// Previously silent-dropped by serde (Rust never modelled it) —
    /// modelled now so the corpus validator can assert it resolves and
    /// so a Rust round-trip no longer destroys it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sample_path: Option<String>,
    /// Repo-relative path to the spectrum/waterfall thumbnail.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal_wiki_image: Option<String>,
    /// sigidwiki page URL drawn as a catalog link.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal_wiki_url: Option<String>,
    /// `false` keeps a doc loadable by name but out of the UI catalog
    /// (test canaries / dev graphs). Absent = visible.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog_visible: Option<bool>,
    /// A radio-owning mode (`trunk`): like the spectrum analyzer (whose
    /// stepped `src` makes it the `analyzer` mode implicitly) it takes the
    /// whole radio — `tune` / `listen` answer `RADIO_BUSY` unless forced,
    /// and leaving it restores the receiver preset it displaced. See
    /// [`crate::radio_mode`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub radio_mode: Option<String>,
    /// Block id → declaration. `BTreeMap` keeps iteration deterministic
    /// (important for scheduler output ordering and for snapshot tests).
    pub blocks: BTreeMap<String, BlockInstanceDecl>,
    pub wires: Vec<Wire>,
}

impl FlowgraphDoc {
    /// Parse a flowgraph from raw JSON bytes.
    pub fn from_json(bytes: &[u8]) -> anyhow::Result<Self> {
        Ok(serde_json::from_slice(bytes)?)
    }

    /// Serialise to pretty JSON — useful for round-trip tests + snapshot
    /// diffs. Production callers usually want `serde_json::to_vec`.
    pub fn to_json_pretty(&self) -> anyhow::Result<String> {
        Ok(serde_json::to_string_pretty(self)?)
    }

    /// Overlay a variant `patch` (`block_id → { param_key: value }`)
    /// onto this doc's blocks, shallow-merging each touched block's
    /// `params` (patch wins). Patches on a block this doc doesn't
    /// declare are ignored — the corpus validator (D-V5) rejects those
    /// at PR time, so reaching one here means a hand-loaded preset; do
    /// the safe thing rather than panic. Behaviourally identical to
    /// the browser `applyVariantPatch` (the two must not drift).
    pub fn apply_variant_patch(&mut self, patch: &BTreeMap<String, serde_json::Value>) {
        for (block_id, param_patch) in patch {
            let Some(block) = self.blocks.get_mut(block_id) else {
                continue;
            };
            let Some(patch_obj) = param_patch.as_object() else {
                continue;
            };
            let base = block
                .params
                .get_or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
            if let Some(base_obj) = base.as_object_mut() {
                for (k, v) in patch_obj {
                    base_obj.insert(k.clone(), v.clone());
                }
            } else {
                *base = serde_json::Value::Object(patch_obj.clone());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WBFM: &[u8] = include_bytes!("../../flowgraphs/wbfm.json");
    const WBAM: &[u8] = include_bytes!("../../flowgraphs/wbam.json");

    #[test]
    fn parses_shipped_wbfm_preset() {
        let doc = FlowgraphDoc::from_json(WBFM).expect("wbfm.json parses");
        assert_eq!(doc.name, "wbfm");
        // wbfm.json is authored cross-env: SoapySource + channelizer +
        // FFT tap on node, FM demod + RealF32Decimator + AudioSink on
        // browser. The FFT tap terminates at `ui:fft`; env_split
        // synthesizes the Tx on load. `chan.out → demod.in` is the env
        // crossing (still IQ at 240 kS/s).
        assert_eq!(
            doc.environments,
            vec![Environment::Node, Environment::Browser]
        );
        assert_eq!(
            doc.blocks.keys().cloned().collect::<Vec<_>>(),
            vec![
                "audio",
                "audio_nr",
                "audio_tee",
                "chan",
                "decim",
                "demod",
                "fft",
                "logmag",
                "rds",
                "rssi",
                "shaper",
                "src",
                "tee"
            ],
        );
        // Phase B2 audit: dual demods collapsed into a single node-side
        // FmDemod + TeeRealF32 (`audio_tee`) feeding both the RDS
        // decoder and the browser audio chain across a `WsBridgeTxF32`
        // pair. Removes `chan_tee` and `demod_rds`; adds `audio_tee`.
        // +1 wire vs. B2: the `AudioShaper` (15 kHz LPF + DC block) now
        // sits on the audio branch — `audio_tee.out1 → shaper → decim`.
        // (The `SignalList` watchlist tap is no longer authored here — it's
        // synthesised at compose by `inject_signal_list_taps`.)
        assert_eq!(doc.wires.len(), 15);
        // Spot-check one block's params survived the round-trip. Demod
        // now runs at the 240 kHz channel rate, not the 48 kHz audio
        // rate — the RealF32Decimator handles the final drop.
        let demod = doc.blocks.get("demod").expect("demod block present");
        assert_eq!(demod.type_name, "FmDemod");
        let params = demod.params.as_ref().expect("demod has params");
        assert_eq!(params["sample_rate_hz"].as_f64(), Some(240_000.0));
        assert_eq!(params["max_deviation_hz"].as_f64(), Some(75_000.0));
        // Spot-check placements: chan pinned to node; audio explicitly
        // pinned to browser (audit fix — see Phase A2 in PR audit) so
        // the JSON is self-documenting rather than leaning on env_split
        // to infer placement from the WasmOnly spec.
        assert_eq!(
            doc.blocks.get("chan").unwrap().placement,
            Some(Environment::Node)
        );
        assert_eq!(
            doc.blocks.get("audio").unwrap().placement,
            Some(Environment::Browser)
        );
        // UI-terminal FFT wire is the sentinel form. The raw preset wires
        // `logmag.out → ui:fft` directly; the `SignalList` watchlist tap is
        // spliced in at compose by `inject_signal_list_taps`, not authored.
        assert!(doc
            .wires
            .iter()
            .any(|w| w.src == "logmag.out" && w.dst == "ui:fft"));
    }

    #[test]
    fn parses_shipped_wbam_preset() {
        let doc = FlowgraphDoc::from_json(WBAM).expect("wbam.json parses");
        assert_eq!(doc.name, "wbam");
        // Same cross-env shape as wbfm: Soapy source + FFT tap on node,
        // demod + audio on browser — the receivers pane toggle relies
        // on this symmetry for a clean demod-only reconfigure.
        assert_eq!(
            doc.environments,
            vec![Environment::Node, Environment::Browser]
        );
        assert_eq!(
            doc.blocks.keys().cloned().collect::<Vec<_>>(),
            vec![
                "audio", "audio_nr", "chan", "demod", "fft", "logmag", "resamp", "shaper", "src",
                "tee",
            ],
        );
        let demod = doc.blocks.get("demod").expect("demod block present");
        assert_eq!(demod.type_name, "AmDemod");
        let params = demod.params.as_ref().expect("demod has params");
        assert_eq!(params["sample_rate_hz"].as_f64(), Some(12_000.0));
        assert_eq!(params["audio_gain"].as_f64(), Some(80.0));
        // `audio_nr` is the full HF-AM stack (blanker + notch + spectral
        // + neural) — added to fix the audible AGC-pumping that the
        // bare AmDemod can't hide. See flowgraphs/wbam.json.
        let nr = doc.blocks.get("audio_nr").expect("audio_nr block present");
        assert_eq!(nr.type_name, "AudioNrMono");
    }

    #[test]
    fn wbfm_and_wbam_have_identical_source_blocks() {
        // Receivers-pane toggle contract: swapping wbfm↔wbam must
        // leave `src` byte-identical so the runtime's diff plan
        // scopes the reconfigure to the browser half.
        let fm = FlowgraphDoc::from_json(WBFM).unwrap();
        let am = FlowgraphDoc::from_json(WBAM).unwrap();
        let fm_src = fm.blocks.get("src").expect("wbfm has src");
        let am_src = am.blocks.get("src").expect("wbam has src");
        assert_eq!(fm_src.type_name, am_src.type_name);
        assert_eq!(fm_src.params, am_src.params);
        assert_eq!(fm_src.placement, am_src.placement);
    }

    #[test]
    fn round_trips_through_serde() {
        let doc = FlowgraphDoc::from_json(WBFM).unwrap();
        let out = doc.to_json_pretty().unwrap();
        let doc2 = FlowgraphDoc::from_json(out.as_bytes()).unwrap();
        assert_eq!(doc.name, doc2.name);
        assert_eq!(doc.environments, doc2.environments);
        assert_eq!(doc.blocks.len(), doc2.blocks.len());
        assert_eq!(doc.wires, doc2.wires);
    }

    #[test]
    fn rejects_garbage() {
        assert!(FlowgraphDoc::from_json(b"not json at all").is_err());
        assert!(FlowgraphDoc::from_json(b"{}").is_err()); // missing required fields
    }

    #[test]
    fn wire_round_trips_as_two_element_array() {
        let w: Wire = serde_json::from_str(r#"["a.out", "b.in"]"#).unwrap();
        assert_eq!(w.src, "a.out");
        assert_eq!(w.dst, "b.in");
        let back = serde_json::to_string(&w).unwrap();
        assert_eq!(back, r#"["a.out","b.in"]"#);
    }

    #[test]
    fn wire_ui_sink_name_strips_prefix() {
        let w = Wire::new("src.out", "ui:waterfall");
        assert_eq!(w.ui_sink_name(), Some("waterfall"));
        assert_eq!(Wire::new("src.out", "sink.in").ui_sink_name(), None);
    }

    #[test]
    fn wire_rejects_three_element_array() {
        let err = serde_json::from_str::<Wire>(r#"["a.out", "b.in", "extra"]"#);
        assert!(err.is_err());
    }

    #[test]
    fn environment_json_values_are_stable() {
        // Must serialise as the lowercase strings `"browser"` / `"node"`
        // — these are the on-disk preset wire values. Any drift here
        // breaks cross-env preset loading.
        let browser = serde_json::to_string(&Environment::Browser).unwrap();
        let node = serde_json::to_string(&Environment::Node).unwrap();
        assert_eq!(browser, "\"browser\"");
        assert_eq!(node, "\"node\"");
    }
}
