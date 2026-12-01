//! Vector studio icons (Lucide-style, 24x24 design grid, 2px stroke), drawn with the
//! painter. No unicode glyphs/emoji anywhere in the UI.

use egui::epaint::PathShape;
use egui::{pos2, vec2, Color32, Painter, Pos2, Shape, Stroke};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Power,
    Mic,
    MicOff,
    Headphones,
    Speaker,
    Radio,
    Sliders,
    Activity,
    Settings,
    HelpCircle,
    Check,
    Lock,
    ArrowRight,
    Zap,
    Sun,
    ChevronDown,
    Close,
    Play,
    Pause,
    Folder,
    Alert,
    Waveform,
}

/// Maps the 24x24 design grid into screen space.
struct Grid {
    origin: Pos2,
    k: f32,
}

impl Grid {
    fn p(&self, x: f32, y: f32) -> Pos2 {
        pos2(self.origin.x + x * self.k, self.origin.y + y * self.k)
    }
    /// Arc around (cx,cy) radius r from a0 to a1 degrees (0 = +x, clockwise on screen).
    fn arc(&self, cx: f32, cy: f32, r: f32, a0: f32, a1: f32) -> Vec<Pos2> {
        let steps = (((a1 - a0).abs() / 10.0).ceil() as usize).max(4);
        (0..=steps)
            .map(|i| {
                let a = (a0 + (a1 - a0) * i as f32 / steps as f32).to_radians();
                self.p(cx + r * a.cos(), cy + r * a.sin())
            })
            .collect()
    }
    fn rrect(&self, x0: f32, y0: f32, x1: f32, y1: f32, r: f32) -> Vec<Pos2> {
        let mut v = Vec::new();
        v.extend(self.arc(x1 - r, y0 + r, r, -90.0, 0.0));
        v.extend(self.arc(x1 - r, y1 - r, r, 0.0, 90.0));
        v.extend(self.arc(x0 + r, y1 - r, r, 90.0, 180.0));
        v.extend(self.arc(x0 + r, y0 + r, r, 180.0, 270.0));
        v
    }
}

/// Draws `icon` centered at `center`, `size` px wide (Lucide default look at 16-20 px).
pub fn draw(p: &Painter, icon: Icon, center: Pos2, size: f32, color: Color32) {
    draw_ex(p, icon, center, size, color, 2.0)
}

pub fn draw_ex(p: &Painter, icon: Icon, center: Pos2, size: f32, color: Color32, stroke_24: f32) {
    let k = size / 24.0;
    let g = Grid {
        origin: center - vec2(12.0, 12.0) * k,
        k,
    };
    let s = Stroke::new((stroke_24 * k).max(1.0), color);
    let line = |pts: Vec<Pos2>| {
        p.add(Shape::Path(PathShape::line(pts, s)));
    };
    let closed = |pts: Vec<Pos2>| {
        p.add(Shape::Path(PathShape::closed_line(pts, s)));
    };
    let seg = |a: (f32, f32), b: (f32, f32)| {
        p.line_segment([g.p(a.0, a.1), g.p(b.0, b.1)], s);
    };
    match icon {
        Icon::Power => {
            seg((12.0, 2.5), (12.0, 11.5));
            line(g.arc(12.0, 13.0, 8.5, -48.0, 228.0));
        }
        Icon::Mic | Icon::MicOff => {
            closed(g.rrect(9.0, 2.0, 15.0, 15.0, 3.0));
            let mut u = vec![g.p(19.0, 10.0)];
            u.extend(g.arc(12.0, 12.0, 7.0, 0.0, 180.0));
            u.push(g.p(5.0, 10.0));
            line(u);
            seg((12.0, 19.0), (12.0, 22.0));
            if icon == Icon::MicOff {
                seg((2.5, 2.5), (21.5, 21.5));
            }
        }
        Icon::Headphones => {
            let mut band = vec![g.p(3.0, 19.0)];
            band.extend(g.arc(12.0, 12.0, 9.0, 180.0, 360.0));
            band.push(g.p(21.0, 19.0));
            line(band);
            closed(g.rrect(3.0, 14.0, 8.0, 21.0, 2.0));
            closed(g.rrect(16.0, 14.0, 21.0, 21.0, 2.0));
        }
        Icon::Speaker => {
            closed(vec![
                g.p(11.0, 5.0),
                g.p(6.0, 9.0),
                g.p(2.0, 9.0),
                g.p(2.0, 15.0),
                g.p(6.0, 15.0),
                g.p(11.0, 19.0),
            ]);
            line(g.arc(12.0, 12.0, 4.5, -45.0, 45.0));
            line(g.arc(12.0, 12.0, 9.0, -45.0, 45.0));
        }
        Icon::Radio => {
            p.circle_stroke(g.p(12.0, 12.0), 2.0 * k, s);
            line(g.arc(12.0, 12.0, 5.5, -45.0, 45.0));
            line(g.arc(12.0, 12.0, 5.5, 135.0, 225.0));
            line(g.arc(12.0, 12.0, 9.5, -45.0, 45.0));
            line(g.arc(12.0, 12.0, 9.5, 135.0, 225.0));
        }
        Icon::Sliders => {
            seg((21.0, 4.0), (14.0, 4.0));
            seg((10.0, 4.0), (3.0, 4.0));
            seg((21.0, 12.0), (12.0, 12.0));
            seg((8.0, 12.0), (3.0, 12.0));
            seg((21.0, 20.0), (16.0, 20.0));
            seg((12.0, 20.0), (3.0, 20.0));
            seg((14.0, 2.0), (14.0, 6.0));
            seg((8.0, 10.0), (8.0, 14.0));
            seg((16.0, 18.0), (16.0, 22.0));
        }
        Icon::Activity => line(vec![
            g.p(22.0, 12.0),
            g.p(18.0, 12.0),
            g.p(15.0, 21.0),
            g.p(9.0, 3.0),
            g.p(6.0, 12.0),
            g.p(2.0, 12.0),
        ]),
        Icon::Settings => {
            // 8-tooth gear: alternate outer/inner radius with flat tooth tops
            let mut pts = Vec::new();
            let teeth = 8;
            for i in 0..teeth {
                let base = 360.0 / teeth as f32 * i as f32 - 90.0;
                let half = 360.0 / teeth as f32 / 2.0;
                for (a, r) in [
                    (base - half * 0.92, 7.2),
                    (base - half * 0.45, 9.6),
                    (base + half * 0.45, 9.6),
                    (base + half * 0.92, 7.2),
                ] {
                    let ar = a.to_radians();
                    pts.push(g.p(12.0 + r * ar.cos(), 12.0 + r * ar.sin()));
                }
            }
            closed(pts);
            p.circle_stroke(g.p(12.0, 12.0), 3.0 * k, s);
        }
        Icon::HelpCircle => {
            p.circle_stroke(g.p(12.0, 12.0), 10.0 * k, s);
            let mut q = g.arc(12.0, 9.5, 3.0, 195.0, 400.0);
            q.push(g.p(12.0, 13.6));
            line(q);
            p.circle_filled(g.p(12.0, 17.2), 1.15 * k, color);
        }
        Icon::Check => line(vec![g.p(20.0, 6.0), g.p(9.0, 17.0), g.p(4.0, 12.0)]),
        Icon::Lock => {
            closed(g.rrect(5.0, 11.0, 19.0, 21.5, 2.0));
            let mut sh = vec![g.p(8.0, 11.0)];
            sh.extend(g.arc(12.0, 7.0, 4.0, 180.0, 360.0));
            sh.push(g.p(16.0, 11.0));
            line(sh);
        }
        Icon::ArrowRight => {
            seg((5.0, 12.0), (19.0, 12.0));
            line(vec![g.p(12.0, 5.0), g.p(19.0, 12.0), g.p(12.0, 19.0)]);
        }
        Icon::Zap => closed(vec![
            g.p(13.0, 2.0),
            g.p(3.0, 14.0),
            g.p(12.0, 14.0),
            g.p(11.0, 22.0),
            g.p(21.0, 10.0),
            g.p(12.0, 10.0),
        ]),
        Icon::Sun => {
            p.circle_stroke(g.p(12.0, 12.0), 4.0 * k, s);
            for i in 0..8 {
                let a = (45.0 * i as f32).to_radians();
                let (c, sn) = (a.cos(), a.sin());
                seg(
                    (12.0 + 7.0 * c, 12.0 + 7.0 * sn),
                    (12.0 + 9.5 * c, 12.0 + 9.5 * sn),
                );
            }
        }
        Icon::ChevronDown => line(vec![g.p(6.0, 9.0), g.p(12.0, 15.0), g.p(18.0, 9.0)]),
        Icon::Close => {
            seg((18.0, 6.0), (6.0, 18.0));
            seg((6.0, 6.0), (18.0, 18.0));
        }
        Icon::Play => {
            p.add(Shape::convex_polygon(
                vec![g.p(7.0, 4.0), g.p(20.0, 12.0), g.p(7.0, 20.0)],
                color,
                Stroke::new(s.width * 0.5, color),
            ));
        }
        Icon::Pause => {
            p.rect_filled(
                egui::Rect::from_min_max(g.p(6.0, 4.0), g.p(10.0, 20.0)),
                1.0 * k,
                color,
            );
            p.rect_filled(
                egui::Rect::from_min_max(g.p(14.0, 4.0), g.p(18.0, 20.0)),
                1.0 * k,
                color,
            );
        }
        Icon::Folder => closed(vec![
            g.p(2.5, 6.0),
            g.p(2.5, 19.0),
            g.p(21.5, 19.0),
            g.p(21.5, 8.0),
            g.p(12.0, 8.0),
            g.p(10.0, 5.0),
            g.p(3.5, 5.0),
        ]),
        Icon::Alert => {
            closed(vec![g.p(12.0, 3.0), g.p(22.0, 20.5), g.p(2.0, 20.5)]);
            seg((12.0, 9.5), (12.0, 14.0));
            p.circle_filled(g.p(12.0, 17.3), 1.1 * k, color);
        }
        Icon::Waveform => {
            for (i, h) in [3.0, 7.0, 11.0, 6.0, 9.0, 4.0].iter().enumerate() {
                let x = 4.0 + 3.2 * i as f32;
                seg((x, 12.0 - h * 0.8), (x, 12.0 + h * 0.8));
            }
        }
    }
}
