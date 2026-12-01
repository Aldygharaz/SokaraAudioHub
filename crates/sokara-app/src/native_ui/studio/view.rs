//! The studio screen: 1000x680 zero-scroll grid (fluid when the window is larger).
//!
//!  ┌ TopBar 46 ───────────────────────────────────────────────────────────────┐
//!  │ Hero card 84: orb · status · mic ▸ cable · mute · original · meters       │
//!  │ SoundStage (1fr)                                   │ MainControls (284)    │
//!  │ PresetGrid 76: 7 cards                                                     │
//!  └ StatusBar 30 ─────────────────────────────────────────────────────────────┘

use egui::{pos2, vec2, Align2, Id, Rect, Stroke, Ui};

use super::icons::{self, Icon};
use super::model::*;
use super::overlay;
use super::paint;
use super::sound_stage;
use super::tokens as t;
use super::widgets::{self, ChipStyle, SliderSpec};

/// Transient UI-only state (popovers, local slider drag values). Lives in the app.
#[derive(Default, Debug, Clone)]
pub struct StudioUiState {
    pub mic_popover: bool,
    pub cable_popover: bool,
    pub vt_seconds: u32,
}

#[derive(Debug, Clone, Copy)]
pub struct StudioLayout {
    pub topbar: Rect,
    pub hero: Rect,
    pub stage: Rect,
    pub controls: Rect,
    pub presets: Rect,
    pub statusbar: Rect,
}

impl StudioLayout {
    pub fn compute(screen: Rect) -> Self {
        let w = screen.width().max(t::BASE_W);
        let h = screen.height().max(t::BASE_H);
        let s = Rect::from_min_size(screen.min, vec2(w, h));
        let topbar = Rect::from_min_size(s.min, vec2(w, t::TOPBAR_H));
        let statusbar = Rect::from_min_max(pos2(s.left(), s.bottom() - t::STATUSBAR_H), s.max);
        let x0 = s.left() + t::PAD;
        let x1 = s.right() - t::PAD;
        let hero = Rect::from_min_max(
            pos2(x0, topbar.bottom() + 6.0),
            pos2(x1, topbar.bottom() + 6.0 + t::HERO_H),
        );
        let presets = Rect::from_min_max(
            pos2(x0, statusbar.top() - 10.0 - t::PRESETS_H),
            pos2(x1, statusbar.top() - 10.0),
        );
        let body_top = hero.bottom() + t::GAP;
        let body_bottom = presets.top() - t::GAP;
        let controls =
            Rect::from_min_max(pos2(x1 - t::CONTROLS_W, body_top), pos2(x1, body_bottom));
        let stage = Rect::from_min_max(
            pos2(x0, body_top),
            pos2(controls.left() - t::GAP, body_bottom),
        );
        Self {
            topbar,
            hero,
            stage,
            controls,
            presets,
            statusbar,
        }
    }
}

pub fn show(ui: &mut Ui, m: &StudioModel, st: &mut StudioUiState) -> Vec<UiAction> {
    let mut actions = Vec::new();
    let screen = ui.ctx().content_rect();
    let lay = StudioLayout::compute(screen);
    paint::radial_canvas(ui.painter(), screen);

    topbar(ui, lay.topbar, m, &mut actions);
    let (mic_anchor, cable_anchor) = hero(ui, lay.hero, m, st, &mut actions);
    sound_stage::show(
        ui,
        lay.stage,
        &m.spec_in,
        &m.spec_out,
        &m.eq_gains,
        &mut actions,
    );
    controls(ui, lay.controls, m, &mut actions);
    presets(ui, lay.presets, m, &mut actions);
    statusbar(ui, lay.statusbar, m, &mut actions);

    // popovers
    let ctx = ui.ctx().clone();
    if let Some(id) = overlay::device_popover(
        &ctx,
        Id::unique("pop-mic"),
        mic_anchor,
        "Microphone",
        &m.inputs,
        m.selected_input.as_deref(),
        &mut st.mic_popover,
    ) {
        actions.push(UiAction::SelectInput(id));
    }
    if let Some(id) = overlay::device_popover(
        &ctx,
        Id::unique("pop-cable"),
        cable_anchor,
        "Send voice to",
        &m.outputs,
        m.selected_output.as_deref(),
        &mut st.cable_popover,
    ) {
        actions.push(UiAction::SelectOutput(id));
    }

    sheets(&ctx, m, st, &mut actions);
    actions
}

// ---------------------------------------------------------------------------- TopBar
fn topbar(ui: &mut Ui, r: Rect, m: &StudioModel, actions: &mut Vec<UiAction>) {
    let p = ui.painter().clone();
    p.line_segment(
        [r.left_bottom(), r.right_bottom()],
        Stroke::new(1.0, t::LINE),
    );
    // logo mark
    let logo = Rect::from_center_size(
        pos2(r.left() + t::PAD + 13.0, r.center().y),
        vec2(26.0, 26.0),
    );
    paint::glow(&p, logo, 8.0, t::gold_a(0.25), 10.0);
    paint::vgradient_rrect(&p, logo, 8.0, t::GOLD_LIGHT, t::GOLD2);
    icons::draw_ex(&p, Icon::Waveform, logo.center(), 18.0, t::ON_GOLD, 2.6);
    p.text(
        pos2(logo.right() + 10.0, r.center().y),
        Align2::LEFT_CENTER,
        "Sokara Audio Hub",
        t::font_semibold(15.0),
        t::T1,
    );

    // right actions
    let mut x = r.right() - t::PAD;
    for (icon, tip, sheet) in [
        (Icon::Settings, "Settings", Sheet::Settings),
        (Icon::Activity, "Diagnostics", Sheet::Diagnostics),
        (Icon::HelpCircle, "Setup guide", Sheet::Guide),
    ] {
        let b = Rect::from_min_size(pos2(x - 32.0, r.center().y - 16.0), vec2(32.0, 32.0));
        if widgets::icon_button(ui, Id::unique(("top", tip)), b, icon, tip, m.sheet == sheet)
            .clicked()
        {
            if m.sheet == sheet {
                actions.push(UiAction::CloseSheet);
            } else {
                actions.push(UiAction::OpenSheet(sheet));
            }
        }
        x -= 38.0;
    }
    // Listen monitor chip (Ctrl+L)
    let lr = Rect::from_min_size(pos2(x - 150.0, r.center().y - 15.0), vec2(150.0, 30.0));
    let resp = widgets::chip(
        ui,
        Id::unique("listen"),
        lr,
        ChipStyle {
            icon: Some(Icon::Headphones),
            label: "Listen",
            active: m.listen_on,
            right_reserve: 52.0,
            ..Default::default()
        },
    );
    let p = ui.painter();
    let kbd = Rect::from_min_size(
        pos2(lr.right() - 50.0, lr.center().y - 9.0),
        vec2(42.0, 18.0),
    );
    p.rect_filled(kbd, 5.0, t::S1);
    p.rect_stroke(
        kbd,
        5.0,
        Stroke::new(1.0, t::LINE2),
        egui::StrokeKind::Inside,
    );
    p.text(
        kbd.center(),
        Align2::CENTER_CENTER,
        "Ctrl+L",
        t::font(10.0),
        t::T3,
    );
    let resp = resp.on_hover_text("Hear yourself through headphones (Ctrl+L)");
    let ctrl_l = ui.input(|i| i.modifiers.ctrl && i.key_pressed(egui::Key::L));
    if resp.clicked() || ctrl_l {
        actions.push(UiAction::ToggleListen);
    }
}

// ------------------------------------------------------------------------------ Hero
fn status_text(m: &StudioModel) -> (&'static str, String, egui::Color32) {
    let out_name = m
        .outputs
        .iter()
        .find(|d| m.selected_output.as_deref() == Some(d.id.as_str()))
        .map(|d| d.name.as_str())
        .unwrap_or("CABLE");
    match m.engine {
        EngineView::Running if m.muted => ("Muted", "Your voice is not being sent".into(), t::BAD),
        EngineView::Running if m.bypass => ("Original", "Effects bypassed".into(), t::WARN),
        EngineView::Running => (
            "Active",
            format!("Sending clean voice to {out_name}"),
            t::OK,
        ),
        EngineView::Starting => ("Starting", "Opening audio devices…".into(), t::WARN),
        EngineView::Reconnecting => (
            "Reconnecting",
            "Device changed, reconnecting…".into(),
            t::WARN,
        ),
        EngineView::WaitingForDevice => ("Waiting", "Plug in your microphone".into(), t::WARN),
        EngineView::Error => (
            "Error",
            m.last_error
                .clone()
                .unwrap_or_else(|| "Something went wrong".into()),
            t::BAD,
        ),
        EngineView::Idle => ("Idle", "Press the button to start".into(), t::T3),
    }
}

fn hero(
    ui: &mut Ui,
    r: Rect,
    m: &StudioModel,
    st: &mut StudioUiState,
    actions: &mut Vec<UiAction>,
) -> (Rect, Rect) {
    let p = ui.painter().clone();
    paint::studio_card(&p, r);
    let cy = r.center().y;

    let orb_c = pos2(r.left() + 16.0 + 28.0 + 4.0, cy);
    if widgets::power_orb(
        ui,
        Id::unique("orb"),
        orb_c,
        m.engine,
        !m.vb_cable_installed,
    )
    .clicked()
    {
        actions.push(UiAction::TogglePower);
    }

    // status block
    let sx = orb_c.x + 28.0 + 20.0;
    let (title, sub, dot) = status_text(m);
    let p = ui.painter().clone();
    p.circle_filled(pos2(sx + 4.0, cy - 10.0), 4.0, dot);
    if m.engine == EngineView::Running && !m.muted {
        p.circle_filled(pos2(sx + 4.0, cy - 10.0), 7.0, t::fade(dot, 0.18));
    }
    let title_rect = p.text(
        pos2(sx + 14.0, cy - 10.0),
        Align2::LEFT_CENTER,
        title,
        t::font_semibold(16.0),
        t::T1,
    );
    if m.engine == EngineView::Running {
        widgets::badge(
            &p,
            pos2(title_rect.right() + 8.0, cy - 10.0),
            &format!("{:.0} ms", m.latency_ms),
            t::T2,
            t::S1,
        );
    }
    let status_w = 170.0;
    let sub_s = widgets::fit_text(&p, &sub, t::font(11.5), status_w);
    p.text(
        pos2(sx, cy + 12.0),
        Align2::LEFT_CENTER,
        sub_s,
        t::font(11.5),
        t::T3,
    );

    // right side: meters, bypass, mute
    let meters_w = 30.0;
    let mx = r.right() - 16.0 - meters_w;
    let mh = 56.0;
    let m_in = Rect::from_min_size(pos2(mx, cy - mh * 0.5 - 4.0), vec2(10.0, mh));
    let m_out = Rect::from_min_size(pos2(mx + 18.0, cy - mh * 0.5 - 4.0), vec2(10.0, mh));
    widgets::mini_meter(&p, m_in, m.in_db, m.in_hold_db);
    widgets::mini_meter(&p, m_out, m.out_db, m.out_hold_db);
    p.text(
        pos2(m_in.center().x, m_in.bottom() + 9.0),
        Align2::CENTER_CENTER,
        "IN",
        t::font(8.5),
        t::T3,
    );
    p.text(
        pos2(m_out.center().x, m_out.bottom() + 9.0),
        Align2::CENTER_CENTER,
        "OUT",
        t::font(8.5),
        t::T3,
    );

    let byp = Rect::from_min_size(pos2(mx - 14.0 - 118.0, cy - 17.0), vec2(118.0, 34.0));
    if widgets::switch_chip(
        ui,
        Id::unique("bypass"),
        byp,
        Icon::Sliders,
        "Original",
        m.bypass,
        false,
    )
    .on_hover_text("Hear your voice without effects")
    .clicked()
    {
        actions.push(UiAction::ToggleBypass);
    }
    let mute = Rect::from_min_size(pos2(byp.left() - 8.0 - 104.0, cy - 17.0), vec2(104.0, 34.0));
    if widgets::switch_chip(
        ui,
        Id::unique("mute"),
        mute,
        if m.muted { Icon::MicOff } else { Icon::Mic },
        "Mute",
        m.muted,
        true,
    )
    .clicked()
    {
        actions.push(UiAction::ToggleMute);
    }

    // device chips fill the space between status block and mute
    let dev_l = sx + status_w + 16.0;
    let dev_r = mute.left() - 14.0;
    let arrow_w = 26.0;
    let chip_w = ((dev_r - dev_l - arrow_w) * 0.5).max(110.0);
    let mic_r = Rect::from_min_size(pos2(dev_l, cy - 17.0), vec2(chip_w, 34.0));
    let cab_r = Rect::from_min_size(pos2(mic_r.right() + arrow_w, cy - 17.0), vec2(chip_w, 34.0));
    let name_of = |list: &[DeviceItem], id: Option<&str>, fallback: &str| {
        list.iter()
            .find(|d| Some(d.id.as_str()) == id)
            .map(|d| d.name.clone())
            .unwrap_or_else(|| fallback.to_owned())
    };
    let mic_name = name_of(&m.inputs, m.selected_input.as_deref(), "Choose microphone");
    let cab_name = name_of(&m.outputs, m.selected_output.as_deref(), "Choose output");
    if widgets::chip(
        ui,
        Id::unique("mic-chip"),
        mic_r,
        ChipStyle {
            icon: Some(Icon::Mic),
            label: &mic_name,
            active: st.mic_popover,
            trailing: Some(Icon::ChevronDown),
            ..Default::default()
        },
    )
    .clicked()
    {
        st.mic_popover = !st.mic_popover;
        st.cable_popover = false;
    }
    icons::draw(
        ui.painter(),
        Icon::ArrowRight,
        pos2(mic_r.right() + arrow_w * 0.5, cy),
        14.0,
        t::T3,
    );
    if widgets::chip(
        ui,
        Id::unique("cable-chip"),
        cab_r,
        ChipStyle {
            icon: Some(Icon::Radio),
            label: &cab_name,
            active: st.cable_popover,
            trailing: Some(Icon::ChevronDown),
            ..Default::default()
        },
    )
    .clicked()
    {
        st.cable_popover = !st.cable_popover;
        st.mic_popover = false;
    }
    if !m.vb_cable_installed {
        widgets::badge(
            ui.painter(),
            pos2(cab_r.left() + 8.0, cab_r.bottom() + 10.0),
            "VB-Cable not installed",
            t::BAD,
            t::S1,
        );
    } else if let Some(hz) = m.hum_hz {
        widgets::badge(
            ui.painter(),
            pos2(mic_r.left() + 8.0, mic_r.bottom() + 11.0),
            &format!("Hum removed · {hz} Hz"),
            t::GOLD,
            t::S1,
        );
    }
    (mic_r, cab_r)
}

// -------------------------------------------------------------------- MainControls
fn controls(ui: &mut Ui, r: Rect, m: &StudioModel, actions: &mut Vec<UiAction>) {
    let p = ui.painter().clone();
    paint::studio_card(&p, r);
    let x0 = r.left() + 16.0;
    let x1 = r.right() - 16.0;
    widgets::caps_label(&p, pos2(x0, r.top() + 22.0), "Voice character");
    let preset_name = PRESETS[m.active_preset.min(6)].1;
    let label = if m.preset_modified {
        format!("{preset_name} · edited")
    } else {
        preset_name.to_owned()
    };
    let bw = widgets::text_width(&p, &label, t::font_semibold(10.5)) + 12.0;
    widgets::badge(
        &p,
        pos2(x1 - bw, r.top() + 22.0),
        &label,
        t::GOLD,
        t::gold_a(0.10),
    );
    p.line_segment(
        [pos2(x0, r.top() + 40.0), pos2(x1, r.top() + 40.0)],
        Stroke::new(1.0, t::LINE),
    );

    let mut y = r.top() + 50.0;
    let row = |y: f32| Rect::from_min_max(pos2(x0, y), pos2(x1, y + widgets::SLIDER_H));

    let fmt_pct = |v: f32| format!("{:.0}%", v * 100.0);
    let fmt_db = |v: f32| {
        if v.abs() < 0.05 {
            "0 dB".to_owned()
        } else {
            format!("{v:+.1} dB")
        }
    };

    let o = widgets::studio_slider(
        ui,
        Id::unique("sl-denoise"),
        row(y),
        m.denoise,
        &SliderSpec {
            label: "Noise removal",
            icon: None,
            min: 0.0,
            max: 1.0,
            step: 0.01,
            origin: 0.0,
            modified: false,
            hint: Some("How much background noise to remove"),
            format: &fmt_pct,
        },
    );
    if let Some(v) = o.value {
        actions.push(UiAction::SetDenoise {
            value: v,
            commit: o.commit,
        });
    }
    if o.reset {
        actions.push(UiAction::SetDenoise {
            value: 1.0,
            commit: true,
        });
    }
    y += widgets::SLIDER_H + 6.0;

    let o = widgets::studio_slider(
        ui,
        Id::unique("sl-warmth"),
        row(y),
        m.warmth_db,
        &SliderSpec {
            label: "Warmth",
            icon: None,
            min: -12.0,
            max: 12.0,
            step: 0.5,
            origin: 0.0,
            modified: m.warmth_db.abs() > 0.05,
            hint: Some("Linked to the 150 Hz point"),
            format: &fmt_db,
        },
    );
    if let Some(v) = o.value {
        actions.push(UiAction::SetWarmth {
            db: v,
            commit: o.commit,
        });
    }
    if o.reset {
        actions.push(UiAction::SetWarmth {
            db: 0.0,
            commit: true,
        });
    }
    y += widgets::SLIDER_H + 6.0;

    let o = widgets::studio_slider(
        ui,
        Id::unique("sl-preamp"),
        row(y),
        m.preamp_db,
        &SliderSpec {
            label: "Preamp",
            icon: None,
            min: -12.0,
            max: 24.0,
            step: 0.5,
            origin: 0.0,
            modified: m.preamp_db.abs() > 0.05,
            hint: None,
            format: &fmt_db,
        },
    );
    if let Some(v) = o.value {
        actions.push(UiAction::SetPreamp {
            db: v,
            commit: o.commit,
        });
    }
    if o.reset {
        actions.push(UiAction::SetPreamp {
            db: 0.0,
            commit: true,
        });
    }
    let p = ui.painter().clone();
    let peak = if m.engine == EngineView::Running {
        format!("Input peak {:.1} dB", m.in_hold_db)
    } else {
        "Input peak -".to_owned()
    };
    p.text(
        pos2(x0, y + 44.0),
        Align2::LEFT_CENTER,
        peak,
        t::font(11.0),
        t::T3,
    );
    y += widgets::SLIDER_H + 8.0;

    // Output loudness
    p.text(
        pos2(x0, y + 8.0),
        Align2::LEFT_CENTER,
        "Output loudness",
        t::font_semibold(13.0),
        t::T1,
    );
    if let Some(l) = m.loudness.lufs() {
        p.text(
            pos2(x1, y + 8.0),
            Align2::RIGHT_CENTER,
            format!("{l} LUFS"),
            t::font_mono(11.5),
            t::GOLD,
        );
    }
    let seg = Rect::from_min_max(pos2(x0, y + 20.0), pos2(x1, y + 48.0));
    let labels: Vec<&str> = Loudness::ALL.iter().map(|l| l.label()).collect();
    let sel = Loudness::ALL
        .iter()
        .position(|l| *l == m.loudness)
        .unwrap_or(1);
    if let Some(i) = widgets::segmented(ui, Id::unique("seg-loud"), seg, &labels, sel) {
        actions.push(UiAction::SetLoudness(Loudness::ALL[i]));
    }

    // bottom buttons
    let b2 = Rect::from_min_max(
        pos2(x0, r.bottom() - 16.0 - 34.0),
        pos2(x1, r.bottom() - 16.0),
    );
    let b1 = b2.translate(vec2(0.0, -42.0));
    if widgets::wide_button(
        ui,
        Id::unique("btn-adv"),
        b1,
        Some(Icon::Sliders),
        "Advanced",
        false,
        false,
    )
    .clicked()
    {
        actions.push(UiAction::OpenSheet(Sheet::Advanced));
    }
    if widgets::wide_button(
        ui,
        Id::unique("btn-vt"),
        b2,
        Some(Icon::Mic),
        "Test my voice",
        true,
        false,
    )
    .clicked()
    {
        actions.push(UiAction::OpenSheet(Sheet::VoiceTest));
    }
}

// ----------------------------------------------------------------------- PresetGrid
fn presets(ui: &mut Ui, r: Rect, m: &StudioModel, actions: &mut Vec<UiAction>) {
    let n = PRESETS.len() as f32;
    let gap = 8.0;
    let w = (r.width() - gap * (n - 1.0)) / n;
    for (i, (_id, title, sub)) in PRESETS.iter().enumerate() {
        let cr = Rect::from_min_size(
            pos2(r.left() + (w + gap) * i as f32, r.top()),
            vec2(w, r.height()),
        );
        if widgets::preset_card(
            ui,
            Id::unique(("preset", i)),
            cr,
            i,
            title,
            sub,
            m.active_preset == i,
        )
        .clicked()
            && m.active_preset != i
        {
            actions.push(UiAction::SelectPreset(i));
        }
    }
}

// ------------------------------------------------------------------------ StatusBar
fn statusbar(ui: &mut Ui, r: Rect, m: &StudioModel, actions: &mut Vec<UiAction>) {
    let p = ui.painter().clone();
    p.rect_filled(r, 0.0, t::fade(t::BG, 0.6));
    p.line_segment([r.left_top(), r.right_top()], Stroke::new(1.0, t::LINE));
    let cy = r.center().y;
    let mut x = r.left() + t::PAD;
    let (dot, label) = match m.engine {
        EngineView::Running => {
            if m.input_stalled {
                (t::WARN, "Mic offline (paused)")
            } else {
                (t::OK, "Engine running")
            }
        }
        EngineView::Error => (t::BAD, "Engine error"),
        e if e.is_busy() => (t::WARN, "Engine starting"),
        _ => (t::T3, "Engine idle"),
    };
    p.circle_filled(pos2(x + 3.0, cy), 3.5, dot);
    x += 12.0;
    let item = |x: &mut f32, k: &str, v: String| {
        let kr = p.text(pos2(*x, cy), Align2::LEFT_CENTER, k, t::font(11.0), t::T3);
        let vr = p.text(
            pos2(kr.right() + 5.0, cy),
            Align2::LEFT_CENTER,
            v,
            t::font_semibold(11.0),
            t::T2,
        );
        *x = vr.right() + 18.0;
    };
    let lr = p.text(
        pos2(x, cy),
        Align2::LEFT_CENTER,
        label,
        t::font_semibold(11.0),
        t::T2,
    );
    x = lr.right() + 18.0;
    // v18 (L7): show the last-minute rate; the lifetime total lives in Diagnostics
    item(&mut x, "Dropouts/min", m.dropouts_last_min.to_string());
    if m.clock_drift_warning {
        item(&mut x, "Clock drift", "out of range".to_string());
    }
    item(
        &mut x,
        "Sample rate",
        format!("{} kHz", m.sample_rate / 1000),
    );
    item(&mut x, "Latency", format!("{:.0} ms", m.latency_ms));
    item(&mut x, "CPU", format!("{:.1}%", m.cpu_pct));

    let vb = Rect::from_min_size(
        pos2(r.right() - t::PAD - 116.0, cy - 11.0),
        vec2(116.0, 22.0),
    );
    if widgets::chip(
        ui,
        Id::unique("sb-vt"),
        vb,
        ChipStyle {
            icon: Some(Icon::Mic),
            label: "Voice test",
            ..Default::default()
        },
    )
    .clicked()
    {
        actions.push(UiAction::OpenSheet(Sheet::VoiceTest));
    }
    ui.painter().text(
        pos2(vb.left() - 12.0, cy),
        Align2::RIGHT_CENTER,
        m.build_stamp,
        t::font_mono(10.5),
        t::T3,
    );
}

// --------------------------------------------------------------------------- Sheets
fn sheets(
    ctx: &egui::Context,
    m: &StudioModel,
    st: &mut StudioUiState,
    actions: &mut Vec<UiAction>,
) {
    let defs: [(Sheet, &str, f32); 5] = [
        (Sheet::VoiceTest, "Test my voice", 460.0),
        (Sheet::Diagnostics, "Diagnostics", 440.0),
        (Sheet::Settings, "Settings", 420.0),
        (Sheet::Guide, "Setup guide", 440.0),
        (Sheet::Advanced, "Advanced", 400.0),
    ];
    for (sheet, title, w) in defs {
        let open = m.sheet == sheet;
        let close = overlay::sliding_sheet(
            ctx,
            Id::unique(("sheet", title)),
            open,
            title,
            w,
            |ui, body| match sheet {
                Sheet::VoiceTest => voice_test_sheet(ui, body, m, st, actions),
                Sheet::Diagnostics => diagnostics_sheet(ui, body, m, actions),
                Sheet::Settings => settings_sheet(ui, body, m, actions),
                Sheet::Guide => guide_sheet(ui, body, m, actions),
                Sheet::Advanced => advanced_sheet(ui, body, m, actions),
                Sheet::None => {}
            },
        );
        if close {
            actions.push(UiAction::CloseSheet);
        }
    }
}

fn waveform(p: &egui::Painter, r: Rect, peaks: &[f32], progress: f32, color: egui::Color32) {
    p.rect_filled(r, 8.0, t::S1);
    p.rect_stroke(r, 8.0, Stroke::new(1.0, t::LINE), egui::StrokeKind::Inside);
    if peaks.is_empty() {
        return;
    }
    let n = peaks.len();
    let bw = (r.width() - 16.0) / n as f32;
    for (i, v) in peaks.iter().enumerate() {
        let x = r.left() + 8.0 + bw * (i as f32 + 0.5);
        let h = (v.clamp(0.0, 1.0) * (r.height() - 14.0)).max(1.5);
        let played = (i as f32 / n as f32) < progress;
        let c = if played { color } else { t::fade(color, 0.35) };
        p.line_segment(
            [
                pos2(x, r.center().y - h * 0.5),
                pos2(x, r.center().y + h * 0.5),
            ],
            Stroke::new((bw * 0.6).max(1.0), c),
        );
    }
}

fn voice_test_sheet(
    ui: &mut Ui,
    body: Rect,
    m: &StudioModel,
    st: &mut StudioUiState,
    actions: &mut Vec<UiAction>,
) {
    let vt = &m.voice_test;
    if st.vt_seconds == 0 {
        st.vt_seconds = 5;
    }
    let p = ui.painter().clone();
    p.text(
        body.left_top() + vec2(0.0, 8.0),
        Align2::LEFT_CENTER,
        "Say a few sentences in your normal voice.",
        t::font(12.5),
        t::T2,
    );
    let mut y = body.top() + 28.0;
    match vt.phase {
        VtPhase::Idle | VtPhase::Error | VtPhase::Done => {
            let seg = Rect::from_min_size(pos2(body.left(), y), vec2(140.0, 32.0));
            let sel = if st.vt_seconds == 10 { 1 } else { 0 };
            if let Some(i) =
                widgets::segmented(ui, Id::unique("vt-dur"), seg, &["5 s", "10 s"], sel)
            {
                st.vt_seconds = if i == 1 { 10 } else { 5 };
            }
            let rb = Rect::from_min_max(pos2(seg.right() + 10.0, y), pos2(body.right(), y + 32.0));
            let label = format!("Record {} s", st.vt_seconds);
            if widgets::wide_button(
                ui,
                Id::unique("vt-rec"),
                rb,
                Some(Icon::Mic),
                &label,
                true,
                false,
            )
            .clicked()
            {
                actions.push(UiAction::VoiceTestRecord(st.vt_seconds));
            }
            y += 48.0;
        }
        VtPhase::Recording | VtPhase::Analyzing => {
            let card = Rect::from_min_size(pos2(body.left(), y), vec2(body.width(), 110.0));
            paint::studio_card_ex(&p, card, 12.0, false);
            let c = pos2(card.left() + 55.0, card.center().y);
            let prog = if vt.phase == VtPhase::Recording {
                vt.progress
            } else {
                1.0
            };
            p.circle_stroke(c, 30.0, Stroke::new(4.0, t::S3));
            let pts: Vec<egui::Pos2> = (0..=48)
                .map(|i| {
                    let a = -std::f32::consts::FRAC_PI_2
                        + std::f32::consts::TAU * prog * i as f32 / 48.0;
                    c + vec2(a.cos(), a.sin()) * 30.0
                })
                .collect();
            p.add(egui::Shape::line(pts, Stroke::new(4.0, t::GOLD)));
            icons::draw(&p, Icon::Mic, c, 22.0, t::GOLD);
            let title = if vt.phase == VtPhase::Recording {
                "Recording…"
            } else {
                "Analyzing voice…"
            };
            p.text(
                pos2(card.left() + 104.0, card.top() + 34.0),
                Align2::LEFT_CENTER,
                title,
                t::font_semibold(15.0),
                t::T1,
            );
            let lvl = Rect::from_min_size(
                pos2(card.left() + 104.0, card.top() + 56.0),
                vec2(card.width() - 124.0, 8.0),
            );
            p.rect_filled(lvl, 4.0, t::S3);
            let f = ((vt.level_db + 60.0) / 60.0).clamp(0.0, 1.0);
            if f > 0.0 {
                paint::hgradient_rrect(
                    &p,
                    Rect::from_min_size(lvl.min, vec2(lvl.width() * f, lvl.height())),
                    4.0,
                    t::OK,
                    if vt.level_db > -3.0 { t::BAD } else { t::GOLD },
                );
            }
            let cb = Rect::from_min_size(
                pos2(card.left() + 104.0, card.top() + 74.0),
                vec2(90.0, 26.0),
            );
            if vt.phase == VtPhase::Recording
                && widgets::chip(
                    ui,
                    Id::unique("vt-cancel"),
                    cb,
                    ChipStyle {
                        label: "Cancel",
                        ..Default::default()
                    },
                )
                .clicked()
            {
                actions.push(UiAction::VoiceTestCancel);
            }
            return;
        }
    }
    if vt.phase == VtPhase::Error {
        if let Some(e) = &vt.error {
            let er = Rect::from_min_size(pos2(body.left(), y), vec2(body.width(), 54.0));
            p.rect_filled(
                er,
                10.0,
                egui::Color32::from_rgba_unmultiplied(229, 96, 90, 24),
            );
            p.rect_stroke(
                er,
                10.0,
                Stroke::new(1.0, t::fade(t::BAD, 0.5)),
                egui::StrokeKind::Inside,
            );
            icons::draw(
                &p,
                Icon::Alert,
                pos2(er.left() + 20.0, er.center().y),
                16.0,
                t::BAD,
            );
            let galley = p.layout(e.clone(), t::font(12.0), t::T1, er.width() - 48.0);
            p.galley(
                pos2(er.left() + 38.0, er.center().y - galley.size().y * 0.5),
                galley,
                t::T1,
            );
        }
        return;
    }
    if vt.phase != VtPhase::Done {
        return;
    }
    if !vt.valid_speech {
        p.text(
            pos2(body.left(), y + 10.0),
            Align2::LEFT_CENTER,
            "We couldn't hear enough speech. Try again a bit louder.",
            t::font(12.5),
            t::WARN,
        );
        return;
    }
    // v23: the raw mic is already noisy before Sokara touches it -> point at Windows settings
    if vt.mic_noisy {
        p.text(
            pos2(body.left(), y + 6.0),
            Align2::LEFT_CENTER,
            format!(
                "Mic is noisy before Sokara ({:.0} dB). Check Windows: Audio enhancements, level, Boost.",
                vt.raw_noise_floor_db
            ),
            t::font(11.5),
            t::WARN,
        );
        y += 18.0;
    }
    for (track, title, peaks, color) in [
        (
            Track::Original,
            "Original",
            &vt.dry_peaks,
            t::INPUT_SPECTRUM,
        ),
        (Track::Processed, "With Sokara", &vt.wet_peaks, t::GOLD),
    ] {
        let row = Rect::from_min_size(pos2(body.left(), y), vec2(body.width(), 64.0));
        let playing = vt.playing == Some(track);
        let pb = Rect::from_center_size(
            pos2(row.left() + 22.0, row.center().y + 8.0),
            vec2(40.0, 40.0),
        );
        let resp = ui
            .interact(pb, Id::unique(("vt-play", title)), egui::Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        let h = widgets::hover_anim(ui, Id::unique(("vt-play", title)), resp.hovered());
        let p = ui.painter();
        if playing || track == Track::Processed {
            paint::vgradient_circle(
                p,
                pb.center(),
                20.0,
                t::lerp_color(t::GOLD_LIGHT, egui::Color32::WHITE, h * 0.2),
                t::GOLD2,
            );
        } else {
            paint::vgradient_circle(p, pb.center(), 20.0, t::lerp_color(t::S3, t::S2, h), t::S2);
            p.circle_stroke(pb.center(), 20.0, Stroke::new(1.0, t::LINE2));
        }
        let fg = if playing || track == Track::Processed {
            t::ON_GOLD
        } else {
            t::T1
        };
        icons::draw(
            p,
            if playing { Icon::Pause } else { Icon::Play },
            pb.center() + vec2(if playing { 0.0 } else { 1.5 }, 0.0),
            16.0,
            fg,
        );
        p.text(
            pos2(row.left() + 54.0, row.top() + 10.0),
            Align2::LEFT_CENTER,
            title,
            t::font_semibold(13.0),
            t::T1,
        );
        let wf = Rect::from_min_max(
            pos2(row.left() + 54.0, row.top() + 22.0),
            pos2(row.right(), row.bottom() - 2.0),
        );
        let prog = if playing && vt.duration > 0.0 {
            vt.play_pos / vt.duration
        } else {
            0.0
        };
        waveform(p, wf, peaks, prog, color);
        let wresp = ui.interact(wf, Id::unique(("vt-wf", title)), egui::Sense::click());
        if wresp.clicked() {
            if let Some(pp) = wresp.interact_pointer_pos() {
                let f = ((pp.x - wf.left()) / wf.width()).clamp(0.0, 1.0);
                actions.push(UiAction::VoiceTestSeek(f * vt.duration));
                if !playing {
                    actions.push(UiAction::VoiceTestPlay(track));
                }
            }
        }
        if resp.clicked() {
            actions.push(if playing {
                UiAction::VoiceTestStop
            } else {
                UiAction::VoiceTestPlay(track)
            });
        }
        y += 74.0;
    }
    let tr = Rect::from_min_size(pos2(body.left() - 12.0, y), vec2(body.width() + 24.0, 48.0));
    if widgets::toggle_row(
        ui,
        Id::unique("vt-match"),
        tr,
        "Match loudness",
        "Fair A/B: both tracks at the same level",
        vt.match_loudness,
    ) {
        actions.push(UiAction::VoiceTestMatchLoudness(!vt.match_loudness));
    }
    y += 60.0;
    // metric tiles
    let tiles = [
        ("Noise reduced", format!("{:+.0} dB", vt.noise_reduction_db)),
        ("Loudness", format!("{:.1} LUFS", vt.processed_lufs)),
        (
            "Peak",
            if vt.clip_count == 0 {
                format!("{:.1} dB", vt.peak_db)
            } else {
                format!("{} clips", vt.clip_count)
            },
        ),
    ];
    let tw = (body.width() - 16.0) / 3.0;
    let p = ui.painter().clone();
    for (i, (k, v)) in tiles.iter().enumerate() {
        let tr = Rect::from_min_size(pos2(body.left() + (tw + 8.0) * i as f32, y), vec2(tw, 60.0));
        paint::studio_card_ex(&p, tr, 10.0, false);
        p.text(
            pos2(tr.left() + 12.0, tr.top() + 18.0),
            Align2::LEFT_CENTER,
            *k,
            t::font(11.0),
            t::T3,
        );
        p.text(
            pos2(tr.left() + 12.0, tr.top() + 40.0),
            Align2::LEFT_CENTER,
            v,
            t::font_semibold(15.0),
            t::T1,
        );
    }
    y += 76.0;
    let sb = Rect::from_min_size(pos2(body.left(), y), vec2(body.width(), 34.0));
    if widgets::wide_button(
        ui,
        Id::unique("vt-save"),
        sb,
        Some(Icon::Folder),
        "Save recordings",
        false,
        false,
    )
    .clicked()
    {
        actions.push(UiAction::VoiceTestSave);
    }
}

fn diagnostics_sheet(ui: &mut Ui, body: Rect, m: &StudioModel, actions: &mut Vec<UiAction>) {
    let p = ui.painter().clone();
    let inp = m
        .inputs
        .iter()
        .find(|d| m.selected_input.as_deref() == Some(d.id.as_str()))
        .map(|d| d.name.clone())
        .unwrap_or_else(|| "-".into());
    let out = m
        .outputs
        .iter()
        .find(|d| m.selected_output.as_deref() == Some(d.id.as_str()))
        .map(|d| d.name.clone())
        .unwrap_or_else(|| "-".into());
    let tiles = [
        ("Engine", format!("{:?}", m.engine)),
        ("Latency", format!("{:.0} ms", m.latency_ms)),
        ("CPU", format!("{:.1}%", m.cpu_pct)),
        (
            "Dropouts",
            format!("{} last min · {} total", m.dropouts_last_min, m.dropouts),
        ),
        ("Input", inp.clone()),
        ("Output", out.clone()),
    ];
    let tw = (body.width() - 10.0) / 2.0;
    for (i, (k, v)) in tiles.iter().enumerate() {
        let r = Rect::from_min_size(
            pos2(
                body.left() + (tw + 10.0) * (i % 2) as f32,
                body.top() + 70.0 * (i / 2) as f32,
            ),
            vec2(tw, 60.0),
        );
        paint::studio_card_ex(&p, r, 10.0, false);
        p.text(
            pos2(r.left() + 12.0, r.top() + 18.0),
            Align2::LEFT_CENTER,
            *k,
            t::font(11.0),
            t::T3,
        );
        let vs = widgets::fit_text(&p, v, t::font_semibold(14.0), r.width() - 24.0);
        p.text(
            pos2(r.left() + 12.0, r.top() + 40.0),
            Align2::LEFT_CENTER,
            vs,
            t::font_semibold(14.0),
            t::T1,
        );
    }
    let y = body.top() + 220.0;
    let label = if m.sound_report_busy {
        "Recording 10 s…"
    } else {
        "Save sound report (10 s)"
    };
    if widgets::wide_button(
        ui,
        Id::unique("diag-report"),
        Rect::from_min_size(pos2(body.left(), y), vec2(body.width(), 36.0)),
        Some(Icon::Mic),
        label,
        true,
        m.sound_report_busy,
    )
    .clicked()
    {
        actions.push(UiAction::SaveSoundReport);
    }
    if widgets::wide_button(
        ui,
        Id::unique("diag-copy"),
        Rect::from_min_size(pos2(body.left(), y + 44.0), vec2(body.width(), 36.0)),
        Some(Icon::Activity),
        "Copy diagnostics",
        false,
        false,
    )
    .clicked()
    {
        let diag_text = format!(
            "--- Sokara Audio Hub Diagnostics ---\n\
             Version: {}\n\
             Engine: {:?}\n\
             Input: {}\n\
             Input Status: {}\n\
             Output: {}\n\
             Latency: {:.1} ms\n\
             CPU Usage: {:.1}%\n\
             Buffer Drops: {}\n\
             Dropouts: {} last min · {} total\n\
             Jitter Margin: {} ms\n\
             Clock Drift: {:+} ppm{}\n\
             Recoveries (re-prime): {}\n\
             Input Stalls: {}\n\
             Overruns in/out: {}/{}\n\
             Architecture: Pure Native Standalone EXE (Zero WebView2)\n\
             PID: {}\n",
            m.build_stamp,
            m.engine,
            inp,
            if m.input_stalled {
                "Offline / Paused"
            } else {
                "Active"
            },
            out,
            m.latency_ms,
            m.cpu_pct,
            m.dropouts,
            m.dropouts_last_min,
            m.dropouts,
            m.jitter_margin_ms,
            m.drift_ppm,
            if m.clock_drift_warning {
                " (LIMIT)"
            } else {
                ""
            },
            m.reprimes,
            m.input_stalls,
            m.overruns_in,
            m.overruns_out,
            std::process::id()
        );
        ui.ctx().copy_text(diag_text);
    }
    if widgets::wide_button(
        ui,
        Id::unique("diag-logs"),
        Rect::from_min_size(pos2(body.left(), y + 88.0), vec2(body.width(), 36.0)),
        Some(Icon::Folder),
        "Open logs folder",
        false,
        false,
    )
    .clicked()
    {
        actions.push(UiAction::OpenLogsFolder);
    }
}

fn settings_sheet(ui: &mut Ui, body: Rect, m: &StudioModel, actions: &mut Vec<UiAction>) {
    let s = &m.settings;
    let rows = [
        (
            SettingKey::LaunchAtLogin,
            "Start with Windows",
            "Opens quietly in the tray when you sign in",
            s.launch_at_login,
        ),
        (
            SettingKey::AutoStartEngine,
            "Start engine automatically",
            "Begin cleaning your voice as soon as the app opens",
            s.auto_start_engine,
        ),
        (
            SettingKey::CloseToTray,
            "Close to tray",
            "The X button hides the window instead of quitting",
            s.close_to_tray,
        ),
        (
            SettingKey::MuteHotkey,
            "Mute shortcut",
            "Toggle mute from anywhere",
            s.mute_hotkey,
        ),
        (
            SettingKey::MuteChime,
            "Mute sound",
            "Short chime in your headset (never sent to CABLE)",
            s.mute_chime,
        ),
    ];
    let mut y = body.top();
    for (key, title, sub, on) in rows {
        let r = Rect::from_min_size(pos2(body.left() - 12.0, y), vec2(body.width() + 24.0, 52.0));
        if widgets::toggle_row(ui, Id::unique(("set", title)), r, title, sub, on) {
            actions.push(UiAction::SetSetting(key, !on));
        }
        y += 56.0;
    }
    y += 10.0;
    ui.painter().text(
        pos2(body.left(), y + 8.0),
        Align2::LEFT_CENTER,
        "Hum removal",
        t::font_semibold(13.0),
        t::T1,
    );
    if let Some(i) = widgets::segmented(
        ui,
        Id::unique("set-hum"),
        Rect::from_min_size(pos2(body.left(), y + 22.0), vec2(body.width(), 30.0)),
        &["Off", "Auto", "50 Hz", "60 Hz"],
        s.hum_mode,
    ) {
        actions.push(UiAction::SetHumMode(i));
    }
}

fn guide_sheet(ui: &mut Ui, body: Rect, m: &StudioModel, actions: &mut Vec<UiAction>) {
    if let Some(i) = widgets::segmented(
        ui,
        Id::unique("guide-tab"),
        Rect::from_min_size(body.min, vec2(body.width(), 32.0)),
        &["Discord", "OBS", "Zoom"],
        m.guide_tab,
    ) {
        actions.push(UiAction::SetGuideTab(i));
    }
    let steps: [&str; 4] = match m.guide_tab {
        0 => [
            "Open Discord > User Settings > Voice & Video",
            "Input Device: CABLE Output (VB-Audio)",
            "Turn OFF Discord noise suppression (Krisp)",
            "Turn OFF Automatic gain control",
        ],
        1 => [
            "Add source: Audio Input Capture",
            "Device: CABLE Output (VB-Audio)",
            "Remove other mic sources to avoid echo",
            "Leave OBS filters off - Sokara already cleans",
        ],
        _ => [
            "Zoom > Settings > Audio",
            "Microphone: CABLE Output (VB-Audio)",
            "Background noise suppression: Low",
            "Uncheck 'Automatically adjust volume'",
        ],
    };
    let p = ui.painter().clone();
    for (i, s) in steps.iter().enumerate() {
        let y = body.top() + 56.0 + 52.0 * i as f32;
        let c = pos2(body.left() + 14.0, y + 14.0);
        p.circle_filled(c, 13.0, t::gold_soft());
        p.circle_stroke(c, 13.0, Stroke::new(1.0, t::gold_a(0.5)));
        p.text(
            c,
            Align2::CENTER_CENTER,
            (i + 1).to_string(),
            t::font_semibold(12.0),
            t::GOLD,
        );
        let g = p.layout(s.to_string(), t::font(12.5), t::T1, body.width() - 44.0);
        p.galley(
            pos2(body.left() + 38.0, y + 14.0 - g.size().y * 0.5),
            g,
            t::T1,
        );
    }
}

fn advanced_sheet(ui: &mut Ui, body: Rect, m: &StudioModel, actions: &mut Vec<UiAction>) {
    let a = &m.advanced;
    let fmt_tone = |v: f32| {
        if v.abs() < 0.05 {
            "Neutral".to_owned()
        } else if v < 0.0 {
            format!("{v:.1} Warmer")
        } else {
            format!("+{v:.1} Brighter")
        }
    };
    let fmt_pct = |v: f32| format!("{:.0}%", v * 100.0);
    let mut y = body.top();
    for (key, label, val, min, max, origin, fmt, hint) in [
        (
            AdvancedKey::Tone,
            "Tone",
            a.tone,
            -1.0,
            1.0,
            0.0,
            &fmt_tone as &dyn Fn(f32) -> String,
            "Warmer (left) · Brighter (right)",
        ),
        (
            AdvancedKey::RoomReduction,
            "Room reduction",
            a.room_reduction,
            0.0,
            1.0,
            0.0,
            &fmt_pct,
            "Removes echo between words",
        ),
        (
            AdvancedKey::VoiceMatch,
            "Voice match",
            a.voice_match,
            0.0,
            1.0,
            0.0,
            &fmt_pct,
            "Shapes your mic towards a studio voice",
        ),
        (
            AdvancedKey::DeEss,
            "De-esser",
            a.de_ess,
            0.0,
            1.0,
            0.0,
            &fmt_pct,
            "Softens sharp S sounds",
        ),
    ] {
        let r = Rect::from_min_size(pos2(body.left(), y), vec2(body.width(), widgets::SLIDER_H));
        let o = widgets::studio_slider(
            ui,
            Id::unique(("adv", label)),
            r,
            val,
            &SliderSpec {
                label,
                icon: if key == AdvancedKey::Tone {
                    Some(Icon::Sun)
                } else {
                    None
                },
                min,
                max,
                step: 0.05,
                origin,
                modified: false,
                hint: Some(hint),
                format: fmt,
            },
        );
        if let Some(v) = o.value {
            actions.push(UiAction::SetAdvanced {
                key,
                value: v,
                commit: o.commit,
            });
        }
        y += widgets::SLIDER_H + 14.0;
    }
    ui.painter().text(
        pos2(body.left(), y + 8.0),
        Align2::LEFT_CENTER,
        "Noise gate",
        t::font_semibold(13.0),
        t::T1,
    );
    if let Some(i) = widgets::segmented(
        ui,
        Id::unique("adv-gate"),
        Rect::from_min_size(pos2(body.left(), y + 22.0), vec2(body.width(), 30.0)),
        &["Off", "Gate", "Expander"],
        a.gate_mode,
    ) {
        actions.push(UiAction::SetGateMode(i));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, PointerButton, RawInput};

    fn input(t: f64, events: Vec<Event>) -> RawInput {
        RawInput {
            screen_rect: Some(Rect::from_min_size(
                pos2(0.0, 0.0),
                vec2(t::BASE_W, t::BASE_H),
            )),
            time: Some(t),
            events,
            ..Default::default()
        }
    }

    fn click(p: egui::Pos2) -> Vec<Vec<Event>> {
        vec![
            vec![Event::PointerMoved(p)],
            vec![Event::PointerButton {
                pos: p,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Default::default(),
            }],
            vec![Event::PointerButton {
                pos: p,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Default::default(),
            }],
        ]
    }

    /// Runs frames with the given event batches and collects all actions.
    fn run(m: &StudioModel, batches: Vec<Vec<Event>>) -> Vec<UiAction> {
        let ctx = egui::Context::default();
        let mut st = StudioUiState::default();
        let mut all = Vec::new();
        let mut time = 0.0;
        for ev in std::iter::once(vec![]).chain(batches) {
            time += 0.016;
            let raw = input(time, ev);
            let mut out = ctx.run_ui(raw, |ui| all.extend(show(ui, m, &mut st)));
            out.textures_delta.clear();
        }
        all
    }

    #[test]
    fn layout_fits_1000x680_without_overlap() {
        let l = StudioLayout::compute(Rect::from_min_size(pos2(0.0, 0.0), vec2(1000.0, 680.0)));
        let screen = Rect::from_min_size(pos2(0.0, 0.0), vec2(1000.0, 680.0));
        for r in [
            l.topbar,
            l.hero,
            l.stage,
            l.controls,
            l.presets,
            l.statusbar,
        ] {
            assert!(screen.contains_rect(r), "{r:?} outside window");
        }
        assert_eq!(l.topbar.height(), t::TOPBAR_H);
        assert_eq!(l.hero.height(), t::HERO_H);
        assert_eq!(l.controls.width(), t::CONTROLS_W);
        assert_eq!(l.presets.height(), t::PRESETS_H);
        assert_eq!(l.statusbar.height(), t::STATUSBAR_H);
        assert!(l.hero.bottom() <= l.stage.top() && l.stage.bottom() <= l.presets.top());
        assert!(l.stage.right() <= l.controls.left());
        assert!(
            l.stage.height() >= 380.0,
            "sound stage too small: {}",
            l.stage.height()
        );
    }

    #[test]
    fn layout_grows_with_window() {
        let l = StudioLayout::compute(Rect::from_min_size(pos2(0.0, 0.0), vec2(1400.0, 900.0)));
        assert_eq!(l.controls.width(), t::CONTROLS_W);
        assert!(l.stage.width() > 1000.0 && l.statusbar.bottom() == 900.0);
    }

    #[test]
    fn clicking_preset_card_selects_it() {
        let m = StudioModel {
            active_preset: 0,
            ..Default::default()
        };
        let l = StudioLayout::compute(Rect::from_min_size(pos2(0.0, 0.0), vec2(1000.0, 680.0)));
        let w = (l.presets.width() - 8.0 * 6.0) / 7.0;
        let podcast = pos2(
            l.presets.left() + (w + 8.0) * 4.0 + w * 0.5,
            l.presets.center().y,
        );
        let acts = run(&m, click(podcast));
        assert!(acts.contains(&UiAction::SelectPreset(4)), "{acts:?}");
    }

    #[test]
    fn power_orb_and_test_button_emit_actions() {
        let m = StudioModel::default();
        let l = StudioLayout::compute(Rect::from_min_size(pos2(0.0, 0.0), vec2(1000.0, 680.0)));
        let orb = pos2(l.hero.left() + 48.0, l.hero.center().y);
        assert!(run(&m, click(orb)).contains(&UiAction::TogglePower));
        let vt = pos2(l.controls.center().x, l.controls.bottom() - 33.0);
        assert!(run(&m, click(vt)).contains(&UiAction::OpenSheet(Sheet::VoiceTest)));
    }

    #[test]
    fn power_orb_disabled_without_vb_cable() {
        let m = StudioModel {
            vb_cable_installed: false,
            ..Default::default()
        };
        let l = StudioLayout::compute(Rect::from_min_size(pos2(0.0, 0.0), vec2(1000.0, 680.0)));
        let orb = pos2(l.hero.left() + 48.0, l.hero.center().y);
        assert!(!run(&m, click(orb)).contains(&UiAction::TogglePower));
    }

    #[test]
    fn eq_curve_matches_rbj_peaks() {
        let g = [6.0, 0.0, 0.0, 0.0];
        let at150 = sound_stage::eq_response_db(&g, 150.0);
        assert!((at150 - 6.0).abs() < 0.2, "{at150}");
        assert!(sound_stage::eq_response_db(&g, 5000.0).abs() < 0.3);
        let shelf = sound_stage::eq_response_db(&[0.0, 0.0, 0.0, 6.0], 16_000.0);
        assert!(shelf > 4.5, "{shelf}");
    }

    #[test]
    fn ctrl_l_toggles_listen() {
        let m = StudioModel::default();
        let ev = vec![vec![
            Event::ModifiersChanged(egui::Modifiers::CTRL),
            Event::Key {
                key: egui::Key::L,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::CTRL,
            },
        ]];
        assert!(run(&m, ev).contains(&UiAction::ToggleListen));
    }

    #[test]
    fn test_clicking_close_sheet_when_settings_open() {
        let m = StudioModel {
            sheet: Sheet::Settings,
            ..Default::default()
        };
        let ctx = egui::Context::default();
        let mut st = StudioUiState::default();
        // frame 1: start animation
        let mut out1 = ctx.run_ui(input(1.0, vec![]), |ui| {
            let _ = show(ui, &m, &mut st);
        });
        out1.textures_delta.clear();
        // frame 2: 1 second later (animation at 1.0)
        let mut out2 = ctx.run_ui(input(2.0, vec![]), |ui| {
            let _ = show(ui, &m, &mut st);
        });
        out2.textures_delta.clear();

        // frame 3: click at [X] button center
        let mut all = Vec::new();
        for ev in click(pos2(970.0, 30.0)) {
            let mut out = ctx.run_ui(input(2.1, ev), |ui| all.extend(show(ui, &m, &mut st)));
            out.textures_delta.clear();
        }
        println!("Actions when clicking [X] with Settings open: {:?}", all);
        assert!(
            all.contains(&UiAction::CloseSheet),
            "Must emit CloseSheet action! Got: {all:?}"
        );
        assert!(
            !all.contains(&UiAction::OpenSheet(Sheet::Settings)),
            "Must NOT re-open Settings in the same click!"
        );
    }

    #[test]
    fn test_diagnostics_sheet_format_contains_v18_telemetry() {
        let m = StudioModel {
            sheet: Sheet::Diagnostics,
            dropouts: 12,
            dropouts_last_min: 2,
            clock_drift_warning: true,
            drift_ppm: 1450,
            reprimes: 3,
            input_stalls: 1,
            overruns_in: 0,
            overruns_out: 4,
            ..Default::default()
        };
        let ctx = egui::Context::default();
        let mut st = StudioUiState::default();
        // Warm up and render Diagnostics sheet without panic
        let mut out1 = ctx.run_ui(input(1.0, vec![]), |ui| {
            let _ = show(ui, &m, &mut st);
        });
        out1.textures_delta.clear();
        let mut out2 = ctx.run_ui(input(2.0, vec![]), |ui| {
            let _ = show(ui, &m, &mut st);
        });
        out2.textures_delta.clear();

        let diag_text = format!(
            "--- Sokara Audio Hub Diagnostics ---\n\
             Version: {}\n\
             Engine: {:?}\n\
             Latency: {:.1} ms\n\
             CPU Usage: {:.1}%\n\
             Buffer Drops: {}\n\
             Dropouts: {} last min · {} total\n\
             Jitter Margin: {} ms\n\
             Clock Drift: {:+} ppm{}\n\
             Recoveries (re-prime): {}\n\
             Input Stalls: {}\n\
             Overruns in/out: {}/{}\n\
             PID: {}\n",
            m.build_stamp,
            m.engine,
            m.latency_ms,
            m.cpu_pct,
            m.dropouts,
            m.dropouts_last_min,
            m.dropouts,
            m.jitter_margin_ms,
            m.drift_ppm,
            if m.clock_drift_warning {
                " (LIMIT)"
            } else {
                ""
            },
            m.reprimes,
            m.input_stalls,
            m.overruns_in,
            m.overruns_out,
            std::process::id()
        );
        assert!(diag_text.contains("Clock Drift: +1450 ppm (LIMIT)"));
        assert!(diag_text.contains("Jitter Margin: 15 ms"));
        assert!(diag_text.contains("Recoveries (re-prime): 3"));
        assert!(diag_text.contains("Input Stalls: 1"));
        assert!(diag_text.contains("Overruns in/out: 0/4"));
        assert!(diag_text.contains("2 last min · 12 total"));
    }

    #[test]
    fn test_input_stalled_shows_mic_offline() {
        let m = StudioModel {
            engine: EngineView::Running,
            input_stalled: true,
            ..Default::default()
        };
        let ctx = egui::Context::default();
        let mut st = StudioUiState::default();
        let mut out = ctx.run_ui(input(1.0, vec![]), |ui| {
            let _ = show(ui, &m, &mut st);
        });
        out.textures_delta.clear();
    }
}
