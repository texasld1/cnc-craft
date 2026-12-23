//! V-CARVE INLAY, THE DRAWINGS of the wizard: top view with sizes and origin, the explaining cross-section (not to scale) and
//! the pictures of the milled pieces with their true cross-section.
use crate::inlay::{len, no_unit, num};
use crate::inlaycalc::{self as calc, Art, Set};
use crate::inlaysim::{self as sim, Fit, Show, FEMALE, GLUE, MALE};
use crate::texts::Texts;
use crate::theme::{self, ACCENT, BG_INPUT, BORDER, BORDER_SUBTLE, CANVAS_BG, FLY_TEAL, MUTED, TEXT, W};
use eframe::egui::{self, pos2, vec2, Align2, Color32, ColorImage, Painter, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, TextureHandle, TextureOptions};
use std::collections::HashMap;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum View {
    Female,
    Male,
    Joined,
}
type FlatKey = (View, String, [u32; 2]);
/// pictures that are kept until something changes
#[derive(Default)]
pub struct Pics {
    flat: Option<(FlatKey, TextureHandle)>,
    pub milled: HashMap<(u8, bool, u32), TextureHandle>,
}

fn shade(c: Color32, k: f32) -> Color32 {
    let q = |v: u8| (f32::from(v) * k) as u8;
    Color32::from_rgb(q(c.r()), q(c.g()), q(c.b()))
}
/// colour of a milled floor in this wood
pub fn deep(c: Color32) -> Color32 {
    shade(c, 0.55)
}
pub fn legend(ui: &mut egui::Ui, list: &[(Color32, String)]) {
    for (c, t) in list {
        let (r, _) = ui.allocate_exact_size(vec2(12.0, 12.0), Sense::hover());
        ui.painter().rect_filled(r, 3, *c);
        ui.painter().rect_stroke(r, 3, Stroke::new(1.0, BORDER), StrokeKind::Inside);
        ui.label(egui::RichText::new(t).font(theme::font(9.8, W::Regular)).color(MUTED));
        ui.add_space(4.0);
    }
}
fn label(p: &Painter, at: Pos2, a: Align2, text: &str, c: Color32) -> Rect {
    p.text(at, a, text, theme::font(9.8, W::Semi), c)
}
/// line with an arrow at both ends
fn arrow(p: &Painter, a: Pos2, b: Pos2, c: Color32) {
    let s = Stroke::new(1.0, c);
    p.line_segment([a, b], s);
    let d = (b - a).normalized();
    let q = vec2(-d.y, d.x);
    if (b - a).length() > 10.0 {
        for (at, d) in [(a, d), (b, -d)] {
            p.add(Shape::convex_polygon(vec![at, at + d * 5.0 + q * 2.6, at + d * 5.0 - q * 2.6], c, Stroke::NONE));
        }
    } else {
        for at in [a, b] {
            p.line_segment([at - q * 4.0, at + q * 4.0], s);
        }
    }
}

/// The artwork as a filled picture (even-odd: islands stay free), 4 × 4 samples per pixel. `map` = pixel → mm
fn fill(loops: &[Vec<[f64; 2]>], w: usize, h: usize, map: impl Fn(f64, f64) -> [f64; 2], back: impl Fn(f64, f64) -> Color32, front: Color32) -> ColorImage {
    const N: usize = 4;
    let mut cover = vec![0u8; w * h];
    let mut xs: Vec<f64> = Vec::new();
    // x runs straight along a row, so the crossings can be turned back into pixels
    let (x0, kx) = (map(0.0, 0.0)[0], map(1.0, 0.0)[0] - map(0.0, 0.0)[0]);
    for j in 0..h * N {
        let y = map(0.0, (j as f64 + 0.5) / N as f64)[1];
        xs.clear();
        for l in loops {
            for i in 0..l.len() {
                let (a, b) = (l[i], l[(i + 1) % l.len()]);
                if (a[1] > y) != (b[1] > y) {
                    xs.push((a[0] + (b[0] - a[0]) * (y - a[1]) / (b[1] - a[1]) - x0) / kx * N as f64);
                }
            }
        }
        xs.sort_by(f64::total_cmp);
        for c in xs.chunks_exact(2) {
            let (a, b) = (c[0].round().max(0.0) as usize, c[1].round().clamp(0.0, (w * N) as f64) as usize);
            for i in a..b {
                cover[j / N * w + i / N] += 1;
            }
        }
    }
    let px = (0..w * h)
        .map(|k| {
            let [x, y] = map((k % w) as f64 + 0.5, (k / w) as f64 + 0.5);
            back(x, y).lerp_to_gamma(front, f32::from(cover[k]) / (N * N) as f32)
        })
        .collect();
    ColorImage::new([w, h], px)
}

/// Line along which a piece is cut out
fn cut_line(p: &Painter, l: &[[f64; 2]], at: impl Fn(&[f64; 2]) -> Pos2) {
    p.add(Shape::closed_line(l.iter().map(at).collect(), Stroke::new(1.6, FLY_TEAL)));
}
/// Step 1 and 2: board with sizes, artwork, box of the artwork, origin. `cut` = outline along which this piece is cut out, `over` = so
/// far the end mill goes past the edge of the plug board. Answer: points on the screen per mm
#[allow(clippy::too_many_arguments)]
pub fn top_view(ui: &egui::Ui, r: Rect, art: &Art, set: &Set, view: View, cut: Option<&[[f64; 2]]>, over: f64, pics: &mut Pics, tx: &Texts) -> f32 {
    let p = ui.painter().with_clip_rect(r);
    p.rect_filled(r, 6, CANVAS_BG);
    p.rect_stroke(r, 6, Stroke::new(1.0, BORDER_SUBTLE), StrokeKind::Inside);
    let male = view == View::Male;
    let (bw, bh) = if male { (set.mw, set.mh) } else { (set.fw, set.fh) };
    if !(bw > 0.0 && bh > 0.0) {
        return 0.0;
    }
    // room for the sizes on the right and below
    let room = Rect::from_min_max(r.min + vec2(46.0, 26.0), r.max - vec2(74.0, 34.0));
    let k = (room.width() / bw as f32).min(room.height() / bh as f32);
    let b = Rect::from_center_size(room.center(), vec2(bw as f32 * k, bh as f32 * k));
    let l = calc::layout(set, art.size);
    // place of the artwork on the board, lower left corner
    let at = if male { l.art } else { [art.min[0] - set.fx, art.min[1] - set.fy] };
    let xy = |x: f64, y: f64| pos2(b.min.x + x as f32 * k, b.max.y - y as f32 * k);

    let scale = ui.ctx().pixels_per_point();
    let size = [(b.width() * scale).round().clamp(8.0, 2400.0) as u32, (b.height() * scale).round().clamp(8.0, 2400.0) as u32];
    let key: FlatKey = (view, serde_json::to_string(set).unwrap_or_default(), size);
    if pics.flat.as_ref().is_none_or(|f| f.0 != key) {
        let loops: Vec<Vec<[f64; 2]>> = art
            .loops
            .iter()
            .map(|o| o.iter().map(|q| if male { [art.min[0] + art.size[0] - q[0] + at[0], q[1] - art.min[1] + at[1]] } else { [q[0] - set.fx, q[1] - set.fy] }).collect())
            .collect();
        let (wood, front) = match view {
            View::Female => (FEMALE, deep(FEMALE)),
            View::Male => (MALE, MALE),
            View::Joined => (FEMALE, MALE),
        };
        let mm = [bw / f64::from(size[0]), bh / f64::from(size[1])];
        let back = |x: f64, y: f64| if male && x >= l.area[0] && x <= l.area[2] && y >= l.area[1] && y <= l.area[3] { deep(MALE) } else { wood };
        let im = fill(&loops, size[0] as usize, size[1] as usize, |i, j| [i * mm[0], bh - j * mm[1]], back, front);
        pics.flat = Some((key, ui.ctx().load_texture("inlay-flat", im, TextureOptions::LINEAR)));
    }
    if let Some((_, t)) = &pics.flat {
        p.image(t.id(), b, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
    }
    p.rect_stroke(b, 0, Stroke::new(1.0, shade(if male { MALE } else { FEMALE }, 1.15)), StrokeKind::Outside);
    if male && l.rim {
        let c = Rect::from_two_pos(xy(l.area[0], l.area[1]), xy(l.area[2], l.area[3]));
        p.rect_stroke(c, 0, Stroke::new(1.0, TEXT), StrokeKind::Middle);
    } else if male {
        // cleared past the edges: the bit goes this far
        let c = b.expand((over as f32 * k).clamp(3.0, 20.0));
        p.extend(Shape::dashed_line(&[c.left_top(), c.right_top(), c.right_bottom(), c.left_bottom(), c.left_top()], Stroke::new(1.0, MUTED), 3.0, 4.0));
    }
    if let Some(l) = cut.filter(|_| view != View::Joined) {
        let o = if male { [0.0, 0.0] } else { [set.fx, set.fy] };
        cut_line(&p, l, |q| xy(q[0] - o[0], q[1] - o[1]));
    }
    // box and size of the artwork
    let a = Rect::from_two_pos(xy(at[0], at[1]), xy(at[0] + art.size[0], at[1] + art.size[1])).expand(4.0);
    let c = [a.left_top(), a.right_top(), a.right_bottom(), a.left_bottom(), a.left_top()];
    p.extend(Shape::dashed_line(&c, Stroke::new(1.2, ACCENT), 5.0, 4.0));
    let t = crate::inlay::say(tx, "inlay.artwork", &[("w", art.size[0]), ("h", art.size[1])], 0);
    let g = p.layout_no_wrap(t, theme::font(9.4, W::Semi), theme::ON_ACCENT);
    let lp = pos2(a.center().x - g.size().x / 2.0, (a.min.y - g.size().y - 5.0).max(r.min.y + 4.0));
    p.rect_filled(Rect::from_min_size(lp, g.size()).expand2(vec2(6.0, 2.0)), 4, ACCENT);
    p.galley(lp, g, theme::ON_ACCENT);
    // sizes of the board
    let y = b.max.y + 14.0;
    arrow(&p, pos2(b.min.x, y), pos2(b.max.x, y), MUTED);
    let w = label(&p, pos2(b.center().x, y), Align2::CENTER_CENTER, "", MUTED).center();
    let g = p.layout_no_wrap(len(bw), theme::font(9.8, W::Semi), TEXT);
    p.rect_filled(Rect::from_center_size(w, g.size() + vec2(8.0, 0.0)), 0, CANVAS_BG);
    p.galley(w - g.size() / 2.0, g, TEXT);
    let x = b.max.x + 12.0;
    arrow(&p, pos2(x, b.min.y), pos2(x, b.max.y), MUTED);
    label(&p, pos2(x + 6.0, b.center().y), Align2::LEFT_CENTER, &len(bh), TEXT);
    // distances to the left and lower edge, as in the fields
    if view == View::Female {
        for (from, to, v, side) in [(pos2(b.min.x, a.center().y), pos2(a.min.x + 4.0, a.center().y), at[0], Align2::CENTER_BOTTOM), (pos2(a.center().x, b.max.y), pos2(a.center().x, a.max.y - 4.0), at[1], Align2::LEFT_CENTER)] {
            if v.abs() as f32 * k > 14.0 {
                arrow(&p, from, to, ACCENT);
                let m = from + (to - from) / 2.0 + if side == Align2::LEFT_CENTER { vec2(5.0, 0.0) } else { vec2(0.0, -3.0) };
                let g = p.layout_no_wrap(num(v), theme::font(9.4, W::Semi), theme::ON_ACCENT);
                let g_at = side.anchor_size(m, g.size()).min;
                p.rect_filled(Rect::from_min_size(g_at, g.size()).expand2(vec2(3.0, 1.0)), 3, ACCENT);
                p.galley(g_at, g, theme::ON_ACCENT);
            }
        }
    }
    // zero point: corner of the bed; on the plug bed the corner of the board
    let o = if male { b.left_bottom() } else { xy(-set.fx, -set.fy) };
    if r.contains(o) {
        for (d, t) in [(vec2(26.0, 0.0), "X"), (vec2(0.0, -26.0), "Y")] {
            p.line_segment([o, o + d], Stroke::new(2.0, FLY_TEAL));
            let q = vec2(-d.y, d.x) / 26.0;
            let e = o + d;
            p.add(Shape::convex_polygon(vec![e + d / 26.0 * 6.0, e + q * 3.5, e - q * 3.5], FLY_TEAL, Stroke::NONE));
            label(&p, e + d / 26.0 * 13.0, Align2::CENTER_CENTER, t, FLY_TEAL);
        }
        p.circle_filled(o, 3.5, FLY_TEAL);
    }
    k
}

/// The explaining cross-section: angle of the V-bit true, distances readable rather than to scale
pub fn section(ui: &egui::Ui, r: Rect, set: &Set, angle: f64, exploded: bool, tx: &Texts) {
    let p = ui.painter().with_clip_rect(r);
    p.rect_filled(r, 6, CANVAS_BG);
    p.rect_stroke(r, 6, Stroke::new(1.0, BORDER_SUBTLE), StrokeKind::Inside);
    if !(set.depth > 0.0) {
        return;
    }
    let lift = if exploded { r.height() * 0.24 } else { 0.0 };
    let d = (r.height() - lift) * 0.40;
    let part = |v: f64, lo: f32| if v > 0.0 { ((v / set.depth) as f32 * d).clamp(lo, d * 0.3) } else { 0.0 };
    let (g, c) = (part(set.gap, 12.0), part(set.clear, 16.0));
    let board = (r.height() - lift - d - c - 16.0) * 0.5;
    let y0 = r.max.y - 8.0 - board - d;
    let (cx, hw) = (r.center().x, (r.width() * 0.5 - 150.0).clamp(90.0, 330.0));
    let tan = ((angle / 2.0).to_radians().tan() as f32).min(1.4);
    // half width of the pocket at its surface
    let top = (hw * 0.5).max(d * tan + 24.0);
    let quad = |a: Pos2, b: Pos2, e: Pos2, f: Pos2, col: Color32| {
        p.add(Shape::convex_polygon(vec![a, b, e, f], col, Stroke::new(0.6, col)));
    };
    let at = |x: f32, y: f32| pos2(cx + x, y);
    // glue: lies on the floor of the pocket
    let w = |y: f32| top - (y - y0) * tan;
    let floor = y0 + d;
    quad(at(-w(floor - g), floor - g), at(w(floor - g), floor - g), at(w(floor), floor), at(-w(floor), floor), GLUE);
    // female board: two flanks and the base
    for s in [-1.0, 1.0] {
        quad(at(s * hw, y0), at(s * top, y0), at(s * w(floor), floor), at(s * hw, floor), FEMALE);
    }
    p.rect_filled(Rect::from_min_max(at(-hw, floor - 1.0), at(hw, floor + board)), 0, FEMALE);
    // plug, turned over: board on top, wedge below; its walls lie on the walls of the pocket
    let u = lift;
    let (tip, base) = (floor - g, y0 - c);
    quad(at(-w(base), base - u), at(w(base), base - u), at(w(tip), tip - u), at(-w(tip), tip - u), MALE);
    p.rect_filled(Rect::from_min_max(at(-hw, base - board - u), at(hw, base - u)), 0, MALE);
    // a real brown: the light theme mirrors greys, but leaves colours alone
    let ink = Color32::from_rgb(0x66, 0x30, 0x08);
    p.text(at(0.0, floor + board / 2.0), Align2::CENTER_CENTER, tx.t("inlay.fTitle"), theme::font(10.6, W::Bold), ink);
    p.text(at(0.0, base - u - board / 2.0), Align2::CENTER_CENTER, tx.t("inlay.mTitle"), theme::font(10.6, W::Bold), Color32::WHITE);
    // sizes: clearance and plug on the left, depth and gap on the right
    let tag = |side: f32, y: f32, text: String| {
        let a = if side < 0.0 { Align2::RIGHT_CENTER } else { Align2::LEFT_CENTER };
        let g = p.layout_no_wrap(text, theme::font(9.8, W::Semi), TEXT);
        let rc = a.anchor_size(at(side * (hw + 18.0), y), g.size());
        // wide enough? otherwise on a plate inside the drawing
        let dx = (r.min.x + 6.0 - rc.min.x).max(0.0) - (rc.max.x - r.max.x + 6.0).max(0.0);
        let rc = rc.translate(vec2(dx, 0.0));
        p.rect_filled(rc.expand2(vec2(4.0, 1.0)), 4, theme::BG_PANEL);
        p.galley(rc.min, g, TEXT);
    };
    let dim = |side: f32, a: f32, b: f32, text: String| {
        let x = side * (hw + 9.0);
        arrow(&p, at(x, a), at(x, b), TEXT);
        tag(side, (a + b) / 2.0, text);
    };
    let name = |k: &str| no_unit(&tx.t(k)).to_string();
    if exploded {
        dim(-1.0, base - u, tip - u, format!("{} {}", name("inlay.cTotal"), num(set.total())));
        let x = at(0.0, tip - u + 5.0);
        arrow(&p, x, pos2(x.x, floor - 5.0), MUTED);
    } else {
        dim(-1.0, base, y0, format!("{} {}", name("inlay.clear"), num(set.clear)));
        // the gap is inside: a leader to the right
        let from = at(w(floor - g / 2.0) - 6.0, floor - g / 2.0);
        let to = at(hw + 9.0, floor + board * 0.45);
        p.line_segment([from, to], Stroke::new(1.0, GLUE));
        p.circle_filled(from, 2.5, GLUE);
        tag(1.0, to.y, format!("{} {}", name("inlay.gap"), num(set.gap)));
    }
    dim(1.0, y0, floor, format!("{} {}", name("inlay.depth"), num(set.depth)));
}

/// Step 3: a milled piece from above, with the line of the cross-section. Click or drag moves the line: answer = its new place
pub fn milled(ui: &egui::Ui, resp: &egui::Response, f: &Fit, show: Show, paths: bool, cut_y: f64, pics: &mut Pics) -> Option<f64> {
    let r = resp.rect;
    let p = ui.painter().with_clip_rect(r);
    p.rect_filled(r, 6, BG_INPUT);
    // the piece around the artwork, not the whole board: small work on a large bed stays visible
    let pad = f.set.margins().iter().fold(6.0f64, |a, b| a.max(*b)).min(f.art_size[0].max(f.art_size[1]).max(10.0) * 0.3);
    let mut b = match show {
        Show::Male => [0.0, 0.0, f.set.mw, f.set.mh],
        _ => [f.art_min[0] - pad, f.art_min[1] - pad, f.art_min[0] + f.art_size[0] + pad, f.art_min[1] + f.art_size[1] + pad],
    };
    let cut = match show {
        Show::Female => f.cuts[0].as_deref(),
        Show::Male => f.cuts[1].as_deref(),
        Show::Joined => None,
    };
    for q in cut.unwrap_or_default() {
        b = [b[0].min(q[0] - 2.0), b[1].min(q[1] - 2.0), b[2].max(q[0] + 2.0), b[3].max(q[1] + 2.0)];
    }
    let (bw, bh) = ((b[2] - b[0]) as f32, (b[3] - b[1]) as f32);
    let k = ((r.width() - 8.0) / bw).min((r.height() - 8.0) / bh);
    let q = Rect::from_center_size(r.center(), vec2(bw * k, bh * k));
    let px = (q.width() * ui.ctx().pixels_per_point()).clamp(16.0, 1600.0) as u32;
    let t = pics.milled.entry((show as u8, paths, px)).or_insert_with(|| ui.ctx().load_texture("inlay-milled", sim::picture(f, show, b, px as usize, paths), TextureOptions::LINEAR));
    p.image(t.id(), q, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
    let on_screen = |x: f32, y: f32| pos2(q.min.x + (x - b[0] as f32) * k, q.max.y - (y - b[1] as f32) * k);
    let piece = match show {
        Show::Male => &f.male,
        _ => &f.female,
    };
    if paths && show != Show::Joined && piece.paths.len() <= 200_000 {
        let mut arrows = crate::pathui::Arrows::new();
        // the picture is small: few and small signs
        let mut near = std::collections::HashSet::new();
        let mut last: Option<([f32; 4], u8)> = None;
        let mut starts: std::collections::BTreeMap<(i32, i32), Pos2> = Default::default();
        for &(l, bit) in &piece.paths {
            if last.is_none_or(|x| x.1 != bit || (x.0[2] - l[0]).abs() + (x.0[3] - l[1]).abs() > 0.01) {
                arrows.lift();
                let at = on_screen(l[0], l[1]);
                starts.entry(((at.x / 26.0) as i32, (at.y / 26.0) as i32)).or_insert(at);
            }
            last = Some((l, bit));
            arrows.line(on_screen(l[0], l[1]), on_screen(l[2], l[3]), q, |at, d| {
                if near.insert(((at.x / 44.0) as i32, (at.y / 30.0) as i32)) {
                    crate::pathui::arrow_k(&p, at, d, crate::rpanel::tool_color(usize::from(bit)), 0.8);
                }
            });
        }
        starts.into_values().for_each(|at| crate::pathui::start_size(&p, at, 5.0));
    }
    if let Some(l) = cut {
        cut_line(&p, l, |v| pos2(q.min.x + (v[0] - b[0]) as f32 * k, q.max.y - (v[1] - b[1]) as f32 * k));
    }
    let shift = if show == Show::Male { f.at.art[1] - f.art_min[1] } else { 0.0 };
    let y = cut_y + shift;
    if y.is_finite() {
        let y = q.max.y - ((y - b[1]) as f32) * k;
        p.extend(Shape::dashed_line(&[pos2(q.min.x, y), pos2(q.max.x, y)], Stroke::new(if resp.hovered() { 2.0 } else { 1.0 }, ACCENT), 5.0, 4.0));
    }
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
    }
    let at = resp.interact_pointer_pos().filter(|_| resp.clicked() || resp.dragged())?;
    Some(f64::from((q.max.y - at.y) / k) + b[1] - shift)
}

/// Step 3: the cross-section as milled; heights are drawn larger than widths when the artwork is wide
pub fn real_section(ui: &egui::Ui, r: Rect, f: &Fit, y: f64) {
    let p = ui.painter().with_clip_rect(r);
    p.rect_filled(r, 6, CANVAS_BG);
    p.rect_stroke(r, 6, Stroke::new(1.0, BORDER_SUBTLE), StrokeKind::Inside);
    let s = &f.set;
    let (lo, hi) = (-s.depth - s.depth * 0.45, s.clear + s.depth * 0.45);
    let kz = (r.height() - 12.0) / (hi - lo) as f32;
    let pad = 4.0;
    let (x0, x1) = (f.art_min[0] - pad, f.art_min[0] + f.art_size[0] + pad);
    let zy = |z: f64| r.max.y - 6.0 - (z.clamp(lo, hi) - lo) as f32 * kz;
    let n = (r.width() - 12.0).max(1.0) as usize;
    let step = 1.0 / ui.ctx().pixels_per_point().max(1.0);
    let cols = (n as f32 / step) as usize;
    for i in 0..cols {
        let x = r.min.x + 6.0 + i as f32 * step;
        let mm = x0 + (x1 - x0) * (i as f64 + 0.5) / cols as f64;
        let line = |a: f64, b: f64, c: Color32| {
            if b > a {
                p.rect_filled(Rect::from_min_max(pos2(x, zy(b)), pos2(x + step + 0.05, zy(a))), 0, c);
            }
        };
        let a = f.pocket(mm, y);
        if let Some(a) = a {
            line(lo, a, FEMALE);
        }
        if let Some(b) = f.plug(mm, y) {
            // what is left between the two below the surface gets filled with glue
            if let Some(a) = a.filter(|a| *a < -0.02) {
                line(a, b.min(0.0), GLUE);
            }
            line(b, hi, MALE);
        }
    }
}
