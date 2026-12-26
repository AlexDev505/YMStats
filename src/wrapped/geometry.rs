use std::collections::{BTreeMap, BTreeSet};

use rand::Rng;
use rand::seq::{IndexedRandom, SliceRandom};

use super::Period;
use super::theme::{Settings, Vars, cqw, percent, vars};

const WIDTH: f64 = 1600.;
const HEIGHT: f64 = 900.;
pub(super) type SectionRow = (f64, &'static [(&'static str, f64)]);
type Point = (f64, f64);

const DAY_TOP: SectionRow = (480., &[("cover", 720.), ("tracks", 880.)]);
const DAY_LOWER: &[(&str, f64)] = &[("artists", 620.), ("contexts", 980.)];
pub(super) const DAY_WITH_EXTRAS: &[SectionRow] =
    &[DAY_TOP, (776., DAY_LOWER), (900., &[("extras", 1600.)])];

pub(super) fn rows(period: Period, monthly_discoveries: bool) -> &'static [SectionRow] {
    match period {
        Period::Day => &[DAY_TOP, (900., DAY_LOWER)],
        Period::Week => &[
            (
                445.,
                &[("cover", 610.), ("tracks", 565.), ("artists", 425.)],
            ),
            (
                900.,
                &[("activity", 460.), ("genres", 420.), ("contexts", 720.)],
            ),
        ],
        Period::Month if monthly_discoveries => &[
            (
                445.,
                &[("cover", 545.), ("tracks", 605.), ("activity", 450.)],
            ),
            (
                900.,
                &[
                    ("artists", 320.),
                    ("discoveries", 280.),
                    ("genres", 240.),
                    ("albums", 245.),
                    ("contexts", 515.),
                ],
            ),
        ],
        Period::Month => &[
            (
                445.,
                &[("cover", 610.), ("tracks", 565.), ("artists", 425.)],
            ),
            (
                900.,
                &[
                    ("activity", 335.),
                    ("genres", 365.),
                    ("albums", 375.),
                    ("contexts", 525.),
                ],
            ),
        ],
        Period::Year => &[
            (
                325.,
                &[("cover", 600.), ("tracks", 570.), ("artists", 430.)],
            ),
            (
                640.,
                &[("activity", 415.), ("genres", 400.), ("contexts", 785.)],
            ),
            (
                900.,
                &[("albums", 430.), ("months", 730.), ("discoveries", 440.)],
            ),
        ],
    }
}

pub(super) fn names(rows: &[SectionRow]) -> Vec<&'static str> {
    rows.iter()
        .flat_map(|(_, sections)| sections.iter().map(|(name, _)| *name))
        .collect()
}

fn height_at(edge: &[Point], x: f64) -> f64 {
    for pair in edge.windows(2) {
        let [(ax, ay), (bx, by)] = [pair[0], pair[1]];
        if ax <= x && x <= bx {
            return ay + (by - ay) * (x - ax) / (bx - ax);
        }
    }
    unreachable!("row seams cover the full width")
}

fn segment(edge: &[Point], left: f64, right: f64) -> Vec<Point> {
    std::iter::once((left, height_at(edge, left)))
        .chain(
            edge.iter()
                .filter(|(x, _)| left < *x && *x < right)
                .copied(),
        )
        .chain(std::iter::once((right, height_at(edge, right))))
        .collect()
}

fn split_side(side: &[Point], y: f64) -> (Vec<Point>, Vec<Point>) {
    let index = side.partition_point(|&(_, height)| height < y);
    let (ax, ay) = side[index - 1];
    let (bx, by) = side[index];
    let joint = (ax + (bx - ax) * (y - ay) / (by - ay), y);
    let upper = side[..index].iter().copied().chain([joint]).collect();
    let lower = std::iter::once(joint)
        .chain(
            side[index..]
                .iter()
                .copied()
                .filter(|&(_, height)| height > y),
        )
        .collect();
    (upper, lower)
}

fn sample(range: [f64; 2], enabled: bool, rng: &mut impl Rng) -> f64 {
    if enabled {
        rng.random_range(range[0]..=range[1])
    } else {
        (range[0] + range[1]) / 2.
    }
}

fn horizontal(
    y: f64,
    mode: &str,
    amplitude: f64,
    swing: &mut impl FnMut(f64, usize) -> f64,
) -> Vec<Point> {
    use std::f64::consts::{FRAC_PI_2, TAU};
    if mode == "straight" || amplitude == 0. || y == HEIGHT {
        return vec![(0., y), (WIDTH, y)];
    }
    match mode {
        "diagonal" => {
            let shift = swing(amplitude, 0);
            vec![(0., y + shift), (WIDTH, y - shift)]
        }
        "wave" => {
            let phase = swing(FRAC_PI_2, 0);
            (0..=64)
                .map(|i| {
                    (
                        25. * i as f64,
                        y + amplitude * (TAU * i as f64 / 64. + phase).sin(),
                    )
                })
                .collect()
        }
        "stepped" => {
            let mut points = Vec::new();
            for i in 0..8 {
                let height = y + swing(amplitude, i);
                points.extend([(200. * i as f64, height), (200. * i as f64 + 199.5, height)]);
            }
            points.push((WIDTH, points.last().unwrap().1));
            points
        }
        _ => (0..=8)
            .map(|i| (200. * i as f64, y + swing(amplitude, i)))
            .collect(),
    }
}

fn polygon(top: Vec<Point>, right: &[Point], bottom: Vec<Point>, left: &[Point], gap: f64) -> Vars {
    let points: Vec<_> = top
        .iter()
        .copied()
        .chain(right[1..right.len() - 1].iter().copied())
        .chain(bottom.iter().rev().copied())
        .chain(left[1..left.len() - 1].iter().rev().copied())
        .collect();
    let min_x = points.iter().map(|p| p.0).fold(WIDTH, f64::min);
    let max_x = points.iter().map(|p| p.0).fold(0., f64::max);
    let min_y = points.iter().map(|p| p.1).fold(HEIGHT, f64::min);
    let max_y = points.iter().map(|p| p.1).fold(0., f64::max);
    let dx = max_x - min_x;
    let dy = max_y - min_y;
    let outline = points
        .iter()
        .map(|(x, y)| {
            format!(
                "{} {}",
                percent((x - min_x) / dx),
                percent((y - min_y) / dy)
            )
        })
        .collect::<Vec<_>>()
        .join(", ");
    vars([
        ("left", percent((min_x + gap / 2.) / WIDTH)),
        ("top", percent((min_y + gap / 2.) / HEIGHT)),
        ("width", percent((dx - gap) / WIDTH)),
        ("height", percent((dy - gap) / HEIGHT)),
        (
            "safe_left",
            cqw(left.iter().map(|p| p.0).fold(min_x, f64::max) - min_x),
        ),
        (
            "safe_right",
            cqw(max_x - right.iter().map(|p| p.0).fold(max_x, f64::min)),
        ),
        (
            "safe_top",
            cqw(top.iter().map(|p| p.1).fold(min_y, f64::max) - min_y),
        ),
        (
            "safe_bottom",
            cqw(max_y - bottom.iter().map(|p| p.1).fold(max_y, f64::min)),
        ),
        ("outline", outline),
    ])
}

pub(super) fn shapes(
    rows: &[SectionRow],
    period: Period,
    extra_slots: &[&str],
    theme: &Settings,
    rng: &mut impl Rng,
) -> BTreeMap<&'static str, Vars> {
    use std::f64::consts::TAU;
    let mut shapes = BTreeMap::new();
    let layout = &theme.layout;
    let mode = layout.divider.as_str();
    let mut swing = |amplitude: f64, index: usize| {
        if theme.random.dividers {
            rng.random_range(-amplitude..=amplitude)
        } else {
            amplitude * if index % 2 == 0 { 0.65 } else { -0.65 }
        }
    };
    let mut top = vec![(0., 0.), (WIDTH, 0.)];
    for (row_index, (y, sections)) in rows.iter().enumerate() {
        let next_is_extras = rows
            .get(row_index + 1)
            .is_some_and(|(_, tiles)| tiles[0].0 == "extras");
        let bottom = if next_is_extras {
            vec![(0., *y), (WIDTH, *y)]
        } else {
            horizontal(*y, mode, layout.vertical_jitter, &mut swing)
        };
        let mut x = 0.;
        let boundaries: Vec<_> = std::iter::once(0.)
            .chain(sections.iter().map(|(_, width)| {
                x += width;
                x
            }))
            .enumerate()
            .map(|(index, x)| {
                let interior = x > 0. && x < WIDTH && mode != "straight";
                let shift = if interior {
                    swing(layout.horizontal_jitter, row_index + index)
                } else {
                    0.
                };
                let diagonal = if mode == "diagonal" { shift } else { 0. };
                let start = (x - diagonal, height_at(&top, x - diagonal));
                let end = (x + diagonal, height_at(&bottom, x + diagonal));
                let height = end.1 - start.1;
                let mut cut = vec![start];
                if interior {
                    match mode {
                        "wave" => cut.extend((1..16).map(|i| {
                            let t = i as f64 / 16.;
                            (x + shift * (TAU * t).sin(), start.1 + height * t)
                        })),
                        "stepped" => {
                            let a = start.1 + height * 0.38;
                            let b = start.1 + height * 0.68;
                            cut.extend([(x, a), (x + shift, a), (x + shift, b), (x, b)]);
                        }
                        "jagged" => cut.push((x + shift, start.1 + height / 2.)),
                        _ => {}
                    }
                }
                cut.push(end);
                cut
            })
            .collect();
        for ((name, _), sides) in sections.iter().zip(boundaries.windows(2)) {
            let (left, right) = (&sides[0], &sides[1]);
            let cap = segment(&top, left[0].0, right[0].0);
            let foot = segment(&bottom, left.last().unwrap().0, right.last().unwrap().0);
            let slots: &[(&str, f64)] = match (period, *name) {
                (Period::Day, "artists") => &[("extra_discoveries", 124.)],
                (Period::Week, "genres") => &[("extra_discoveries", 202.)],
                (Period::Day, "contexts") => &[("extra_returned", 84.), ("extra_unexpected", 84.)],
                (Period::Week, "activity") => &[("extra_returned", 68.), ("extra_unexpected", 68.)],
                _ => &[],
            };
            let mut parts: Vec<_> = slots
                .iter()
                .copied()
                .filter(|(slot, _)| extra_slots.contains(slot))
                .collect();
            if period == Period::Week
                && *name == "activity"
                && let [(_, height)] = parts.as_mut_slice()
            {
                *height = 84.;
            }
            if parts.is_empty() {
                shapes.insert(*name, polygon(cap, right, foot, left, layout.gap));
                continue;
            }
            if period == Period::Week && *name == "genres" {
                shapes.insert(
                    "week_genres_stack",
                    polygon(cap.clone(), right, foot.clone(), left, layout.gap),
                );
            }
            let (mut current, mut cap) = (*name, cap);
            let (mut left, mut right) = (left.clone(), right.clone());
            let mut seam = HEIGHT - parts.iter().map(|(_, height)| height).sum::<f64>();
            for (slot, height) in parts {
                let (upper_left, lower_left) = split_side(&left, seam);
                let (upper_right, lower_right) = split_side(&right, seam);
                let edge = vec![lower_left[0], lower_right[0]];
                shapes.insert(
                    current,
                    polygon(cap, &upper_right, edge.clone(), &upper_left, layout.gap),
                );
                (current, cap, left, right) = (slot, edge, lower_left, lower_right);
                seam += height;
            }
            shapes.insert(current, polygon(cap, &right, foot, &left, layout.gap));
        }
        top = bottom;
    }
    shapes
}

type Color = [u8; 3];

fn rgb(hue: f64, lightness: f64, saturation: f64) -> Color {
    let hue = hue.rem_euclid(360.) / 60.;
    let chroma = (1. - (2. * lightness - 1.).abs()) * saturation;
    let x = chroma * (1. - (hue % 2. - 1.).abs());
    let values = match hue as u8 {
        0 => [chroma, x, 0.],
        1 => [x, chroma, 0.],
        2 => [0., chroma, x],
        3 => [0., x, chroma],
        4 => [x, 0., chroma],
        _ => [chroma, 0., x],
    };
    values.map(|channel| ((channel + lightness - chroma / 2.) * 255.).round() as u8)
}

fn hex(rgb: Color) -> String {
    format!("#{:02x}{:02x}{:02x}", rgb[0], rgb[1], rgb[2])
}

fn read_hex(color: &str) -> Color {
    if color.len() == 4 {
        let value = u16::from_str_radix(&color[1..], 16).expect("validated color");
        [
            ((value >> 8) & 15) as u8 * 17,
            ((value >> 4) & 15) as u8 * 17,
            (value & 15) as u8 * 17,
        ]
    } else {
        let value = u32::from_str_radix(&color[1..], 16).expect("validated color");
        [(value >> 16) as u8, (value >> 8) as u8, value as u8]
    }
}

fn luminance(rgb: Color) -> f64 {
    let [red, green, blue] = rgb.map(|channel| {
        let value = f64::from(channel) / 255.;
        if value <= 0.04045 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    });
    0.2126 * red + 0.7152 * green + 0.0722 * blue
}

fn series<T>(items: &[T], count: usize, shuffle: bool, rng: &mut impl Rng) -> Vec<Option<usize>> {
    if items.is_empty() {
        return vec![None; count];
    }
    let size = count.div_ceil(items.len()) * items.len();
    let mut result: Vec<_> = (0..size).map(|index| Some(index % items.len())).collect();
    if shuffle {
        result.shuffle(rng);
    }
    result.truncate(count);
    result
}

pub(super) fn appearances(
    names: &[&str],
    settings: &Settings,
    rng: &mut impl Rng,
) -> Vec<(String, Vars)> {
    let (p, d, f) = (&settings.palette, &settings.details, &settings.random);
    let max = names.len();
    let colors = series(&p.colors, max, f.palette, rng);
    let accents = series(&p.accent_colors, max, f.accent, rng);
    let hues = series(&p.accent_hues, max, f.accent, rng);
    let patterns = series(&d.patterns, max, f.pattern, rng);
    let decorations = series(&d.accents, max, f.decoration, rng);
    let dark_count = (max as f64 * p.dark_fraction).floor() as usize;
    let mut order: Vec<_> = (0..max).rev().collect();
    if f.palette {
        order.shuffle(rng);
    }
    let dark: BTreeSet<_> = order.into_iter().take(dark_count).collect();
    let span = p.hue[1] - p.hue[0];
    let shift = if f.palette {
        rng.random_range(0. ..=span)
    } else {
        0.
    };
    let dark_ink = read_hex(&p.ink_dark);
    let light_ink = read_hex(&p.ink_light);
    let mut result = Vec::new();
    for (i, name) in names.iter().enumerate() {
        let overrides = settings.sections.get(*name);
        let offset = if span == 0. {
            0.
        } else {
            (span * i as f64 / max as f64 + shift) % span
        };
        let hue = p.hue[0] + offset;
        let lightness = if dark.contains(&i) {
            p.dark_lightness
        } else {
            p.lightness
        };
        let paper = overrides
            .and_then(|tile| tile.color.as_ref())
            .or_else(|| colors[i].map(|index| &p.colors[index]))
            .map(|code| read_hex(code))
            .unwrap_or_else(|| {
                rgb(
                    hue,
                    sample(lightness, f.palette, rng),
                    sample(p.saturation, f.palette, rng),
                )
            });
        let lum = luminance(paper);
        let light = (luminance(light_ink) + 0.05) / (lum + 0.05)
            > (lum + 0.05) / (luminance(dark_ink) + 0.05);
        let ink = overrides
            .and_then(|tile| tile.ink.clone())
            .unwrap_or_else(|| hex(if light { light_ink } else { dark_ink }));
        let accent_hue = hues[i]
            .map(|index| p.accent_hues[index])
            .unwrap_or_else(|| hue + sample([105., 175.], f.accent, rng));
        let accent = overrides
            .and_then(|tile| tile.accent_color.clone())
            .or_else(|| accents[i].map(|index| p.accent_colors[index].clone()))
            .unwrap_or_else(|| hex(rgb(accent_hue, if light { 0.79 } else { 0.22 }, 0.84)));
        let glint = hex(rgb(accent_hue, if light { 0.1 } else { 0.93 }, 0.8));
        let pattern = overrides
            .and_then(|tile| tile.pattern.as_deref())
            .or_else(|| patterns[i].map(|index| d.patterns[index].as_str()))
            .unwrap_or("none");
        let decoration = overrides
            .and_then(|tile| tile.decoration.as_deref())
            .or_else(|| decorations[i].map(|index| d.accents[index].as_str()))
            .unwrap_or("none");
        let mut place = |anchors: &[[f64; 2]]| {
            if f.position {
                let [x, y] = anchors.choose(rng).copied().expect("anchors validated");
                [
                    x + rng.random_range(-d.jitter..=d.jitter),
                    y + rng.random_range(-d.jitter..=d.jitter),
                ]
            } else {
                anchors[i % anchors.len()]
            }
        };
        let [x, y] = place(&d.anchors);
        let [ax, ay] = place(&d.accent_anchors);
        result.push((
            format!("pattern-{pattern} accent-{decoration}"),
            vars([
                ("paper", hex(paper)),
                ("ink", ink),
                ("accent", accent),
                ("glint", glint),
                ("pattern", if light { "#10051d" } else { "#fffdf1" }.into()),
                ("pattern_x", percent(x / 100.)),
                ("pattern_y", percent(y / 100.)),
                ("accent_x", percent(ax / 100.)),
                ("accent_y", percent(ay / 100.)),
                (
                    "pattern_scale",
                    format!("{:.3}", sample(d.scale, f.scale, rng)),
                ),
                (
                    "pattern_turn",
                    format!("{:.2}deg", sample(d.rotation, f.rotation, rng)),
                ),
                (
                    "accent_turn",
                    format!("{:.2}deg", sample(d.accent_rotation, f.rotation, rng)),
                ),
                (
                    "radius",
                    cqw(overrides
                        .and_then(|tile| tile.radius)
                        .unwrap_or(settings.layout.radius)),
                ),
            ]),
        ));
    }
    result
}
