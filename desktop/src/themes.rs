use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::Path;

use serde::Serialize;
use tauri::{State, async_runtime::spawn_blocking};
use ym_stats::list_themes;

use crate::{CommandResult, Desktop, error_text};

#[derive(Serialize)]
pub(crate) struct ThemeEntry {
    id: String,
    title: String,
    revision: String,
}

#[tauri::command]
pub(crate) async fn theme_inventory(state: State<'_, Desktop>) -> CommandResult<Vec<ThemeEntry>> {
    let themes = state.paths.themes();
    spawn_blocking(move || {
        list_themes(Some(&themes), None).map(|listed| {
            listed
                .into_iter()
                .map(|(id, title)| ThemeEntry {
                    revision: revision(&themes.join(&id)),
                    id,
                    title,
                })
                .collect()
        })
    })
    .await
    .map_err(error_text)?
    .map_err(error_text)
}

fn revision(path: &Path) -> String {
    let mut hash = DefaultHasher::new();
    for file in [path.join("theme.json"), path.join("theme.css")] {
        stamp(&file, &mut hash);
    }
    if let Ok(templates) = path.join("templates").read_dir() {
        let mut files: Vec<_> = templates.flatten().map(|entry| entry.path()).collect();
        files.sort_unstable();
        for file in files {
            stamp(&file, &mut hash);
        }
    }
    format!("{:x}", hash.finish())
}

fn stamp(file: &Path, hash: &mut DefaultHasher) {
    file.file_name().hash(hash);
    if let Ok(meta) = file.metadata() {
        meta.len().hash(hash);
        meta.modified().ok().hash(hash);
    }
}
