//! Files commands: Sweep's Downloads duplicates and image thumbnails. Every other Files category is worked out
//! from the Disk Map scan (`cmd_lens`), so nothing here walks a location chosen by the UI.

use std::sync::Arc;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use limpa_core::clutter::{self, DUP_MIN_BYTES};
use tauri::{AppHandle, State};

use crate::commands::{Shared, blocking, run_scan, store};
use crate::dto::ScanResult;
use crate::registry::{ERR_UNKNOWN_ITEM, TASK_DUPLICATES};
use crate::state::lock;

const THUMB_PX: u32 = 160;

/// Duplicates inside `~/Downloads` only (the Sweep Files tile). Same registry task as the Disk Map duplicates
/// category (`lens_duplicates`), so "Revisar" opens the Disk Map manager on it with these results. Review-only:
/// the UI never pre-selects user files, and Run never touches them.
#[tauri::command]
pub async fn scan_download_dups(app: AppHandle, state: State<'_, Shared>) -> Result<ScanResult, String> {
    run_scan(app, &state, "duplicates", move |st, p| {
        let root = st.home.join("Downloads");
        let groups = if std::fs::metadata(&root).is_ok_and(|m| m.is_dir()) {
            clutter::duplicates(&root, DUP_MIN_BYTES, p)
        } else {
            Vec::new()
        };
        store(st, TASK_DUPLICATES, groups, p)
    })
    .await
}

/// PNG data URL (at most 160 px) of a scanned image, `None` when it can't be decoded or isn't an image.
#[tauri::command]
pub async fn thumb(state: State<'_, Shared>, id: u64) -> Result<Option<String>, String> {
    let st = Arc::clone(state.inner());
    blocking(move || {
        let path = lock(&st.registry).get(&[id]).0.pop().map(|(_, it)| it.path).ok_or(ERR_UNKNOWN_ITEM)?;
        if !clutter::is_image_path(&path) {
            return Ok(None);
        }
        Ok(clutter::thumbnail_png(&path, THUMB_PX).map(|png| format!("data:image/png;base64,{}", STANDARD.encode(png))))
    })
    .await
}
