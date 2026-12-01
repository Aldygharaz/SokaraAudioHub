//! StudioPopover (device selector) and SlidingSheet (Voice Test, Diagnostics, Settings,
//! Guide, Advanced) with a dark semi-transparent backdrop, plus toasts.

use egui::{
    pos2, vec2, Align2, Area, Color32, CursorIcon, Id, Order, Rect, Sense, Stroke, StrokeKind, Ui,
};

use super::icons::{self, Icon};
use super::model::DeviceItem;
use super::paint;
use super::tokens as t;
use super::widgets::{badge, fit_text, hover_anim};

/// Device popover anchored under `anchor`. Returns Some(id) when a device is picked;
/// `open` is set false on pick, outside click or Esc.
pub fn device_popover(
    ctx: &egui::Context,
    id: Id,
    anchor: Rect,
    title: &str,
    items: &[DeviceItem],
    selected: Option<&str>,
    open: &mut bool,
) -> Option<String> {
    if !*open {
        return None;
    }
    let row_h = 36.0;
    let w = anchor.width().max(280.0);
    let h = 40.0 + row_h * items.len().max(1) as f32 + 8.0;
    let k = ctx.animate_bool_with_time(id.with("anim"), *open, t::MOTION_FAST);
    let mut picked = None;
    let area = Area::new(id)
        .order(Order::Foreground)
        .fixed_pos(pos2(anchor.left(), anchor.bottom() + 6.0 - (1.0 - k) * 6.0))
        .constrain(true)
        .show(ctx, |ui| {
            let rect = Rect::from_min_size(ui.max_rect().min, vec2(w, h));
            ui.allocate_rect(rect, Sense::click()); // swallow clicks on the panel
            let p = ui.painter();
            paint::drop_shadow(p, rect, 12.0);
            p.rect_filled(rect, 12.0, t::fade(t::S2, k));
            p.rect_stroke(rect, 12.0, Stroke::new(1.0, t::LINE2), StrokeKind::Inside);
            paint::inner_highlight(p, rect, 12.0);
            super::widgets::caps_label(p, pos2(rect.left() + 14.0, rect.top() + 20.0), title);
            if items.is_empty() {
                p.text(
                    pos2(rect.left() + 14.0, rect.top() + 56.0),
                    Align2::LEFT_CENTER,
                    "No devices found",
                    t::font(12.0),
                    t::T3,
                );
            }
            for (i, d) in items.iter().enumerate() {
                let r = Rect::from_min_size(
                    pos2(rect.left() + 6.0, rect.top() + 36.0 + row_h * i as f32),
                    vec2(w - 12.0, row_h - 2.0),
                );
                let rid = id.with(("row", i));
                let resp = ui
                    .interact(r, rid, Sense::click())
                    .on_hover_cursor(CursorIcon::PointingHand);
                let hv = hover_anim(ui, rid, resp.hovered());
                let sel = selected == Some(d.id.as_str());
                let p = ui.painter();
                if hv > 0.01 || sel {
                    p.rect_filled(
                        r,
                        8.0,
                        if sel {
                            t::gold_soft()
                        } else {
                            t::fade(t::S3, hv)
                        },
                    );
                }
                let ic = if d.is_virtual_cable {
                    Icon::Radio
                } else if title.contains("MIC") || title.contains("Mic") {
                    Icon::Mic
                } else {
                    Icon::Speaker
                };
                icons::draw(
                    p,
                    ic,
                    pos2(r.left() + 16.0, r.center().y),
                    15.0,
                    if sel { t::GOLD } else { t::T2 },
                );
                let badge_w = if d.is_virtual_cable { 70.0 } else { 0.0 };
                let name = fit_text(p, &d.name, t::font(12.5), r.width() - 70.0 - badge_w);
                p.text(
                    pos2(r.left() + 32.0, r.center().y),
                    Align2::LEFT_CENTER,
                    &name,
                    t::font(12.5),
                    if sel {
                        t::T1
                    } else {
                        t::lerp_color(t::T2, t::T1, hv)
                    },
                );
                if d.is_virtual_cable {
                    badge(
                        p,
                        pos2(r.right() - 34.0 - badge_w + 6.0, r.center().y),
                        "VB-Audio",
                        t::GOLD,
                        t::gold_a(0.10),
                    );
                }
                if sel {
                    icons::draw(
                        p,
                        Icon::Check,
                        pos2(r.right() - 16.0, r.center().y),
                        14.0,
                        t::GOLD,
                    );
                }
                if resp.clicked() {
                    picked = Some(d.id.clone());
                }
            }
            rect
        });
    let panel = area.inner;
    let esc = ctx.input(|i| i.key_pressed(egui::Key::Escape));
    let clicked_outside = ctx.input(|i| i.pointer.any_click())
        && ctx
            .input(|i| i.pointer.interact_pos())
            .is_some_and(|pp| !panel.contains(pp) && !anchor.contains(pp));
    if picked.is_some() || esc || clicked_outside {
        *open = false;
    }
    picked
}

/// Sliding sheet from the right. Returns `true` if the user asked to close it.
pub fn sliding_sheet(
    ctx: &egui::Context,
    id: Id,
    open: bool,
    title: &str,
    width: f32,
    content: impl FnOnce(&mut Ui, Rect),
) -> bool {
    let k = ctx.animate_bool_with_time(id.with("anim"), open, t::MOTION_SHEET);
    if k <= 0.001 {
        return false;
    }
    let ease = 1.0 - (1.0 - k).powi(3); // ease-out cubic
    let screen = ctx.content_rect();
    let mut close = false;

    // backdrop
    Area::new(id.with("backdrop"))
        .order(Order::Middle)
        .fixed_pos(screen.min)
        .show(ctx, |ui| {
            let resp = ui.interact(screen, id.with("backdrop-hit"), Sense::click());
            ui.painter()
                .rect_filled(screen, 0.0, Color32::from_black_alpha((150.0 * ease) as u8));
            if resp.clicked() && open {
                close = true;
            }
        });

    let w = width.min(screen.width() - 40.0);
    let x = screen.right() - w * ease;
    Area::new(id)
        .order(Order::Foreground)
        .fixed_pos(pos2(x, screen.top()))
        .constrain(false)
        .show(ctx, |ui| {
            let rect = Rect::from_min_size(pos2(x, screen.top()), vec2(w, screen.height()));
            ui.allocate_rect(rect, Sense::hover());
            let p = ui.painter();
            paint::glow(
                p,
                rect.translate(vec2(-6.0, 0.0)),
                0.0,
                Color32::from_black_alpha(140),
                28.0,
            );
            paint::vgradient_rrect(p, rect, 0.0, t::S2, t::S1);
            p.line_segment(
                [rect.left_top(), rect.left_bottom()],
                Stroke::new(1.0, t::LINE2),
            );
            // header
            p.text(
                pos2(rect.left() + 22.0, rect.top() + 30.0),
                Align2::LEFT_CENTER,
                title,
                t::font_semibold(17.0),
                t::T1,
            );
            let cb = Rect::from_center_size(
                pos2(rect.right() - 28.0, rect.top() + 28.0),
                vec2(34.0, 34.0),
            );
            let btn_resp = super::widgets::icon_button(
                ui,
                id.with("close"),
                cb,
                Icon::Close,
                "Close (Esc)",
                false,
            );
            let corner_rect = Rect::from_min_max(
                pos2(rect.right() - 52.0, rect.top()),
                pos2(rect.right(), rect.top() + 56.0),
            );
            let corner_resp = ui.interact(corner_rect, id.with("corner_close"), Sense::click());
            if btn_resp.clicked() || corner_resp.clicked() {
                close = true;
            }
            ui.painter().line_segment(
                [
                    pos2(rect.left() + 22.0, rect.top() + 56.0),
                    pos2(rect.right() - 22.0, rect.top() + 56.0),
                ],
                Stroke::new(1.0, t::LINE),
            );
            let body = Rect::from_min_max(
                pos2(rect.left() + 22.0, rect.top() + 72.0),
                pos2(rect.right() - 22.0, rect.bottom() - 18.0),
            );
            if open {
                content(ui, body);
            }
        });
    if open && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        close = true;
    }
    close
}

#[derive(Debug, Clone)]
pub struct Toast {
    pub message: String,
    pub is_error: bool,
    pub born: f64,
}

/// Bottom-right toast stack (4 s life, fade in/out).
pub fn toasts(ctx: &egui::Context, list: &[Toast]) {
    if list.is_empty() {
        return;
    }
    let now = ctx.input(|i| i.time);
    let screen = ctx.content_rect();
    Area::new(Id::unique("studio-toasts"))
        .order(Order::Tooltip)
        .fixed_pos(screen.min)
        .show(ctx, |ui| {
            let p = ui.painter();
            let mut y = screen.bottom() - t::STATUSBAR_H - 12.0;
            for tst in list.iter().rev() {
                let age = (now - tst.born) as f32;
                let a = (age / 0.15).min(1.0).min(((4.0 - age) / 0.3).max(0.0));
                let font = t::font(12.5);
                let w =
                    (super::widgets::text_width(p, &tst.message, font.clone()) + 48.0).min(420.0);
                let r = Rect::from_min_max(
                    pos2(screen.right() - 16.0 - w, y - 38.0),
                    pos2(screen.right() - 16.0, y),
                );
                paint::drop_shadow(p, r, 10.0);
                p.rect_filled(r, 10.0, t::fade(t::S3, a));
                let acc = if tst.is_error { t::BAD } else { t::GOLD };
                p.rect_stroke(
                    r,
                    10.0,
                    Stroke::new(1.0, t::fade(acc, 0.6 * a)),
                    StrokeKind::Inside,
                );
                icons::draw(
                    p,
                    if tst.is_error {
                        Icon::Alert
                    } else {
                        Icon::Check
                    },
                    pos2(r.left() + 18.0, r.center().y),
                    15.0,
                    t::fade(acc, a),
                );
                let msg = fit_text(p, &tst.message, font.clone(), w - 44.0);
                p.text(
                    pos2(r.left() + 34.0, r.center().y),
                    Align2::LEFT_CENTER,
                    msg,
                    font,
                    t::fade(t::T1, a),
                );
                y -= 46.0;
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_id_unique_determinism() {
        let a = Id::unique("test");
        let b = Id::unique("test");
        assert_eq!(a, b);
    }

    #[test]
    fn test_sliding_sheet_close_button_clicked() {
        let ctx = egui::Context::default();
        let mut out1 = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1000.0, 680.0))),
                time: Some(1.0),
                ..Default::default()
            },
            |ui| {
                sliding_sheet(
                    ui.ctx(),
                    Id::unique("test-sheet"),
                    true,
                    "Settings",
                    420.0,
                    |_ui, _rect| {},
                );
            },
        );
        out1.textures_delta.clear();

        // Frame 2: simulate time passing so animation finishes (ease = 1.0)
        let mut out2 = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1000.0, 680.0))),
                time: Some(2.0),
                ..Default::default()
            },
            |ui| {
                sliding_sheet(
                    ui.ctx(),
                    Id::unique("test-sheet"),
                    true,
                    "Settings",
                    420.0,
                    |_ui, _rect| {},
                );
            },
        );
        out2.textures_delta.clear();

        // Frame 3: click on the close button!
        let click_pos = pos2(970.0, 30.0);
        let mut raw_input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1000.0, 680.0))),
            time: Some(2.1),
            ..Default::default()
        };
        raw_input.events.push(egui::Event::PointerMoved(click_pos));
        raw_input.events.push(egui::Event::PointerButton {
            pos: click_pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: Default::default(),
        });
        raw_input.events.push(egui::Event::PointerButton {
            pos: click_pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: Default::default(),
        });

        let mut closed = false;
        let mut out3 = ctx.run_ui(raw_input, |ui| {
            closed = sliding_sheet(
                ui.ctx(),
                Id::unique("test-sheet"),
                true,
                "Settings",
                420.0,
                |_ui, _rect| {},
            );
        });
        out3.textures_delta.clear();

        println!("closed on [X] click: {}", closed);
        assert!(closed, "Clicking on [X] button MUST close the sheet!");
    }
}
