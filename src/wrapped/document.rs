use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use chrono::{Datelike, Weekday};

use super::theme::{Vars, escape, substitute, vars};
use super::{Period, PosterFormat, PosterRange, export};
use crate::{path_suffix, write_atomic};

const PAGE: &str = include_str!("../../assets/templates/page.html");
const PREVIEW: &str = include_str!("../../assets/templates/preview.html");

/// A rendered snapshot. Saving, previewing and exporting reuse its data, covers and seed.
pub struct RenderedPoster {
    pub(super) range: PosterRange,
    pub(super) style: String,
    pub(super) seed: u64,
    pub(super) warning: Option<String>,
    pub(super) has_data: bool,
    pub(super) page: Vars,
}

impl RenderedPoster {
    pub fn range(&self) -> PosterRange {
        self.range
    }

    pub fn style(&self) -> &str {
        &self.style
    }

    pub fn seed(&self) -> u64 {
        self.seed
    }

    pub fn warning(&self) -> Option<&str> {
        self.warning.as_deref()
    }

    pub fn has_data(&self) -> bool {
        self.has_data
    }

    pub fn html(&self) -> Result<String> {
        substitute(PAGE, &self.page)
    }

    /// Full-size document suitable for an iframe's `srcdoc` with an empty `sandbox` attribute.
    pub fn frame_document(&self) -> Result<String> {
        let mut values = self.page.clone();
        values.insert("body_class".into(), "export".into());
        substitute(PAGE, &values)
    }

    /// Standalone preview shell, which can be loaded in a browser or a WebView.
    pub fn preview_html(&self) -> Result<String> {
        self.isolated_document(self.warning.as_deref())
    }

    fn isolated_document(&self, warning: Option<&str>) -> Result<String> {
        let warning = warning.map_or_else(String::new, |text| {
            format!(r#"<p role="status">{}</p>"#, escape(text))
        });
        substitute(
            PREVIEW,
            &vars([
                ("document", escape(&self.frame_document()?)),
                ("warning", warning),
            ]),
        )
    }

    pub fn default_output(&self, archive: &Path, format: PosterFormat) -> PathBuf {
        let (first, last) = self.range.dates();
        let period = self.range.period();
        let dates = if period == Period::Week
            && (first.weekday() != Weekday::Mon || (last - first).num_days() != 6)
        {
            format!("{first}--{last}")
        } else {
            first.to_string()
        };
        let variant = if self.style == "prism" {
            String::new()
        } else {
            format!("-{}", self.style)
        };
        archive.with_file_name(format!(
            "wrapped-{period}-{dates}{variant}.{}",
            format.suffix()
        ))
    }

    pub async fn save(&self, path: &Path, expected: Option<PosterFormat>) -> Result<()> {
        let extension =
            path_suffix(path).context("Укажите расширение .html, .png, .jpg или .jpeg")?;
        let format = extension.parse::<PosterFormat>()?;
        ensure!(
            expected.is_none_or(|selected| selected == format),
            "Формат должен соответствовать расширению"
        );
        match format {
            PosterFormat::Html => write_atomic(path, self.html()?.as_bytes()),
            _ => export::render(&self.isolated_document(None)?, path, &extension).await,
        }
    }

    pub fn save_preview(&self, path: &Path) -> Result<()> {
        ensure!(
            path_suffix(path).as_deref() == Some("html"),
            "Предпросмотр сохраняется с расширением .html"
        );
        write_atomic(path, self.preview_html()?.as_bytes())
    }
}
