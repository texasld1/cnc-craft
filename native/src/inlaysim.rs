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
    /// what the grid of the simulation cannot tell apart (mm)
    pub blur: f64,
}
impl Fit {
    pub fn fits(&self) -> bool {
        self.overlap <= self.blur
    }
    /// it goes in with some pressure: a little contact, as in sharp corners that a flat tip cannot reach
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
    let tools = job.tools_mill();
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
    let paths = cut.iter().map(|&(i, m)| (m, l.cutter_of(i) as u8)).collect();
    l.run_to(n, 0.0);
    Ok(Piece { field: Field { nx: l.nx, ny: l.ny, x0: l.x0, y0: l.y0, cell: l.cell, h: std::mem::take(&mut l.h) }, warnings: made.warnings, time, paths })
}

/// Mill and join both pieces. `p` = the project as it is now, `src` = artwork on the bed `female`
pub fn run(p: &Project, st: &Settings, tx: &Texts, set: &Set, female: usize, src: &BTreeSet<usize>, tools: &[Value]) -> Result<Fit, String> {
    let mut p = p.clone();
    let mut st = st.clone();
    let mut seed = 7u64;
    let mut art: Vec<Value> = src.iter().filter_map(|&i| p.beds.get(female)?.get(i)).filter(|s| calc::usable(s)).cloned().collect();
    for s in &mut art {
        calc::make_female(s, set, "preview");
    }
    let refs: Vec<&Value> = art.iter().collect();
    let read = Art::read(&refs);
    if read.shapes.is_empty() {
        return Err(tx.t("inlay.selectFirst"));
    }
    let mut male = calc::make_male(&read, set, tools, "preview", &refs, &[], &mut seed);
    // the cut-out is only counted, not drawn: the picture shows the piece that is glued in
    let mut extra = None;
    if let Some(i) = male.iter().position(|s| calc::tag_of(s).is_some_and(|t| t.1 == "c")) {
        extra = Some(male.remove(i));
    }
    // only the inlay on two beds of its own
    p.set_active(female);
    while p.beds.len() < female + 2 {
        p.add_bed();
    }
    p.set_laser_step(false);
    p.beds[female] = art.clone();
    let (fb, mb) = ([set.fx, set.fy, set.fw, set.fh, set.ft], [0.0, 0.0, set.mw, set.mh, set.mt]);
    with_board(&mut st, female, fb);
    let f = mill(&p, &st, tx, fb)?;
    with_board(&mut st, female, mb);
    p.beds[female] = male.clone();
    let mut m = mill(&p, &st, tx, mb)?;
    if let Some(c) = extra {
        p.beds[female].push(c);
        if let Ok(made) = (Job { project: &p, settings: &st, tx, grbl: None }).make() {
            for w in made.warnings {
                if !m.warnings.contains(&w) {
                    m.warnings.push(w);
                }
            }
            if let Some(g) = made.gcode {
                m.time = crate::gcodesim::parse(&g, &crate::simtab::options()).total_time;
            }
        }
    }
    let mut fit = Fit {
        set: set.clone(), art_min: read.min, art_size: read.size, at: calc::layout(set, read.size), female: f, male: m, overlap: 0.0, worst: read.min,
        blur: 0.05,
    };
    measure(&mut fit);
    Ok(fit)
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
        const BIT: [Color32; 4] = [Color32::from_rgb(0xff, 0x5a, 0x36), Color32::from_rgb(0x2b, 0x6c, 0xff), Color32::from_rgb(0x00, 0x8a, 0x4e), Color32::from_rgb(0x8a, 0x2b, 0xe2)];
        for (l, bit) in if show == Show::Male { &f.male.paths } else { &f.female.paths } {
            let a = [(l[0] as f64 - box_[0]) / k, (box_[3] - l[1] as f64) / k];
            let b = [(l[2] as f64 - box_[0]) / k, (box_[3] - l[3] as f64) / k];
            let n = (b[0] - a[0]).abs().max((b[1] - a[1]).abs()).ceil().clamp(1.0, 4000.0);
            for i in 0..=n as usize {
                let t = i as f64 / n;
                let (x, y) = (a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t);
                if x >= 0.0 && y >= 0.0 && (x as usize) < w && (y as usize) < h {
                    px[y as usize * w + x as usize] = BIT[*bit as usize % BIT.len()];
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
                    // a flat tip leaves its radius in sharp corners
                    let ok = if s.v_tool == "vt" { f.tight() } else { f.fits() };
                    assert!(ok, "overlap {:.3} mm at {:?} (blur {:.3}) with {s:?}", f.overlap, f.worst, f.blur);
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
        let s2 = calc::taken_over(&p, &l);
        assert_eq!(s2.depth, 3.0);
        let src = calc::numbers(&p, 0, &l.id, "f");
        assert_eq!(calc::build(&mut ed, &mut p, &s2, &src, Some(&l), &t), Some(1));
        assert_eq!((state(&p), p.beds.len(), p.beds[1].len()), (calc::State::Ok, 2, 6));
        let plug = p.beds[1].iter().find(|x| calc::tag_of(x).unwrap().1 == "m").unwrap();
        assert!((plug["vStart"].as_f64().unwrap() - (3.0 - s.gap)).abs() < 1e-9 && plug["cutData"]["feedrate"] == 777);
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
