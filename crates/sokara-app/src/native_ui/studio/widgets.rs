//! Custom studio widgets. All hit-testing via `ui.interact`, all drawing via the painter.
//! No egui default buttons/sliders/frames are used anywhere in the studio.

use egui::{
    pos2, vec2, Align2, Color32, CursorIcon, Id, Painter, Pos2, Rect, Response, Sense, Stroke,
    StrokeKind, Ui,
};

use super::icons::{self, Icon};
use super::model::EngineView;
use super::paint;
use super::tokens as t;

/// Hover animation 0..1 for a widget id.
pub fn hover_anim(ui: &Ui, id: Id, hovered: bool) -> f32 {
    ui.ctx()
        .animate_bool_with_time(id.with("hover"), hovered, t::MOTION_FAST)
}

/// Text truncated with an ellipsis so it never overflows `max_w` (Jalur 1 had overflow bugs).
pub fn fit_text(p: &Painter, text: &str, font: egui::FontId, max_w: f32) -> String {
    let w = |s: &str| {
        p.layout_no_wrap(s.to_owned(), font.clone(), Color32::WHITE)
            .size()
            .x
    };
    if w(text) <= max_w {
        return text.to_owned();
    }
    let mut chars: Vec<char> = text.chars().collect();
    while !chars.is_empty() {
        chars.pop();
        let s: String = chars.iter().collect::<String>() + "…";
        if w(&s) <= max_w {
            return s;
        }
    }
    "…".to_owned()
}

pub fn text_width(p: &Painter, text: &str, font: egui::FontId) -> f32 {
    p.layout_no_wrap(text.to_owned(), font, Color32::WHITE)
        .size()
        .x
}

// ------------------------------------------------------------------------------------
// Chip (StudioChip): rounded 10px, s2 fill, hairline; hover line2; active = gold ring.
// ------------------------------------------------------------------------------------
#[derive(Clone, Copy, Default)]
pub struct ChipStyle<'a> {
    pub icon: Option<Icon>,
    pub label: &'a str,
    pub active: bool,
    pub danger: bool,
    pub trailing: Option<Icon>,
    pub disabled: bool,
    /// Space kept free on the right (e.g. for a keyboard hint); content is left-aligned.
    pub right_reserve: f32,
}

pub fn chip(ui: &mut Ui, id: Id, rect: Rect, st: ChipStyle) -> Response {
    let sense = if st.disabled {
        Sense::hover()
    } else {
        Sense::click()
    };
    let resp = ui.interact(rect, id, sense);
    let resp = if st.disabled {
        resp
    } else {
        resp.on_hover_cursor(CursorIcon::PointingHand)
    };
    let h = hover_anim(ui, id, resp.hovered() && !st.disabled);
    let p = ui.painter();
    let (fill, border, fg) = if st.danger && st.active {
        (
            Color32::from_rgba_unmultiplied(229, 96, 90, 30),
            t::fade(t::BAD, 0.7),
            t::BAD,
        )
    } else if st.active {
        (t::gold_soft(), t::gold_a(0.55), t::GOLD)
    } else {
        (
            t::lerp_color(t::S2, t::S3, h * 0.6),
            t::lerp_color(t::LINE, t::LINE2, h),
            t::lerp_color(t::T2, t::T1, h),
        )
    };
    if st.active {
        paint::glow(p, rect, t::R_CHIP, t::gold_a(0.10), 10.0);
    }
    p.rect_filled(rect, t::R_CHIP, fill);
    p.rect_stroke(
        rect,
        t::R_CHIP,
        Stroke::new(1.0, border),
        StrokeKind::Inside,
    );
    let fg = if st.disabled { t::T3 } else { fg };

    let font = t::font(12.5);
    let icon_w = if st.icon.is_some() { 22.0 } else { 0.0 };
    let trail_w = if st.trailing.is_some() { 18.0 } else { 0.0 };
    let max_text = rect.width() - 20.0 - icon_w - trail_w - st.right_reserve;
    let label = fit_text(p, st.label, font.clone(), max_text);
    let tw = text_width(p, &label, font.clone());
    let total = icon_w + tw + trail_w;
    let mut x = if st.right_reserve > 0.0 {
        rect.left() + 10.0
    } else {
        rect.center().x - total * 0.5
    };
    if let Some(ic) = st.icon {
        icons::draw(p, ic, pos2(x + 8.0, rect.center().y), 16.0, fg);
        x += icon_w;
    }
    p.text(
        pos2(x, rect.center().y),
        Align2::LEFT_CENTER,
        &label,
        font,
        fg,
    );
    if let Some(tr) = st.trailing {
        icons::draw(
            p,
            tr,
            pos2(x + tw + 11.0, rect.center().y),
            12.0,
            t::fade(fg, 0.8),
        );
    }
    resp
}

/// Square icon button (TopBar actions): transparent until hover.
pub fn icon_button(
    ui: &mut Ui,
    id: Id,
    rect: Rect,
    icon: Icon,
    tooltip: &str,
    active: bool,
) -> Response {
    let resp = ui
        .interact(rect, id, Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    let resp = resp.on_hover_text(tooltip);
    let h = hover_anim(ui, id, resp.hovered());
    let p = ui.painter();
    if h > 0.01 || active {
        p.rect_filled(rect, t::R_SM, t::fade(t::S3, if active { 1.0 } else { h }));
        p.rect_stroke(
            rect,
            t::R_SM,
            Stroke::new(1.0, t::fade(t::LINE2, h.max(active as u8 as f32))),
            StrokeKind::Inside,
        );
    }
    let c = if active {
        t::GOLD
    } else {
        t::lerp_color(t::T2, t::T1, h)
    };
    icons::draw(p, icon, rect.center(), 18.0, c);
    resp
}

// ------------------------------------------------------------------------------------
// Power orb (56 px) with concentric glow rings.
// ------------------------------------------------------------------------------------
pub fn power_orb(ui: &mut Ui, id: Id, center: Pos2, state: EngineView, disabled: bool) -> Response {
    let r = 28.0;
    let rect = Rect::from_center_size(center, vec2(2.0 * r, 2.0 * r));
    let sense = if disabled {
        Sense::hover()
    } else {
        Sense::click()
    };
    let mut resp = ui.interact(rect, id, sense);
    if !disabled {
        resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    }
    resp = resp.on_hover_text(if state == EngineView::Running {
        "Turn off"
    } else {
        "Turn on"
    });
    let h = hover_anim(ui, id, resp.hovered());
    let press = if resp.is_pointer_button_down_on() {
        0.95
    } else {
        1.0
    };
    let r = r * press;
    let time = ui.input(|i| i.time) as f32;
    let p = ui.painter();
    match state {
        EngineView::Running => {
            // multi-layer halo: 3 blurred rings + breathing outer ring
            let breathe = 0.5 + 0.5 * (time * 2.2).sin();
            for (i, (grow, a)) in [(18.0, 0.10), (11.0, 0.16), (5.0, 0.26)].iter().enumerate() {
                let rr = r + grow + breathe * (i as f32 + 1.0) * 0.8;
                paint::glow(
                    p,
                    Rect::from_center_size(center, vec2(2.0 * rr, 2.0 * rr)),
                    rr,
                    t::gold_a(*a),
                    14.0,
                );
            }
            p.circle_stroke(
                center,
                r + 5.0,
                Stroke::new(2.0, t::gold_a(0.25 + 0.2 * breathe)),
            );
            paint::vgradient_circle(p, center, r, t::GOLD_LIGHT, t::GOLD2);
            // glossy top highlight
            p.circle_filled(
                center - vec2(0.0, r * 0.45),
                r * 0.42,
                Color32::from_white_alpha(18),
            );
            icons::draw_ex(p, Icon::Power, center, 22.0, t::ON_GOLD, 2.4);
        }
        EngineView::Starting | EngineView::Reconnecting | EngineView::WaitingForDevice => {
            paint::vgradient_circle(p, center, r, t::S3, t::S2);
            p.circle_stroke(center, r, Stroke::new(1.0, t::gold_a(0.6)));
            // spinning arc
            let a0 = time * 4.0;
            let pts: Vec<Pos2> = (0..=24)
                .map(|i| {
                    let a = a0 + i as f32 / 24.0 * 4.2;
                    center + vec2(a.cos(), a.sin()) * (r + 5.0)
                })
                .collect();
            p.add(egui::Shape::line(pts, Stroke::new(2.0, t::gold_a(0.8))));
            icons::draw_ex(p, Icon::Power, center, 22.0, t::GOLD, 2.4);
        }
        EngineView::Error => {
            paint::vgradient_circle(p, center, r, t::S3, t::S2);
            p.circle_stroke(center, r, Stroke::new(1.0, t::BAD));
            p.circle_stroke(center, r + 5.0, Stroke::new(2.0, t::fade(t::BAD, 0.5)));
            icons::draw(p, Icon::Alert, center, 22.0, t::BAD);
        }
        EngineView::Idle => {
            let a = if disabled { 0.5 } else { 1.0 };
            paint::vgradient_circle(
                p,
                center,
                r,
                t::fade(t::lerp_color(t::S3, t::S2, h), a),
                t::fade(t::S2, a),
            );
            p.circle_stroke(
                center,
                r,
                Stroke::new(1.0, t::lerp_color(t::LINE, t::LINE2, h)),
            );
            p.circle_stroke(center, r + 5.0, Stroke::new(1.0, t::fade(t::LINE, 0.6)));
            icons::draw_ex(
                p,
                Icon::Power,
                center,
                22.0,
                if disabled {
                    t::T3
                } else {
                    t::lerp_color(t::T2, t::T1, h)
                },
                2.4,
            );
        }
    }
    resp
}

// ------------------------------------------------------------------------------------
// Switch chip (Mute / Bypass): icon + label + mini switch.
// ------------------------------------------------------------------------------------
pub fn switch_chip(
    ui: &mut Ui,
    id: Id,
    rect: Rect,
    icon: Icon,
    label: &str,
    on: bool,
    danger: bool,
) -> Response {
    let resp = ui
        .interact(rect, id, Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    let h = hover_anim(ui, id, resp.hovered());
    let k = ui
        .ctx()
        .animate_bool_with_time(id.with("on"), on, t::MOTION_FAST);
    let accent = if danger { t::BAD } else { t::GOLD };
    let p = ui.painter();
    let fill = t::lerp_color(
        t::lerp_color(t::S2, t::S3, h * 0.6),
        t::fade(accent, 0.12),
        k,
    );
    p.rect_filled(rect, t::R_CHIP, fill);
    p.rect_stroke(
        rect,
        t::R_CHIP,
        Stroke::new(
            1.0,
            t::lerp_color(
                t::lerp_color(t::LINE, t::LINE2, h),
                t::fade(accent, 0.55),
                k,
            ),
        ),
        StrokeKind::Inside,
    );
    let fg = t::lerp_color(t::lerp_color(t::T2, t::T1, h), accent, k);
    icons::draw(p, icon, pos2(rect.left() + 18.0, rect.center().y), 16.0, fg);
    p.text(
        pos2(rect.left() + 32.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        t::font(12.5),
        fg,
    );
    // switch
    let sw = Rect::from_center_size(pos2(rect.right() - 22.0, rect.center().y), vec2(26.0, 14.0));
    p.rect_filled(sw, 7.0, t::lerp_color(t::S1, t::fade(accent, 0.85), k));
    p.rect_stroke(sw, 7.0, Stroke::new(1.0, t::LINE2), StrokeKind::Inside);
    let kx = sw.left() + 7.0 + k * (sw.width() - 14.0);
    p.circle_filled(
        pos2(kx, sw.center().y),
        5.0,
        t::lerp_color(t::T2, t::ON_GOLD, k),
    );
    resp
}

// ------------------------------------------------------------------------------------
// MiniMeter: vertical 24-segment LED meter with peak hold.
// ------------------------------------------------------------------------------------
pub fn mini_meter(p: &Painter, rect: Rect, db: f32, hold_db: f32) {
    let n = 24;
    let gap = 1.0;
    let seg_h = (rect.height() - gap * (n as f32 - 1.0)) / n as f32;
    let norm = |d: f32| ((d + 60.0) / 60.0).clamp(0.0, 1.0); // -60..0 dBFS
    let lit = (norm(db) * n as f32).round() as usize;
    let hold = (norm(hold_db) * n as f32).round() as usize;
    p.rect_filled(rect.expand(2.0), 4.0, t::S1);
    for i in 0..n {
        let y1 = rect.bottom() - i as f32 * (seg_h + gap);
        let r = Rect::from_min_max(pos2(rect.left(), y1 - seg_h), pos2(rect.right(), y1));
        let frac = i as f32 / n as f32;
        let base = if frac >= 22.0 / 24.0 {
            t::BAD
        } else if frac >= 18.0 / 24.0 {
            t::WARN
        } else {
            t::OK
        };
        let on = i < lit || (hold > 0 && i == hold - 1);
        p.rect_filled(r, 1.0, if on { base } else { t::fade(base, 0.10) });
    }
}

// ------------------------------------------------------------------------------------
// StudioSlider: rounded gold-gradient track, glowing circular thumb, floating value pill.
// ------------------------------------------------------------------------------------
pub struct SliderSpec<'a> {
    pub label: &'a str,
    pub icon: Option<Icon>,
    pub min: f32,
    pub max: f32,
    pub step: f32,
    /// Value the fill starts from (min for unipolar, 0 for bipolar sliders).
    pub origin: f32,
    pub modified: bool,
    pub hint: Option<&'a str>,
    pub format: &'a dyn Fn(f32) -> String,
}

#[derive(Default, Debug, Clone, Copy, PartialEq)]
pub struct SliderOut {
    pub value: Option<f32>,
    pub commit: bool,
    pub reset: bool,
}

pub const SLIDER_H: f32 = 56.0;

pub fn studio_slider(ui: &mut Ui, id: Id, rect: Rect, value: f32, spec: &SliderSpec) -> SliderOut {
    let mut out = SliderOut::default();
    let p = ui.painter().clone();
    // header row
    let head_y = rect.top() + 9.0;
    let mut x = rect.left();
    if spec.modified {
        p.circle_filled(pos2(x + 3.0, head_y), 3.0, t::GOLD);
        x += 11.0;
    }
    if let Some(ic) = spec.icon {
        icons::draw(&p, ic, pos2(x + 7.0, head_y), 14.0, t::GOLD);
        x += 20.0;
    }
    p.text(
        pos2(x, head_y),
        Align2::LEFT_CENTER,
        spec.label,
        t::font_semibold(13.0),
        t::T1,
    );
    let shown = (spec.format)(value);

    // track
    let track = Rect::from_min_max(
        pos2(rect.left() + 2.0, rect.top() + 26.0),
        pos2(rect.right() - 2.0, rect.top() + 32.0),
    );
    let hit = track.expand2(vec2(8.0, 10.0));
    let resp = ui
        .interact(hit, id, Sense::click_and_drag())
        .on_hover_cursor(CursorIcon::PointingHand);
    let frac_of = |v: f32| ((v - spec.min) / (spec.max - spec.min)).clamp(0.0, 1.0);
    let val_at = |px: f32| {
        let f = ((px - track.left()) / track.width()).clamp(0.0, 1.0);
        let raw = spec.min + f * (spec.max - spec.min);
        ((raw / spec.step).round() * spec.step).clamp(spec.min, spec.max)
    };
    if resp.double_clicked() {
        out.reset = true;
    } else if resp.dragged() || resp.drag_started() {
        if let Some(pp) = resp.interact_pointer_pos() {
            out.value = Some(val_at(pp.x));
        }
    } else if resp.drag_stopped() || resp.clicked() {
        if let Some(pp) = resp.interact_pointer_pos() {
            out.value = Some(val_at(pp.x));
        }
        out.commit = true;
    }
    // keyboard when focused
    if resp.clicked() {
        resp.request_focus();
    }
    if resp.has_focus() {
        let (l, r, pu, pd) = ui.input(|i| {
            (
                i.key_pressed(egui::Key::ArrowLeft) || i.key_pressed(egui::Key::ArrowDown),
                i.key_pressed(egui::Key::ArrowRight) || i.key_pressed(egui::Key::ArrowUp),
                i.key_pressed(egui::Key::PageUp),
                i.key_pressed(egui::Key::PageDown),
            )
        });
        let d = if l {
            -spec.step
        } else if r {
            spec.step
        } else if pu {
            spec.step * 6.0
        } else if pd {
            -spec.step * 6.0
        } else {
            0.0
        };
        if d != 0.0 {
            out.value = Some((value + d).clamp(spec.min, spec.max));
            out.commit = true;
        }
    }
    let v = out.value.unwrap_or(value);
    let active = resp.dragged() || resp.has_focus();
    let h = hover_anim(ui, id, resp.hovered() || active);

    p.rect_filled(track, 3.0, t::S3);
    p.rect_stroke(track, 3.0, Stroke::new(1.0, t::LINE), StrokeKind::Inside);
    let fx = track.left() + frac_of(v) * track.width();
    let ox = track.left() + frac_of(spec.origin) * track.width();
    let (a, b) = if fx >= ox { (ox, fx) } else { (fx, ox) };
    if b - a > 0.5 {
        let fill = Rect::from_min_max(pos2(a, track.top()), pos2(b, track.bottom()));
        paint::glow(&p, fill, 3.0, t::gold_a(0.18 + 0.12 * h), 8.0);
        paint::hgradient_rrect(&p, fill, 3.0, t::GOLD2, t::GOLD);
    }
    // thumb
    let c = pos2(fx, track.center().y);
    let tr = 8.0 + 1.5 * h;
    paint::glow(
        &p,
        Rect::from_center_size(c, vec2(tr * 2.0 + 6.0, tr * 2.0 + 6.0)),
        tr + 3.0,
        t::gold_a(0.25 + 0.25 * h),
        8.0,
    );
    paint::vgradient_circle(
        &p,
        c,
        tr,
        Color32::from_rgb(0xFB, 0xF4, 0xE8),
        t::GOLD_LIGHT,
    );
    p.circle_stroke(c, tr, Stroke::new(1.0, t::fade(t::GOLD2, 0.9)));

    // value: right aligned at rest, floating pill above the thumb while interacting
    if h > 0.05 {
        let font = t::font_semibold(11.5);
        let w = text_width(&p, &shown, font.clone()) + 14.0;
        let pill = Rect::from_center_size(
            pos2(
                c.x.clamp(rect.left() + w * 0.5, rect.right() - w * 0.5),
                track.top() - 13.0,
            ),
            vec2(w, 18.0),
        );
        let pa = h;
        p.rect_filled(pill, 9.0, t::fade(t::S3, pa));
        p.rect_stroke(
            pill,
            9.0,
            Stroke::new(1.0, t::fade(t::gold_a(0.55), pa)),
            StrokeKind::Inside,
        );
        p.text(
            pill.center(),
            Align2::CENTER_CENTER,
            &shown,
            font,
            t::fade(t::GOLD, pa),
        );
        p.text(
            pos2(rect.right(), head_y),
            Align2::RIGHT_CENTER,
            &shown,
            t::font_semibold(13.0),
            t::fade(t::T1, 1.0 - pa),
        );
    } else {
        p.text(
            pos2(rect.right(), head_y),
            Align2::RIGHT_CENTER,
            &shown,
            t::font_semibold(13.0),
            t::T1,
        );
    }
    if let Some(hint) = spec.hint {
        p.text(
            pos2(rect.left(), track.bottom() + 12.0),
            Align2::LEFT_CENTER,
            hint,
            t::font(11.0),
            t::T3,
        );
    }
    out
}

// ------------------------------------------------------------------------------------
// Preset card: icon tile + title + subtitle; active = gold ring + glow.
// ------------------------------------------------------------------------------------
pub fn preset_card(
    ui: &mut Ui,
    id: Id,
    rect: Rect,
    index: usize,
    title: &str,
    subtitle: &str,
    active: bool,
) -> Response {
    let resp = ui
        .interact(rect, id, Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    let h = hover_anim(ui, id, resp.hovered());
    let k = ui
        .ctx()
        .animate_bool_with_time(id.with("act"), active, t::MOTION_FAST);
    let p = ui.painter();
    if k > 0.01 {
        paint::glow(p, rect, t::R_CHIP + 2.0, t::gold_a(0.16 * k), 12.0);
    }
    paint::vgradient_rrect(
        p,
        rect,
        t::R_CHIP + 2.0,
        t::lerp_color(t::S2, t::S3, h * 0.5),
        t::S1,
    );
    paint::inner_highlight(p, rect, t::R_CHIP + 2.0);
    let border = t::lerp_color(t::lerp_color(t::LINE, t::LINE2, h), t::gold_a(0.85), k);
    p.rect_stroke(
        rect,
        t::R_CHIP + 2.0,
        Stroke::new(1.0 + 0.5 * k, border),
        StrokeKind::Inside,
    );

    // glyph tile: mini EQ curve that characterises the preset
    let tile = Rect::from_center_size(pos2(rect.center().x, rect.top() + 20.0), vec2(44.0, 18.0));
    p.rect_filled(tile, 5.0, t::fade(t::S1, 0.9));
    p.rect_stroke(
        tile,
        5.0,
        Stroke::new(1.0, t::lerp_color(t::LINE2, t::gold_a(0.5), k)),
        StrokeKind::Inside,
    );
    let shape: [f32; 6] = match index {
        0 => [0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
        1 => [-0.2, -0.3, 0.0, 0.5, 0.6, 0.4],
        2 => [0.6, 0.7, 0.2, 0.0, -0.1, -0.2],
        3 => [0.3, 0.1, 0.0, 0.5, 0.6, 0.5],
        4 => [0.8, 0.5, 0.1, 0.1, 0.2, 0.2],
        5 => [-0.5, -0.2, 0.3, 0.6, 0.2, -0.3],
        _ => [-0.4, -0.3, 0.2, 0.7, 0.3, -0.1],
    };
    let pts: Vec<Pos2> = (0..=30)
        .map(|i| {
            let f = i as f32 / 30.0 * 5.0;
            let j = f.floor() as usize;
            let fr = f - j as f32;
            let a = shape[j.min(5)];
            let b = shape[(j + 1).min(5)];
            let v = a + (b - a) * (fr * fr * (3.0 - 2.0 * fr));
            pos2(
                tile.left() + 4.0 + (tile.width() - 8.0) * i as f32 / 30.0,
                tile.center().y - v * 6.0,
            )
        })
        .collect();
    let col = t::lerp_color(t::T2, t::GOLD, k.max(h * 0.4));
    p.add(egui::Shape::line(pts, Stroke::new(1.5, col)));

    let tc = t::lerp_color(t::lerp_color(t::T2, t::T1, h), t::GOLD, k);
    let w = rect.width() - 12.0;
    let title_s = fit_text(p, title, t::font_semibold(12.5), w);
    p.text(
        pos2(rect.center().x, rect.top() + 43.0),
        Align2::CENTER_CENTER,
        title_s,
        t::font_semibold(12.5),
        tc,
    );
    let sub_s = fit_text(p, subtitle, t::font(10.5), w);
    p.text(
        pos2(rect.center().x, rect.top() + 59.0),
        Align2::CENTER_CENTER,
        sub_s,
        t::font(10.5),
        t::T3,
    );
    resp
}

// ------------------------------------------------------------------------------------
// Segmented chips (Output loudness)
// ------------------------------------------------------------------------------------
pub fn segmented(
    ui: &mut Ui,
    id: Id,
    rect: Rect,
    labels: &[&str],
    selected: usize,
) -> Option<usize> {
    let p = ui.painter().clone();
    p.rect_filled(rect, t::R_SM + 1.0, t::S1);
    p.rect_stroke(
        rect,
        t::R_SM + 1.0,
        Stroke::new(1.0, t::LINE),
        StrokeKind::Inside,
    );
    let n = labels.len() as f32;
    let w = (rect.width() - 4.0) / n;
    let mut picked = None;
    for (i, l) in labels.iter().enumerate() {
        let r = Rect::from_min_size(
            pos2(rect.left() + 2.0 + w * i as f32, rect.top() + 2.0),
            vec2(w, rect.height() - 4.0),
        );
        let rid = id.with(i);
        let resp = ui
            .interact(r, rid, Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        let h = hover_anim(ui, rid, resp.hovered());
        let k = ui
            .ctx()
            .animate_bool_with_time(rid.with("sel"), i == selected, t::MOTION_FAST);
        if k > 0.01 {
            paint::vgradient_rrect(&p, r, t::R_SM - 1.0, t::fade(t::S3, k), t::fade(t::S2, k));
            p.rect_stroke(
                r,
                t::R_SM - 1.0,
                Stroke::new(1.0, t::gold_a(0.5 * k)),
                StrokeKind::Inside,
            );
        }
        let c = t::lerp_color(t::lerp_color(t::T3, t::T1, h), t::GOLD, k);
        p.text(
            r.center(),
            Align2::CENTER_CENTER,
            *l,
            t::font_semibold(11.5),
            c,
        );
        if resp.clicked() {
            picked = Some(i);
        }
    }
    picked
}

/// Full-width primary/secondary button used inside cards & sheets.
pub fn wide_button(
    ui: &mut Ui,
    id: Id,
    rect: Rect,
    icon: Option<Icon>,
    label: &str,
    primary: bool,
    disabled: bool,
) -> Response {
    let sense = if disabled {
        Sense::hover()
    } else {
        Sense::click()
    };
    let mut resp = ui.interact(rect, id, sense);
    if !disabled {
        resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    }
    let h = hover_anim(ui, id, resp.hovered() && !disabled);
    let p = ui.painter();
    let fg = if primary && !disabled {
        paint::glow(p, rect, t::R_CHIP, t::gold_a(0.15 + 0.15 * h), 12.0);
        paint::vgradient_rrect(
            p,
            rect,
            t::R_CHIP,
            t::lerp_color(t::GOLD_LIGHT, Color32::WHITE, h * 0.15),
            t::GOLD2,
        );
        t::ON_GOLD
    } else {
        p.rect_filled(rect, t::R_CHIP, t::lerp_color(t::S2, t::S3, h));
        p.rect_stroke(
            rect,
            t::R_CHIP,
            Stroke::new(1.0, t::lerp_color(t::LINE2, t::gold_a(0.5), h)),
            StrokeKind::Inside,
        );
        if disabled {
            t::T3
        } else {
            t::lerp_color(t::T1, t::GOLD, h)
        }
    };
    let font = t::font_semibold(12.5);
    let tw = text_width(p, label, font.clone());
    let iw = if icon.is_some() { 22.0 } else { 0.0 };
    let x0 = rect.center().x - (tw + iw) * 0.5;
    if let Some(ic) = icon {
        icons::draw(p, ic, pos2(x0 + 8.0, rect.center().y), 15.0, fg);
    }
    p.text(
        pos2(x0 + iw, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        font,
        fg,
    );
    resp
}

/// iOS-like toggle row used in Settings sheet. Returns true when clicked.
pub fn toggle_row(ui: &mut Ui, id: Id, rect: Rect, title: &str, subtitle: &str, on: bool) -> bool {
    let resp = ui
        .interact(rect, id, Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    let h = hover_anim(ui, id, resp.hovered());
    let k = ui
        .ctx()
        .animate_bool_with_time(id.with("on"), on, t::MOTION_FAST);
    let p = ui.painter();
    if h > 0.01 {
        p.rect_filled(rect, t::R_SM, t::fade(t::S3, 0.5 * h));
    }
    p.text(
        pos2(rect.left() + 12.0, rect.top() + 16.0),
        Align2::LEFT_CENTER,
        title,
        t::font_semibold(13.0),
        t::T1,
    );
    p.text(
        pos2(rect.left() + 12.0, rect.top() + 34.0),
        Align2::LEFT_CENTER,
        subtitle,
        t::font(11.0),
        t::T3,
    );
    let sw = Rect::from_center_size(pos2(rect.right() - 30.0, rect.center().y), vec2(36.0, 20.0));
    if k > 0.01 {
        paint::glow(p, sw, 10.0, t::gold_a(0.2 * k), 8.0);
    }
    p.rect_filled(sw, 10.0, t::lerp_color(t::S1, t::GOLD2, k));
    p.rect_stroke(
        sw,
        10.0,
        Stroke::new(1.0, t::lerp_color(t::LINE2, t::gold_a(0.7), k)),
        StrokeKind::Inside,
    );
    let kx = sw.left() + 10.0 + k * (sw.width() - 20.0);
    p.circle_filled(
        pos2(kx, sw.center().y),
        7.0,
        t::lerp_color(t::T2, Color32::WHITE, k),
    );
    p.line_segment(
        [
            pos2(rect.left() + 12.0, rect.bottom()),
            pos2(rect.right() - 12.0, rect.bottom()),
        ],
        Stroke::new(1.0, t::LINE),
    );
    resp.clicked()
}

/// Small rounded badge (e.g. "VB-Audio", "21 ms").
pub fn badge(p: &Painter, left_center: Pos2, text: &str, fg: Color32, bg: Color32) -> Rect {
    let font = t::font_semibold(10.5);
    let w = text_width(p, text, font.clone()) + 12.0;
    let r = Rect::from_min_size(pos2(left_center.x, left_center.y - 9.0), vec2(w, 18.0));
    p.rect_filled(r, 9.0, bg);
    p.rect_stroke(
        r,
        9.0,
        Stroke::new(1.0, t::fade(fg, 0.35)),
        StrokeKind::Inside,
    );
    p.text(r.center(), Align2::CENTER_CENTER, text, font, fg);
    r
}

/// Section label: "VOICE CHARACTER" style caps label.
pub fn caps_label(p: &Painter, pos: Pos2, text: &str) {
    p.text(
        pos,
        Align2::LEFT_CENTER,
        text.to_uppercase(),
        t::font_semibold(10.5),
        t::T3,
    );
}
