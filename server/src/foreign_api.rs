//! `POST /api/transcribe/foreign` — what a foreign-language station is
//! saying. Records `secs` of the live session's audio (the same tee as
//! `capture audio`: no preset swap, no retune), sends it to the ASR
//! sidecar's multilingual Whisper, and returns the detected language and
//! the transcript in its own script (Chinese, Vietnamese, Spanish, …).
//! Translation is left to the caller — the AI reads it fine, and
//! Whisper's own translate task looped on broadcast audio.

use std::time::Duration;

use axum::extract::State;
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::app_state::AppState;
use crate::error::AppError;

/// Default and ceiling for the listen, seconds.
const DEFAULT_SECS: f64 = 45.0;
const MAX_SECS: f64 = 120.0;

#[derive(Debug, Default, Deserialize)]
pub struct ForeignReq {
    #[serde(default)]
    pub secs: Option<f64>,
    /// Pass through to the capture (tears down an active transcription).
    #[serde(default)]
    pub force: bool,
}

/// ISO 639-1 → English name, for the languages heard around here.
fn language_name(code: &str) -> &'static str {
    match code {
        "en" => "English",
        "zh" => "Chinese",
        "yue" => "Cantonese",
        "vi" => "Vietnamese",
        "es" => "Spanish",
        "tl" => "Tagalog",
        "ko" => "Korean",
        "ja" => "Japanese",
        "hi" => "Hindi",
        "pa" => "Punjabi",
        "fa" => "Persian",
        "ru" => "Russian",
        "pt" => "Portuguese",
        "ar" => "Arabic",
        "fr" => "French",
        "de" => "German",
        _ => "",
    }
}

pub async fn post_foreign(
    State(state): State<AppState>,
    Json(req): Json<ForeignReq>,
) -> Result<Json<Value>, AppError> {
    let secs = req.secs.unwrap_or(DEFAULT_SECS).clamp(5.0, MAX_SECS);
    let out =
        std::env::temp_dir().join(format!("ferrite-foreign-{}.wav", crate::capture::now_ms()));
    let job = state
        .start_capture_audio(crate::capture::CaptureAudioReq {
            duration_s: Some(secs),
            out: Some(out.display().to_string()),
            force: req.force,
            ..Default::default()
        })
        .await
        .map_err(|e| AppError::bad_request("FOREIGN_CAPTURE", format!("{e:?}")))?;
    let job = serde_json::to_value(&job).unwrap_or(Value::Null);
    let id = job["job_id"].as_str().unwrap_or("").to_string();
    // Wait out the recording.
    let deadline = tokio::time::Instant::now() + Duration::from_secs_f64(secs + 30.0);
    let path = loop {
        let j = state
            .captures()
            .get(&id)
            .await
            .and_then(|j| serde_json::to_value(&j).ok())
            .unwrap_or(Value::Null);
        match j["status"].as_str() {
            Some("done") => break j["output_path"].as_str().unwrap_or("").to_string(),
            Some("failed") => {
                return Err(AppError::bad_request(
                    "FOREIGN_CAPTURE",
                    j["error"].as_str().unwrap_or("capture failed").to_string(),
                ))
            }
            _ if tokio::time::Instant::now() > deadline => {
                return Err(AppError::bad_request(
                    "FOREIGN_CAPTURE",
                    "capture did not finish".to_string(),
                ))
            }
            _ => tokio::time::sleep(Duration::from_millis(500)).await,
        }
    };
    let bytes = tokio::fs::read(&path)
        .await
        .map_err(|e| AppError::bad_request("FOREIGN_CAPTURE", format!("{path}: {e}")))?;
    let _ = tokio::fs::remove_file(&path).await;
    let Some((pcm, rate)) = crate::call_transcribe::read_wav(&bytes) else {
        return Err(AppError::bad_request(
            "FOREIGN_CAPTURE",
            "the recording is not 16-bit PCM".to_string(),
        ));
    };
    let url = std::env::var("FERRITE_SHERPA_ASR_URL")
        .unwrap_or_else(|_| crate::call_transcribe::DEFAULT_URL.into());
    let reply = tokio::time::timeout(
        Duration::from_secs(120),
        crate::call_transcribe::transcribe(&url, &pcm, rate, "whisper"),
    )
    .await
    .map_err(|_| AppError::bad_request("FOREIGN_ASR", "the recogniser timed out".to_string()))?
    .map_err(|e| AppError::bad_request("FOREIGN_ASR", e.to_string()))?;
    let lang = reply["language"].as_str().unwrap_or("").to_string();
    Ok(Json(json!({
        "seconds": secs,
        "language": lang,
        "language_name": language_name(&lang),
        "text": reply["text"],
        "segments": reply["segments"],
        "note": "Transcript is in the station's own language and script; translate it yourself. Music shows as [Music] / lyrics.",
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_the_bay_areas_languages() {
        assert_eq!(language_name("zh"), "Chinese");
        assert_eq!(language_name("vi"), "Vietnamese");
        assert_eq!(language_name("xx"), "");
    }
}
