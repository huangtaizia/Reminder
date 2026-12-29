use egui::epaint::{CornerRadius, FontFamily, RectShape, Shape, Stroke};
use egui::{
    Align2, Color32, ColorImage, Context, FontData, FontDefinitions, FontId, Id, Painter, Pos2,
    Rect, StrokeKind, TextureHandle, TextureOptions, Vec2,
};
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

// ── Palette ─────────────────────────────────────────────────────────────────
pub const BG: Color32 = Color32::from_rgb(0x0B, 0x13, 0x26);
pub const SIDEBAR: Color32 = Color32::from_rgb(0x18, 0x22, 0x38);
pub const TEXT: Color32 = Color32::from_rgb(0xDA, 0xE2, 0xFD);
pub const TEXT_SUB: Color32 = Color32::from_rgb(0xA3, 0xAA, 0xC4);
pub const ACCENT: Color32 = Color32::from_rgb(0xAD, 0xC6, 0xFF);
pub const ACCENT_BLUE: Color32 = Color32::from_rgb(0x4D, 0x8E, 0xFF);
pub const DIVIDER: Color32 = Color32::from_rgb(0x2D, 0x35, 0x48);
pub const DANGER_SOFT: Color32 = Color32::from_rgb(0xFD, 0x62, 0x50);
pub const NEXT_BLUE: Color32 = Color32::from_rgb(0x85, 0xAD, 0xFF);
pub const TOGGLE_OFF: Color32 = Color32::from_rgb(0x37, 0x49, 0x74);
pub const NAV_ACTIVE: Color32 = Color32::from_rgb(0x2D, 0x34, 0x49);
pub const FIELD_BG: Color32 = Color32::from_rgb(0x24, 0x35, 0x57);
pub const DROPDOWN_BG: Color32 = Color32::from_rgb(0x23, 0x30, 0x49);
pub const TIME_BOX_BG: Color32 = Color32::from_rgb(0x23, 0x30, 0x4D);
pub const GREEN: Color32 = Color32::from_rgb(0x6E, 0xE7, 0xB7);

// Pre-blended approximations (egui alpha blending on dark backgrounds is fiddly;
// we keep explicit colors so appearance is stable).
pub const TEXT_MUTED: Color32 = Color32::from_rgba_premultiplied(109, 113, 127, 128);
pub const TEXT_SUB2: Color32 = Color32::from_rgb(0xC2, 0xC6, 0xD6);

pub fn rgba(r: u8, g: u8, b: u8, a: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(r, g, b, a)
}

// ── Fonts ───────────────────────────────────────────────────────────────────
#[cfg(windows)]
pub const FONT_REGULAR: &str = "SegoeUI";
#[cfg(windows)]
pub const FONT_BOLD: &str = "SegoeUI-Bold";
#[cfg(windows)]
pub const FONT_SEMIBOLD: &str = "SegoeUI-Semibold";
#[cfg(windows)]
pub const FONT_LIGHT: &str = "SegoeUI-Light";
#[cfg(windows)]
pub const FONT_ITALIC: &str = "SegoeUI-Italic";

#[cfg(not(windows))]
pub const FONT_REGULAR: &str = "NotoSans";
#[cfg(not(windows))]
pub const FONT_BOLD: &str = "NotoSans-Bold";
#[cfg(not(windows))]
pub const FONT_SEMIBOLD: &str = "NotoSans-SemiBold";
#[cfg(not(windows))]
pub const FONT_LIGHT: &str = "NotoSans-Light";
#[cfg(not(windows))]
pub const FONT_ITALIC: &str = "NotoSans-Italic";

pub fn install_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let mut loaded: Vec<&str> = Vec::new();

    #[cfg(windows)]
    {
        let dir = std::path::Path::new("C:\\Windows\\Fonts");
        let files = [
            (FONT_REGULAR, "segoeui.ttf"),
            (FONT_BOLD, "segoeuib.ttf"),
            (FONT_SEMIBOLD, "seguisb.ttf"),
            (FONT_LIGHT, "segoeuil.ttf"),
            (FONT_ITALIC, "segoeuii.ttf"),
        ];
        for (name, file) in files {
            if let Ok(bytes) = std::fs::read(dir.join(file)) {
                fonts
                    .font_data
                    .insert(name.to_string(), Arc::new(FontData::from_owned(bytes)));
                loaded.push(name);
            }
        }
    }

    // Linux has no Segoe UI; ship Noto Sans (SIL OFL) so Vietnamese text
    // renders identically on every machine.
    #[cfg(not(windows))]
    {
        let bundled = [
            (
                FONT_REGULAR,
                include_bytes!("../assets/fonts/NotoSans-Regular.ttf") as &[u8],
            ),
            (
                FONT_BOLD,
                include_bytes!("../assets/fonts/NotoSans-Bold.ttf") as &[u8],
            ),
            (
                FONT_SEMIBOLD,
                include_bytes!("../assets/fonts/NotoSans-SemiBold.ttf") as &[u8],
            ),
            (
                FONT_LIGHT,
                include_bytes!("../assets/fonts/NotoSans-Light.ttf") as &[u8],
            ),
            (
                FONT_ITALIC,
                include_bytes!("../assets/fonts/NotoSans-Italic.ttf") as &[u8],
            ),
        ];
        for (name, bytes) in bundled {
            fonts
                .font_data
                .insert(name.to_string(), Arc::new(FontData::from_owned(bytes.to_vec())));
            loaded.push(name);
        }
    }

    let prop_fallback: Vec<String> = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    let mono_fallback: Vec<String> = fonts
        .families
        .get(&FontFamily::Monospace)
        .cloned()
        .unwrap_or_default();

    // Proportional gets Segoe UI first for Vietnamese diacritics.
    let mut prop = Vec::new();
    if loaded.contains(&FONT_REGULAR) {
        prop.push(FONT_REGULAR.to_string());
    }
    prop.extend(prop_fallback.iter().cloned());
    fonts.families.insert(FontFamily::Proportional, prop);

    let mut mono = mono_fallback.clone();
    if loaded.contains(&FONT_REGULAR) {
        mono.push(FONT_REGULAR.to_string());
    }
    fonts.families.insert(FontFamily::Monospace, mono);

    for (family, primary) in [
        (FONT_REGULAR, FONT_REGULAR),
        (FONT_BOLD, FONT_BOLD),
        (FONT_SEMIBOLD, FONT_SEMIBOLD),
        (FONT_LIGHT, FONT_LIGHT),
        (FONT_ITALIC, FONT_ITALIC),
    ] {
        if !loaded.contains(&primary) {
            continue;
        }
        let mut chain = vec![primary.to_string()];
        if primary != FONT_REGULAR && loaded.contains(&FONT_REGULAR) {
            chain.push(FONT_REGULAR.to_string());
        }
        chain.extend(prop_fallback.iter().cloned());
        fonts.families.insert(FontFamily::Name(family.into()), chain);
    }

    ctx.set_fonts(fonts);
}

pub fn bold() -> FontFamily {
    FontFamily::Name(FONT_BOLD.into())
}
pub fn semibold() -> FontFamily {
    FontFamily::Name(FONT_SEMIBOLD.into())
}
pub fn light() -> FontFamily {
    FontFamily::Name(FONT_LIGHT.into())
}
pub fn regular() -> FontFamily {
    FontFamily::Proportional
}

// ── Basic painting helpers ──────────────────────────────────────────────────
pub fn cr(radius: f32) -> CornerRadius {
    CornerRadius::same(radius.round().clamp(0.0, 255.0) as u8)
}

pub fn stroke_rect(p: &Painter, rect: Rect, radius: f32, width: f32, color: Color32) {
    p.rect_stroke(rect, cr(radius), Stroke::new(width, color), StrokeKind::Inside);
}

pub fn panel(
    p: &Painter,
    rect: Rect,
    radius: f32,
    fill_color: Color32,
    border: Option<(f32, Color32)>,
) {
    p.rect_filled(rect, cr(radius), fill_color);
    if let Some((w, c)) = border {
        p.rect_stroke(rect, cr(radius), Stroke::new(w, c), StrokeKind::Inside);
    }
}

/// CSS-like `box-shadow` (outer shadow with blur and spread).
pub fn box_shadow(
    p: &Painter,
    rect: Rect,
    radius: f32,
    offset: Vec2,
    blur: f32,
    spread: f32,
    color: Color32,
) {
    if color.a() == 0 || rect.width() <= 0.0 || rect.height() <= 0.0 {
        return;
    }
    let r = rect.translate(offset).expand(spread);
    let rad = (radius + spread).max(0.0);
    let shape = RectShape::filled(r, cr(rad), color).with_blur_width(blur.max(0.0));
    p.add(Shape::from(shape));
}

/// `box-shadow: 0 0 <blur> <color>`.
pub fn glow(p: &Painter, rect: Rect, radius: f32, blur: f32, color: Color32) {
    box_shadow(p, rect, radius, Vec2::ZERO, blur, 0.0, color);
}

// ── Texture-baked CSS gradients ─────────────────────────────────────────────
// egui's built-in mesh gradients only interpolate per-vertex colors and cannot
// represent CSS radial/ellipse gradients or rounded-corner masks accurately.
// We bake gradients into cached textures (sRGB, premultiplied alpha) and draw
// them with `Painter::image`, which reacts correctly to clip rects, tints and
// `Painter::multiply_opacity` (hover/disabled opacity).

#[derive(Clone)]
struct CachedTex {
    key: String,
    sig: u64,
    handle: TextureHandle,
    last_frame: u64,
}

#[derive(Default, Clone)]
struct TexCache {
    entries: Vec<CachedTex>,
}

fn hash_stops(stops: &[(f32, Color32)], h: &mut DefaultHasher) {
    stops.len().hash(h);
    for (t, c) in stops {
        t.to_bits().hash(h);
        c.r().hash(h);
        c.g().hash(h);
        c.b().hash(h);
        c.a().hash(h);
    }
}

fn c4(c: Color32) -> [f32; 4] {
    [
        c.r() as f32 / 255.0,
        c.g() as f32 / 255.0,
        c.b() as f32 / 255.0,
        c.a() as f32 / 255.0,
    ]
}

/// Interpolate CSS color stops in premultiplied sRGB space (matches browsers).
fn eval_stops(stops: &[(f32, Color32)], t: f32) -> [f32; 4] {
    if stops.is_empty() {
        return [0.0; 4];
    }
    if t <= stops[0].0 {
        return c4(stops[0].1);
    }
    for i in 1..stops.len() {
        let (t0, c0) = stops[i - 1];
        let (t1, c1) = stops[i];
        if t <= t1 {
            let d = t1 - t0;
            let f = if d > 1e-6 {
                ((t - t0) / d).clamp(0.0, 1.0)
            } else {
                1.0
            };
            let a = c4(c0);
            let b = c4(c1);
            return [
                a[0] + (b[0] - a[0]) * f,
                a[1] + (b[1] - a[1]) * f,
                a[2] + (b[2] - a[2]) * f,
                a[3] + (b[3] - a[3]) * f,
            ];
        }
    }
    c4(stops[stops.len() - 1].1)
}

/// Premultiplied source-over compositing: `src` over `dst`.
fn src_over(src: [f32; 4], dst: [f32; 4]) -> [f32; 4] {
    let inv = 1.0 - src[3];
    [
        src[0] + dst[0] * inv,
        src[1] + dst[1] * inv,
        src[2] + dst[2] * inv,
        src[3] + dst[3] * inv,
    ]
}

fn tex_size(logical: Vec2, ppp: f32, budget: f32) -> (usize, usize, f32) {
    let ppp = ppp.clamp(0.5, 3.0);
    let area_dp = (logical.x * logical.y).max(1.0);
    let need = area_dp * ppp * ppp;
    let scale = if need > budget {
        (budget / need).sqrt()
    } else {
        1.0
    };
    let eff = ppp * scale;
    let w = (logical.x * eff).round().clamp(1.0, 4096.0);
    let h = (logical.y * eff).round().clamp(1.0, 4096.0);
    (w as usize, h as usize, eff)
}

/// Anti-aliased coverage of a rounded rectangle whose corners are
/// `[nw, ne, se, sw]` (in physical pixels). Returns 1 inside, 0 outside.
pub(crate) fn rounded_rect_coverage(px: f32, py: f32, w: f32, h: f32, mut r: [f32; 4]) -> f32 {
    if r == [0.0; 4] {
        let dx = (-px).max(px - w).max(0.0);
        let dy = (-py).max(py - h).max(0.0);
        let sdf = if dx > 0.0 || dy > 0.0 {
            (dx * dx + dy * dy).sqrt()
        } else {
            -px.min(w - px).min(py).min(h - py)
        };
        return (0.5 - sdf).clamp(0.0, 1.0);
    }
    let max_r = 0.5 * w.min(h);
    for v in &mut r {
        *v = v.clamp(0.0, max_r);
    }
    let mut f = 1.0_f32;
    if r[0] + r[1] > w {
        f = f.min(w / (r[0] + r[1]));
    }
    if r[3] + r[2] > w {
        f = f.min(w / (r[3] + r[2]));
    }
    if r[0] + r[3] > h {
        f = f.min(h / (r[0] + r[3]));
    }
    if r[1] + r[2] > h {
        f = f.min(h / (r[1] + r[2]));
    }
    if f < 1.0 {
        for v in &mut r {
            *v *= f;
        }
    }
    let sdf = if px < r[0] && py < r[0] {
        let dx = r[0] - px;
        let dy = r[0] - py;
        (dx * dx + dy * dy).sqrt() - r[0]
    } else if px > w - r[1] && py < r[1] {
        let dx = px - (w - r[1]);
        let dy = r[1] - py;
        (dx * dx + dy * dy).sqrt() - r[1]
    } else if px > w - r[2] && py > h - r[2] {
        let dx = px - (w - r[2]);
        let dy = py - (h - r[2]);
        (dx * dx + dy * dy).sqrt() - r[2]
    } else if px < r[3] && py > h - r[3] {
        let dx = r[3] - px;
        let dy = py - (h - r[3]);
        (dx * dx + dy * dy).sqrt() - r[3]
    } else if px < 0.0 || px > w || py < 0.0 || py > h {
        let dx = (-px).max(px - w).max(0.0);
        let dy = (-py).max(py - h).max(0.0);
        (dx * dx + dy * dy).sqrt()
    } else {
        -px.min(w - px).min(py).min(h - py)
    };
    (0.5 - sdf).clamp(0.0, 1.0)
}

fn get_or_bake(
    ctx: &Context,
    key: &str,
    sig: u64,
    w: usize,
    h: usize,
    shade: &impl Fn(f32, f32, f32, f32) -> [f32; 4],
    coverage: &impl Fn(f32, f32, f32, f32) -> f32,
) -> TextureHandle {
    let cache_id = Id::unique("reminder_gradient_tex_cache_v1");
    let frame = ctx.cumulative_frame_nr();
    let mut cache = ctx
        .data(|d| d.get_temp::<TexCache>(cache_id))
        .unwrap_or_default();
    if let Some(e) = cache.entries.iter_mut().find(|e| e.key == key && e.sig == sig) {
        e.last_frame = frame;
        let handle = e.handle.clone();
        ctx.data_mut(|d| d.insert_temp(cache_id, cache));
        return handle;
    }

    let wf = w as f32;
    let hf = h as f32;
    let mut pixels = Vec::with_capacity(w * h);
    for iy in 0..h {
        for ix in 0..w {
            let px = ix as f32 + 0.5;
            let py = iy as f32 + 0.5;
            let u = px / wf;
            let v = py / hf;
            let color = shade(u, v, px, py);
            let cov = coverage(u, v, px, py);
            let c = if cov >= 1.0 {
                color
            } else {
                [
                    color[0] * cov,
                    color[1] * cov,
                    color[2] * cov,
                    color[3] * cov,
                ]
            };
            pixels.push(Color32::from_rgba_premultiplied(
                (c[0].clamp(0.0, 1.0) * 255.0).round() as u8,
                (c[1].clamp(0.0, 1.0) * 255.0).round() as u8,
                (c[2].clamp(0.0, 1.0) * 255.0).round() as u8,
                (c[3].clamp(0.0, 1.0) * 255.0).round() as u8,
            ));
        }
    }
    let image = ColorImage::new([w, h], pixels);
    let tex = ctx.load_texture(format!("grad_{key}"), image, TextureOptions::LINEAR);

    cache.entries.push(CachedTex {
        key: key.to_string(),
        sig,
        handle: tex.clone(),
        last_frame: frame,
    });
    if cache.entries.len() > 96 {
        cache
            .entries
            .retain(|e| frame.saturating_sub(e.last_frame) < 120);
    }
    if cache.entries.len() > 256 {
        cache.entries.clear();
    }
    ctx.data_mut(|d| d.insert_temp(cache_id, cache));
    tex
}

fn gradient_texture(
    p: &Painter,
    key: &str,
    rect: Rect,
    radii: [f32; 4],
    budget: f32,
    sig: u64,
    shade: impl Fn(f32, f32, f32, f32) -> [f32; 4],
) {
    if rect.width() <= 0.0 || rect.height() <= 0.0 {
        return;
    }
    let ctx = p.ctx();
    let (w, h, s) = tex_size(rect.size(), ctx.pixels_per_point(), budget);
    let mut hasher = DefaultHasher::new();
    sig.hash(&mut hasher);
    w.hash(&mut hasher);
    h.hash(&mut hasher);
    for r in radii {
        (r * s).to_bits().hash(&mut hasher);
    }
    let sig = hasher.finish();
    let radii_px = [
        radii[0] * s,
        radii[1] * s,
        radii[2] * s,
        radii[3] * s,
    ];
    let wf = w as f32;
    let hf = h as f32;
    let handle = get_or_bake(
        ctx,
        key,
        sig,
        w,
        h,
        &shade,
        &move |_u: f32, _v: f32, px: f32, py: f32| {
            rounded_rect_coverage(px, py, wf, hf, radii_px)
        },
    );
    p.image(
        handle.id(),
        rect,
        Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
        Color32::WHITE,
    );
}

/// CSS `linear-gradient(<angle>deg, <stops>)` over a rounded rectangle.
/// `angle_deg` follows CSS conventions (0deg = to top, 90deg = to right).
pub fn linear_gradient(
    p: &Painter,
    key: &str,
    rect: Rect,
    radius: f32,
    angle_deg: f32,
    stops: &[(f32, Color32)],
) {
    linear_gradient_corners(p, key, rect, [radius; 4], angle_deg, stops);
}

/// Linear gradient with per-corner radii `[nw, ne, se, sw]`.
pub fn linear_gradient_corners(
    p: &Painter,
    key: &str,
    rect: Rect,
    radii: [f32; 4],
    angle_deg: f32,
    stops: &[(f32, Color32)],
) {
    let theta = angle_deg.to_radians();
    let sin_t = theta.sin();
    let cos_t = theta.cos();
    let aspect = rect.height() / rect.width().max(1e-4);
    let mut hasher = DefaultHasher::new();
    angle_deg.to_bits().hash(&mut hasher);
    hash_stops(stops, &mut hasher);
    let sig = hasher.finish();
    gradient_texture(p, key, rect, radii, 1_500_000.0, sig, move |u, v, _, _| {
        let dirx = sin_t;
        let diry = -cos_t;
        let denom = (sin_t.abs() + aspect * cos_t.abs()).max(1e-6);
        let t = (0.5 + ((u - 0.5) * dirx + (v - 0.5) * aspect * diry) / denom)
            .clamp(0.0, 1.0);
        eval_stops(stops, t)
    });
}

/// CSS `radial-gradient(ellipse <rx*W> <ry*H> at <cx*W> <cy*H>, <stops>)`.
/// `center` and `radii` are fractions of the rect's width/height.
pub fn radial_gradient(
    p: &Painter,
    key: &str,
    rect: Rect,
    center: Vec2,
    radii: Vec2,
    stops: &[(f32, Color32)],
) {
    let mut hasher = DefaultHasher::new();
    center.x.to_bits().hash(&mut hasher);
    center.y.to_bits().hash(&mut hasher);
    radii.x.to_bits().hash(&mut hasher);
    radii.y.to_bits().hash(&mut hasher);
    hash_stops(stops, &mut hasher);
    let sig = hasher.finish();
    gradient_texture(p, key, rect, [0.0; 4], 1_500_000.0, sig, move |u, v, _, _| {
        let dx = (u - center.x) / radii.x.max(1e-5);
        let dy = (v - center.y) / radii.y.max(1e-5);
        let t = (dx * dx + dy * dy).sqrt();
        eval_stops(stops, t)
    });
}

/// Full `.content` background: base `#0B1326` + linear 160deg + two radial
/// ellipse glows, composited in CSS order (last listed layer on top).
pub fn content_background(p: &Painter, rect: Rect) {
    if rect.width() <= 0.0 || rect.height() <= 0.0 {
        return;
    }
    let ctx = p.ctx();
    let (w, h, _) = tex_size(rect.size(), ctx.pixels_per_point(), 700_000.0);
    let mut hasher = DefaultHasher::new();
    w.hash(&mut hasher);
    h.hash(&mut hasher);
    let sig = hasher.finish();
    let aspect = h as f32 / w as f32;
    let theta = 160.0_f32.to_radians();
    let dirx = theta.sin();
    let diry = -theta.cos();
    let denom = (dirx.abs() + aspect * diry.abs()).max(1e-6);
    let linear = [
        (0.0, rgba(10, 25, 56, 191)),
        (0.58, rgba(5, 15, 39, 235)),
        (1.0, Color32::from_rgb(0x0b, 0x14, 0x2c)),
    ];
    let rad2 = [
        (0.0, rgba(98, 138, 233, 28)),
        (0.64, Color32::from_rgba_unmultiplied(0, 0, 0, 0)),
    ];
    let rad1 = [
        (0.0, rgba(29, 53, 99, 164)),
        (0.66, Color32::from_rgba_unmultiplied(0, 0, 0, 0)),
    ];
    let handle = get_or_bake(
        ctx,
        "content_bg",
        sig,
        w,
        h,
        &move |u, v, _, _| {
            let mut col = c4(BG);
            let tl = (0.5 + ((u - 0.5) * dirx + (v - 0.5) * aspect * diry) / denom).clamp(0.0, 1.0);
            col = src_over(eval_stops(&linear, tl), col);
            let t2 = (((u - 0.10) / 0.54).powi(2) + ((v - 0.92) / 0.42).powi(2)).sqrt();
            col = src_over(eval_stops(&rad2, t2), col);
            let t1 = (((u - 0.86) / 0.72).powi(2) + ((v - 0.08) / 0.58).powi(2)).sqrt();
            src_over(eval_stops(&rad1, t1), col)
        },
        &|_, _, _, _| 1.0,
    );
    p.image(
        handle.id(),
        rect,
        Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
        Color32::WHITE,
    );
}

/// Full `.sidebar` background: base `#182238` + vertical linear gradient and
/// two soft blue radial glows so the left panel matches the `.content` panel.
pub fn sidebar_background(p: &Painter, rect: Rect) {
    if rect.width() <= 0.0 || rect.height() <= 0.0 {
        return;
    }
    let ctx = p.ctx();
    let (w, h, _) = tex_size(rect.size(), ctx.pixels_per_point(), 400_000.0);
    let mut hasher = DefaultHasher::new();
    w.hash(&mut hasher);
    h.hash(&mut hasher);
    let sig = hasher.finish();
    let aspect = h as f32 / w as f32;
    let theta = 165.0_f32.to_radians();
    let dirx = theta.sin();
    let diry = -theta.cos();
    let denom = (dirx.abs() + aspect * diry.abs()).max(1e-6);
    let linear = [
        (0.0, Color32::from_rgb(0x1d, 0x2c, 0x4c)),
        (0.45, SIDEBAR),
        (1.0, Color32::from_rgb(0x0f, 0x18, 0x2e)),
    ];
    let rad_top = [
        (0.0, rgba(77, 142, 255, 40)),
        (0.65, Color32::from_rgba_unmultiplied(0, 0, 0, 0)),
    ];
    let rad_bottom = [
        (0.0, rgba(98, 138, 233, 26)),
        (0.68, Color32::from_rgba_unmultiplied(0, 0, 0, 0)),
    ];
    let handle = get_or_bake(
        ctx,
        "sidebar_bg",
        sig,
        w,
        h,
        &move |u, v, _, _| {
            let mut col = c4(SIDEBAR);
            let tl = (0.5 + ((u - 0.5) * dirx + (v - 0.5) * aspect * diry) / denom).clamp(0.0, 1.0);
            col = src_over(eval_stops(&linear, tl), col);
            let t2 = (((u - 0.05) / 0.95).powi(2) + ((v - 0.98) / 0.45).powi(2)).sqrt();
            col = src_over(eval_stops(&rad_bottom, t2), col);
            let t1 = (((u - 0.12) / 0.88).powi(2) + ((v - 0.04) / 0.42).powi(2)).sqrt();
            src_over(eval_stops(&rad_top, t1), col)
        },
        &|_, _, _, _| 1.0,
    );
    p.image(
        handle.id(),
        rect,
        Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
        Color32::WHITE,
    );
}

/// Linear gradient whose alpha is masked by a normalized coverage callback
/// `(u, v, px, py) -> 0..1` (used for progress bars clipped to a card shape).
pub fn linear_gradient_masked(
    p: &Painter,
    key: &str,
    rect: Rect,
    angle_deg: f32,
    stops: &[(f32, Color32)],
    sig_seed: u64,
    coverage: impl Fn(f32, f32, f32, f32) -> f32 + Send + Sync + 'static,
) {
    if rect.width() <= 0.0 || rect.height() <= 0.0 {
        return;
    }
    let ctx = p.ctx();
    let (w, h, _) = tex_size(rect.size(), ctx.pixels_per_point(), 1_500_000.0);
    let theta = angle_deg.to_radians();
    let sin_t = theta.sin();
    let cos_t = theta.cos();
    let aspect = rect.height() / rect.width().max(1e-4);
    let mut hasher = DefaultHasher::new();
    angle_deg.to_bits().hash(&mut hasher);
    hash_stops(stops, &mut hasher);
    sig_seed.hash(&mut hasher);
    w.hash(&mut hasher);
    h.hash(&mut hasher);
    let sig = hasher.finish();
    let handle = get_or_bake(
        ctx,
        key,
        sig,
        w,
        h,
        &move |u, v, _, _| {
            let dirx = sin_t;
            let diry = -cos_t;
            let denom = (sin_t.abs() + aspect * cos_t.abs()).max(1e-6);
            let t = (0.5 + ((u - 0.5) * dirx + (v - 0.5) * aspect * diry) / denom)
                .clamp(0.0, 1.0);
            eval_stops(stops, t)
        },
        &coverage,
    );
    p.image(
        handle.id(),
        rect,
        Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
        Color32::WHITE,
    );
}

// ── Text helpers ────────────────────────────────────────────────────────────
pub fn text_al(
    p: &Painter,
    pos: Pos2,
    s: impl ToString,
    size: f32,
    family: FontFamily,
    color: Color32,
    anchor: Align2,
) -> Rect {
    p.text(pos, anchor, s, FontId::new(size, family), color)
}

pub fn measure_text(p: &Painter, s: &str, size: f32, family: FontFamily) -> egui::Vec2 {
    let g = p.layout(
        s.to_string(),
        FontId::new(size, family),
        Color32::WHITE,
        f32::INFINITY,
    );
    g.size()
}
