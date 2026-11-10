//! The last radio the operator selected, kept across daemon restarts.
//!
//! A restart used to come up on the `SineSource` placeholder, so every
//! rebuild meant another `device select` before any live work — and a
//! `listen` against the placeholder reported "dead band" instead of "no
//! radio". Now a successful hardware select writes its Soapy `args` to
//! `<state-dir>/radio.json`, and boot re-selects it in the background.
//! `FERRITE_NO_RADIO_RESTORE=1` skips the restore.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use ferrite_runtime::SourceConfig;
use serde_json::{json, Value};

use crate::app_state::AppState;

static PATH: OnceLock<PathBuf> = OnceLock::new();

/// How long the boot-time re-select may take (probe + open) before it's
/// abandoned — a missing or wedged radio must not hold up the daemon.
const RESTORE_TIMEOUT: Duration = Duration::from_secs(30);

/// Remember radios under `state_dir`. Without it nothing is kept.
pub fn init(state_dir: &Path) {
    let _ = PATH.set(state_dir.join("radio.json"));
}

/// The Soapy `args` of a hardware source, `None` for anything else.
fn hardware_args(src: &SourceConfig) -> Option<&str> {
    (src.type_name == "SoapySource")
        .then(|| src.params.get("args").and_then(Value::as_str))
        .flatten()
        .filter(|a| !a.is_empty())
}

/// Record `src` as the radio to restore, if it is one.
pub fn remember(src: &SourceConfig) {
    let (Some(path), Some(args)) = (PATH.get(), hardware_args(src)) else {
        return;
    };
    if let Err(e) = std::fs::write(path, json!({ "args": args }).to_string()) {
        tracing::warn!(path = %path.display(), error = %e, "radio memory: save failed");
    }
}

fn recall(path: &Path) -> Option<String> {
    let v: Value = serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()?;
    Some(v.get("args")?.as_str()?.to_string())
}

/// Re-select the remembered radio, in the background.
pub fn spawn_restore(state: AppState) {
    if std::env::var_os("FERRITE_NO_RADIO_RESTORE").is_some() {
        return;
    }
    let Some(args) = PATH.get().and_then(|p| recall(p)) else {
        return;
    };
    tokio::spawn(async move {
        let src = SourceConfig {
            type_name: "SoapySource".into(),
            params: json!({ "args": args }),
        };
        match tokio::time::timeout(RESTORE_TIMEOUT, state.patch_source(src)).await {
            Ok(Ok(_)) => {
                tracing::info!(target: "ai::activity", %args, "radio restored from the last session")
            }
            Ok(Err(e)) => {
                tracing::warn!(target: "ai::activity", %args, error = %format!("{e:#}"), "radio restore failed — `device select` it")
            }
            Err(_) => {
                tracing::warn!(target: "ai::activity", %args, "radio restore timed out — `device select` it (SDRplay: restart the service, then ferrited)")
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_hardware_sources_are_remembered() {
        let soapy = SourceConfig {
            type_name: "SoapySource".into(),
            params: json!({ "args": "driver=sdrplay,serial=X" }),
        };
        let sine = SourceConfig {
            type_name: "SineSource".into(),
            params: json!({ "args": "driver=sdrplay" }),
        };
        assert_eq!(hardware_args(&soapy), Some("driver=sdrplay,serial=X"));
        assert_eq!(hardware_args(&sine), None);

        let dir = std::env::temp_dir().join(format!("ferrite-radio-mem-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("radio.json");
        std::fs::write(&p, json!({ "args": "driver=sdrplay,serial=X" }).to_string()).unwrap();
        assert_eq!(recall(&p).as_deref(), Some("driver=sdrplay,serial=X"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
