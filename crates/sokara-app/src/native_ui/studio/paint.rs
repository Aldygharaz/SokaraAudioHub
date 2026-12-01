//! Low-level custom painting: gradients, radial canvas, studio cards, glows.
//! Everything is drawn with epaint meshes / shapes - no default egui frames.

use egui::epaint::{Mesh, RectShape, Shadow};
use egui::{pos2, vec2, Color32, CornerRadius, Painter, Pos2, Rect, Shape, Stroke, StrokeKind};

use super::tokens as t;

/// Points of a rounded rectangle outline (clockwise), `seg` points per corner.
pub fn rounded_rect_points(rect: Rect, radius: f32, seg: usize) -> Vec<Pos2> {
    let r = radius
        .min(rect.width() * 0.5)
        .min(rect.height() * 0.5)
        .max(0.0);
    let mut pts = Vec::with_capacity(seg * 4 + 4);
    let corners = [
        (pos2(rect.right() - r, rect.top() + r), -90.0f32), // top-right
        (pos2(rect.right() - r, rect.bottom() - r), 0.0),   // bottom-right
        (pos2(rect.left() + r, rect.bottom() - r), 90.0),   // bottom-left
        (pos2(rect.left() + r, rect.top() + r), 180.0),     // top-left
    ];
    for (c, start) in corners {
        for i in 0..=seg {
            let a = (start + 90.0 * i as f32 / seg as f32).to_radians();
            pts.push(pos2(c.x + r * a.cos(), c.y + r * a.sin()));
        }
    }
    pts
}

/// Rounded rect filled with a vertical gradient (top -> bottom).
/// Convex shape, so a triangle fan from the center is exact.
pub fn vgradient_rrect(p: &Painter, rect: Rect, radius: f32, top: Color32, bottom: Color32) {
    let pts = rounded_rect_points(rect, radius, 6);
    let mut mesh = Mesh::default();
    mesh.reserve_vertices(pts.len() + 1);
    mesh.reserve_triangles(pts.len());
    let col = |y: f32| t::lerp_color(top, bottom, (y - rect.top()) / rect.height().max(1.0));
    mesh.colored_vertex(rect.center(), col(rect.center().y));
    for pt in &pts {
        mesh.colored_vertex(*pt, col(pt.y));
    }
    let n = pts.len() as u32;
    for i in 0..n {
        mesh.add_triangle(0, 1 + i, 1 + (i + 1) % n);
    }
    p.add(Shape::mesh(mesh));
}

/// Rounded rect filled with a horizontal gradient (left -> right).
pub fn hgradient_rrect(p: &Painter, rect: Rect, radius: f32, left: Color32, right: Color32) {
    let pts = rounded_rect_points(rect, radius, 6);
    let mut mesh = Mesh::default();
    mesh.reserve_vertices(pts.len() + 1);
    mesh.reserve_triangles(pts.len());
    let col = |x: f32| t::lerp_color(left, right, (x - rect.left()) / rect.width().max(1.0));
    mesh.colored_vertex(rect.center(), col(rect.center().x));
    for pt in &pts {
        mesh.colored_vertex(*pt, col(pt.x));
    }
    let n = pts.len() as u32;
    for i in 0..n {
        mesh.add_triangle(0, 1 + i, 1 + (i + 1) % n);
    }
    p.add(Shape::mesh(mesh));
}

/// Canvas background: `radial-gradient(1200px 500px at 30% -10%, #171A20 0%, #0B0C0F 60%)`.
/// Drawn as a coarse vertex grid with per-vertex color (cheap: ~600 vertices).
pub fn radial_canvas(p: &Painter, rect: Rect) {
    p.rect_filled(rect, 0.0, t::BG);
    let center = pos2(
        rect.left() + rect.width() * 0.30,
        rect.top() - rect.height() * 0.10,
    );
    let (rx, ry) = (1200.0 * 0.5, 500.0 * 0.5); // CSS size is the ellipse diameter box
    let (nx, ny) = (24usize, 16usize);
    let mut mesh = Mesh::default();
    mesh.reserve_vertices((nx + 1) * (ny + 1));
    mesh.reserve_triangles(nx * ny * 2);
    for j in 0..=ny {
        for i in 0..=nx {
            let pt = pos2(
                rect.left() + rect.width() * i as f32 / nx as f32,
                rect.top() + rect.height() * j as f32 / ny as f32,
            );
            let d = (((pt.x - center.x) / rx).powi(2) + ((pt.y - center.y) / ry).powi(2)).sqrt();
            let k = (d / 0.60).clamp(0.0, 1.0); // 0% -> 60% stop
            let k = k * k * (3.0 - 2.0 * k); // smoothstep, like a browser's color interpolation
            mesh.colored_vertex(pt, t::lerp_color(t::BG_RADIAL_IN, t::BG, k));
        }
    }
    let w = (nx + 1) as u32;
    for j in 0..ny as u32 {
        for i in 0..nx as u32 {
            let a = j * w + i;
            mesh.add_triangle(a, a + 1, a + w);
            mesh.add_triangle(a + 1, a + w + 1, a + w);
        }
    }
    p.add(Shape::mesh(mesh));
}

/// Soft drop shadow (`0 10px 30px -18px rgba(0,0,0,.8)`).
pub fn drop_shadow(p: &Painter, rect: Rect, radius: f32) {
    let sh = Shadow {
        offset: [0, 10],
        blur: 30,
        spread: 0,
        color: Color32::from_black_alpha(150),
    };
    // negative spread from CSS: shrink the rect before blurring
    p.add(sh.as_shape(rect.shrink(9.0), CornerRadius::same(radius as u8)));
}

/// Glow around a rect/circle (blurred filled rect with alpha color).
pub fn glow(p: &Painter, rect: Rect, radius: f32, color: Color32, blur: f32) {
    p.add(
        RectShape::filled(rect, CornerRadius::same(radius.min(255.0) as u8), color)
            .with_blur_width(blur),
    );
}

/// Studio card: shadow + `#181B20 -> #131519` gradient + hairline + inner top highlight.
pub fn studio_card(p: &Painter, rect: Rect) {
    studio_card_ex(p, rect, t::R_CARD, true);
}

pub fn studio_card_ex(p: &Painter, rect: Rect, radius: f32, shadow: bool) {
    if shadow {
        drop_shadow(p, rect, radius);
    }
    vgradient_rrect(p, rect, radius, t::S2, t::S1);
    inner_highlight(p, rect, radius);
    p.rect_stroke(rect, radius, Stroke::new(1.0, t::LINE), StrokeKind::Inside);
}

/// `inset 0 1px 0 rgba(255,255,255,.035)`: 1px line under the top edge between the corners.
pub fn inner_highlight(p: &Painter, rect: Rect, radius: f32) {
    let y = rect.top() + 1.5;
    p.line_segment(
        [
            pos2(rect.left() + radius * 0.8, y),
            pos2(rect.right() - radius * 0.8, y),
        ],
        Stroke::new(1.0, t::HI),
    );
}

/// Filled circle with vertical gradient (used by the power orb / slider thumbs).
pub fn vgradient_circle(p: &Painter, center: Pos2, r: f32, top: Color32, bottom: Color32) {
    let seg = 48;
    let mut mesh = Mesh::default();
    mesh.reserve_vertices(seg + 1);
    mesh.reserve_triangles(seg);
    let col = |y: f32| t::lerp_color(top, bottom, (y - (center.y - r)) / (2.0 * r));
    mesh.colored_vertex(center, col(center.y));
    for i in 0..seg {
        let a = std::f32::consts::TAU * i as f32 / seg as f32;
        let pt = center + vec2(a.cos(), a.sin()) * r;
        mesh.colored_vertex(pt, col(pt.y));
    }
    for i in 0..seg as u32 {
        mesh.add_triangle(0, 1 + i, 1 + (i + 1) % seg as u32);
    }
    p.add(Shape::mesh(mesh));
    // AA edge
    p.circle_stroke(center, r - 0.25, Stroke::new(0.75, t::fade(bottom, 0.9)));
}

/// Area under a polyline, vertical gradient from `top` (at the curve) to `bottom` (baseline).
pub fn area_under(p: &Painter, pts: &[Pos2], baseline: f32, top: Color32, bottom: Color32) {
    if pts.len() < 2 {
        return;
    }
    let min_y = pts.iter().fold(f32::INFINITY, |m, q| m.min(q.y));
    let col = |y: f32| t::lerp_color(top, bottom, (y - min_y) / (baseline - min_y).max(1.0));
    let mut mesh = Mesh::default();
    mesh.reserve_vertices(pts.len() * 2);
    mesh.reserve_triangles((pts.len() - 1) * 2);
    for q in pts {
        mesh.colored_vertex(*q, col(q.y));
        mesh.colored_vertex(pos2(q.x, baseline), bottom);
    }
    for i in 0..(pts.len() as u32 - 1) {
        let a = i * 2;
        mesh.add_triangle(a, a + 1, a + 2);
        mesh.add_triangle(a + 1, a + 3, a + 2);
    }
    p.add(Shape::mesh(mesh));
}
