//! Painting helpers for the Home Assistant Installer look: pill buttons,
//! cards, notices, the step indicator, the logo and a few icons. Everything
//! is drawn with egui's painter so the result does not depend on a web view
//! or a theme engine.

use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, CursorIcon, FontId, Painter, Pos2, Rect, Response,
    Sense, Stroke, StrokeKind, Ui, Vec2,
};

use crate::theme::{self, Palette};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BtnKind {
    Primary,
    Plain,
    Outline,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum NoticeKind {
    Info,
    Warning,
    Error,
    Success,
}

// ---------------------------------------------------------------------------
// Text
// ---------------------------------------------------------------------------

/// Left-, center- or right-aligned wrapped paragraph in `rect`; returns the
/// height it used.
pub fn paragraph(painter: &Painter, rect: Rect, text: &str, font: FontId, color: Color32, align: Align) -> f32 {
    let mut job = egui::text::LayoutJob::simple(text.to_owned(), font, color, rect.width().max(1.0));
    job.halign = align;
    let galley = painter.layout_job(job);
    let h = galley.size().y;
    // A centered or right-aligned galley is laid out around its anchor, so the
    // anchor must be the matching edge of the rect (not always the left edge).
    let x = match align {
        Align::LEFT => rect.left(),
        Align::Center => rect.center().x,
        Align::RIGHT => rect.right(),
    };
    painter.galley(Pos2::new(x, rect.top()), galley, color);
    h
}

/// Height a wrapped paragraph will use.
pub fn paragraph_height(painter: &Painter, text: &str, font: FontId, width: f32) -> f32 {
    painter.layout(text.to_owned(), font, Color32::WHITE, width.max(1.0)).size().y
}

/// Single line of text at an anchor.
pub fn line(painter: &Painter, pos: Pos2, anchor: Align2, text: &str, font: FontId, color: Color32) -> Rect {
    painter.text(pos, anchor, text, font, color)
}

// ---------------------------------------------------------------------------
// Shapes
// ---------------------------------------------------------------------------

/// Polyline with round joints and round caps.
pub fn stroke_path(painter: &Painter, pts: &[Pos2], width: f32, color: Color32) {
    for w in pts.windows(2) {
        painter.line_segment([w[0], w[1]], Stroke::new(width, color));
    }
    for p in pts {
        painter.circle_filled(*p, width / 2.0, color);
    }
}

/// A selectable card: 12 px corners, 2 px border, primary border when
/// hovered or selected, a soft ring around a selected card.
pub fn card(painter: &Painter, p: &Palette, rect: Rect, radius: u8, selected: bool, hovered: bool) {
    let cr = CornerRadius::same(radius);
    if selected {
        painter.rect_stroke(
            rect.expand(2.5),
            CornerRadius::same(radius.saturating_add(2)),
            Stroke::new(2.5_f32, p.primary_ring),
            StrokeKind::Middle,
        );
    }
    painter.rect_filled(rect, cr, p.card);
    let border = if selected || hovered { p.primary } else { p.border };
    painter.rect_stroke(rect, cr, Stroke::new(2.0_f32, border), StrokeKind::Inside);
}

/// Rectangle for a card with a 1 px border (summary, next steps).
pub fn panel(painter: &Painter, p: &Palette, rect: Rect, radius: u8) {
    let cr = CornerRadius::same(radius);
    painter.rect_filled(rect, cr, p.card);
    painter.rect_stroke(rect, cr, Stroke::new(1.0_f32, p.border), StrokeKind::Inside);
}

/// Tinted inline notice (rounded 8 px). Returns the inner rectangle.
pub fn notice(painter: &Painter, p: &Palette, rect: Rect, kind: NoticeKind) -> Rect {
    let (bg, border, _text) = notice_colors(p, kind);
    painter.rect_filled(rect, CornerRadius::same(8), bg);
    painter.rect_stroke(rect, CornerRadius::same(8), Stroke::new(1.0_f32, border), StrokeKind::Inside);
    rect.shrink2(Vec2::new(14.0, 11.0))
}

pub fn notice_colors(p: &Palette, kind: NoticeKind) -> (Color32, Color32, Color32) {
    match kind {
        NoticeKind::Info => (p.info_bg, p.info_border, p.text),
        NoticeKind::Warning => (p.warning_bg, p.warning_border, p.warning_text),
        NoticeKind::Error => (p.error_bg, p.error_border, p.error),
        NoticeKind::Success => (
            if p.dark { theme::rgba(0x5d, 0xc3, 0x6f, 0.12) } else { theme::rgba(0x00, 0x88, 0x3c, 0.08) },
            if p.dark { theme::rgba(0x5d, 0xc3, 0x6f, 0.38) } else { theme::rgba(0x00, 0x88, 0x3c, 0.30) },
            p.success,
        ),
    }
}

/// Progress bar: 10 px high, fully rounded.
pub fn progress_bar(painter: &Painter, p: &Palette, rect: Rect, frac: f32) {
    let radius = CornerRadius::same((rect.height() / 2.0).min(255.0) as u8);
    painter.rect_filled(rect, radius, p.border);
    let frac = frac.clamp(0.0, 1.0);
    if frac > 0.0 {
        let w = (rect.width() * frac).max(rect.height());
        let fill = Rect::from_min_size(rect.min, Vec2::new(w.min(rect.width()), rect.height()));
        painter.rect_filled(fill, radius, p.primary);
    }
}

// ---------------------------------------------------------------------------
// Buttons
// ---------------------------------------------------------------------------

pub fn button_size(painter: &Painter, label: &str, large: bool) -> Vec2 {
    let font = if large { theme::medium(16.0) } else { theme::medium(15.0) };
    let w = painter.layout_no_wrap(label.to_string(), font, Color32::WHITE).size().x;
    let h = if large { 44.0 } else { 38.0 };
    Vec2::new(w + if large { 56.0 } else { 40.0 }, h)
}

/// Pill button in the styles of the official installer: brand filled, plain
/// (Back/Cancel) or outlined.
pub fn button(
    ui: &mut Ui,
    p: &Palette,
    rect: Rect,
    label: &str,
    kind: BtnKind,
    enabled: bool,
    large: bool,
) -> Response {
    let id = ui.make_persistent_id((
        "haos-button",
        label,
        rect.min.x.to_bits(),
        rect.min.y.to_bits(),
        rect.width().to_bits(),
    ));
    let resp = ui.interact(rect, id, if enabled { Sense::click() } else { Sense::hover() });
    let hovered = enabled && resp.hovered();
    if hovered {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let painter = ui.painter();
    let radius = CornerRadius::same((rect.height() / 2.0).min(255.0) as u8);
    let font = if large { theme::medium(16.0) } else { theme::medium(15.0) };
    let (fill, border, text) = match kind {
        BtnKind::Primary => {
            let fill = if !enabled {
                if p.dark {
                    theme::mix(p.card, p.border, 0.7)
                } else {
                    theme::rgb(0xc4, 0xd0, 0xd4)
                }
            } else if hovered {
                theme::mix(p.primary, if p.dark { Color32::WHITE } else { Color32::BLACK }, 0.14)
            } else {
                p.primary
            };
            let text = if enabled {
                p.on_primary
            } else if p.dark {
                p.secondary
            } else {
                theme::rgb(0xf4, 0xf7, 0xf8)
            };
            (fill, None, text)
        }
        BtnKind::Plain => {
            let fill = if hovered { p.hover_fill } else { Color32::TRANSPARENT };
            (fill, None, if enabled { p.secondary } else { p.inactive })
        }
        BtnKind::Outline => {
            let border = if hovered { p.primary } else { p.border };
            (
                if hovered { p.hover_fill } else { p.card },
                Some(Stroke::new(1.5_f32, border)),
                if enabled { p.text } else { p.inactive },
            )
        }
    };
    if fill != Color32::TRANSPARENT {
        painter.rect_filled(rect, radius, fill);
    }
    if let Some(stroke) = border {
        painter.rect_stroke(rect, radius, stroke, StrokeKind::Inside);
    }
    let galley = painter.layout_no_wrap(label.to_string(), font, text);
    let pos = rect.center() - galley.size() / 2.0;
    painter.galley(pos, galley, text);
    resp
}

/// An invisible click target (cards, toggles) with a pointer cursor.
pub fn clickable(ui: &mut Ui, rect: Rect, key: impl std::hash::Hash, enabled: bool) -> Response {
    let id = ui.make_persistent_id(("haos-click", key));
    let resp = ui.interact(rect, id, if enabled { Sense::click() } else { Sense::hover() });
    if enabled && resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    resp
}

// ---------------------------------------------------------------------------
// Badges and step indicator
// ---------------------------------------------------------------------------

pub fn badge_check(painter: &Painter, p: &Palette, center: Pos2, r: f32) {
    painter.circle_filled(center, r, p.primary);
    let col = p.on_primary;
    let pts = [
        center + Vec2::new(-0.38 * r, 0.02 * r),
        center + Vec2::new(-0.10 * r, 0.30 * r),
        center + Vec2::new(0.40 * r, -0.30 * r),
    ];
    stroke_path(painter, &pts, (r * 0.24).max(1.5), col);
}

pub fn badge_number(painter: &Painter, p: &Palette, center: Pos2, r: f32, n: &str) {
    painter.circle_filled(center, r, p.primary);
    let font = theme::medium((r * 1.15).max(10.0));
    let g = painter.layout_no_wrap(n.to_string(), font, p.on_primary);
    let pos = center - g.size() / 2.0;
    painter.galley(pos, g, p.on_primary);
}

/// The step indicator of the wizard header: dots with labels joined by
/// lines. Completed steps are filled with a check, the active step is a ring
/// with a dot, later steps are grey.
pub fn draw_steps(
    painter: &Painter,
    p: &Palette,
    center_x: f32,
    top_y: f32,
    steps: &[&str],
    current: usize,
    all_done: bool,
) {
    let dot_r = 7.0;
    let gap = 7.0;
    let conn = 24.0;
    let font_idle = theme::regular(14.0);
    let font_active = theme::medium(14.0);

    let mut widths = Vec::with_capacity(steps.len());
    for s in steps {
        widths.push(painter.layout_no_wrap(s.to_string(), font_idle.clone(), p.secondary).size().x);
    }
    let item_w: Vec<f32> = widths.iter().map(|w| dot_r * 2.0 + gap + w).collect();
    let total: f32 = item_w.iter().sum::<f32>() + conn * steps.len().saturating_sub(1) as f32;
    let mut x = center_x - total / 2.0;
    let cy = top_y + dot_r;

    for (i, s) in steps.iter().enumerate() {
        let completed = all_done || i < current;
        let active = !all_done && i == current;
        let c = Pos2::new(x + dot_r, cy);
        if completed {
            painter.circle_filled(c, dot_r, p.primary);
            let pts = [
                c + Vec2::new(-0.36 * dot_r, 0.02 * dot_r),
                c + Vec2::new(-0.10 * dot_r, 0.30 * dot_r),
                c + Vec2::new(0.40 * dot_r, -0.30 * dot_r),
            ];
            stroke_path(painter, &pts, 2.0, p.on_primary);
        } else if active {
            painter.circle_stroke(c, dot_r - 1.5, Stroke::new(2.0_f32, p.primary));
            painter.circle_filled(c, dot_r - 4.0, p.primary);
        } else {
            painter.circle_filled(c, dot_r, p.inactive);
        }
        let (font, col) = if active {
            (font_active.clone(), p.text)
        } else {
            (font_idle.clone(), p.secondary)
        };
        let g = painter.layout_no_wrap(s.to_string(), font, col);
        let ty = cy - g.size().y / 2.0;
        painter.galley(Pos2::new(x + dot_r * 2.0 + gap, ty), g, col);
        x += item_w[i];
        if i + 1 < steps.len() {
            let lc = if completed { p.primary } else { p.inactive };
            painter.line_segment([Pos2::new(x + 3.0, cy), Pos2::new(x + conn - 3.0, cy)], Stroke::new(2.0_f32, lc));
            x += conn;
        }
    }
}

// ---------------------------------------------------------------------------
// Icons (24x24 style, drawn with strokes in a square rect)
// ---------------------------------------------------------------------------

fn pt(rect: Rect, x: f32, y: f32) -> Pos2 {
    Pos2::new(rect.left() + x * rect.width(), rect.top() + y * rect.height())
}

pub fn icon_download(painter: &Painter, rect: Rect, color: Color32) {
    let w = 2.2;
    stroke_path(painter, &[pt(rect, 0.50, 0.12), pt(rect, 0.50, 0.62)], w, color);
    stroke_path(painter, &[pt(rect, 0.28, 0.42), pt(rect, 0.50, 0.64), pt(rect, 0.72, 0.42)], w, color);
    stroke_path(
        painter,
        &[pt(rect, 0.16, 0.70), pt(rect, 0.16, 0.88), pt(rect, 0.84, 0.88), pt(rect, 0.84, 0.70)],
        w,
        color,
    );
}

pub fn icon_offline(painter: &Painter, rect: Rect, color: Color32) {
    // A box with a down arrow: the OS image stored on the stick.
    let w = 2.2;
    let body = Rect::from_min_max(pt(rect, 0.16, 0.28), pt(rect, 0.84, 0.90));
    painter.rect_stroke(body, CornerRadius::same(3), Stroke::new(w, color), StrokeKind::Inside);
    stroke_path(painter, &[pt(rect, 0.50, 0.38), pt(rect, 0.50, 0.76)], w * 0.9, color);
    stroke_path(painter, &[pt(rect, 0.34, 0.60), pt(rect, 0.50, 0.78), pt(rect, 0.66, 0.60)], w * 0.9, color);
}

pub fn icon_file(painter: &Painter, rect: Rect, color: Color32) {
    let w = 2.2;
    stroke_path(
        painter,
        &[
            pt(rect, 0.58, 0.10),
            pt(rect, 0.24, 0.10),
            pt(rect, 0.24, 0.90),
            pt(rect, 0.76, 0.90),
            pt(rect, 0.76, 0.30),
            pt(rect, 0.58, 0.10),
        ],
        w,
        color,
    );
    stroke_path(painter, &[pt(rect, 0.58, 0.10), pt(rect, 0.58, 0.30), pt(rect, 0.76, 0.30)], w * 0.85, color);
    stroke_path(painter, &[pt(rect, 0.36, 0.52), pt(rect, 0.64, 0.52)], w * 0.8, color);
    stroke_path(painter, &[pt(rect, 0.36, 0.68), pt(rect, 0.64, 0.68)], w * 0.8, color);
}

pub fn icon_usb(painter: &Painter, rect: Rect, color: Color32) {
    let w = 2.2;
    painter.rect_filled(Rect::from_min_max(pt(rect, 0.40, 0.08), pt(rect, 0.60, 0.26)), CornerRadius::same(2), color);
    let body = Rect::from_min_max(pt(rect, 0.30, 0.26), pt(rect, 0.70, 0.92));
    painter.rect_stroke(body, CornerRadius::same(4), Stroke::new(w, color), StrokeKind::Inside);
    painter.circle_filled(pt(rect, 0.42, 0.42), rect.width() * 0.035, color);
    painter.circle_filled(pt(rect, 0.58, 0.42), rect.width() * 0.035, color);
    stroke_path(painter, &[pt(rect, 0.42, 0.56), pt(rect, 0.58, 0.56)], w * 0.8, color);
    stroke_path(painter, &[pt(rect, 0.42, 0.70), pt(rect, 0.58, 0.70)], w * 0.8, color);
}

pub fn icon_warning(painter: &Painter, rect: Rect, color: Color32) {
    let w = 2.0;
    stroke_path(
        painter,
        &[pt(rect, 0.50, 0.12), pt(rect, 0.92, 0.84), pt(rect, 0.08, 0.84), pt(rect, 0.50, 0.12)],
        w,
        color,
    );
    stroke_path(painter, &[pt(rect, 0.50, 0.38), pt(rect, 0.50, 0.62)], w + 0.3, color);
    painter.circle_filled(pt(rect, 0.50, 0.74), rect.width() * 0.045, color);
}

pub fn icon_sun(painter: &Painter, rect: Rect, color: Color32) {
    let c = rect.center();
    let r = rect.width();
    painter.circle_stroke(c, r * 0.20, Stroke::new(1.9_f32, color));
    for i in 0..8 {
        let a = i as f32 * std::f32::consts::TAU / 8.0;
        let d = Vec2::new(a.cos(), a.sin());
        stroke_path(painter, &[c + d * r * 0.32, c + d * r * 0.44], 1.9, color);
    }
}

pub fn icon_moon(painter: &Painter, rect: Rect, color: Color32, bg: Color32) {
    let c = rect.center();
    let r = rect.width() * 0.34;
    painter.circle_filled(c, r, color);
    painter.circle_filled(c + Vec2::new(r * 0.52, -r * 0.30), r * 0.82, bg);
}

// ---------------------------------------------------------------------------
// Logo
// ---------------------------------------------------------------------------

/// The house mark: light house silhouette with the blue circuit overlay
/// (three round nodes joined by lines), in the spirit of the Home Assistant
/// logo. `tl` is the top-left corner of a `size` x `size` box.
pub fn paint_house_logo(painter: &Painter, p: &Palette, tl: Pos2, size: f32) {
    let at = |x: f32, y: f32| Pos2::new(tl.x + x * size, tl.y + y * size);
    let house = vec![
        at(0.40, 0.03),
        at(0.60, 0.03),
        at(0.97, 0.38),
        at(0.97, 0.95),
        at(0.91, 1.0),
        at(0.09, 1.0),
        at(0.03, 0.95),
        at(0.03, 0.38),
    ];
    painter.add(egui::Shape::convex_polygon(house, p.logo_light, Stroke::NONE));

    let blue = p.ha_blue;
    let lw = (size * 0.052).max(2.0);
    let bar = 0.86;
    stroke_path(painter, &[at(0.50, 0.33), at(0.50, bar)], lw, blue);
    stroke_path(painter, &[at(0.27, 0.65), at(0.27, bar), at(0.50, bar)], lw, blue);
    stroke_path(painter, &[at(0.73, 0.65), at(0.73, bar), at(0.50, bar)], lw, blue);
    for (x, y) in [(0.50, 0.33), (0.27, 0.65), (0.73, 0.65)] {
        painter.circle_filled(at(x, y), size * 0.088, blue);
        painter.circle_filled(at(x, y), size * 0.038, p.logo_light);
    }
}

/// House mark + "Home Assistant" wordmark on one line, centered on
/// `center_x`. Returns the height used.
pub fn paint_wordmark(painter: &Painter, p: &Palette, center_x: f32, top_y: f32) -> f32 {
    let font = theme::bold(42.0);
    let galley = painter.layout_no_wrap("Home Assistant".to_string(), font, p.text);
    let text_w = galley.size().x;
    let text_h = galley.size().y;
    let house = 56.0;
    let gap = 14.0;
    let total = house + gap + text_w;
    let x0 = center_x - total / 2.0;
    paint_house_logo(painter, p, Pos2::new(x0, top_y + 1.0), house);
    let pos = Pos2::new(x0 + house + gap, top_y + (house - text_h) / 2.0 + 1.0);
    painter.galley(pos, galley, p.text);
    house + 4.0
}

/// 48 x 48 rounded icon tile used at the start of option and drive cards.
pub fn icon_tile(painter: &Painter, p: &Palette, rect: Rect, selected: bool) {
    let bg = if selected { theme::mix(p.primary, p.card, 0.75) } else { p.primary_quiet };
    painter.rect_filled(rect, CornerRadius::same(12), bg);
}

/// Big green success circle with a white check.
pub fn success_circle(painter: &Painter, p: &Palette, center: Pos2, r: f32) {
    painter.circle_filled(center, r, p.success);
    let pts = [
        center + Vec2::new(-0.40 * r, 0.02 * r),
        center + Vec2::new(-0.10 * r, 0.32 * r),
        center + Vec2::new(0.42 * r, -0.30 * r),
    ];
    stroke_path(painter, &pts, (r * 0.20).max(3.0), Color32::WHITE);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn button_sizes_are_positive_and_scale_with_the_label() {
        let ctx = egui::Context::default();
        crate::theme::install(&ctx, false);
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let a = button_size(ui.painter(), "Next", false);
                let b = button_size(ui.painter(), "Erase and write", false);
                let c = button_size(ui.painter(), "Let's go", true);
                assert!(a.x > 40.0 && a.y == 38.0);
                assert!(b.x > a.x);
                assert!(c.y == 44.0);
            });
        });
    }
}
