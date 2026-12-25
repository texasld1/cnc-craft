//! V-CARVE INLAY, THE TEST FIT: both pieces are milled in the computer with their real G-code (the same generator as for the
//! machine, the same simulation as on the simulation page). Then the plug is turned over and put into the pocket: where wood
//! meets wood too early, the inlay does not fit. The pictures and the cross-section of the wizard come from here as well.
use crate::gcode::Job;
use crate::inlaycalc::{self as calc, Art, Set};
use crate::project::Project;
use crate::settings::Settings;
use crate::simcarve::Live;
use crate::texts::Texts;
use eframe::egui::{Color32, ColorImage};
use serde_json::Value;
use std::collections::BTreeSet;
use std::sync::Arc;

/// Milled board: height of the surface (0 = top, negative = deeper) in square cells
#[derive(Clone)]
pub struct Field {
    pub nx: usize,
    pub ny: usize,
    pub x0: f64,
    pub y0: f64,
    pub cell: f64,
    pub h: Vec<f32>,
}
impl Field {
    /// height at a place in mm; None = beside the milled part
    pub fn at(&self, x: f64, y: f64) -> Option<f64> {
        let (i, j) = (((x - self.x0) / self.cell).floor(), ((y - self.y0) / self.cell).floor());
        (i >= 0.0 && j >= 0.0 && (i as usize) < self.nx && (j as usize) < self.ny).then(|| self.h[j as usize * self.nx + i as usize] as f64)
    }
}
/// One bed of the inlay
#[derive(Clone)]
pub struct Piece {
    pub field: Field,
    pub warnings: Vec<String>,
    /// milling time in seconds
    pub time: f64,
    /// cutting moves from above: x0, y0, x1, y1 and which bit of the program
    pub paths: Vec<([f32; 4], u8)>,
    /// bits in the order in which they are used: number in the library, name, milling time (s)
    pub bits: Vec<(u8, String, f64)>,
}
/// Both boards put together
#[derive(Clone)]
pub struct Fit {
    pub set: Set,
    pub art_min: [f64; 2],
    pub art_size: [f64; 2],
    pub at: calc::Layout,
    pub female: Piece,
    pub male: Piece,
    /// how much the boards would push into each other at the worst place (mm), and where (on the female bed)
    pub overlap: f64,
    pub worst: [f64; 2],
    /// how much of the flat floor the end mills clear (0..1): pocket, around the plug; None = no end mill or no floor
    pub cleared: [Option<f64>; 2],
    /// id of a smaller end mill from the library that would clear noticeably more, and how much then
    pub better: Option<(String, [Option<f64>; 2])>,
    /// outlines along which the pieces are cut out (mm on their beds)
    pub cuts: [Option<Vec<[f64; 2]>>; 2],
    /// what the grid of the simulation cannot tell apart (mm)
    pub blur: f64,
}
impl Fit {
    pub fn fits(&self) -> bool {
        self.overlap <= self.blur
    }
    /// it goes in with some pressure: a little contact
    pub fn tight(&self) -> bool {
        !self.fits() && self.overlap <= 0.25
    }
    /// lower side of the turned plug above/below the surface of the female board at a place of the female bed (0 = surface)
    pub fn plug(&self, x: f64, y: f64) -> Option<f64> {
        let (mx, my) = (self.art_min[0] + self.art_size[0] - x + self.at.art[0], y - self.art_min[1] + self.at.art[1]);
        let a = self.at.area;
        // what lies outside the cleared area is cut off, or sawn off by hand (the wizard says so)
        if self.at.rim && (mx < a[0] || my < a[1] || mx > a[2] || my > a[3]) {
            return None;
        }
        if mx < 0.0 || my < 0.0 || mx > self.set.mw || my > self.set.mh {
            return None;
        }
        Some(-self.set.start() - self.male.field.at(mx, my).unwrap_or(0.0))
    }
    pub fn pocket(&self, x: f64, y: f64) -> Option<f64> {
        let s = &self.set;
        (x >= s.fx && y >= s.fy && x <= s.fx + s.fw && y <= s.fy + s.fh).then(|| self.female.field.at(x, y).unwrap_or(0.0))
    }
}

/// Settings with the board of a bed (the preview must not change anything that is stored)
fn with_board(st: &mut Settings, bed: usize, b: [f64; 5]) {
    if let Some(text) = board_text(st, bed, b) {
        st.set(&crate::stockplate::key("mill", bed), text);
    }
}
/// Stored form of the board of a bed: x, y, width, height, thickness. What is already used of it stays when the size does
pub fn board_text(st: &Settings, bed: usize, [x, y, w, h, t]: [f64; 5]) -> Option<String> {
    use crate::stockplate::Plate;
    let old = Plate::load(st, "mill", bed, [w, h])?;
    let mut p = if (old.w - w).abs() < 1e-6 && (old.h - h).abs() < 1e-6 { old } else { old.new_own(w, h)? };
    p.set_pose(&serde_json::json!({ "x": x, "y": y, "thick": t }));
    Some(p.to_text())
}

fn mill(p: &Project, st: &Settings, tx: &Texts, plate: [f64; 5]) -> Result<Piece, String> {
    let job = Job { project: p, settings: st, tx, grbl: None };
    let made = job.make().map_err(|r| r.what(tx))?;
    // all bits, a drag knife too: the numbers of the sections count through the whole library
    let tools = job.tools_now();
    let Some(gcode) = made.gcode else { return Err(made.none) };
    let prog = crate::gcodesim::parse(&gcode, &crate::simtab::options());
    let time = prog.total_time;
    let bits: Vec<Option<Value>> = made.section_tools.iter().map(|t| t.as_ref().and_then(|t| tools.get((t.0 as usize).checked_sub(1)?).cloned())).collect();
    let opts = crate::simcarve::Opts {
        kind: Some("mill".into()),
        tools: bits.iter().map(|t| t.as_ref().and_then(|t| serde_json::from_value(t.clone()).ok())).collect(),
        thickness: plate[4].max(0.5) + 1.0,
        s_max: None,
        beam: None,
        kerf: None,
        // only what is milled: that way small work on a large board gets a fine grid
        stock: None,
    };
    let cp = Arc::new(crate::simmatview::carve_prog(&prog, &Arc::new(gcode), None));
    let n = cp.n;
    let cut: Vec<(usize, [f32; 4])> = (0..n).filter(|&i| prog.z1[i] < 0.0 || prog.z0[i] < 0.0).map(|i| (i, [prog.x0[i], prog.y0[i], prog.x1[i], prog.y1[i]])).collect();
    let mut l = Live::create(cp, &opts).ok_or_else(|| made.none.clone())?;
    let number = |k: usize| made.section_tools.get(k).and_then(|t| t.as_ref()).map_or(k, |t| (t.0 as usize).saturating_sub(1)) as u8;
    let paths = cut.iter().map(|&(i, m)| (m, number(l.cutter_of(i)))).collect();
    let used = bit_times(&prog, |i| number(l.cutter_of(i)), &tools);
    l.run_to(n, 0.0);
    Ok(Piece { field: Field { nx: l.nx, ny: l.ny, x0: l.x0, y0: l.y0, cell: l.cell, h: std::mem::take(&mut l.h) }, warnings: made.warnings, time, paths, bits: used })
}
/// Time of every bit, in the order in which they are used
fn bit_times(g: &crate::gcodesim::Program, of: impl Fn(usize) -> u8, tools: &[Value]) -> Vec<(u8, String, f64)> {
    let mut out: Vec<(u8, String, f64)> = vec![];
    for i in 0..g.x0.len() {
        let k = of(i);
        if out.last().is_none_or(|b| b.0 != k) && !out.iter().any(|b| b.0 == k) {
            out.push((k, tools.get(usize::from(k)).map(|t| crate::libdata::text(t, "name").to_string()).unwrap_or_default(), 0.0));
        }
        if let Some(b) = out.iter_mut().find(|b| b.0 == k) {
            b.2 += f64::from(g.dur[i]);
        }
    }
    out
}

/// Mill and join both pieces. `p` = the project as it is now, `src` = artwork on the bed `female`
pub fn run(p: &Project, st: &Settings, tx: &Texts, set: &Set, female: usize, src: &BTreeSet<usize>, tools: &[Value]) -> Result<Fit, String> {
    let mut p = p.clone();
    let mut st = st.clone();
    let mut seed = 7u64;
    let mut art: Vec<Value> = src.iter().filter_map(|&i| p.beds.get(female)?.get(i)).filter(|s| calc::usable(s)).cloned().collect();
    let art_now = Art::read(&art.iter().collect::<Vec<_>>());
    art = art_now.placed(set).shapes;
    for s in &mut art {
        calc::make_female(s, set, "preview");
        crate::inlaycut::apply(s, set, tools);
    }
    let refs: Vec<&Value> = art.iter().collect();
    let read = Art::read(&refs);
    if read.shapes.is_empty() {
        return Err(tx.t("inlay.selectFirst"));
    }
    let bed = p.beds.get(female).cloned().unwrap_or_default();
    let cut = calc::female_outline(set, &bed, art_now.min, &read);
    let mut set = set.clone();
    set.follow_outline(&read, cut.as_deref());
    let set = &set;
    let is_cut = |s: &Value| calc::tag_of(s).is_some_and(|t| t.1 == "c");
    let mut female_cut: Vec<Value> = bed.into_iter().filter(|s| crate::libdata::id_of(s) == set.f_cut && !set.f_cut.is_empty()).collect();
    for s in &mut female_cut {
        crate::shapes::translate_shape(s, (read.min[0] - art_now.min[0]) * crate::project::MM_TO_PX, (read.min[1] - art_now.min[1]) * crate::project::MM_TO_PX);
    }
    calc::female_cut(&mut female_cut, set, &read, "preview", &mut seed);
    female_cut.retain(is_cut);
    female_cut.iter_mut().for_each(|s| crate::inlaycut::apply(s, set, tools));
    let mut male = calc::make_male(&read, set, tools, "preview", &refs, cut.as_deref(), &[], &mut seed);
    male.iter_mut().for_each(|s| crate::inlaycut::apply(s, set, tools));
    // cutting out is only counted, not milled: the pictures show the pieces that are glued together
    let male_cut: Vec<Value> = male.iter().filter(|s| is_cut(s)).cloned().collect();
    male.retain(|s| !is_cut(s));
    // only the inlay on two beds of its own
    p.set_active(female);
    while p.beds.len() < female + 2 {
        p.add_bed();
    }
    p.set_laser_step(false);
    p.beds[female] = art.clone();
    let (fb, mb) = ([set.fx, set.fy, set.fw, set.fh, set.ft], [0.0, 0.0, set.mw, set.mh, set.mt]);
    with_board(&mut st, female, fb);
    let tools_all = Job { project: &p, settings: &st, tx, grbl: None }.tools_now();
    let whole = |p: &mut Project, st: &Settings, piece: &mut Piece, cut: &[Value]| {
        if cut.is_empty() {
            return;
        }
        p.beds[female].extend(cut.iter().cloned());
        if let Ok(made) = (Job { project: p, settings: st, tx, grbl: None }).make() {
            for w in made.warnings {
                if !piece.warnings.contains(&w) {
                    piece.warnings.push(w);
                }
            }
            if let Some(g) = made.gcode {
                let prog = crate::gcodesim::parse(&g, &crate::simtab::options());
                piece.time = prog.total_time;
                let sect = crate::simcarve::tool_sections(g.split('\n').map(|x| x.strip_suffix('\r').unwrap_or(x)));
                let number = |i: usize| {
                    let k = sect.get(prog.line[i] as usize).map_or(0, |s| (*s).max(0) as usize);
                    made.section_tools.get(k.min(made.section_tools.len().saturating_sub(1))).and_then(|t| t.as_ref()).map_or(k, |t| (t.0 as usize).saturating_sub(1)) as u8
                };
                piece.bits = bit_times(&prog, number, &tools_all);
            }
        }
    };
    let mut f = mill(&p, &st, tx, fb)?;
    whole(&mut p, &st, &mut f, &female_cut);
    with_board(&mut st, female, mb);
    p.beds[female] = male.clone();
    let mut m = mill(&p, &st, tx, mb)?;
    whole(&mut p, &st, &mut m, &male_cut);
    let at = calc::layout(set, read.size);
    let cuts = [cut.clone().filter(|_| !female_cut.is_empty()), (!male_cut.is_empty()).then(|| calc::male_outline(set, &read, &at, cut.as_deref()))];
    let mut fit = Fit {
        set: set.clone(), art_min: read.min, art_size: read.size, at, cuts, female: f, male: m, overlap: 0.0, worst: read.min,
        blur: 0.05, cleared: [None; 2], better: None,
    };
    measure(&mut fit);
    coverage(&mut fit, &read, tools);
    Ok(fit)
}
/// How much the end mills clear, and whether a smaller one from the library would clear noticeably more
fn coverage(f: &mut Fit, art: &Art, tools: &[Value]) {
    let (s, at) = (&f.set, f.at);
    // the area around the plug seen from the artwork: turning it over changes nothing about the sizes
    let a = [art.min[0] + art.size[0] + at.art[0] - at.area[2], at.area[1] - at.art[1] + art.min[1], art.min[0] + art.size[0] + at.art[0] - at.area[0], at.area[3] - at.art[1] + art.min[1]];
    let flat = |v: &str, depth, start| calc::tool(tools, v).map(|t| calc::flat_from(t, depth, start));
    let sides = [(s.clear_tool.as_str(), s.clear_tool2.as_str(), None, flat(&s.v_tool, s.depth, 0.0)), (s.male_clear(), s.male_clear2(), Some(a), flat(s.male_v(), s.total(), s.start()))];
    let d = |t: &Value| crate::libdata::num(t, "diameter");
    // the smallest end mill in use decides; candidates: everything in the library that is smaller, at most six sizes
    let now = sides.map(|(a, b, ..)| calc::smaller(tools, a).find(|t| crate::libdata::id_of(t) == b).or(calc::tool(tools, a)).filter(|t| calc::is_flat(t)).map(d));
    let mut more: Vec<&Value> = tools.iter().filter(|t| calc::is_flat(t) && d(t) >= 1.0 && now.iter().flatten().any(|n| d(t) < n - 0.05)).collect();
    more.sort_by(|a, b| d(b).total_cmp(&d(a)));
    more.dedup_by(|a, b| (d(a) - d(b)).abs() < 0.05);
    more.truncate(6);
    let mut table: [Option<Vec<f64>>; 2] = [None, None];
    for (k, (_, _, area, from)) in sides.iter().enumerate() {
        if let (Some(n), Some(from)) = (now[k], from) {
            let bits: Vec<f64> = std::iter::once(n).chain(more.iter().map(|t| d(t).min(n))).collect();
            table[k] = calc::cleared(&art.loops, *area, *from, &bits);
        }
    }
    f.cleared = [0, 1].map(|k| table[k].as_ref().map(|t| t[0]));
    let gain = |i: usize| (0..2).filter_map(|k| table[k].as_ref().map(|t| t[i] - t[0])).fold(0.0, f64::max);
    let best = (1..=more.len()).map(gain).fold(0.0, f64::max);
    // the largest bit that comes close to the best
    if best >= 0.03 {
        if let Some(i) = (1..=more.len()).find(|&i| gain(i) >= best - 0.01) {
            f.better = Some((crate::libdata::id_of(more[i - 1]).to_string(), [0, 1].map(|k| table[k].as_ref().map(|t| t[i]))));
        }
    }
}
/// sideways difference that wood takes and the grid cannot tell apart (mm). The rings of the V-bit leave about 0.1 mm in the
/// very tip of a sharp corner
const SIDE: f64 = 0.16;
/// How far the two boards overlap at a place (mm), when moving by `side` mm in any direction does not help
fn overlap_at(f: &Fit, x: f64, y: f64, side: f64, least: f64) -> f64 {
    let (Some(a), Some(b)) = (f.pocket(x, y), f.plug(x, y)) else { return 0.0 };
    let mut o = a - b;
    if o <= least {
        return o;
    }
    let q = side * std::f64::consts::FRAC_1_SQRT_2;
    for (dx, dy) in [(-side, 0.0), (side, 0.0), (0.0, -side), (0.0, side), (-q, -q), (q, -q), (-q, q), (q, q)] {
        if let (Some(c), Some(d)) = (f.pocket(x + dx, y + dy), f.plug(x + dx, y + dy)) {
            o = o.min(c - b).min(a - d);
        }
    }
    o
}
/// places in and around the artwork, `step` mm apart
fn places(f: &Fit, step: f64) -> impl Iterator<Item = [f64; 2]> + use<> {
    let reach = f.set.margins().iter().fold(0.0f64, |a, b| a.max(*b)) + 2.0;
    let (nx, ny) = (((f.art_size[0] + 2.0 * reach) / step) as usize, ((f.art_size[1] + 2.0 * reach) / step) as usize);
    let (x0, y0) = (f.art_min[0] - reach, f.art_min[1] - reach);
    (0..ny).flat_map(move |j| (0..nx).map(move |i| [x0 + i as f64 * step, y0 + j as f64 * step]))
}
/// Look for the worst place where wood meets wood
fn measure(f: &mut Fit) {
    let cell = f.female.field.cell.max(f.male.field.cell);
    for [x, y] in places(f, cell.max(0.08)) {
        let o = overlap_at(f, x, y, cell.max(SIDE), f.overlap);
        if o > f.overlap {
            f.overlap = o;
            f.worst = [x, y];
        }
    }
}

// ------------------------------------------------------------------ pictures

pub const FEMALE: Color32 = Color32::from_rgb(0xe3, 0xc9, 0x9b);
pub const MALE: Color32 = Color32::from_rgb(0xa8, 0x66, 0x3c);
pub const GLUE: Color32 = Color32::from_rgb(0x5f, 0xb0, 0xc4);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Show {
    Female,
    Male,
    Joined,
}
/// Picture from above, light from the upper left; `box_` = area in mm (x0, y0, x1, y1)
pub fn picture(f: &Fit, show: Show, box_: [f64; 4], width: usize, paths: bool) -> ColorImage {
    let w = width.max(8);
    let k = (box_[2] - box_[0]).max(1.0) / w as f64;
    let h = (((box_[3] - box_[1]) / k) as usize).clamp(8, 4 * w);
    let z = |x: f64, y: f64| -> Option<f64> {
        match show {
            Show::Female | Show::Joined => f.pocket(x, y),
            Show::Male => (x >= 0.0 && y >= 0.0 && x <= f.set.mw && y <= f.set.mh).then(|| f.male.field.at(x, y).unwrap_or(0.0)),
        }
    };
    let scale = |c: Color32, s: f64| {
        let q = |v: u8| (v as f64 * s).clamp(0.0, 255.0) as u8;
        Color32::from_rgb(q(c.r()), q(c.g()), q(c.b()))
    };
    let mut px = Vec::with_capacity(w * h);
    for j in 0..h {
        for i in 0..w {
            let (x, y) = (box_[0] + (i as f64 + 0.5) * k, box_[3] - (j as f64 + 0.5) * k);
            let Some(z0) = z(x, y) else {
                px.push(Color32::TRANSPARENT);
                continue;
            };
            // a hint of wood grain along X, so that the two boards can be told apart without colour
            let grain = |s: f64| 1.0 + 0.025 * ((y * s + (x * 0.05).sin() * 1.3).sin() + 0.6 * (y * s * 2.7 + x * 0.03).sin());
            px.push(match show {
                Show::Joined => match f.plug(x, y) {
                    // planed flush: what the plug fills is dark wood, a rest of the pocket would be a gap
                    Some(p) if z0 < -0.02 && p <= 0.0 => scale(MALE, grain(3.1)),
                    _ if z0 < -0.35 => scale(FEMALE, 0.35),
                    _ => scale(FEMALE, grain(2.2)),
                },
                _ => {
                    let base = if show == Show::Male { MALE } else { FEMALE };
                    let d = k.max(0.08);
                    let (a, b) = (z(x + d, y).unwrap_or(z0), z(x, y + d).unwrap_or(z0));
                    let slope = ((z0 - b) - (z0 - a)) / d;
                    let deep = (-z0 / f.set.depth.max(f.set.total()).max(0.1)).clamp(0.0, 1.0);
                    scale(base, grain(if show == Show::Male { 3.1 } else { 2.2 }) * (1.0 - 0.28 * deep) * (1.0 + 0.22 * slope.clamp(-2.0, 2.0)))
                }
            });
        }
    }
    if paths {
        for (l, bit) in if show == Show::Male { &f.male.paths } else { &f.female.paths } {
            let a = [(l[0] as f64 - box_[0]) / k, (box_[3] - l[1] as f64) / k];
            let b = [(l[2] as f64 - box_[0]) / k, (box_[3] - l[3] as f64) / k];
            let n = (b[0] - a[0]).abs().max((b[1] - a[1]).abs()).ceil().clamp(1.0, 4000.0);
            for i in 0..=n as usize {
                let t = i as f64 / n;
                let (x, y) = (a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t);
                if x >= 0.0 && y >= 0.0 && (x as usize) < w && (y as usize) < h {
                    px[y as usize * w + x as usize] = crate::rpanel::tool_color(*bit as usize);
                }
            }
        }
    }
    ColorImage::new([w, h], px)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit::Editor;
    use serde_json::json;
    use std::collections::HashMap;

    fn tools() -> Vec<Value> {
        let t = |id: &str, ty: &str, d: f64, angle: f64, tip: f64| json!({ "id": id, "name": format!("Bit {id}"), "type": ty, "diameter": d, "angle": angle, "tipDia": tip, "cornerR": 0, "flutes": 2, "fluteLen": 20,
            "shankDia": 6, "length": 50, "feedrate": 1000, "plungeFeed": 300, "rpm": 18000, "stepZ": 2, "helix": "up", "material": "carbide" });
        vec![t("em", "endmill", 6.35, 0.0, 0.0), t("em3", "endmill", 3.0, 0.0, 0.0), t("v60", "vbit", 12.7, 60.0, 0.0), t("v90", "vbit", 12.7, 90.0, 0.0), t("v30", "vbit", 6.0, 30.0, 0.2), t("vt", "vbit", 12.0, 60.0, 0.5), t("tb", "taper", 6.0, 5.0, 1.0)]
    }
    fn settings() -> Settings {
        Settings::from_map(HashMap::from([("cnc_craft_tool_library".to_string(), json!(tools()).to_string()), ("cnc_craft_active_tool_id".to_string(), "em".to_string())]))
    }
    fn poly(seed: &mut u64, pts: &[[f64; 2]]) -> Value {
        crate::edit::line_shape(seed, &pts.iter().map(|p| [p[0] * 2.0, p[1] * 2.0]).collect::<Vec<_>>(), true).unwrap()
    }
    /// a star with sharp points, a letter O (ring), an L with a notch: nothing symmetric, so a wrong mirror is noticed
    fn artwork() -> Vec<Value> {
        let mut s = 5u64;
        let star: Vec<[f64; 2]> = (0..10).map(|i| (i, if i % 2 == 0 { 16.0 } else { 7.0 })).map(|(i, r)| [45.0 + r * (i as f64 * 0.6283 + 0.2).cos(), 50.0 + r * (i as f64 * 0.6283 + 0.2).sin()]).collect();
        vec![
            poly(&mut s, &star),
            crate::edit::circle(&mut s, 170.0, 100.0, 34.0),
            crate::edit::circle(&mut s, 170.0, 100.0, 18.0),
            poly(&mut s, &[[30.0, 72.0], [80.0, 72.0], [80.0, 77.0], [45.0, 77.0], [45.0, 90.0], [30.0, 90.0]]),
        ]
    }
    fn set() -> Set {
        Set { fw: 150.0, fh: 120.0, mw: 120.0, mh: 100.0, margin: 12.0, clear_tool: "em".into(), v_tool: "v60".into(), ..Set::default() }
    }
    fn project(shapes: Vec<Value>) -> Project {
        let mut p = Project::empty();
        *p.shapes_mut() = shapes;
        p
    }
    fn fit(set: &Set) -> Fit {
        let p = project(artwork());
        run(&p, &settings(), &Texts::new("en"), set, 0, &(0..4).collect(), &tools()).unwrap_or_else(|e| panic!("{e}"))
    }

    #[test]
    fn the_plug_fits_into_the_pocket() {
        let s = set();
        let all = [
            s.clone(),
            Set { area: "all".into(), place: "bl".into(), ..s.clone() },
            Set { v_tool: "v90".into(), depth: 2.0, gap: 0.4, clear: 0.8, clear_tool: "em3".into(), ..s.clone() },
            Set { v_tool: "v30".into(), clear_tool: "em3".into(), ..s.clone() },
            // the V-bit alone, and a bit with a flat tip
            Set { clear_tool: "".into(), depth: 2.5, clear: 0.8, cutout: false, ..s.clone() },
            Set { v_tool: "vt".into(), clear_tool: "em3".into(), ..s.clone() },
            Set { area: "custom".into(), sides: [10.0, 20.0, 12.0, 9.0], place: "tr".into(), clear_tool: "em3".into(), ..s.clone() },
        ];
        // two strokes that meet in a sharp inner corner, like the arms of a K
        let mut seed = 77u64;
        let vee = poly(&mut seed, &[[20.0, 20.0], [26.0, 20.0], [34.0, 36.0], [42.0, 20.0], [48.0, 20.0], [37.0, 42.0], [31.0, 42.0]]);
        let f = run(&project(vec![vee]), &settings(), &Texts::new("en"), &Set { mw: 80.0, mh: 60.0, ..s.clone() }, 0, &BTreeSet::from([0]), &tools()).unwrap();
        assert!(f.fits(), "overlap {:.3} at {:?}", f.overlap, f.worst);
        std::thread::scope(|sc| {
            for s in &all {
                sc.spawn(move || {
                    let f = fit(s);
                    // along the walls it is as exact as the grid; only next to a sharp corner more is allowed
                    let corners: Vec<[f64; 2]> = Art::read(&artwork().iter().collect::<Vec<_>>()).loops.into_iter().filter(|l| l.len() < 20).flatten().collect();
                    let far = |p: &[f64; 2]| corners.iter().all(|c| (c[0] - p[0]).hypot(c[1] - p[1]) > s.depth * 1.5);
                    let wall = places(&f, 0.08).filter(far).map(|p| (overlap_at(&f, p[0], p[1], 0.09, 0.0), p)).fold((0.0, [0.0; 2]), |a, b| if b.0 > a.0 { b } else { a });
                    println!("cells {:.3} {:.3}, overlap {:.3}, walls {wall:.3?}", f.female.field.cell, f.male.field.cell, f.overlap);
                    assert!(wall.0 < 0.05, "{wall:?}");
                    // with a flat tip too: both pieces make room for each other in sharp corners
                    assert!(f.fits(), "overlap {:.3} mm at {:?} (blur {:.3}) with {s:?}", f.overlap, f.worst, f.blur);
                    // it goes in as deep as promised: glue gap under the star, clearance between the boards
                    let (x, y) = (45.0, 50.0);
                    let (floor, plug) = (f.pocket(x, y).unwrap(), f.plug(x, y).unwrap());
                    // (a pointed bit alone clears with a stepover of 0.4 · tan: ridges of half of that / tan = 0.2 mm)
                    let ridge = if s.clear_tool.is_empty() { 0.2 } else { 0.0 };
                    assert!((floor + s.depth).abs() < 0.02 + ridge && (plug - floor - s.gap).abs() < 0.03 + ridge, "{floor} {plug}");
                    // the hole of the ring and the area beside the star are cleared to the full depth
                    for (x, y) in [(85.0, 50.0), (65.0, 60.0)] {
                        assert!((f.plug(x, y).unwrap() - s.clear).abs() < 0.03 + ridge, "{:?} at {x} {y}", f.plug(x, y));
                    }
                });
            }
        });
    }

    /// allowance, both ways and own values: the pieces still fit, the values are in the program, both ways take longer
    #[test]
    fn cut_parameters_of_the_wizard() {
        let base = Set { clear_tool: "em3".into(), ..set() };
        let mut own = Set { clear_dir: "both".into(), cut_dir: "both".into(), allow: 0.3, v_feed: 444.0, ..base.clone() };
        crate::inlaycut::set_one(crate::inlaycut::own_mut(&mut own, "c1", "em3"), 1, 555.0);
        let last = Set { back_last: true, ..own.clone() };
        let (a, b, c) = std::thread::scope(|s| {
            let l = [&base, &own, &last].map(|x| s.spawn(move || fit(x)));
            let mut l = l.into_iter().map(|h| h.join().unwrap());
            (l.next().unwrap(), l.next().unwrap(), l.next().unwrap())
        });
        for f in [&a, &b, &c] {
            assert!(f.fits(), "overlap {:.3} (blur {:.3})", f.overlap, f.blur);
            let t: f64 = f.female.bits.iter().map(|x| x.2).sum();
            assert!(f.female.bits.len() == 2 && (t - f.female.time).abs() < 1.0, "{:?} {}", f.female.bits, f.female.time);
        }
        assert!(b.female.time > a.female.time && c.female.time > a.female.time && c.female.time < b.female.time, "{} {} {}", a.female.time, b.female.time, c.female.time);
        // in the project: own feed of the clearing bit and of the last pass; a cut switched off and its name stay when made again
        let mut p = project(artwork());
        let mut ed = Editor::new(3);
        calc::build(&mut ed, &mut p, &own, &(0..4).collect(), None, &tools()).unwrap();
        let g = |p: &Project, st: &Settings| Job { project: p, settings: st, tx: &Texts::new("en"), grbl: None }.make().ok().unwrap();
        p.set_active(0);
        let made = g(&p, &settings());
        let code = made.gcode.unwrap();
        assert!(code.contains("F555") && code.contains("F444"), "{:?}", made.warnings);
        p.set_active(1);
        let list = crate::pathlist::build(&p, &settings(), &Texts::new("en"));
        let row = list.rows.iter().find(|r| r.part == "clear1").unwrap_or_else(|| panic!("{:?}", list.rows.iter().map(|r| &r.name).collect::<Vec<_>>()));
        crate::pathlist::set_on(p.shapes_mut(), &row.ids, &row.part, false);
        crate::pathlist::rename(p.shapes_mut(), &row.ids, &row.part, "Tree");
        p.set_active(0);
        let l = calc::links(&p, &tools()).remove(0);
        let src = calc::numbers(&p, 0, &l.id, "f");
        calc::build(&mut ed, &mut p, &own, &src, Some(&l), &tools()).unwrap();
        assert!(p.beds[1].iter().filter(|x| calc::tag_of(x).unwrap().1 == "m").all(|x| x["pathOff"] == json!(["clear1"]) && x["pathName"] == "Tree"));
        p.set_active(1);
        let made = g(&p, &settings());
        assert!(!made.gcode.as_deref().unwrap().contains("[Clear 1]") && made.warnings.iter().any(|w| w.contains("Tree [Clear 1]")), "{:?}", made.warnings);
        // the clearing bit is a radius bit now: said before the start, and the simulation carves with exactly this bit
        let mut t = tools();
        (t[1]["type"], t[1]["cornerR"]) = (json!("ball"), json!(1.5));
        let mut st = settings();
        st.set("cnc_craft_tool_library", json!(t).to_string());
        p.set_active(0);
        let made = g(&p, &st);
        assert!(made.warnings.iter().any(|w| w.contains("does not cut flat")), "{:?}", made.warnings);
        assert_eq!(calc::links(&p, &t)[0].state, calc::State::Bit);
        let code = made.gcode.unwrap();
        let lines: Vec<&str> = code.lines().collect();
        // the library was changed after the job was made, and two bits have the same name
        let mut twin = tools();
        twin.iter_mut().for_each(|x| (x["name"], x["angle"]) = (json!("Bit"), json!(90)));
        let bits = crate::simmatview::carve_tools(&lines, &twin, Some(0), &[]);
        // (no flat clearing bit: the V-bit does it alone)
        assert_eq!(bits.iter().flatten().map(|b| (b["id"].as_str().unwrap(), b["angle"].as_f64())).collect::<Vec<_>>(), [("v60", Some(60.0))]);
    }

    /// a drag knife in front of the bits must not move their numbers: the V-bit stays the V-bit in the pictures and in the fit
    #[test]
    fn a_drag_knife_in_the_library_changes_nothing() {
        let mut t = tools();
        t.insert(0, json!({ "id": "kn", "name": "Knife", "type": "dragknife", "diameter": 1, "knifeOff": 0.25, "feedrate": 1000 }));
        let mut st = settings();
        st.set("cnc_craft_tool_library", json!(t).to_string());
        let s = Set { clear_tool2: "em3".into(), ..set() };
        let (a, b) = std::thread::scope(|x| {
            let a = x.spawn(|| fit(&s));
            let b = run(&project(artwork()), &st, &Texts::new("en"), &s, 0, &(0..4).collect(), &t).unwrap_or_else(|e| panic!("{e}"));
            (a.join().unwrap(), b)
        });
        for (x, y) in [(&a.female, &b.female), (&a.male, &b.male)] {
            let names = |p: &Piece| p.bits.iter().map(|b| b.1.clone()).collect::<Vec<_>>();
            assert_eq!(names(x), names(y));
            assert!(names(y).contains(&"Bit v60".to_string()) && x.field.h == y.field.h);
        }
        // the clearing bit goes past the edge of the board on purpose
        assert!(!b.male.warnings.iter().any(|w| w.contains("beyond the material")), "{:?}", b.male.warnings);
        assert!(b.fits() && a.overlap == b.overlap);
    }

    #[test]
    fn without_clearing_the_plug_would_not_go_in() {
        // the check itself: a plug that was not cleared around, or that lies 0.3 mm beside its place, is noticed
        let s = set();
        let good = fit(&s);
        let score = |f: &mut Fit| {
            f.overlap = 0.0;
            measure(f);
            f.overlap
        };
        let mut f = good.clone();
        for h in &mut f.male.field.h {
            if *h < -(s.start() as f32) {
                *h = 0.0;
            }
        }
        assert!(score(&mut f) > 2.0);
        let mut f = good.clone();
        f.male.field.x0 += 0.3;
        assert!(score(&mut f) > 0.2, "{}", f.overlap);
        // another depth of the pocket than the plug was made for
        let mut f = good;
        for h in &mut f.female.field.h {
            *h = h.max(-3.0);
        }
        assert!(score(&mut f) > 0.2, "{}", f.overlap);
    }

    #[test]
    fn numbers_of_the_example_in_inches() {
        let i = 25.4;
        let s = Set { depth: 0.15 * i, gap: 0.02 * i, clear: 0.04 * i, mt: 0.5 * i, margin: 0.5 * i, ..Set::default() };
        let near = |a: f64, b: f64| assert!((a / i - b).abs() < 1e-9, "{} {b}", a / i);
        near(s.start(), 0.13);
        near(s.total(), 0.17);
        near(s.backing(), 0.33);
        let n = s.suggested([6.25 * i, 4.0 * i]);
        near(n[0], 7.25);
        near(n[1], 5.0);
        // a bigger board never scales the artwork
        let l = calc::layout(&Set { mw: 8.0 * i, mh: 6.0 * i, ..s }, [6.25 * i, 4.0 * i]);
        near(l.art[0], 0.875);
        near(l.area[2] - l.area[0], 7.25);
        assert!(l.rim);
    }

    #[test]
    fn warnings_name_the_problem() {
        let t = tools();
        let art = artwork();
        let a = Art::read(&art.iter().collect::<Vec<_>>());
        assert_eq!((a.shapes.len(), a.islands(), a.crossings.len()), (4, 1, 0));
        let bed = [300.0, 300.0];
        let has = |s: &Set, key: &str| calc::check_female(s, &a, &t, bed).iter().chain(&calc::check_male(s, &a, &t, bed)).any(|n| n.key == key);
        let s = set();
        let all: Vec<_> = calc::check_female(&s, &a, &t, bed).into_iter().chain(calc::check_male(&s, &a, &t, bed)).collect();
        assert!(all.is_empty(), "{all:?}");
        for (bad, key) in [
            (Set { ft: 3.0, ..s.clone() }, "inlay.e.thickF"),
            (Set { fw: 60.0, ..s.clone() }, "inlay.e.sizeF"),
            (Set { gap: 4.0, ..s.clone() }, "inlay.e.gap"),
            (Set { mt: 4.0, ..s.clone() }, "inlay.e.thickM"),
            (Set { mt: 6.0, ..s.clone() }, "inlay.e.backing"),
            (Set { mw: 80.0, ..s.clone() }, "inlay.e.sizeM"),
            (Set { margin: 3.0, ..s.clone() }, "inlay.e.margin"),
            (Set { v_tool: "em".into(), ..s.clone() }, "inlay.e.noV"),
            (Set { v_tool: "tb".into(), ..s.clone() }, "inlay.e.taper"),
            (Set { v_tool: "v90".into(), depth: 7.0, ..s.clone() }, "inlay.e.vShort"),
            (Set { same_v: false, m_v_tool: "v90".into(), ..s.clone() }, "inlay.e.vDiffer"),
            (Set { clear_tool: "v60".into(), ..s.clone() }, "inlay.e.notFlat"),
            (Set { cutout: false, ..s.clone() }, "inlay.e.rim"),
        ] {
            assert!(has(&bad, key), "{key}");
            // a click on it leads to the place where it can be put right
            let (f, m) = (calc::check_female(&bad, &a, &t, bed), calc::check_male(&bad, &a, &t, bed));
            for (n, male) in f.iter().map(|n| (n, false)).chain(m.iter().map(|n| (n, true))) {
                assert!(calc::place_of(n, &bad, male).is_some(), "{}", n.key);
            }
        }
        // two shapes across each other, one on top of its twin, an open line, a hair-thin strip
        let mut q = 9u64;
        let cross = [poly(&mut q, &[[0.0, 0.0], [20.0, 0.0], [20.0, 20.0], [0.0, 20.0]]), poly(&mut q, &[[10.0, 10.0], [30.0, 10.0], [30.0, 30.0], [10.0, 30.0]])];
        assert_eq!(Art::read(&cross.iter().collect::<Vec<_>>()).crossings.len(), 2);
        assert_eq!(Art::read(&[&cross[0], &cross[0]]).crossings.len(), 1);
        let line = crate::edit::line_shape(&mut q, &[[0.0, 0.0], [10.0, 0.0], [10.0, 9.0]], false).unwrap();
        let strip = poly(&mut q, &[[0.0, 0.0], [40.0, 0.0], [40.0, 0.5], [0.0, 0.5]]);
        let a = Art::read(&[&line, &strip]);
        assert_eq!((a.open, calc::thin_parts(&a, &t[2], 0.5, 0.3)), (1, 1));
    }

    /// bent shapes ("Bend" window) carry their straight original: it must not get into the mirrored plug
    #[test]
    fn bent_artwork_fits_and_bending_the_pocket_marks_the_plug() {
        use crate::warp;
        let t = tools();
        let bend = |l: &mut Vec<Value>, arch: f64| {
            let mut sel = (0..l.len()).collect();
            let (init, mut f) = warp::from_selection(l, &sel, &Default::default()).unwrap();
            (f.o.kind, f.o.arch) = ("arch".into(), arch);
            let d = warp::run(&init, &f, &|_| unreachable!()).ok().unwrap();
            warp::apply(l, &mut sel, &mut 9, &init, &f, &d);
        };
        let mut p = project(artwork());
        bend(p.shapes_mut(), 30.0);
        assert!(p.beds[0].iter().any(|x| x["warp"].is_object()));
        let f = run(&p, &settings(), &Texts::new("en"), &set(), 0, &(0..4).collect(), &t).unwrap();
        assert!(f.fits(), "overlap {:.3} at {:?}", f.overlap, f.worst);
        calc::build(&mut Editor::new(3), &mut p, &set(), &(0..4).collect(), None, &t).unwrap();
        assert!(p.beds[1].iter().all(|x| x.get("warp").is_none()));
        assert_eq!(calc::links(&p, &t)[0].state, calc::State::Ok);
        bend(p.shapes_mut(), 60.0);
        assert!(p.beds[0].iter().all(|x| calc::tag_of(x).is_some()));
        assert_eq!(calc::links(&p, &t)[0].state, calc::State::Stale);
    }

    /// C-shapes: around the plug lies a hollow whose mouth is too narrow for the end mill. It has to go in from above; before,
    /// a block of wood stayed standing there
    #[test]
    fn no_wood_stays_in_the_hollows_of_the_plug() {
        let c_shape = |cx: f64, cy: f64, r: f64, mouth: f64| {
            let g = (mouth / 2.0 / r).asin();
            let n = 40;
            let at = |r: f64, a: f64| [cx + r * a.cos(), cy + r * a.sin()];
            let a = |i: usize, g: f64| g + (std::f64::consts::TAU - 2.0 * g) * i as f64 / n as f64;
            let go = (mouth / 2.0 / (r + 4.0)).asin();
            (0..=n).map(|i| at(r, a(i, g))).chain((0..=n).rev().map(|i| at(r + 4.0, a(i, go)))).collect::<Vec<_>>()
        };
        let t = {
            let mut t = tools();
            let mut e = t[1].clone();
            (e["id"], e["diameter"]) = (json!("em8"), json!(3.175));
            t.push(e);
            t
        };
        let st = Settings::from_map(HashMap::from([("cnc_craft_tool_library".to_string(), json!(t).to_string()), ("cnc_craft_active_tool_id".to_string(), "em".to_string())]));
        let radii = [2.0, 2.6, 3.4, 4.5, 6.0, 9.0];
        std::thread::scope(|sc| {
            for (mouth, a, b) in [(0.6, "em", ""), (3.0, "em", ""), (0.6, "em8", ""), (3.0, "em8", ""), (0.6, "em", "em8"), (3.0, "em", "em8")] {
                let (t, st) = (&t, &st);
                sc.spawn(move || {
                    let mut seed = 3u64;
                    let mut x = 10.0;
                    let art: Vec<Value> = radii
                        .iter()
                        .map(|&r| {
                            x += r + 6.0;
                            let s = poly(&mut seed, &c_shape(x, 30.0, r, mouth));
                            x += r + 6.0;
                            s
                        })
                        .collect();
                    let s = Set { fw: 200.0, fh: 60.0, mw: 200.0, mh: 70.0, clear_tool: a.into(), clear_tool2: b.into(), ..set() };
                    let f = run(&project(art), st, &Texts::new("en"), &s, 0, &(0..radii.len()).collect(), t).unwrap();
                    assert!(f.fits(), "mouth {mouth} {a} {b}: overlap {:.3} at {:?}", f.overlap, f.worst);
                    // the middle of every hollow lies at the full depth
                    let mut x = 10.0;
                    for r in radii {
                        x += r + 6.0;
                        let d = f.plug(x, 30.0).unwrap();
                        assert!((d - s.clear).abs() < 0.1, "mouth {mouth} {a} {b}, r {r}: {d}");
                        x += r + 6.0;
                    }
                    // all bits of the program really come
                    let bits: BTreeSet<u8> = f.male.paths.iter().map(|p| p.1).collect();
                    assert_eq!(bits.len(), if b.is_empty() { 2 } else { 3 }, "{:?}", f.male.warnings);
                });
            }
        });
    }

    /// Narrow strokes, thin points and sharp corners between branches: with a flat tip neither piece can be cut free there
    #[test]
    fn a_flat_tip_makes_room_in_thin_places() {
        let mut seed = 8u64;
        let mut art = vec![];
        for (i, w) in [0.6, 1.0, 1.4, 2.0, 3.0].iter().enumerate() {
            // a pointed leaf, and a V of two branches
            let (x, y) = (20.0 + 20.0 * i as f64, 20.0);
            art.push(poly(&mut seed, &[[x, y], [x + w / 2.0, y + 10.0], [x, y + 24.0], [x - w / 2.0, y + 10.0]]));
            art.push(poly(&mut seed, &[[x, y + 34.0], [x + 6.0, y + 60.0], [x + 6.0 - w, y + 60.0], [x, y + 41.0], [x - 6.0 + w, y + 60.0], [x - 6.0, y + 60.0]]));
        }
        let mut t = tools();
        t.iter_mut().filter(|x| x["type"] == "vbit").for_each(|x| x["tipDia"] = json!(0.9144));
        let st = Settings::from_map(HashMap::from([("cnc_craft_tool_library".to_string(), json!(t).to_string()), ("cnc_craft_active_tool_id".to_string(), "em".to_string())]));
        let s = Set { fw: 130.0, fh: 100.0, mw: 150.0, mh: 100.0, depth: 2.032, ..set() };
        let f = run(&project(art), &st, &Texts::new("en"), &s, 0, &(0..10).collect(), &t).unwrap();
        assert!(f.fits(), "overlap {:.3} at {:?}", f.overlap, f.worst);
    }

    #[test]
    fn a_second_end_mill_clears_what_the_first_one_cannot() {
        let t = tools();
        let go = |a: &str, b: &str| run(&project(artwork()), &settings(), &Texts::new("en"), &Set { clear_tool: a.into(), clear_tool2: b.into(), ..set() }, 0, &(0..4).collect(), &t).unwrap();
        let (big, both, small) = (go("em", ""), go("em", "em3"), go("em3", ""));
        for f in [&big, &both, &small] {
            assert!(f.fits(), "{:.3} at {:?}", f.overlap, f.worst);
        }
        let c = |f: &Fit| f.cleared.map(|v| v.unwrap());
        assert!(c(&both)[0] > c(&big)[0] + 0.05, "{:?} {:?}", c(&big), c(&both));
        assert_eq!(c(&both), c(&small));
        assert_eq!(big.better.as_ref().map(|b| b.0.as_str()), Some("em3"));
        assert!(both.better.is_none());
        // the number is what the simulation shows: cells of the floor that the end mill has cut
        let f = &big;
        let v = calc::flat_from(&t[2], f.set.depth, 0.0);
        assert!((v - f.set.depth * 30f64.to_radians().tan()).abs() < 1e-9);
        // the small one only follows the large one: shorter than alone
        let len = |f: &Fit, bit: u8| f.male.paths.iter().filter(|p| p.1 == bit).map(|p| ((p.0[2] - p.0[0]) as f64).hypot((p.0[3] - p.0[1]) as f64)).sum::<f64>();
        assert!(len(&small, 1) > 1.0 && len(&both, 1) < 0.6 * len(&small, 1), "{} {}", len(&both, 1), len(&small, 1));
        // a second bit that is not smaller is left out
        let f = go("em3", "em");
        assert!(f.fits() && f.male.paths.iter().map(|p| p.1).collect::<BTreeSet<_>>().len() == 2);
        assert!(calc::check_female(&Set { clear_tool: "em3".into(), clear_tool2: "em".into(), ..set() }, &Art::read(&artwork().iter().collect::<Vec<_>>()), &t, [600.0, 600.0]).iter().any(|n| n.key == "inlay.e.second"));
    }

    #[test]
    fn another_end_mill_for_the_pocket_makes_the_plug_old() {
        let t = tools();
        let mut p = project(artwork());
        let mut ed = Editor::new(3);
        calc::build(&mut ed, &mut p, &set(), &(0..4).collect(), None, &t).unwrap();
        let state = |p: &Project| calc::links(p, &t)[0].state;
        assert_eq!(state(&p), calc::State::Ok);
        p.beds[0].iter_mut().for_each(|s| s["vClearToolId"] = json!("em3"));
        assert_eq!(state(&p), calc::State::Stale);
        // making both again brings the plug along, with its outline
        let l = calc::links(&p, &t).remove(0);
        let s = calc::taken_over(&p, &l, &t);
        assert!(s.same_clear);
        let src = calc::numbers(&p, 0, &l.id, "f");
        calc::build(&mut ed, &mut p, &s, &src, Some(&l), &t).unwrap();
        assert_eq!(state(&p), calc::State::Ok);
        assert!(p.beds[1].iter().all(|s| s["vClearToolId"] == "em3" || s["inlay"]["part"] == "c" && s["toolId"] == "em3"));
        // only the plugs, not the outline around them: they can no longer be cleared together
        p.beds[1].iter_mut().filter(|s| s["inlay"]["part"] == "m").for_each(|s| s["vClearToolId"] = json!("em"));
        assert_eq!(state(&p), calc::State::Edited);
        // another bit for the whole plug on purpose stays when both are made again
        p.beds[1].iter_mut().filter(|s| s["inlay"]["part"] != "c").for_each(|s| s["vClearToolId"] = json!("em"));
        assert_eq!(state(&p), calc::State::Stale);
        let l = calc::links(&p, &t).remove(0);
        let s = calc::taken_over(&p, &l, &t);
        assert_eq!((s.same_clear, s.clear_tool.as_str(), s.male_clear()), (false, "em3", "em"));
        let src = calc::numbers(&p, 0, &l.id, "f");
        calc::build(&mut ed, &mut p, &s, &src, Some(&l), &t).unwrap();
        assert_eq!(state(&p), calc::State::Ok);
    }

    #[test]
    fn the_artwork_is_put_onto_the_female_board() {
        let t = tools();
        let mut seed = 9u64;
        let mut shapes = artwork();
        // outline of a lid around it, and a part far away
        shapes.push(poly(&mut seed, &[[10.0, 20.0], [130.0, 20.0], [130.0, 110.0], [10.0, 110.0]]));
        shapes.push(poly(&mut seed, &[[300.0, 300.0], [310.0, 300.0], [310.0, 310.0]]));
        let at = |p: &Project, i: usize| crate::shapes::shape_bounds(&p.beds[0][i]).map(|b| [b.min_x / 2.0, b.min_y / 2.0]).unwrap();
        let art = Art::read(&shapes[..4].iter().collect::<Vec<_>>());
        let mut p = project(shapes);
        let (lid, far, star, plain) = (at(&p, 4), at(&p, 5), at(&p, 0), p.beds.clone());
        let mut ed = Editor::new(3);
        let s = Set { fx: 5.0, fy: 7.0, fw: 150.0, fh: 120.0, f_place: "center".into(), ..set() };
        let near = |a: [f64; 2], b: [f64; 2]| assert!((a[0] - b[0]).abs() < 1e-6 && (a[1] - b[1]).abs() < 1e-6, "{a:?} {b:?}");
        let want = [5.0 + (150.0 - art.size[0]) / 2.0, 7.0 + (120.0 - art.size[1]) / 2.0];
        near(art.placed(&s).min, want);
        let f = run(&p, &settings(), &Texts::new("en"), &s, 0, &(0..4).collect(), &t).unwrap();
        assert!(f.fits());
        near(f.art_min, want);
        calc::build(&mut ed, &mut p, &s, &(0..4).collect(), None, &t).unwrap();
        let d = [want[0] - art.min[0], want[1] - art.min[1]];
        near(at(&p, 0), [star[0] + d[0], star[1] + d[1]]);
        near(at(&p, 4), [lid[0] + d[0], lid[1] + d[1]]);
        near(at(&p, 5), far);
        // made again it stays; moved by hand it stays there too
        let l = calc::links(&p, &t).remove(0);
        assert_eq!(calc::taken_over(&p, &l, &t).f_place, "center");
        p.beds[0][..4].iter_mut().for_each(|x| crate::shapes::translate_shape(x, 8.0, -6.0));
        let s2 = calc::taken_over(&p, &l, &t);
        assert_eq!(s2.f_place, "free");
        let now = at(&p, 0);
        calc::build(&mut ed, &mut p, &s2, &(0..4).collect(), Some(&l), &t).unwrap();
        near(at(&p, 0), now);
        ed.undo(&mut p);
        p.beds[0][..4].iter_mut().for_each(|x| crate::shapes::translate_shape(x, -8.0, 6.0));
        ed.undo(&mut p);
        assert_eq!(p.beds[0], plain[0]);
        // the corners keep the margin, on a tight board less
        near(art.placed(&Set { f_place: "tr".into(), ..s.clone() }).min, [155.0 - 12.0 - art.size[0], 127.0 - 12.0 - art.size[1]]);
        near(art.placed(&Set { f_place: "bl".into(), fw: art.size[0] + 4.0, ..s }).min, [7.0, 19.0]);
    }

    #[test]
    fn link_notices_changes_and_undo_takes_both_beds_back() {
        let t = tools();
        let mut p = project(artwork());
        let plain = p.beds.clone();
        let mut ed = Editor::new(3);
        let s = set();
        let male = calc::build(&mut ed, &mut p, &s, &(0..4).collect(), None, &t).unwrap();
        assert_eq!((male, p.beds.len(), p.beds[1].len()), (1, 2, 6));
        // the artwork itself is untouched
        for (a, b) in plain[0].iter().zip(&p.beds[0]) {
            assert_eq!((a.get("points"), &a["x"], &a["w"]), (b.get("points"), &b["x"], &b["w"]));
        }
        let state = |p: &Project| calc::links(p, &t)[0].state;
        assert_eq!(state(&p), calc::State::Ok);
        // the link survives the file
        let p2 = Project::parse(&p.to_text()).ok().unwrap();
        assert_eq!(state(&p2), calc::State::Ok);
        // a file from before the values belonged to the inlay
        p.beds.iter_mut().flatten().for_each(|x| drop(x["inlay"].as_object_mut().and_then(|o| o.shift_remove("bits"))));
        // moving a whole piece or another feed on the plug changes nothing
        for x in &mut p.beds[1] {
            crate::shapes::translate_shape(x, 7.0, 3.0);
            x["cutData"] = json!({ "toolId": x["toolId"], "d": 12.7, "feedrate": 777, "rpm": 15000, "stepZ": 1, "plungeFeed": 200, "label": "own" });
        }
        assert_eq!(state(&p), calc::State::Ok);
        // another depth of the pocket: the plug has to be made again, and keeps its own feed
        for x in &mut p.beds[0] {
            x["millingDepth"] = json!(-3.0);
        }
        assert_eq!(state(&p), calc::State::Stale);
        let l = calc::links(&p, &t).remove(0);
        let s2 = calc::taken_over(&p, &l, &t);
        assert_eq!(s2.depth, 3.0);
        let src = calc::numbers(&p, 0, &l.id, "f");
        assert_eq!(calc::build(&mut ed, &mut p, &s2, &src, Some(&l), &t), Some(1));
        assert_eq!((state(&p), p.beds.len(), p.beds[1].len()), (calc::State::Ok, 2, 6));
        let plug = p.beds[1].iter().find(|x| calc::tag_of(x).unwrap().1 == "m").unwrap();
        assert!((plug["vStart"].as_f64().unwrap() - (3.0 - s.gap)).abs() < 1e-9 && plug["cutData"]["feedrate"].as_f64() == Some(777.0));
        // a plug pulled wider by hand
        p.beds[1][2]["w"] = json!(40.0);
        assert_eq!(state(&p), calc::State::Edited);
        p.beds[1][2]["w"] = json!(34.0);
        // an outline drawn by hand stays when the inlay is made again
        p.beds[1][0]["points"][2] = json!({ "x": 235.0, "y": 195.0 });
        let n = p.beds[1][0]["points"].clone();
        let l = calc::links(&p, &t).remove(0);
        calc::build(&mut ed, &mut p, &s2, &src, Some(&l), &t).unwrap();
        let at = |v: &Value| v[2]["x"].as_f64().unwrap() - v[0]["x"].as_f64().unwrap();
        assert!((at(&n) - at(&p.beds[1][0]["points"])).abs() < 1e-9);
        calc::unlink(&mut ed, &mut p, &l.id);
        assert!(calc::links(&p, &t).is_empty() && p.beds.iter().flatten().all(|x| x.get("inlay").is_none()));
        // making both pieces is one step
        let mut p = project(artwork());
        let mut ed = Editor::new(3);
        calc::build(&mut ed, &mut p, &s, &(0..4).collect(), None, &t).unwrap();
        ed.undo(&mut p);
        assert!(p.beds[1].is_empty() && p.beds[0] == plain[0]);
    }

    /// The board of the plug is as big as the cleared area: no posts at the corners, no ridge along the edges
    #[test]
    fn no_wood_stays_at_the_edges_and_corners_of_the_plug() {
        let s = Set { mw: 120.0, mh: 100.0, area: "all".into(), ..set() };
        let need = s.suggested(Art::read(&artwork().iter().collect::<Vec<_>>()).size);
        let all = [
            s.clone(),
            Set { clear_tool2: "em3".into(), ..s.clone() },
            Set { clear_tool: "em3".into(), ..s.clone() },
            // the board has exactly the size of the area, and one corner of the area lies in the corner of a larger board
            Set { area: "min".into(), mw: need[0], mh: need[1], ..s.clone() },
            Set { area: "min".into(), mw: need[0] + 30.0, mh: need[1] + 30.0, place: "bl".into(), ..s },
        ];
        std::thread::scope(|sc| {
            for s in &all {
                sc.spawn(move || {
                    let f = fit(s);
                    assert!(f.fits());
                    let (a, z) = (f.at.area, -(s.total() - 0.05));
                    let mut n = 0;
                    // all around, from 1 mm beyond the edge of the board to 4 mm inside; `past` only where the area ends at the edge
                    let past = |gap: f64| if gap <= 0.5 { -1.0 } else { 0.1 };
                    let (x0, y0, x1, y1) = (a[0] + past(a[0]), a[1] + past(a[1]), a[2] - past(s.mw - a[2]), a[3] - past(s.mh - a[3]));
                    for i in 0..=400 {
                        for d in [0.0, 0.5, 1.0, 2.0, 5.0] {
                            let t = i as f64 / 400.0;
                            let (x, y) = (x0 + (x1 - x0) * t, y0 + (y1 - y0) * t);
                            for p in [[x, y0 + d], [x, y1 - d], [x0 + d, y], [x1 - d, y]] {
                                let h = f.male.field.at(p[0], p[1]).unwrap_or(0.0);
                                assert!(h < z, "{h} at {p:?} with {s:?}");
                                n += 1;
                            }
                        }
                    }
                    assert_eq!(n, 401 * 20);
                });
            }
        });
    }

    #[test]
    fn both_pieces_are_cut_out_last_and_right_through() {
        let t = tools();
        let mut seed = 9u64;
        let mut shapes = artwork();
        // a lid with one corner cut off, so that a wrong mirror is noticed
        let lid = [[10.0, 20.0], [130.0, 20.0], [130.0, 95.0], [115.0, 110.0], [10.0, 110.0]];
        shapes.push(poly(&mut seed, &lid));
        let own = json!({ "millingMode": "outside", "millingDepth": -2.0, "toolId": "em3", "tabMode": "auto" });
        for (k, v) in own.as_object().unwrap() {
            shapes[4][k] = v.clone();
        }
        let id = shapes[4]["id"].as_str().unwrap().to_string();
        let mut p = project(shapes);
        let mut ed = Editor::new(3);
        let ids: Vec<String> = p.beds[0][..4].iter().map(|s| s["id"].as_str().unwrap().to_string()).collect();
        let art = Art::read(&p.beds[0][..4].iter().collect::<Vec<_>>());
        assert_eq!(calc::around(&p.beds[0], &art, &ids), [(id.clone(), [120.0, 90.0], true)]);
        let s = Set { f_cut: id.clone(), m_cut: "same".into(), cut_tool: "em".into(), mw: 160.0, mh: 120.0, ft: 8.0, mt: 12.0, ..set() };
        let programs = |p: &Project| -> Vec<(Vec<String>, f64, bool)> {
            (0..2)
                .map(|b| {
                    let mut p = p.clone();
                    p.set_active(b);
                    let (st, tx) = (settings(), Texts::new("en"));
                    let m = Job { project: &p, settings: &st, tx: &tx, grbl: None }.make().ok().unwrap();
                    let g = m.gcode.unwrap();
                    let z = g.lines().filter_map(|l| l.split_whitespace().find_map(|w| w.strip_prefix('Z')?.parse::<f64>().ok())).fold(0.0, f64::min);
                    // the deepest cut comes after everything the V-bit does
                    let last = g.lines().enumerate().filter(|l| l.1.contains("Bit v60")).last().unwrap().0 < g.lines().position(|l| l.contains(&format!("Z{z}")) || l.contains(&format!("Z{z:.3}"))).unwrap();
                    (m.section_tools.iter().map(|t| t.as_ref().unwrap().1.clone()).collect(), z, last)
                })
                .collect()
        };
        calc::build(&mut ed, &mut p, &s, &(0..4).collect(), None, &t).unwrap();
        assert_eq!(calc::links(&p, &t)[0].state, calc::State::Ok);
        let g = programs(&p);
        assert_eq!(g[0].0.last().map(String::as_str), Some("Bit em"));
        assert_eq!(g[1].0.last().map(String::as_str), Some("Bit em"));
        // 0.01 inch into the spoilboard
        assert!((g[0].1 + 8.254).abs() < 0.002 && (g[1].1 + 12.254).abs() < 0.002 && g[0].2 && g[1].2, "{g:?}");
        // the plug has the mirrored outline: the cut corner is on the other side, at the same place of the artwork
        let bounds = |s: &Value| crate::shapes::shape_bounds(s).unwrap();
        let part = |p: &Project, k: &str| p.beds[1].iter().find(|x| x["inlay"]["part"] == k).unwrap().clone();
        let (c, m) = (part(&p, "c"), part(&p, "m"));
        let (star, piece) = (bounds(&p.beds[0][0]), bounds(&p.beds[0][4]));
        assert!(((bounds(&c).max_x - bounds(&m).max_x) - (star.min_x - piece.min_x)).abs() < 1e-3);
        assert!(((bounds(&m).min_y - bounds(&c).min_y) - (star.min_y - piece.min_y)).abs() < 1e-3);
        let top_left = c["points"].as_array().unwrap().iter().all(|q| q["x"].as_f64().unwrap() > bounds(&c).min_x + 1.0 || q["y"].as_f64().unwrap() < bounds(&c).max_y - 1.0);
        assert!(top_left);
        // skin and tabs
        assert!(p.beds[0][4].get("millDir").is_none());
        let l = calc::links(&p, &t).remove(0);
        let src = calc::numbers(&p, 0, &l.id, "f");
        let remake = |ed: &mut Editor, p: &mut Project, s: &Set| {
            let l = calc::links(p, &t).remove(0);
            calc::build(ed, p, s, &src, Some(&l), &t).unwrap();
        };
        remake(&mut ed, &mut p, &Set { hold: "skin".into(), ..s.clone() });
        let g = programs(&p);
        assert!((g[0].1 + 8.0 - 0.508).abs() < 0.002 && (g[1].1 + 12.0 - 0.508).abs() < 0.002, "{g:?}");
        remake(&mut ed, &mut p, &Set { hold: "tabs".into(), ..s.clone() });
        assert!(p.beds[0][4]["tabMode"] == "auto" && part(&p, "c")["tabN"] == 4 && p.beds[0][4].get("skinH").is_none());
        // direction: goes to both cut-outs, is taken over when chosen there by hand, and leaves the lid when it is not cut out any more
        remake(&mut ed, &mut p, &Set { cut_dir: "both".into(), ..s.clone() });
        assert!(p.beds[0][4]["millDir"] == "both" && part(&p, "c")["millDir"] == "both");
        p.beds[0][4]["millDir"] = json!("climb");
        assert_eq!(calc::taken_over(&p, &calc::links(&p, &t)[0], &t).cut_dir, "climb");
        // a rectangle instead: the lid is again what it was, and a rectangle goes away without a trace
        remake(&mut ed, &mut p, &Set { f_cut: "rect".into(), f_rect: [110.0, 80.0, 6.0], m_cut: "".into(), ..s.clone() });
        assert!(own.as_object().unwrap().iter().all(|(k, v)| p.beds[0][4][k] == *v) && p.beds[0][4].get("inlay").is_none());
        let r = bounds(&p.beds[0][5]);
        assert!(p.beds[0].len() == 6 && (r.max_x - r.min_x - 220.0).abs() < 1e-3 && (r.max_y - r.min_y - 160.0).abs() < 1e-3);
        assert!((programs(&p)[0].1 + 8.254).abs() < 0.002);
        remake(&mut ed, &mut p, &Set { f_cut: "".into(), cutout: false, ..s.clone() });
        assert_eq!((p.beds[0].len(), p.beds[1].iter().any(|x| x["inlay"]["part"] == "c")), (5, false));
        // the time of the review counts the cut
        let go = |s: &Set| run(&p, &settings(), &Texts::new("en"), s, 0, &(0..4).collect(), &t).unwrap();
        let (with, without) = (go(&s), go(&Set { f_cut: "".into(), m_cut: "".into(), cutout: false, ..s.clone() }));
        assert!(with.fits() && with.female.time > without.female.time + 5.0 && with.male.time > without.male.time);
        assert!(with.cuts.iter().all(Option::is_some) && without.cuts.iter().all(Option::is_none));
        // board and lid
        let on = |s: &Set| calc::check_outline(s, with.cuts[0].as_deref().unwrap()).map(|n| n.key);
        assert_eq!(on(&s), None);
        assert_eq!(on(&Set { fw: 118.0, ..s.clone() }), Some("inlay.e.outBig"));
        assert_eq!(on(&Set { fx: 40.0, ..s }), Some("inlay.e.outOff"));
    }

    /// Inlays of the version before: no word about the cut-out in the project. Making them again keeps their tabs
    #[test]
    fn an_older_inlay_keeps_its_tabs() {
        let t = tools();
        let mut p = project(artwork());
        let mut ed = Editor::new(3);
        calc::build(&mut ed, &mut p, &Set { hold: "tabs".into(), ..set() }, &(0..4).collect(), None, &t).unwrap();
        for k in ["fCut", "fRect", "mCut", "cutTool", "cutDir", "hold", "over", "skin"] {
            p.beds[1][0]["inlay"]["set"].as_object_mut().unwrap().shift_remove(k);
        }
        let l = calc::links(&p, &t).remove(0);
        assert_eq!((l.set.hold.as_str(), l.set.f_cut.as_str()), ("tabs", ""));
        assert_eq!(calc::board_of(&p, 1).unwrap(), ([0.0, 0.0, 120.0, 100.0, set().mt], true));
        assert_eq!(calc::board_of(&p, 0).unwrap().0, [set().fx, set().fy, 150.0, 120.0, set().ft]);
        assert_eq!(calc::board_of(&project(artwork()), 0), None);
        let src = calc::numbers(&p, 0, &l.id, "f");
        let again = calc::taken_over(&p, &l, &t);
        calc::build(&mut ed, &mut p, &again, &src, Some(&l), &t).unwrap();
        assert!(p.beds[1].iter().any(|x| x["inlay"]["part"] == "c" && x["tabMode"] == "auto"));
    }

    #[test]
    fn end_mill_first_then_v_bit_then_cut_out() {
        let t = tools();
        let mut p = project(artwork());
        let mut ed = Editor::new(3);
        calc::build(&mut ed, &mut p, &set(), &(0..4).collect(), None, &t).unwrap();
        p.set_active(1);
        let (st, tx) = (settings(), Texts::new("en"));
        let m = Job { project: &p, settings: &st, tx: &tx, grbl: None }.make().ok().unwrap();
        let names: Vec<String> = m.section_tools.iter().map(|t| t.as_ref().unwrap().1.clone()).collect();
        assert_eq!(names, ["Bit em", "Bit v60", "Bit em"], "{:?}", m.warnings);
        // the clearing goes down in steps no deeper than the bit allows
        let z: Vec<f64> = m.gcode.unwrap().lines().take_while(|l| !l.starts_with("M0") && !l.contains("M6")).filter_map(|l| l.split_whitespace().find_map(|w| w.strip_prefix('Z')?.parse().ok())).filter(|z| *z < 0.0).collect();
        let deepest = z.iter().fold(0.0f64, |a, b| a.min(*b));
        assert!((deepest + set().total()).abs() < 0.01 && z.iter().any(|z| *z >= -2.001), "{deepest}");
        // outline deleted: said, not milled wrongly
        p.beds[1].remove(0);
        let m = Job { project: &p, settings: &st, tx: &tx, grbl: None }.make().ok().unwrap();
        assert!(m.warnings.iter().any(|w| w.contains("outline")), "{:?}", m.warnings);
    }
}
