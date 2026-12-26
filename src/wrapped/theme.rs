use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use anyhow::{Context, Result, bail, ensure};
use include_dir::{Dir, include_dir};
use rand::Rng;
use rand::seq::IndexedRandom;
use regex::Regex;
use serde::Deserialize;
use serde_json::Value;

use super::markup::fragment_text;
use super::{Period, geometry};

static ASSETS: Dir<'_> = include_dir!("$CARGO_MANIFEST_DIR/assets");
static IDENT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z][a-z0-9-]{0,47}$").unwrap());
static COLOR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^#(?:[0-9a-fA-F]{3}|[0-9a-fA-F]{6})$").unwrap());
static SLOT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\$(?:\$|\{([A-Za-z_][A-Za-z_0-9]*)\}|([A-Za-z_][A-Za-z_0-9]*)|())").unwrap()
});
const DIVIDERS: [&str; 5] = ["straight", "jagged", "diagonal", "stepped", "wave"];
const SECTIONS: [&str; 9] = [
    "cover",
    "tracks",
    "artists",
    "activity",
    "genres",
    "contexts",
    "albums",
    "months",
    "discoveries",
];
const OPTIONAL_SECTIONS: &[&str] = &[
    "extras",
    "extra_discoveries",
    "extra_returned",
    "extra_unexpected",
];

fn optional_sections(period: Period) -> &'static [&'static str] {
    match period {
        Period::Day => OPTIONAL_SECTIONS,
        Period::Week => &OPTIONAL_SECTIONS[1..],
        _ => &[],
    }
}

pub(super) type Vars = BTreeMap<String, String>;

pub(super) fn vars<const N: usize>(fields: [(&str, String); N]) -> Vars {
    fields
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value))
        .collect()
}

pub(super) fn escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#x27;")
}

#[derive(Clone)]
pub(super) struct Resources {
    asset_root: Option<PathBuf>,
    themes: BTreeMap<String, Option<PathBuf>>,
}

impl Resources {
    pub fn built_in() -> Self {
        let themes = ASSETS
            .get_dir("themes")
            .into_iter()
            .flat_map(Dir::dirs)
            .filter_map(|entry| {
                let id = entry.path().file_name()?.to_str()?;
                (IDENT.is_match(id) && entry.get_file(entry.path().join("theme.json")).is_some())
                    .then(|| (id.to_owned(), None))
            })
            .collect();
        Self {
            asset_root: None,
            themes,
        }
    }

    pub fn new(themes_dir: Option<&Path>, assets_dir: Option<&Path>) -> Result<Self> {
        let asset_root = assets_dir
            .map(Path::to_owned)
            .or_else(|| std::env::var_os("YM_STATS_ASSETS_DIR").map(PathBuf::from))
            .or_else(bundled_assets);
        if let Some(path) = &asset_root {
            ensure!(
                path.is_dir(),
                "Каталог ресурсов не найден: {}",
                path.display()
            );
        }
        let mut themes = Self::built_in().themes;
        if let Some(root) = &asset_root {
            discover(&root.join("themes"), &mut themes)?;
            if root
                .file_name()
                .is_some_and(|name| name == "wrapped_assets")
                && let Some(parent) = root.parent()
            {
                discover(&parent.join("themes"), &mut themes)?;
            }
        }
        if let Some(path) = themes_dir {
            ensure!(
                !path.exists() || path.is_dir(),
                "Путь к темам должен быть каталогом: {}",
                path.display()
            );
        }
        discover(themes_dir.unwrap_or(Path::new("themes")), &mut themes)?;
        Ok(Self { asset_root, themes })
    }

    fn asset(&self, name: &str) -> Result<Option<String>> {
        if let Some(root) = &self.asset_root
            && let Some(file) = optional_file(&root.join(name))?
        {
            return Ok(Some(file));
        }
        ASSETS
            .get_file(name)
            .map(|file| {
                file.contents_utf8()
                    .map(str::to_owned)
                    .with_context(|| format!("Ресурс {name} не в UTF-8"))
            })
            .transpose()
    }

    fn plugin(&self, style: &str, name: &str) -> Result<Option<String>> {
        match self
            .themes
            .get(style)
            .with_context(|| format!("Неизвестная тема: {style}"))?
        {
            Some(root) => optional_file(&root.join(name)),
            None => self.asset(&format!("themes/{style}/{name}")),
        }
    }

    pub fn list(&self) -> BTreeMap<String, String> {
        self.themes
            .keys()
            .map(|style| {
                let name = self
                    .plugin(style, "theme.json")
                    .ok()
                    .flatten()
                    .and_then(|text| {
                        serde_json::from_str::<Value>(text.trim_start_matches('\u{feff}')).ok()
                    })
                    .and_then(|json| {
                        json["name"]
                            .as_str()
                            .filter(|name| !name.is_empty())
                            .map(str::to_owned)
                    })
                    .unwrap_or_else(|| style.clone());
                (style.clone(), name)
            })
            .collect()
    }

    pub fn load(&self, style: &str) -> Result<Theme> {
        ensure!(IDENT.is_match(style), "Неверное имя темы: {style}");
        let defaults = self
            .asset("themes/_defaults.json")?
            .context("Нет themes/_defaults.json")?;
        let plugin = self
            .plugin(style, "theme.json")?
            .context("Нет theme.json")?;
        let mut config: Value = serde_json::from_str(defaults.trim_start_matches('\u{feff}'))?;
        merge(
            &mut config,
            serde_json::from_str(plugin.trim_start_matches('\u{feff}'))?,
        );
        let settings: Settings =
            serde_json::from_value(config).with_context(|| format!("Настройки темы {style}"))?;
        settings.validate()?;
        let base = self.asset("poster.css")?.context("Нет poster.css")?;
        let custom = self.plugin(style, "theme.css")?.unwrap_or_default();
        ensure!(
            !base.to_ascii_lowercase().contains("</style")
                && !custom.to_ascii_lowercase().contains("</style"),
            "Таблица стилей содержит закрывающий тег style"
        );
        Ok(Theme {
            resources: self.clone(),
            id: style.to_owned(),
            settings,
            css: format!(
                "{}\n{}",
                base.trim_start_matches('\u{feff}'),
                custom.trim_start_matches('\u{feff}')
            ),
        })
    }
}

fn bundled_assets() -> Option<PathBuf> {
    let executable = std::env::current_exe().ok()?;
    let directory = executable.parent()?;
    let adjacent = directory.join("wrapped_assets");
    if adjacent.is_dir() {
        return Some(adjacent);
    }
    #[cfg(target_os = "linux")]
    let packaged = directory.join("../lib/YM Stats/wrapped_assets");
    #[cfg(target_os = "macos")]
    let packaged = directory.join("../Resources/wrapped_assets");
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    let packaged = adjacent;
    packaged.is_dir().then_some(packaged)
}

fn discover(path: &Path, themes: &mut BTreeMap<String, Option<PathBuf>>) -> Result<()> {
    if path.is_dir() {
        for entry in std::fs::read_dir(path)? {
            let entry = entry?.path();
            if let Some(id) = entry.file_name().and_then(|name| name.to_str())
                && IDENT.is_match(id)
                && entry.join("theme.json").is_file()
            {
                themes.insert(id.to_owned(), Some(entry));
            }
        }
    }
    Ok(())
}

fn optional_file(path: &Path) -> Result<Option<String>> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("Чтение {}", path.display())),
    }
}

fn merge(base: &mut Value, updates: Value) {
    match (base, updates) {
        (Value::Object(base), Value::Object(updates)) => {
            for (key, value) in updates {
                merge(base.entry(key).or_insert(Value::Null), value);
            }
        }
        (base, value) => *base = value,
    }
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Settings {
    #[serde(rename = "name")]
    _name: String,
    #[serde(rename = "description")]
    _description: String,
    pub random: RandomSettings,
    pub palette: Palette,
    pub details: Details,
    pub layout: Layout,
    pub typography: Typography,
    pub sections: BTreeMap<String, Section>,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RandomSettings {
    pub palette: bool,
    pub accent: bool,
    pub pattern: bool,
    pub decoration: bool,
    pub position: bool,
    pub scale: bool,
    pub rotation: bool,
    pub dividers: bool,
    pub divider_type: bool,
    pub rounding: bool,
    pub spacing: bool,
    pub typography: bool,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Palette {
    pub colors: Vec<String>,
    pub hue: [f64; 2],
    pub saturation: [f64; 2],
    pub lightness: [f64; 2],
    pub dark_lightness: [f64; 2],
    pub dark_fraction: f64,
    pub accent_colors: Vec<String>,
    pub accent_hues: Vec<f64>,
    pub ink_dark: String,
    pub ink_light: String,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Details {
    pub patterns: Vec<String>,
    pub accents: Vec<String>,
    pub anchors: Vec<[f64; 2]>,
    pub accent_anchors: Vec<[f64; 2]>,
    pub jitter: f64,
    pub scale: [f64; 2],
    pub rotation: [f64; 2],
    pub accent_rotation: [f64; 2],
    pub pattern_opacity: f64,
    pub accent_opacity: f64,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Layout {
    pub positioning: String,
    pub divider: String,
    pub divider_choices: Vec<String>,
    pub horizontal_jitter: f64,
    pub vertical_jitter: f64,
    pub gap: f64,
    pub radius: f64,
    pub thumbnail_radius: f64,
    pub chart_radius: f64,
    pub padding_scale: f64,
    pub gap_range: Vec<f64>,
    pub radius_range: Vec<f64>,
    pub thumbnail_radius_range: Vec<f64>,
    pub chart_radius_range: Vec<f64>,
    pub padding_scale_range: Vec<f64>,
    pub canvas: String,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Typography {
    body: Vec<String>,
    heading: Vec<String>,
    numbers: Vec<String>,
    heading_weight: f64,
    heading_tracking: f64,
    heading_scale: f64,
    body_scale: f64,
    numbers_scale: f64,
    uppercase_headings: bool,
    variants: Vec<TypographyVariant>,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct TypographyVariant {
    body: Option<Vec<String>>,
    heading: Option<Vec<String>>,
    numbers: Option<Vec<String>>,
    heading_weight: Option<f64>,
    heading_tracking: Option<f64>,
    heading_scale: Option<f64>,
    body_scale: Option<f64>,
    numbers_scale: Option<f64>,
    uppercase_headings: Option<bool>,
}

#[derive(Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Section {
    pub title: Option<String>,
    pub color: Option<String>,
    pub ink: Option<String>,
    pub accent_color: Option<String>,
    pub pattern: Option<String>,
    pub decoration: Option<String>,
    pub radius: Option<f64>,
}

fn range(values: &[f64], min: f64, max: f64, label: &str) -> Result<()> {
    ensure!(
        values.len() == 2
            && values[0] <= values[1]
            && values.iter().all(|n| (min..=max).contains(n)),
        "Допустимый диапазон {label}: {min}–{max}"
    );
    Ok(())
}

impl Settings {
    fn validate(&self) -> Result<()> {
        let p = &self.palette;
        let d = &self.details;
        let l = &self.layout;
        for color in
            p.colors
                .iter()
                .chain(&p.accent_colors)
                .chain([&p.ink_dark, &p.ink_light, &l.canvas])
        {
            ensure!(COLOR.is_match(color), "Неверный цвет: {color}");
        }
        range(&p.hue, -360., 720., "palette.hue")?;
        for values in [&p.lightness, &p.dark_lightness, &p.saturation] {
            range(values, 0., 1., "palette")?;
        }
        ensure!(
            (0. ..=1.).contains(&p.dark_fraction)
                && p.accent_hues
                    .iter()
                    .all(|hue| (-360. ..=720.).contains(hue)),
            "Неверный спектр"
        );
        ensure!(
            d.patterns
                .iter()
                .chain(&d.accents)
                .all(|value| IDENT.is_match(value)),
            "Неверное имя узора"
        );
        ensure!(
            [&d.anchors, &d.accent_anchors]
                .iter()
                .all(|anchors| !anchors.is_empty()
                    && anchors.iter().flatten().all(|n| (0. ..=100.).contains(n))),
            "Координаты узоров должны быть от 0 до 100",
        );
        range(&d.scale, 0.2, 3., "details.scale")?;
        range(&d.rotation, -360., 360., "details.rotation")?;
        range(&d.accent_rotation, -360., 360., "details.accent_rotation")?;
        ensure!(
            (0. ..=25.).contains(&d.jitter)
                && (0. ..=1.).contains(&d.pattern_opacity)
                && (0. ..=1.).contains(&d.accent_opacity),
            "Неверное смещение или прозрачность узора"
        );
        ensure!(
            std::iter::once(&l.divider)
                .chain(&l.divider_choices)
                .all(|mode| DIVIDERS.contains(&mode.as_str())),
            "Неизвестный вид разделителя"
        );
        ensure!(
            ["auto", "template", "generated"].contains(&l.positioning.as_str()),
            "Неверное позиционирование"
        );
        for (value, min, max, variants) in [
            (l.horizontal_jitter, 0., 70., &[][..]),
            (l.vertical_jitter, 0., 40., &[][..]),
            (l.gap, 0., 28., &l.gap_range),
            (l.radius, 0., 80., &l.radius_range),
            (l.thumbnail_radius, 0., 80., &l.thumbnail_radius_range),
            (l.chart_radius, 0., 80., &l.chart_radius_range),
            (l.padding_scale, 0.5, 2., &l.padding_scale_range),
        ] {
            ensure!((min..=max).contains(&value), "Неверный размер в layout");
            if !variants.is_empty() {
                range(variants, min, max, "layout")?;
            }
        }
        self.typography.validate()?;
        for variant in &self.typography.variants {
            self.typography.with(variant).validate()?;
        }
        for (name, section) in &self.sections {
            ensure!(
                SECTIONS.contains(&name.as_str()) || OPTIONAL_SECTIONS.contains(&name.as_str()),
                "Неизвестный блок: {name}"
            );
            ensure!(
                [&section.color, &section.ink, &section.accent_color]
                    .into_iter()
                    .flatten()
                    .all(|value| COLOR.is_match(value)),
                "Неверный цвет блока {name}"
            );
            ensure!(
                [&section.pattern, &section.decoration]
                    .into_iter()
                    .flatten()
                    .all(|value| IDENT.is_match(value)),
                "Неверный узор блока {name}"
            );
            ensure!(
                section
                    .radius
                    .is_none_or(|value| (0. ..=80.).contains(&value)),
                "Неверное скругление блока {name}"
            );
        }
        Ok(())
    }

    pub fn resolve(&mut self, rng: &mut impl Rng) {
        let l = &mut self.layout;
        if self.random.divider_type
            && let Some(divider) = l.divider_choices.choose(rng)
        {
            l.divider = divider.clone();
        }
        for (enabled, target, limits) in [
            (self.random.rounding, &mut l.radius, &l.radius_range),
            (
                self.random.rounding,
                &mut l.thumbnail_radius,
                &l.thumbnail_radius_range,
            ),
            (
                self.random.rounding,
                &mut l.chart_radius,
                &l.chart_radius_range,
            ),
            (self.random.spacing, &mut l.gap, &l.gap_range),
            (
                self.random.spacing,
                &mut l.padding_scale,
                &l.padding_scale_range,
            ),
        ] {
            if enabled && let [min, max] = limits.as_slice() {
                *target = rng.random_range(*min..=*max);
            }
        }
        if self.random.typography
            && let Some(variant) = self.typography.variants.choose(rng)
        {
            self.typography = self.typography.with(variant);
        }
    }

    pub fn poster_vars(&self) -> Vars {
        let (l, t, d) = (&self.layout, &self.typography, &self.details);
        let body = family(&t.body, "sans-serif");
        vars([
            ("canvas", l.canvas.clone()),
            ("gap", cqw(l.gap)),
            ("radius", cqw(l.radius)),
            ("thumbnail_radius", cqw(l.thumbnail_radius)),
            ("chart_radius", cqw(l.chart_radius)),
            ("padding_scale", l.padding_scale.to_string()),
            ("heading_family", family(&t.heading, &body)),
            ("number_family", family(&t.numbers, &body)),
            ("body_family", body),
            ("heading_weight", t.heading_weight.to_string()),
            ("heading_tracking", format!("{}em", t.heading_tracking)),
            ("heading_scale", t.heading_scale.to_string()),
            ("body_scale", t.body_scale.to_string()),
            ("numbers_scale", t.numbers_scale.to_string()),
            (
                "heading_case",
                if t.uppercase_headings {
                    "uppercase"
                } else {
                    "none"
                }
                .into(),
            ),
            ("pattern_opacity", percent(d.pattern_opacity)),
            ("accent_opacity", percent(d.accent_opacity)),
        ])
    }
}

impl Typography {
    fn with(&self, variant: &TypographyVariant) -> Self {
        Self {
            body: variant.body.clone().unwrap_or_else(|| self.body.clone()),
            heading: variant
                .heading
                .clone()
                .unwrap_or_else(|| self.heading.clone()),
            numbers: variant
                .numbers
                .clone()
                .unwrap_or_else(|| self.numbers.clone()),
            heading_weight: variant.heading_weight.unwrap_or(self.heading_weight),
            heading_tracking: variant.heading_tracking.unwrap_or(self.heading_tracking),
            heading_scale: variant.heading_scale.unwrap_or(self.heading_scale),
            body_scale: variant.body_scale.unwrap_or(self.body_scale),
            numbers_scale: variant.numbers_scale.unwrap_or(self.numbers_scale),
            uppercase_headings: variant
                .uppercase_headings
                .unwrap_or(self.uppercase_headings),
            variants: Vec::new(),
        }
    }

    fn validate(&self) -> Result<()> {
        for fonts in [&self.body, &self.heading, &self.numbers] {
            ensure!(
                fonts
                    .iter()
                    .all(|font| !font.trim().is_empty() && !font.chars().any(|c| c.is_control())),
                "Неверное имя шрифта"
            );
        }
        ensure!(
            (100. ..=1000.).contains(&self.heading_weight)
                && (-0.15..=0.2).contains(&self.heading_tracking)
                && (0.5..=1.5).contains(&self.heading_scale)
                && (0.65..=1.5).contains(&self.body_scale)
                && (0.65..=1.5).contains(&self.numbers_scale),
            "Неверная типографика"
        );
        Ok(())
    }
}

fn family(fonts: &[String], fallback: &str) -> String {
    if fonts.is_empty() {
        return fallback.into();
    }
    fonts
        .iter()
        .map(|name| {
            if [
                "serif",
                "sans-serif",
                "monospace",
                "cursive",
                "fantasy",
                "system-ui",
                "ui-serif",
                "ui-sans-serif",
                "ui-monospace",
                "ui-rounded",
                "emoji",
                "math",
                "fangsong",
            ]
            .contains(&name.as_str())
            {
                name.clone()
            } else {
                format!("\"{}\"", name.replace('\\', "\\\\").replace('"', "\\\""))
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

pub(super) fn cqw(px: f64) -> String {
    format!("{}cqw", px / 16.)
}
pub(super) fn percent(fraction: f64) -> String {
    format!("{:.3}%", 100. * fraction)
}

pub(super) struct Theme {
    resources: Resources,
    id: String,
    pub settings: Settings,
    pub css: String,
}

pub(super) struct LayoutTemplate {
    pub source: String,
    pub custom_positioning: bool,
    pub rows: &'static [geometry::SectionRow],
    pub extra_slots: Vec<&'static str>,
}

impl Theme {
    fn custom(&self, name: &str) -> Result<Option<String>> {
        self.resources
            .plugin(&self.id, &format!("templates/{name}"))
    }

    pub fn render(&self, name: &str, values: &Vars) -> Result<String> {
        let source = match self.custom(name)? {
            Some(template) => template,
            None => self.standard_template(name)?,
        };
        let rendered = substitute(source.trim_start_matches('\u{feff}').trim(), values)
            .with_context(|| format!("Шаблон {name}"))?;
        if name.ends_with(".html") {
            fragment_text(&rendered).with_context(|| format!("Шаблон {name}"))?;
        }
        Ok(rendered)
    }

    fn standard_template(&self, name: &str) -> Result<String> {
        self.resources
            .asset(&format!("templates/{name}"))?
            .with_context(|| format!("Шаблон {name} отсутствует"))
    }

    pub fn layout(&self, name: &str, period: Period) -> Result<LayoutTemplate> {
        let custom = self.custom(name)?;
        let custom_positioning = match self.settings.layout.positioning.as_str() {
            "auto" => custom.is_some(),
            "template" => true,
            _ => false,
        };
        let source = match custom {
            Some(template) => template,
            None => self.standard_template(name)?,
        };
        let rows = geometry::rows(period, true);
        let optional = optional_sections(period);
        let (rows, extra_slots) = check_layout(&source, &geometry::names(rows), optional)
            .map(|extra_slots| (rows, extra_slots))
            .or_else(|error| {
                if period == Period::Month {
                    let legacy = geometry::rows(period, false);
                    check_layout(&source, &geometry::names(legacy), &[])
                        .map(|extra_slots| (legacy, extra_slots))
                        .map_err(|_| error)
                } else {
                    Err(error)
                }
            })
            .with_context(|| format!("Шаблон {name}"))?;
        Ok(LayoutTemplate {
            source,
            custom_positioning,
            rows,
            extra_slots,
        })
    }

    pub fn standard_layout(name: &str, period: Period) -> Result<LayoutTemplate> {
        let source = Resources::built_in()
            .asset(&format!("templates/{name}"))?
            .context("Отсутствует штатная компоновка")?;
        let rows = geometry::rows(period, true);
        let optional = optional_sections(period);
        let extra_slots = check_layout(&source, &geometry::names(rows), optional)
            .with_context(|| format!("Шаблон {name}"))?;
        Ok(LayoutTemplate {
            source,
            custom_positioning: false,
            rows,
            extra_slots,
        })
    }
}

fn check_layout(
    template: &str,
    blocks: &[&str],
    optional: &[&'static str],
) -> Result<Vec<&'static str>> {
    let text = fragment_text(template)?;
    // Choose a delimiter absent even from decoded text, so literal text cannot
    // count as a slot and mask a placeholder in an attribute or comment.
    let mut delimiter = String::from('\u{e000}');
    while template.contains(&delimiter) || text.contains(&delimiter) {
        delimiter.push('\u{e000}');
    }
    let markers: Vars = blocks
        .iter()
        .copied()
        .chain(optional.iter().copied())
        .map(|name| (name.to_owned(), format!("{delimiter}{name}{delimiter}")))
        .collect();
    let marked = substitute(template, &markers)?;
    let text = fragment_text(&marked)?;
    ensure!(
        blocks.iter().all(|&block| {
            let marker = &markers[block];
            marked.matches(marker).count() == 1 && text.matches(marker).count() == 1
        }),
        "Каждый блок должен встречаться один раз между тегами: {}",
        blocks.join(", ")
    );
    let mut present = Vec::new();
    for &name in optional {
        let marker = &markers[name];
        let count = marked.matches(marker).count();
        ensure!(
            count <= 1 && text.matches(marker).count() == count,
            "Необязательный блок ${name} должен встречаться не более одного раза между тегами"
        );
        if count == 1 {
            present.push(name);
        }
    }
    ensure!(
        present.len() <= 1 || !present.contains(&"extras"),
        "Используйте либо $extras, либо отдельные подстановки для карточек"
    );
    Ok(present)
}

pub(super) fn substitute(source: &str, vars: &Vars) -> Result<String> {
    let mut output = String::new();
    let mut end = 0;
    for matches in SLOT.captures_iter(source) {
        let entire = matches.get(0).expect("regex has a complete match");
        output.push_str(&source[end..entire.start()]);
        if entire.as_str() == "$$" {
            output.push('$');
        } else if let Some(key) = matches.get(1).or_else(|| matches.get(2)) {
            output.push_str(
                vars.get(key.as_str())
                    .with_context(|| format!("Неизвестная подстановка ${}", key.as_str()))?,
            );
        } else {
            bail!("Для буквального $ используйте $$");
        }
        end = entire.end();
    }
    output.push_str(&source[end..]);
    Ok(output)
}
