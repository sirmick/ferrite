//! Image decoders (WEFAX now, SSTV next): where their pictures go and how
//! they're served.
//!
//! An image decoder writes its PNG itself (it owns the rows); the server
//! only tells it where — `<captures>/images/<mode>/` — by setting the
//! block's `image_dir` when the graph is composed (live) or recomposed
//! (offline `decode`). The decoder's `kind=image` records carry the
//! path; the UI and MCP fetch the picture via `GET /api/images/:mode/:file`.

use std::path::PathBuf;

use axum::extract::{Path, State};
use axum::response::{IntoResponse, Response};
use ferrite_runtime::FlowgraphDoc;
use serde_json::{json, Map, Value};

use crate::app_state::AppState;
use crate::error::AppError;

/// Decoder block type → the `mode` its pictures are filed under.
const IMAGE_BLOCKS: &[(&str, &str)] = &[("WefaxDemod", "wefax")];

impl AppState {
    /// `<captures>/images/<mode>`, created on demand.
    pub fn images_dir(&self, mode: &str) -> PathBuf {
        let dir = self.captures_dir().map_or_else(
            || PathBuf::from("/tmp/ferrite-captures/images").join(mode),
            |d| d.join("images").join(mode),
        );
        let _ = std::fs::create_dir_all(&dir);
        std::fs::canonicalize(&dir).unwrap_or(dir)
    }
}

/// Point every image decoder in `doc` that has no `image_dir` of its own
/// at `<captures>/images/<mode>`.
pub fn set_image_dirs(doc: &mut FlowgraphDoc, state: &AppState) {
    for decl in doc.blocks.values_mut() {
        let Some((_, mode)) = IMAGE_BLOCKS.iter().find(|(t, _)| *t == decl.type_name) else {
            continue;
        };
        let mut p = match decl.params.take() {
            Some(Value::Object(m)) => m,
            _ => Map::new(),
        };
        if p.get("image_dir")
            .and_then(Value::as_str)
            .is_none_or(str::is_empty)
        {
            p.insert(
                "image_dir".into(),
                json!(state.images_dir(mode).display().to_string()),
            );
        }
        decl.params = Some(Value::Object(p));
    }
}

fn safe(name: &str) -> bool {
    !name.is_empty()
        && !name.contains("..")
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
}

/// `GET /api/images/:mode/:file` — one decoded picture (`*.png`).
pub async fn get_image(
    State(state): State<AppState>,
    Path((mode, file)): Path<(String, String)>,
) -> Result<Response, AppError> {
    if !(safe(&mode) && safe(&file) && file.ends_with(".png")) {
        return Err(AppError::bad_request("IMAGE", "not an image name"));
    }
    let path = state.images_dir(&mode).join(&file);
    let bytes = tokio::fs::read(&path)
        .await
        .map_err(|e| AppError::not_found("IMAGE", format!("{mode}/{file}: {e}")))?;
    Ok((
        [
            (axum::http::header::CONTENT_TYPE, "image/png"),
            // Charts are rewritten while they paint.
            (axum::http::header::CACHE_CONTROL, "no-store"),
        ],
        bytes,
    )
        .into_response())
}

#[cfg(test)]
mod tests {
    use super::safe;

    #[test]
    fn only_plain_names_are_served() {
        assert!(safe("1794287838939-wefax.png"));
        assert!(!safe("../x.png"));
        assert!(!safe("a/b.png"));
        assert!(!safe(""));
    }
}
