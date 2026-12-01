//! SoundStageCard: 48-band FFT spectrum (input vs output) + 4 draggable EQ nodes with a
//! smooth, amber-glowing frequency response curve (RBJ biquad magnitudes, same filters
//! as `sokara-core` EQ v2: 150 Hz peak Q0.9, 300 Hz peak Q1, 3.2 kHz peak Q1, 10 kHz shelf).

use egui::{pos2, vec2, Align2, CursorIcon, Id, Pos2, Rect, Sense, Stroke, Ui};

use super::model::UiAction;
use super::paint;
use super::tokens as t;
use super::widgets::hover_anim;

const F_MIN: f32 = 40.0;
const F_MAX: f32 = 16_000.0;
const DB_RANGE: f32 = 12.0;
pub const EQ_FREQS: [f32; 4] = [150.0, 300.0, 3_200.0, 10_000.0];
pub const EQ_LABELS: [&str; 4] = ["Warmth", "Body", "Clarity", "Air"];

fn x_of(plot: Rect, f: f32) -> f32 {
    let k = (f.max(F_MIN).ln() - F_MIN.ln()) / (F_MAX.ln() - F_MIN.ln());
    plot.left() + k * plot.width()
}
fn y_of(plot: Rect, db: f32) -> f32 {
    plot.center().y - (db / DB_RANGE).clamp(-1.0, 1.0) * plot.height() * 0.42
}
fn db_at(plot: Rect, y: f32) -> f32 {
    ((plot.center().y - y) / (plot.height() * 0.42) * DB_RANGE).clamp(-DB_RANGE, DB_RANGE)
}

/// |H(f)| in dB for an RBJ biquad.
fn biquad_db(b: [f64; 3], a: [f64; 3], f: f64, fs: f64) -> f64 {
    let w = 2.0 * std::f64::consts::PI * f / fs;
    let (c1, s1, c2, s2) = (w.cos(), w.sin(), (2.0 * w).cos(), (2.0 * w).sin());
    let nr = b[0] + b[1] * c1 + b[2] * c2;
    let ni = -(b[1] * s1 + b[2] * s2);
    let dr = a[0] + a[1] * c1 + a[2] * c2;
    let di = -(a[1] * s1 + a[2] * s2);
    10.0 * ((nr * nr + ni * ni) / (dr * dr + di * di)).log10()
}
fn peaking(f0: f64, g: f64, q: f64, fs: f64) -> ([f64; 3], [f64; 3]) {
    let a = 10f64.powf(g / 40.0);
    let w = 2.0 * std::f64::consts::PI * f0 / fs;
    let al = w.sin() / (2.0 * q);
    (
        [1.0 + al * a, -2.0 * w.cos(), 1.0 - al * a],
        [1.0 + al / a, -2.0 * w.cos(), 1.0 - al / a],
    )
}
fn high_shelf(f0: f64, g: f64, fs: f64) -> ([f64; 3], [f64; 3]) {
    let a = 10f64.powf(g / 40.0);
    let w = 2.0 * std::f64::consts::PI * f0 / fs;
    let (c, s) = (w.cos(), w.sin());
    let al = s / 2.0 * (2.0f64).sqrt(); // S = 1
    let sq = 2.0 * a.sqrt() * al;
    (
        [
            a * ((a + 1.0) + (a - 1.0) * c + sq),
            -2.0 * a * ((a - 1.0) + (a + 1.0) * c),
            a * ((a + 1.0) + (a - 1.0) * c - sq),
        ],
        [
            (a + 1.0) - (a - 1.0) * c + sq,
            2.0 * ((a - 1.0) - (a + 1.0) * c),
            (a + 1.0) - (a - 1.0) * c - sq,
        ],
    )
}

/// Combined EQ response in dB at frequency `f`.
pub fn eq_response_db(gains: &[f32; 4], f: f32) -> f32 {
    let fs = 48_000.0;
    let f = f as f64;
    let mut sum = 0.0;
    let (b, a) = peaking(150.0, gains[0] as f64, 0.9, fs);
    sum += biquad_db(b, a, f, fs);
    let (b, a) = peaking(300.0, gains[1] as f64, 1.0, fs);
    sum += biquad_db(b, a, f, fs);
    let (b, a) = peaking(3_200.0, gains[2] as f64, 1.0, fs);
    sum += biquad_db(b, a, f, fs);
    let (b, a) = high_shelf(10_000.0, gains[3] as f64, fs);
    sum += biquad_db(b, a, f, fs);
    sum as f32
}

pub fn show(
    ui: &mut Ui,
    rect: Rect,
    spec_in: &[f32; 48],
    spec_out: &[f32; 48],
    gains: &[f32; 4],
    actions: &mut Vec<UiAction>,
) {
    let p = ui.painter().clone();
    paint::studio_card(&p, rect);

    // header
    let hy = rect.top() + 22.0;
    p.text(
        pos2(rect.left() + 16.0, hy),
        Align2::LEFT_CENTER,
        "Sound stage",
        t::font_semibold(14.0),
        t::T1,
    );
    p.text(
        pos2(rect.left() + 112.0, hy),
        Align2::LEFT_CENTER,
        "Drag a point to shape your voice · double-click to reset",
        t::font(11.0),
        t::T3,
    );
    // legend (right)
    let mut lx = rect.right() - 16.0;
    for (label, col) in [("With Sokara", t::GOLD), ("Your mic", t::INPUT_SPECTRUM)] {
        let w = super::widgets::text_width(&p, label, t::font(11.0));
        p.text(
            pos2(lx, hy),
            Align2::RIGHT_CENTER,
            label,
            t::font(11.0),
            t::T2,
        );
        lx -= w + 8.0;
        p.rect_filled(
            Rect::from_center_size(pos2(lx, hy), vec2(10.0, 3.0)),
            1.5,
            col,
        );
        lx -= 18.0;
    }

    let plot = Rect::from_min_max(
        pos2(rect.left() + 14.0, rect.top() + 42.0),
        pos2(rect.right() - 14.0, rect.bottom() - 14.0),
    );
    p.rect_filled(plot, 10.0, t::fade(t::S1, 0.65));
    p.rect_stroke(
        plot,
        10.0,
        Stroke::new(1.0, t::LINE),
        egui::StrokeKind::Inside,
    );
    let inner = plot.shrink2(vec2(6.0, 10.0));

    // grid
    for db in [-12.0f32, -6.0, 0.0, 6.0, 12.0] {
        let y = y_of(inner, db);
        let c = if db == 0.0 {
            t::LINE2
        } else {
            t::fade(t::LINE, 0.8)
        };
        p.line_segment(
            [pos2(inner.left(), y), pos2(inner.right(), y)],
            Stroke::new(1.0, c),
        );
        let lbl = if db > 0.0 {
            format!("+{db:.0}")
        } else {
            format!("{db:.0}")
        };
        p.text(
            pos2(inner.left() + 4.0, y - 7.0),
            Align2::LEFT_CENTER,
            lbl,
            t::font(9.5),
            t::T3,
        );
    }
    for (f, lbl) in [
        (100.0, "100"),
        (250.0, "250"),
        (500.0, "500"),
        (1000.0, "1k"),
        (2000.0, "2k"),
        (4000.0, "4k"),
        (8000.0, "8k"),
    ] {
        let x = x_of(inner, f);
        p.line_segment(
            [pos2(x, inner.top()), pos2(x, inner.bottom())],
            Stroke::new(1.0, t::fade(t::LINE, 0.6)),
        );
        p.text(
            pos2(x + 3.0, inner.bottom() - 7.0),
            Align2::LEFT_CENTER,
            lbl,
            t::font(9.5),
            t::T3,
        );
    }

    // spectrum (bands log-spaced 50 Hz..16 kHz, see SpectrumAnalyzer)
    let band_x = |k: usize| {
        let f = 50.0 * (16_000.0f32 / 50.0).powf(k as f32 / 48.0);
        x_of(inner, f)
    };
    let base = inner.bottom();
    let spec_h = inner.height() * 0.62;
    let pts_of = |s: &[f32; 48]| -> Vec<Pos2> {
        // Catmull-Rom style smoothing by sub-sampling between bands
        let raw: Vec<Pos2> = (0..48)
            .map(|k| pos2(band_x(k), base - s[k].clamp(0.0, 1.0) * spec_h))
            .collect();
        let mut out = Vec::with_capacity(48 * 4);
        for i in 0..raw.len() - 1 {
            let p0 = raw[i.saturating_sub(1)];
            let p1 = raw[i];
            let p2 = raw[i + 1];
            let p3 = raw[(i + 2).min(raw.len() - 1)];
            for s in 0..4 {
                let u = s as f32 / 4.0;
                let u2 = u * u;
                let u3 = u2 * u;
                let x = 0.5
                    * ((2.0 * p1.x)
                        + (-p0.x + p2.x) * u
                        + (2.0 * p0.x - 5.0 * p1.x + 4.0 * p2.x - p3.x) * u2
                        + (-p0.x + 3.0 * p1.x - 3.0 * p2.x + p3.x) * u3);
                let y = 0.5
                    * ((2.0 * p1.y)
                        + (-p0.y + p2.y) * u
                        + (2.0 * p0.y - 5.0 * p1.y + 4.0 * p2.y - p3.y) * u2
                        + (-p0.y + 3.0 * p1.y - 3.0 * p2.y + p3.y) * u3);
                out.push(pos2(x, y.min(base)));
            }
        }
        out.push(*raw.last().unwrap_or(&pos2(inner.right(), base)));
        out
    };
    let pin = pts_of(spec_in);
    paint::area_under(
        &p,
        &pin,
        base,
        t::fade(t::INPUT_SPECTRUM, 0.28),
        t::fade(t::INPUT_SPECTRUM, 0.02),
    );
    p.add(egui::Shape::line(
        pin,
        Stroke::new(1.0, t::fade(t::INPUT_SPECTRUM, 0.55)),
    ));
    let pout = pts_of(spec_out);
    paint::area_under(&p, &pout, base, t::gold_a(0.30), t::gold_a(0.02));
    p.add(egui::Shape::line(pout, Stroke::new(1.2, t::gold_a(0.75))));

    // EQ curve with glow
    let n = 160;
    let curve: Vec<Pos2> = (0..=n)
        .map(|i| {
            let x = inner.left() + inner.width() * i as f32 / n as f32;
            let k = (x - inner.left()) / inner.width();
            let f = (F_MIN.ln() + k * (F_MAX.ln() - F_MIN.ln())).exp();
            pos2(x, y_of(inner, eq_response_db(gains, f)))
        })
        .collect();
    p.add(egui::Shape::line(
        curve.clone(),
        Stroke::new(9.0, t::gold_a(0.06)),
    ));
    p.add(egui::Shape::line(
        curve.clone(),
        Stroke::new(4.5, t::gold_a(0.14)),
    ));
    p.add(egui::Shape::line(curve, Stroke::new(2.0, t::GOLD_LIGHT)));

    // nodes
    for band in 0..4 {
        let id = Id::unique(("eq-node", band));
        let c = pos2(x_of(inner, EQ_FREQS[band]), y_of(inner, gains[band]));
        let hit = Rect::from_center_size(c, vec2(26.0, 26.0));
        let resp = ui
            .interact(hit, id, Sense::click_and_drag())
            .on_hover_cursor(CursorIcon::ResizeVertical);
        let h = hover_anim(ui, id, resp.hovered() || resp.dragged());
        if resp.double_clicked() {
            actions.push(UiAction::SetEqBand {
                band,
                db: 0.0,
                commit: true,
            });
        } else if resp.dragged() {
            if let Some(pp) = resp.interact_pointer_pos() {
                let db = (db_at(inner, pp.y) * 2.0).round() / 2.0;
                actions.push(UiAction::SetEqBand {
                    band,
                    db,
                    commit: false,
                });
            }
        } else if resp.drag_stopped() {
            if let Some(pp) = resp.interact_pointer_pos() {
                let db = (db_at(inner, pp.y) * 2.0).round() / 2.0;
                actions.push(UiAction::SetEqBand {
                    band,
                    db,
                    commit: true,
                });
            }
        }
        let edited = gains[band].abs() > 0.05;
        let r = 6.0 + 2.0 * h;
        paint::glow(
            &p,
            Rect::from_center_size(c, vec2(r * 2.0 + 10.0, r * 2.0 + 10.0)),
            r + 5.0,
            t::gold_a(0.20 + 0.25 * h),
            8.0,
        );
        if edited {
            paint::vgradient_circle(&p, c, r, t::GOLD_LIGHT, t::GOLD2);
        } else {
            p.circle_filled(c, r, egui::Color32::from_rgb(0xF4, 0xF1, 0xEA));
        }
        p.circle_stroke(c, r + 1.5, Stroke::new(1.5, t::S1));
        let label_y = if c.y > inner.bottom() - 30.0 {
            c.y - 18.0
        } else {
            c.y + 18.0
        };
        p.text(
            pos2(c.x, label_y),
            Align2::CENTER_CENTER,
            EQ_LABELS[band],
            t::font(10.5),
            if h > 0.1 || edited { t::GOLD } else { t::T2 },
        );
        if h > 0.05 {
            let txt = format!("{:+.1} dB", gains[band]);
            let w = super::widgets::text_width(&p, &txt, t::font_semibold(10.5)) + 12.0;
            let pill = Rect::from_center_size(pos2(c.x, c.y - 22.0), vec2(w, 17.0));
            p.rect_filled(pill, 8.5, t::fade(t::S3, h));
            p.rect_stroke(
                pill,
                8.5,
                Stroke::new(1.0, t::gold_a(0.5 * h)),
                egui::StrokeKind::Inside,
            );
            p.text(
                pill.center(),
                Align2::CENTER_CENTER,
                txt,
                t::font_semibold(10.5),
                t::fade(t::GOLD, h),
            );
        }
    }
}
