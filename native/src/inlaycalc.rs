//! V-CARVE INLAY, THE CALCULATION: from the selected artwork come the pocket (female, stays where it is) and the mirrored plug
//! (male, on its own bed). Everything the user would have to work out by hand is done here:
//!
//!   start depth of the plug = pocket depth − glue gap          (how far the plug goes into the pocket)
//!   cutting depth of the plug = start depth + surface clearance (floor around the plug; keeps the two boards apart)
//!
//! LINK: every shape of an inlay carries `inlay: {id, part}` with part "f" (pocket), "m" (plug), "b" (outline of the cleared
//! area) or "c" (cut-out). The outline also carries the settings and what both pieces looked like when they were made. So the
//! link is saved, copied and undone together with the drawing, and a change of one piece is noticed by comparing.
use crate::edit::{new_id, Editor};
use crate::libdata::{self, id_of};
use crate::polyoffset::{point_in_poly, polygon_area};
use crate::project::{Project, MM_TO_PX};
use crate::shapes::{group_bounds, is_closed_shape, shape_bounds, shape_to_paths, translate_shape, Bounds};
use crate::vcarve::{flat_reach, vcarve_paths, VOptions};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeSet, HashSet};

type P = [f64; 2];

/// All settings of the wizard, lengths in mm
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Set {
    /// female board: width, height, thickness and its lower left corner on the bed
    pub fw: f64,
    pub fh: f64,
    pub ft: f64,
    pub fx: f64,
    pub fy: f64,
    /// place of the artwork on the female board: "center" | "bl" | "br" | "tl" | "tr" | "free" (`f_off` = distance from the left
    /// and lower edge); empty = stay where it is
    pub f_place: String,
    pub f_off: [f64; 2],
    pub depth: f64,
    pub gap: f64,
    pub clear: f64,
    /// ids in the tool library; empty clearing bit = the V-bit clears on its own
    pub clear_tool: String,
    /// smaller end mill for the places the first one does not fit into; empty = none
    pub clear_tool2: String,
    pub v_tool: String,
    /// male board
    pub mw: f64,
    pub mh: f64,
    pub mt: f64,
    pub margin: f64,
    /// own margins: left, right, bottom, top
    pub sides: [f64; 4],
    /// "min" | "all" | "custom"
    pub area: String,
    /// "center" | "bl" | "br" | "tl" | "tr"
    pub place: String,
    pub same_v: bool,
    pub same_clear: bool,
    pub m_v_tool: String,
    pub m_clear_tool: String,
    pub m_clear_tool2: String,
    pub cutout: bool,
    /// cut out the female piece: "" = no, "rect" = rectangle around the artwork (`f_rect` = width, height, corner radius),
    /// otherwise the id of an outline on the bed
    pub f_cut: String,
    pub f_rect: [f64; 3],
    /// outline of the male piece: "" = the cleared area, "same" = the outline of the female piece, mirrored
    pub m_cut: String,
    /// end mill for cutting out; empty = the clearing bit of the plug
    pub cut_tool: String,
    /// direction of the cut-out: "" | "climb" | "conventional" | "both"
    pub cut_dir: String,
    /// what holds the piece at the end: "through" = nothing, `over` mm into the spoilboard; "skin" = `skin` mm stay; "tabs"
    pub hold: String,
    pub over: f64,
    pub skin: f64,
    /// own feeds, speeds and passes per bit (inlaycut.rs)
    pub own: Vec<crate::inlaycut::Own>,
    /// direction of the end mills that clear: "" | "climb" | "conventional" | "both" (counts along the walls)
    pub clear_dir: String,
    /// "both" goes back only at the last depth
    pub back_last: bool,
    /// finishing allowance of the V-bit for both pieces and its feed for the last pass (0 = the usual one)
    pub allow: f64,
    pub v_feed: f64,
}
impl Default for Set {
    fn default() -> Self {
        Set {
            fw: 300.0, fh: 200.0, ft: 19.05, fx: 0.0, fy: 0.0, f_place: String::new(), f_off: [0.0; 2], depth: 3.81, gap: 0.508, clear: 1.016, clear_tool: String::new(), clear_tool2: String::new(), v_tool: String::new(),
            mw: 0.0, mh: 0.0, mt: 12.7, margin: 12.7, sides: [12.7; 4], area: "min".into(), place: "center".into(),
            same_v: true, same_clear: true, m_v_tool: String::new(), m_clear_tool: String::new(), m_clear_tool2: String::new(), cutout: true,
            f_cut: String::new(), f_rect: [0.0; 3], m_cut: String::new(), cut_tool: String::new(), cut_dir: String::new(), hold: "through".into(), over: 0.254, skin: 0.508,
            own: vec![], clear_dir: String::new(), back_last: false, allow: 0.0, v_feed: 0.0,
        }
    }
}
impl Set {
    /// how far the plug goes into the pocket
    pub fn start(&self) -> f64 {
        (self.depth - self.gap).max(0.0)
    }
    /// cutting depth of the plug
    pub fn total(&self) -> f64 {
        self.start() + self.clear.max(0.0)
    }
    pub fn backing(&self) -> f64 {
        self.mt - self.total()
    }
    pub fn male_v(&self) -> &str {
        if self.same_v { &self.v_tool } else { &self.m_v_tool }
    }
    pub fn male_clear(&self) -> &str {
        if self.same_clear { &self.clear_tool } else { &self.m_clear_tool }
    }
    pub fn male_clear2(&self) -> &str {
        if self.same_clear { &self.clear_tool2 } else { &self.m_clear_tool2 }
    }
    /// the end mill that cuts the pieces out
    pub fn cut_bit(&self) -> &str {
        if self.cut_tool.is_empty() { self.male_clear() } else { &self.cut_tool }
    }
    /// is the male piece cut out? Only if there is board around it, or if its outline is no plain rectangle
    pub fn cuts_male(&self, l: &Layout) -> bool {
        self.cutout && (l.rim || self.m_cut == "same")
    }
    /// The male piece gets the outline of the female one: then the floor around the plug has to reach as far as this outline
    pub fn follow_outline(&mut self, art: &Art, outline: Option<&[P]>) {
        if self.m_cut != "same" {
            return;
        }
        let Some(b) = outline.filter(|_| self.cutout).and_then(ext_of) else {
            self.m_cut.clear();
            return;
        };
        self.area = "custom".into();
        // left and right change places
        self.sides = [b[2] - art.min[0] - art.size[0], art.min[0] - b[0], art.min[1] - b[1], b[3] - art.min[1] - art.size[1]].map(|v| (v * 1e4).round() / 1e4);
    }
    /// lower left corner of artwork of this size on the female bed; `now` = where it lies
    pub fn female_at(&self, size: P, now: P) -> P {
        let (r, t) = (self.fx + self.fw - size[0], self.fy + self.fh - size[1]);
        // the corners keep the margin that the plug has too, on a small board less
        let m = |free: f64| self.margin.min(free / 2.0).max(0.0);
        let (mx, my) = (m(self.fw - size[0]), m(self.fh - size[1]));
        match self.f_place.as_str() {
            "center" => [(self.fx + r) / 2.0, (self.fy + t) / 2.0],
            "bl" => [self.fx + mx, self.fy + my],
            "br" => [r - mx, self.fy + my],
            "tl" => [self.fx + mx, t - my],
            "tr" => [r - mx, t - my],
            "free" => [self.fx + self.f_off[0], self.fy + self.f_off[1]],
            _ => now,
        }
    }
    /// margins actually used: left, right, bottom, top
    pub fn margins(&self) -> [f64; 4] {
        if self.area == "custom" { self.sides } else { [self.margin; 4] }
    }
    /// smallest board the plug fits on
    pub fn suggested(&self, art: P) -> P {
        let m = self.margins();
        [art[0] + m[0] + m[1], art[1] + m[2] + m[3]]
    }
}

pub fn tool<'a>(tools: &'a [Value], id: &str) -> Option<&'a Value> {
    tools.iter().find(|t| !id.is_empty() && id_of(t) == id)
}
/// a bit that can carve a V: a cone with an angle
pub fn is_v(t: &Value) -> bool {
    matches!(libdata::text(t, "type"), "vbit" | "chamfer" | "countersink") && libdata::num(t, "angle") > 0.0 && libdata::num(t, "angle") < 180.0
}
/// a bit with a flat end that clears a floor (like v_clear in milljob.rs)
pub fn is_flat(t: &Value) -> bool {
    matches!(libdata::text(t, "type"), "" | "endmill" | "bullnose" | "facemill") && libdata::num(t, "diameter") > 0.0 && !crate::milljob::leaves_ridges(t)
}
/// how deep the cone of this bit reaches (mm)
pub fn cone_depth(t: &Value) -> f64 {
    let tan = (libdata::num(t, "angle") / 2.0).to_radians().tan();
    ((libdata::num(t, "diameter") - libdata::num(t, "tipDia")) / 2.0 / tan.max(1e-6)).max(0.0)
}
fn options(t: &Value, depth: f64, start: f64) -> VOptions {
    VOptions { angle: libdata::num(t, "angle"), tip_dia: libdata::num(t, "tipDia"), tool_dia: libdata::num(t, "diameter"), max_depth: depth, start, step: 0.1, outside: false, outside_limit: None, flat_limit: Some(0.0) }
}

// ------------------------------------------------------------------ artwork

/// The closed shapes of the selection and what is wrong with the rest
#[derive(Clone, Default)]
pub struct Art {
    pub shapes: Vec<Value>,
    /// outlines in mm
    pub loops: Vec<Vec<P>>,
    /// how many other outlines lie around this one
    pub level: Vec<usize>,
    pub min: P,
    pub size: P,
    pub open: usize,
    pub other: usize,
    /// places where outlines cross each other or themselves (mm)
    pub crossings: Vec<P>,
}
/// can this shape become part of an inlay?
pub fn usable(s: &Value) -> bool {
    is_closed_shape(s) && matches!(s.get("type").and_then(Value::as_str), Some("polyline" | "circle"))
}
fn outline(s: &Value) -> Vec<P> {
    shape_to_paths(s).into_iter().next().map(|p| p.pts.iter().map(|q| [q.x / MM_TO_PX, q.y / MM_TO_PX]).collect()).unwrap_or_default()
}
impl Art {
    pub fn read(list: &[&Value]) -> Art {
        let mut a = Art::default();
        for s in list {
            if usable(s) {
                a.shapes.push((*s).clone());
                a.loops.push(outline(s));
            } else if matches!(s.get("type").and_then(Value::as_str), Some("polyline" | "line" | "arc")) {
                a.open += 1;
            } else {
                a.other += 1;
            }
        }
        if let Some(b) = group_bounds(&a.shapes) {
            a.min = [b.min_x / MM_TO_PX, b.min_y / MM_TO_PX];
            a.size = [(b.max_x - b.min_x) / MM_TO_PX, (b.max_y - b.min_y) / MM_TO_PX];
        }
        let inside = |i: usize, j: usize| i != j && !a.loops[i].is_empty() && point_in_poly(a.loops[i][0][0], a.loops[i][0][1], &a.loops[j]);
        a.level = (0..a.loops.len()).map(|i| (0..a.loops.len()).filter(|&j| inside(i, j)).count()).collect();
        a.crossings = crossings(&a.loops);
        a
    }
    /// the artwork at its place on the female board
    pub fn placed(&self, set: &Set) -> Art {
        let at = set.female_at(self.size, self.min);
        let d = [at[0] - self.min[0], at[1] - self.min[1]];
        let mut a = self.clone();
        if d == [0.0; 2] || a.shapes.is_empty() {
            return a;
        }
        a.shapes.iter_mut().for_each(|s| translate_shape(s, d[0] * MM_TO_PX, d[1] * MM_TO_PX));
        for p in a.loops.iter_mut().flatten().chain(a.crossings.iter_mut()).chain([&mut a.min]) {
            *p = [p[0] + d[0], p[1] + d[1]];
        }
        a
    }
    /// outlines that stay standing inside the artwork (the hole of an O)
    pub fn islands(&self) -> usize {
        self.level.iter().filter(|l| *l % 2 == 1).count()
    }
}

/// Where outlines really cross (touching ends do not count), at most 20 places. Two outlines that lie exactly on top of each
/// other count too: together they would cancel out
fn crossings(loops: &[Vec<P>]) -> Vec<P> {
    let mut segs: Vec<(P, P)> = Vec::new();
    for l in loops {
        for i in 0..l.len() {
            let (a, b) = (l[i], l[(i + 1) % l.len()]);
            if a != b {
                segs.push(if a[0] <= b[0] { (a, b) } else { (b, a) });
            }
        }
    }
    segs.sort_by(|p, q| p.0[0].total_cmp(&q.0[0]));
    let side = |a: P, b: P, c: P| (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
    let mut out = Vec::new();
    for (i, &(a, b)) in segs.iter().enumerate() {
        for &(c, d) in segs[i + 1..].iter().take_while(|s| s.0[0] <= b[0]) {
            if a[1].max(b[1]) < c[1].min(d[1]) || c[1].max(d[1]) < a[1].min(b[1]) {
                continue;
            }
            // distances to the other line, so that rounding at a shared point is not a crossing
            let (l1, l2) = ((b[0] - a[0]).hypot(b[1] - a[1]), (d[0] - c[0]).hypot(d[1] - c[1]));
            let (d1, d2, d3, d4) = (side(a, b, c) / l1, side(a, b, d) / l1, side(c, d, a) / l2, side(c, d, b) / l2);
            const E: f64 = 1e-3;
            if d1.abs() > E && d2.abs() > E && d3.abs() > E && d4.abs() > E && (d1 > 0.0) != (d2 > 0.0) && (d3 > 0.0) != (d4 > 0.0) {
                let t = d3 / (d3 - d4);
                out.push([a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]);
                if out.len() >= 20 {
                    return out;
                }
            }
        }
    }
    let same = |a: &[P], b: &[P]| {
        let ext = |l: &[P]| l.iter().fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |m, p| [m[0].min(p[0]), m[1].min(p[1]), m[2].max(p[0]), m[3].max(p[1])]);
        ext(a).iter().zip(ext(b)).all(|(x, y)| (x - y).abs() < 1e-3) && (polygon_area(a).abs() - polygon_area(b).abs()).abs() < 1e-3
    };
    for i in 0..loops.len() {
        if loops[i].len() >= 3 && loops[..i].iter().any(|l| l.len() >= 3 && same(l, &loops[i])) {
            out.push(loops[i][0]);
        }
    }
    out
}

/// Parts of the artwork that are so narrow that the plug hardly reaches into the pocket there (`hold` mm deeper than the gap)
pub fn thin_parts(art: &Art, v: &Value, gap: f64, hold: f64) -> usize {
    let need = gap.max(0.0) + hold;
    let o = options(v, need, 0.0);
    let tan = (o.angle / 2.0).to_radians().tan();
    let inside = |i: usize, j: usize| i != j && point_in_poly(art.loops[i][0][0], art.loops[i][0][1], &art.loops[j]);
    (0..art.loops.len())
        .filter(|&i| art.level[i] % 2 == 0 && art.loops[i].len() >= 3)
        .filter(|&i| {
            let mut l = vec![art.loops[i].clone()];
            l.extend((0..art.loops.len()).filter(|&j| art.level[j] == art.level[i] + 1 && inside(j, i)).map(|j| art.loops[j].clone()));
            let deepest = vcarve_paths(&l, &o).0.iter().fold(0.0f64, |m, p| m.min(p.z));
            -deepest < need - o.step * 1.5 / tan
        })
        .count()
}

// ------------------------------------------------------------------ cutting the pieces out

/// x0, y0, x1, y1 of an outline
fn ext_of(l: &[P]) -> Option<[f64; 4]> {
    (l.len() >= 3).then(|| l.iter().fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |m, p| [m[0].min(p[0]), m[1].min(p[1]), m[2].max(p[0]), m[3].max(p[1])]))
}
/// Outlines on the bed that lie around the artwork, the smallest first: (id, width and height in mm, already set to be cut out)
pub fn around(bed: &[Value], art: &Art, ids: &[String]) -> Vec<(String, P, bool)> {
    let mut out: Vec<(String, P, bool)> = bed
        .iter()
        .filter(|s| usable(s) && !ids.iter().any(|i| i == id_of(s)) && !id_of(s).is_empty())
        // a rectangle this program made for the cut-out is offered as "rectangle"
        .filter(|s| tag_of(s).is_none() || s.pointer("/inlay/own").is_some())
        .filter_map(|s| {
            let l = outline(s);
            let b = ext_of(&l)?;
            let holds = b[0] <= art.min[0] + 0.01 && b[1] <= art.min[1] + 0.01 && b[2] >= art.min[0] + art.size[0] - 0.01 && b[3] >= art.min[1] + art.size[1] - 0.01;
            (holds && art.loops.iter().all(|a| a.first().is_none_or(|p| point_in_poly(p[0], p[1], &l)))).then(|| (id_of(s).to_string(), [b[2] - b[0], b[3] - b[1]], libdata::text(s, "millingMode") == "outside"))
        })
        .collect();
    out.sort_by(|a, b| (a.1[0] * a.1[1]).total_cmp(&(b.1[0] * b.1[1])));
    out
}
/// rectangle with round corners, counter-clockwise from the lower left
fn round_rect(b: [f64; 4], r: f64) -> Vec<P> {
    let r = r.clamp(0.0, ((b[2] - b[0]).min(b[3] - b[1]) / 2.0).max(0.0));
    if r < 0.01 {
        return vec![[b[0], b[1]], [b[2], b[1]], [b[2], b[3]], [b[0], b[3]]];
    }
    const N: usize = 16;
    let mid = [(b[0] + r, b[1] + r, 2.0), (b[2] - r, b[1] + r, 3.0), (b[2] - r, b[3] - r, 0.0), (b[0] + r, b[3] - r, 1.0)];
    mid.iter()
        .flat_map(|&(x, y, q)| (0..=N).map(move |i| (q + i as f64 / N as f64) * std::f64::consts::FRAC_PI_2).map(move |a| [x + r * a.cos(), y + r * a.sin()]))
        .collect()
}
/// The outline along which the female piece is cut out (mm on its bed). `raw` = where the artwork lies on the bed now, `art` = the
/// artwork at its place: an outline of the drawing moves along
pub fn female_outline(set: &Set, bed: &[Value], raw: P, art: &Art) -> Option<Vec<P>> {
    match set.f_cut.as_str() {
        "" => None,
        "rect" => {
            let c = [art.min[0] + art.size[0] / 2.0, art.min[1] + art.size[1] / 2.0];
            let [w, h, r] = set.f_rect;
            (w > 0.0 && h > 0.0).then(|| round_rect([c[0] - w / 2.0, c[1] - h / 2.0, c[0] + w / 2.0, c[1] + h / 2.0], r))
        }
        id => {
            let d = [art.min[0] - raw[0], art.min[1] - raw[1]];
            bed.iter().find(|s| id_of(s) == id && usable(s)).map(|s| outline(s).iter().map(|p| [p[0] + d[0], p[1] + d[1]]).collect())
        }
    }
}
/// the same outline on the male bed, mirrored like the plug
fn mirrored(o: &[P], art: &Art, at: P) -> Vec<P> {
    o.iter().rev().map(|p| [art.min[0] + art.size[0] - p[0] + at[0], p[1] - art.min[1] + at[1]]).collect()
}
/// outline of the male piece on its bed
pub fn male_outline(set: &Set, art: &Art, l: &Layout, female: Option<&[P]>) -> Vec<P> {
    match female.filter(|_| set.m_cut == "same") {
        Some(o) => mirrored(o, art, l.art),
        None => round_rect(l.area, 0.0),
    }
}
const OTHER_KEYS: [&str; 8] = ["ops", "millStart", "restToolId", "vClearToolId", "vClearToolId2", "vStart", "vCenter", "vArea"];
const HOLD_KEYS: [&str; 8] = ["tabMode", "tabN", "tabLen", "tabH", "tabPts", "skinH", "skinCut", "skinFeed"];
/// Values of a cut through a board of this thickness
fn cut_values(s: &mut Value, set: &Set, thick: f64, id: &str) {
    let bit = set.cut_bit();
    if libdata::text(s, "toolId") != bit {
        drop_keys(s, &["cutData", "stepCut"]);
    }
    drop_keys(s, &HOLD_KEYS);
    drop_keys(s, &OTHER_KEYS);
    put(s, "millingMode", json!("outside"));
    put(s, "millingDepth", json!(-(thick + if set.hold == "skin" { 0.0 } else { set.over.max(0.0) })));
    set_tool(s, "toolId", bit);
    match crate::inputs::clean_mill_dir(&json!(set.cut_dir)) {
        "" => drop_keys(s, &["millDir"]),
        d => put(s, "millDir", json!(d)),
    }
    match set.hold.as_str() {
        "skin" => put(s, "skinH", json!(set.skin)),
        "tabs" => {
            for (k, v) in [("tabMode", json!("auto")), ("tabN", json!(4)), ("tabLen", json!(6)), ("tabH", json!((thick / 3.0).clamp(0.8, 2.0)))] {
                put(s, k, v);
            }
        }
        _ => {}
    }
    put(s, "inlay", tag(id, "c"));
}
/// An outline of the drawing that was used for the cut-out gets the values back it had before
pub fn give_back(s: &mut Value) {
    let was = s["inlay"]["own"].clone();
    drop_keys(s, &["inlay", "millingMode", "millingDepth", "toolId", "millDir", "millBackLast", "cutData", "stepCut"]);
    drop_keys(s, &HOLD_KEYS);
    for (k, v) in was.as_object().into_iter().flatten() {
        put(s, k, v.clone());
    }
}
/// Cut-out of the female piece on its bed: make it, change it or take it back. An outline of the drawing remembers what it was
pub fn female_cut(bed: &mut Vec<Value>, set: &Set, art: &Art, id: &str, seed: &mut u64) {
    let mine = |s: &Value| tag_of(s) == Some((id, "c"));
    let own = |s: &Value| s.pointer("/inlay/own").is_some();
    let old = bed.iter().find(|s| mine(s) && !own(s)).cloned();
    bed.retain(|s| !(mine(s) && !own(s)));
    for s in bed.iter_mut().filter(|s| mine(s) && id_of(s) != set.f_cut) {
        give_back(s);
    }
    if set.f_cut == "rect" {
        let Some(o) = female_outline(set, &[], art.min, art) else { return };
        let mut s = polyline(new_id(seed), px_points(&o), json!({}));
        if let Some(c) = old.filter(|o| libdata::text(o, "toolId") == set.cut_bit()).as_ref().and_then(|o| o.get("cutData")) {
            put(&mut s, "toolId", json!(set.cut_bit()));
            put(&mut s, "cutData", c.clone());
        }
        cut_values(&mut s, set, set.ft, id);
        bed.push(s);
    } else if let Some(s) = bed.iter_mut().find(|s| !set.f_cut.is_empty() && id_of(s) == set.f_cut && usable(s)) {
        let was = s.pointer("/inlay/own").cloned().unwrap_or_else(|| {
            let keys = ["millingMode", "millingDepth", "toolId", "millDir", "millBackLast", "cutData", "stepCut"].iter().chain(&HOLD_KEYS).chain(&OTHER_KEYS);
            Value::Object(keys.filter_map(|k| Some((k.to_string(), s.get(*k)?.clone()))).collect())
        });
        cut_values(s, set, set.ft, id);
        s["inlay"]["own"] = was;
    }
}

// ------------------------------------------------------------------ layout of the male bed

/// Where the plug lies on its board (mm on the male bed)
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layout {
    /// lower left corner of the mirrored artwork
    pub art: P,
    /// cleared area: x0, y0, x1, y1
    pub area: [f64; 4],
    /// uncleared board is left around the area
    pub rim: bool,
}
pub fn layout(set: &Set, art: P) -> Layout {
    let m = set.margins();
    let (sw, sh) = (art[0] + m[0] + m[1], art[1] + m[2] + m[3]);
    let (right, top) = (set.mw - sw + m[0], set.mh - sh + m[2]);
    let at = match set.place.as_str() {
        "bl" => [m[0], m[2]],
        "br" => [right, m[2]],
        "tl" => [m[0], top],
        "tr" => [right, top],
        _ if set.area == "custom" => [(set.mw - sw) / 2.0 + m[0], (set.mh - sh) / 2.0 + m[2]],
        _ => [(set.mw - art[0]) / 2.0, (set.mh - art[1]) / 2.0],
    };
    let area = if set.area == "all" { [0.0, 0.0, set.mw, set.mh] } else { [at[0] - m[0], at[1] - m[2], at[0] + art[0] + m[1], at[1] + art[1] + m[3]] };
    let rim = area[0] > 0.5 || area[1] > 0.5 || set.mw - area[2] > 0.5 || set.mh - area[3] > 0.5;
    Layout { art: at, area, rim }
}

/// How far the centre of the end mill runs past the edge of the male board (mm)
pub fn over_edge(set: &Set, tools: &[Value]) -> f64 {
    tool(tools, set.male_clear()).map(|t| libdata::num(t, "diameter") / 2.0).filter(|r| *r > 0.0).unwrap_or(2.0)
}
/// The outline for the centre of the end mill. Where the cleared area ends at the edge of the board, the bit goes past it: a board is
/// never exactly as big as its number, and with the centre only on the edge posts stay at the corners
fn past_edge(set: &Set, l: &Layout, tools: &[Value]) -> [f64; 4] {
    let (o, a) = (over_edge(set, tools), l.area);
    let out = |gap: f64| if gap <= 0.5 { gap.max(0.0) + o } else { 0.0 };
    [a[0] - out(a[0]), a[1] - out(a[1]), a[2] + out(set.mw - a[2]), a[3] + out(set.mh - a[3])]
}

// ------------------------------------------------------------------ checks

#[derive(Clone, Copy, PartialEq, Eq, Debug, PartialOrd, Ord)]
pub enum Level {
    Error,
    Warn,
}
/// One finding: text key, values in mm (the text shows them in the chosen unit) and plain numbers
#[derive(Clone, Debug, PartialEq)]
pub struct Note {
    pub level: Level,
    pub key: &'static str,
    pub mm: Vec<(&'static str, f64)>,
    pub n: usize,
}
fn err(key: &'static str, mm: &[(&'static str, f64)]) -> Note {
    Note { level: Level::Error, key, mm: mm.to_vec(), n: 0 }
}
fn warn(key: &'static str, mm: &[(&'static str, f64)]) -> Note {
    Note { level: Level::Warn, key, mm: mm.to_vec(), n: 0 }
}
const EPS: f64 = 1e-6;

/// Checks of the female side (artwork, board, depths, bits)
pub fn check_female(set: &Set, art: &Art, tools: &[Value], bed: P) -> Vec<Note> {
    let mut out = Vec::new();
    let count = |mut x: Note, n: usize| {
        x.n = n;
        x
    };
    if art.shapes.is_empty() {
        out.push(err("inlay.e.noArt", &[]));
        return out;
    }
    if !art.crossings.is_empty() {
        let c = art.crossings[0];
        out.push(count(err("inlay.e.cross", &[("x", c[0]), ("y", c[1])]), art.crossings.len()));
    }
    if art.open > 0 {
        out.push(count(warn("inlay.e.open", &[]), art.open));
    }
    if art.other > 0 {
        out.push(count(warn("inlay.e.other", &[]), art.other));
    }
    if !(set.depth > 0.0) {
        out.push(err("inlay.e.depth", &[]));
    }
    if !(set.gap >= 0.0 && set.gap < set.depth) {
        out.push(err("inlay.e.gap", &[("d", set.depth)]));
    } else if set.gap < 0.1 {
        out.push(warn("inlay.e.gapSmall", &[]));
    }
    if !(set.clear >= 0.0) {
        out.push(err("inlay.e.clear", &[]));
    } else if set.clear < 0.2 {
        out.push(warn("inlay.e.clearSmall", &[]));
    }
    if set.ft <= set.depth {
        out.push(err("inlay.e.thickF", &[("t", set.ft), ("d", set.depth)]));
    } else if set.ft - set.depth < 2.0 {
        out.push(warn("inlay.e.thinF", &[("r", set.ft - set.depth)]));
    }
    let (x1, y1) = (art.min[0] + art.size[0], art.min[1] + art.size[1]);
    if art.min[0] < set.fx - 0.01 || art.min[1] < set.fy - 0.01 || x1 > set.fx + set.fw + 0.01 || y1 > set.fy + set.fh + 0.01 {
        out.push(err("inlay.e.sizeF", &[("w", set.fw), ("h", set.fh), ("aw", art.size[0]), ("ah", art.size[1])]));
    }
    if set.fx + set.fw > bed[0] + 0.01 || set.fy + set.fh > bed[1] + 0.01 {
        out.push(warn("inlay.e.bedF", &[("w", bed[0]), ("h", bed[1])]));
    }
    match tool(tools, &set.v_tool) {
        Some(t) if libdata::text(t, "type") == "taper" => out.push(err("inlay.e.taper", &[])),
        Some(t) if is_v(t) => {
            if cone_depth(t) + EPS < set.depth {
                out.push(err("inlay.e.vShort", &[("c", cone_depth(t)), ("d", set.depth)]));
            }
            if out.iter().all(|n| n.level != Level::Error) {
                let n = thin_parts(art, t, set.gap, 0.3);
                if n > 0 {
                    out.push(count(warn("inlay.e.thin", &[]), n));
                }
            }
        }
        _ => out.push(err("inlay.e.noV", &[])),
    }
    flute(&mut out, tools, &set.clear_tool, set.depth, true);
    second(&mut out, tools, &set.clear_tool, &set.clear_tool2, set.depth);
    if !set.f_cut.is_empty() {
        cut_bit(&mut out, tools, set, set.ft);
    }
    out
}
/// Does the outline of the finished piece fit on the board? (x0, y0, x1, y1 are measured on the bed)
pub fn check_outline(set: &Set, outline: &[P]) -> Option<Note> {
    let b = ext_of(outline)?;
    let (w, h) = (b[2] - b[0], b[3] - b[1]);
    let sizes = [("w", w), ("h", h), ("bw", set.fw), ("bh", set.fh)];
    if w > set.fw + 0.01 || h > set.fh + 0.01 {
        Some(warn("inlay.e.outBig", &sizes))
    } else if b[0] < set.fx - 0.01 || b[1] < set.fy - 0.01 || b[2] > set.fx + set.fw + 0.01 || b[3] > set.fy + set.fh + 0.01 {
        Some(warn("inlay.e.outOff", &sizes))
    } else {
        None
    }
}
/// Where in the wizard a finding can be put right: step and group of fields; None = in the drawing. `male` = a check of the plug
pub fn place_of(n: &Note, set: &Set, male: bool) -> Option<(usize, &'static str)> {
    let size = |k: &str| n.mm.iter().find(|v| v.0 == k).map_or(0.0, |v| v.1);
    Some(match n.key {
        "inlay.e.depth" | "inlay.e.gap" | "inlay.e.gapSmall" | "inlay.e.clear" | "inlay.e.clearSmall" => (0, "set"),
        "inlay.e.thickF" | "inlay.e.thinF" | "inlay.e.bedF" | "inlay.e.outBig" => (0, "mat"),
        "inlay.e.sizeF" if size("aw") > set.fw + 0.01 || size("ah") > set.fh + 0.01 => (0, "mat"),
        "inlay.e.sizeF" | "inlay.e.outOff" => (0, "place"),
        "inlay.e.thickM" | "inlay.e.backing" | "inlay.e.sizeM" | "inlay.e.bedM" => (1, "mat"),
        "inlay.e.margin" => (1, "area"),
        "inlay.e.rim" => (1, "cut"),
        "inlay.e.cutTool" | "inlay.e.cutFlute" => (usize::from(male), "cut"),
        "inlay.e.noV" | "inlay.e.taper" | "inlay.e.vShort" | "inlay.e.thin" => (usize::from(male && !set.same_v), "tools"),
        "inlay.e.vDiffer" => (1, "tools"),
        "inlay.e.flute" | "inlay.e.notFlat" | "inlay.e.noClear" | "inlay.e.second" => (usize::from(male && !set.same_clear), "tools"),
        _ => return None,
    })
}
/// Can this end mill cut the board out?
fn cut_bit(out: &mut Vec<Note>, tools: &[Value], set: &Set, thick: f64) {
    match tool(tools, set.cut_bit()) {
        Some(t) if is_flat(t) => {
            let f = libdata::num(t, "fluteLen");
            if f > 0.0 && f + EPS < thick {
                out.push(warn("inlay.e.cutFlute", &[("f", f), ("d", thick)]));
            }
        }
        _ => out.push(err("inlay.e.cutTool", &[])),
    }
}
/// Can the second end mill follow the first one? If not, it is left out
fn second(out: &mut Vec<Note>, tools: &[Value], first: &str, id: &str, depth: f64) {
    if id.is_empty() {
        return;
    }
    if smaller(tools, first).any(|t| id_of(t) == id) {
        flute(out, tools, id, depth, false);
    } else {
        out.push(warn("inlay.e.second", &[]));
    }
}
/// end mills that can follow this one
pub fn smaller<'a>(tools: &'a [Value], first: &str) -> impl Iterator<Item = &'a Value> {
    let d = tool(tools, first).map_or(0.0, |t| libdata::num(t, "diameter"));
    tools.iter().filter(move |t| is_flat(t) && libdata::num(t, "diameter") < d - EPS)
}
/// Is the clearing bit usable and are its flutes long enough?
fn flute(out: &mut Vec<Note>, tools: &[Value], id: &str, depth: f64, slow: bool) {
    match tool(tools, id) {
        Some(t) if is_flat(t) => {
            let f = libdata::num(t, "fluteLen");
            if f > 0.0 && f + EPS < depth {
                out.push(warn("inlay.e.flute", &[("f", f), ("d", depth)]));
            }
        }
        Some(_) => out.push(err("inlay.e.notFlat", &[])),
        None if slow => out.push(warn("inlay.e.noClear", &[])),
        None => {}
    }
}
/// smallest margin: the end mill must get once around the artwork
pub fn min_margin(set: &Set, tools: &[Value]) -> f64 {
    let flat = tool(tools, set.male_v()).filter(|t| is_v(t)).map_or(0.0, |t| flat_reach(&options(t, set.total(), set.start())).0);
    flat + tool(tools, set.male_clear()).map_or(0.0, |t| libdata::num(t, "diameter"))
}
/// Checks of the male side
pub fn check_male(set: &Set, art: &Art, tools: &[Value], bed: P) -> Vec<Note> {
    let mut out = Vec::new();
    if set.mt <= set.total() {
        out.push(err("inlay.e.thickM", &[("t", set.mt), ("d", set.total())]));
    } else if set.backing() < 3.0 {
        out.push(warn("inlay.e.backing", &[("r", set.backing())]));
    }
    let need = set.suggested(art.size);
    // for "entire material" the margin is only a minimum around the artwork
    if set.mw + 0.01 < need[0] || set.mh + 0.01 < need[1] {
        out.push(err("inlay.e.sizeM", &[("w", need[0]), ("h", need[1])]));
    }
    if set.mw > bed[0] + 0.01 || set.mh > bed[1] + 0.01 {
        out.push(warn("inlay.e.bedM", &[("w", bed[0]), ("h", bed[1])]));
    }
    let need = min_margin(set, tools);
    if set.margins().iter().any(|m| *m + EPS < need) {
        out.push(err("inlay.e.margin", &[("m", need)]));
    }
    // the cone has to be as high as the plug is milled deep, otherwise the shank side of the bit leaves the plug too wide
    if set.same_v {
        if let Some(t) = tool(tools, &set.v_tool).filter(|t| is_v(t) && cone_depth(t) + EPS < set.total()) {
            out.push(err("inlay.e.vShort", &[("c", cone_depth(t)), ("d", set.total())]));
        }
    } else {
        match (tool(tools, &set.v_tool), tool(tools, &set.m_v_tool)) {
            (Some(a), Some(b)) if is_v(a) && is_v(b) => {
                if (libdata::num(a, "angle") - libdata::num(b, "angle")).abs() > 0.01 || (libdata::num(a, "tipDia") - libdata::num(b, "tipDia")).abs() > 0.05 {
                    out.push(err("inlay.e.vDiffer", &[]));
                } else if cone_depth(b) + EPS < set.total() {
                    out.push(err("inlay.e.vShort", &[("c", cone_depth(b)), ("d", set.total())]));
                }
            }
            (_, b) => out.push(err(if b.is_some_and(|t| libdata::text(t, "type") == "taper") { "inlay.e.taper" } else { "inlay.e.noV" }, &[])),
        }
    }
    let l = layout(set, art.size);
    if !(set.same_clear && set.male_clear().is_empty()) {
        flute(&mut out, tools, set.male_clear(), set.total(), !set.same_clear);
    }
    if !(set.same_clear && set.male_clear2().is_empty()) {
        second(&mut out, tools, set.male_clear(), set.male_clear2(), set.total());
    }
    if set.cuts_male(&l) {
        cut_bit(&mut out, tools, set, set.mt);
    }
    if l.rim && !set.cutout {
        out.push(warn("inlay.e.rim", &[]));
    }
    out
}

// ------------------------------------------------------------------ how much an end mill clears

/// Squared distance of every cell to the next cell that is set (in cells), exact (Felzenszwalb and Huttenlocher)
fn distances(on: &[bool], nx: usize, ny: usize) -> Vec<f32> {
    const FAR: f32 = 1e12;
    let line = |f: &[f32], out: &mut [f32], v: &mut Vec<usize>, z: &mut Vec<f32>| {
        v.clear();
        z.clear();
        for q in 0..f.len() {
            if f[q] >= FAR {
                continue;
            }
            let g = f[q] + (q * q) as f32;
            while let Some(&k) = v.last() {
                let s = (g - f[k] - (k * k) as f32) / (2 * (q - k)) as f32;
                if s > *z.last().unwrap() {
                    v.push(q);
                    z.push(s);
                    break;
                }
                v.pop();
                z.pop();
            }
            if v.is_empty() {
                v.push(q);
                z.push(f32::NEG_INFINITY);
            }
        }
        let mut k = 0;
        for (q, o) in out.iter_mut().enumerate() {
            if v.is_empty() {
                *o = FAR;
                continue;
            }
            while k + 1 < v.len() && z[k + 1] < q as f32 {
                k += 1;
            }
            let d = q as f32 - v[k] as f32;
            *o = d * d + f[v[k]];
        }
    };
    let mut d: Vec<f32> = on.iter().map(|&b| if b { 0.0 } else { FAR }).collect();
    let (mut v, mut z) = (Vec::new(), Vec::new());
    let (mut col, mut out) = (vec![0.0; ny], vec![0.0; ny]);
    for i in 0..nx {
        for j in 0..ny {
            col[j] = d[j * nx + i];
        }
        line(&col, &mut out, &mut v, &mut z);
        for j in 0..ny {
            d[j * nx + i] = out[j];
        }
    }
    let mut row = vec![0.0; nx];
    for j in 0..ny {
        line(&d[j * nx..(j + 1) * nx], &mut row, &mut v, &mut z);
        d[j * nx..(j + 1) * nx].copy_from_slice(&row);
    }
    d
}
/// How much of the flat floor end mills of these diameters reach (0..1 each): of the pocket, or with `area` of the floor around
/// the plug (x0, y0, x1, y1 in the coordinates of the outlines). None = there is no flat floor
pub fn cleared(loops: &[Vec<P>], area: Option<[f64; 4]>, d_flat: f64, bits: &[f64]) -> Option<Vec<f64>> {
    let big = bits.iter().fold(0.0f64, |a, b| a.max(*b)) / 2.0;
    let mut b = area.unwrap_or([f64::MAX, f64::MAX, f64::MIN, f64::MIN]);
    if area.is_none() {
        for p in loops.iter().flatten() {
            b = [b[0].min(p[0]), b[1].min(p[1]), b[2].max(p[0]), b[3].max(p[1])];
        }
    }
    let pad = if area.is_some() { big + d_flat + 1.0 } else { 0.5 };
    let (w, h) = (b[2] - b[0] + 2.0 * pad, b[3] - b[1] + 2.0 * pad);
    if !(w > 0.0 && h > 0.0) {
        return None;
    }
    let c = (w.max(h) / 1400.0).max(0.05);
    let (nx, ny) = ((w / c).ceil() as usize, (h / c).ceil() as usize);
    let (x0, y0) = (b[0] - pad, b[1] - pad);
    // true = wood that stays: outside of the pocket, or the plug
    let mut wall = vec![area.is_none(); nx * ny];
    let mut xs: Vec<f64> = Vec::new();
    for j in 0..ny {
        let y = y0 + (j as f64 + 0.5) * c;
        xs.clear();
        for l in loops {
            for i in 0..l.len() {
                let (p, q) = (l[i], l[(i + 1) % l.len()]);
                if (p[1] > y) != (q[1] > y) {
                    xs.push(p[0] + (q[0] - p[0]) * (y - p[1]) / (q[1] - p[1]));
                }
            }
        }
        xs.sort_by(f64::total_cmp);
        for s in xs.chunks_exact(2) {
            let at = |x: f64| ((x - x0) / c - 0.5).ceil().clamp(0.0, nx as f64) as usize;
            wall[j * nx + at(s[0])..j * nx + at(s[1])].fill(area.is_some());
        }
    }
    let d = distances(&wall, nx, ny);
    let far = |mm: f64| ((mm / c) * (mm / c)) as f32;
    let inside = |k: usize| area.is_none_or(|a| {
        let (x, y) = (x0 + ((k % nx) as f64 + 0.5) * c, y0 + ((k / nx) as f64 + 0.5) * c);
        x >= a[0] && x <= a[2] && y >= a[1] && y <= a[3]
    });
    let floor: Vec<usize> = (0..nx * ny).filter(|&k| d[k] >= far(d_flat + c / 2.0) && inside(k)).collect();
    if (floor.len() as f64) * c * c < 1.0 {
        return None;
    }
    Some(
        bits.iter()
            .map(|bit| {
                let r = bit / 2.0;
                let centre: Vec<bool> = d.iter().map(|&v| v >= far(d_flat + r)).collect();
                let e = distances(&centre, nx, ny);
                // a cell beside the edge is only half in reach
                floor.iter().filter(|&&k| e[k] <= far(r + c)).count() as f64 / floor.len() as f64
            })
            .collect(),
    )
}
/// distance from the wall where the floor of pocket or plug begins
pub fn flat_from(t: &Value, depth: f64, start: f64) -> f64 {
    flat_reach(&options(t, depth, start)).0
}

// ------------------------------------------------------------------ making the shapes

/// What both pieces looked like: per outline number of points, area, width, height and place within the group. Moving the
/// whole piece changes nothing
fn signature(shapes: &[&Value]) -> Vec<[f64; 6]> {
    let own: Vec<Value> = shapes.iter().map(|s| (*s).clone()).collect();
    let Some(g) = group_bounds(&own) else { return vec![] };
    let r = |v: f64| (v * 1e4).round() / 1e4;
    own.iter()
        .map(|s| {
            let l = outline(s);
            let b = crate::shapes::shape_bounds(s).unwrap_or(Bounds { min_x: 0.0, min_y: 0.0, max_x: 0.0, max_y: 0.0 });
            [l.len() as f64, r(polygon_area(&l).abs()), r(b.max_x - b.min_x), r(b.max_y - b.min_y), r(b.min_x - g.min_x), r(b.min_y - g.min_y)]
        })
        .collect()
}
fn same_signature(a: &[[f64; 6]], b: &[[f64; 6]]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut free: Vec<&[f64; 6]> = b.iter().collect();
    a.iter().all(|x| {
        let hit = free.iter().position(|y| x[0] == y[0] && (x[1] - y[1]).abs() < 0.05 + x[1].abs() * 1e-5 && (2..6).all(|k| (x[k] - y[k]).abs() < 0.02));
        hit.map(|i| free.swap_remove(i)).is_some()
    })
}
/// Depth, start depth and the geometry of the V-bit: what decides about the fit. Feeds and speeds do not count
fn cut_key(shapes: &[&Value], tools: &[Value]) -> String {
    let n = |s: &Value, k: &str| s.get(k).and_then(Value::as_f64).unwrap_or(0.0);
    let set: BTreeSet<String> = shapes
        .iter()
        .map(|s| {
            let bit = tool(tools, libdata::text(s, "toolId")).map_or("-".to_string(), |t| format!("{}/{}/{}", n(t, "angle"), n(t, "tipDia"), n(t, "diameter")));
            format!("{}|{:.3}|{:.3}|{bit}", libdata::text(s, "millingMode"), n(s, "millingDepth"), n(s, "vStart"))
        })
        .collect();
    set.into_iter().collect::<Vec<_>>().join(";")
}

fn tag(id: &str, part: &str) -> Value {
    json!({ "id": id, "part": part })
}
/// (id, part) of a shape that belongs to an inlay
pub fn tag_of(s: &Value) -> Option<(&str, &str)> {
    let t = s.get("inlay")?;
    Some((t.get("id")?.as_str()?, t.get("part")?.as_str()?))
}
fn put(s: &mut Value, k: &str, v: Value) {
    if let Some(o) = s.as_object_mut() {
        o.insert(k.into(), v);
    }
}
fn drop_keys(s: &mut Value, keys: &[&str]) {
    if let Some(o) = s.as_object_mut() {
        for k in keys {
            o.shift_remove(*k);
        }
    }
}
fn set_tool(s: &mut Value, key: &str, id: &str) {
    if id.is_empty() {
        drop_keys(s, &[key]);
    } else {
        put(s, key, json!(id));
    }
}
/// The artwork becomes the pocket; its outlines stay untouched
pub fn make_female(s: &mut Value, set: &Set, id: &str) {
    if libdata::text(s, "toolId") != set.v_tool {
        drop_keys(s, &["cutData", "stepCut"]);
    }
    put(s, "millingMode", json!("vcarve"));
    put(s, "millingDepth", json!(-set.depth));
    set_tool(s, "toolId", &set.v_tool);
    set_tool(s, "vClearToolId", &set.clear_tool);
    set_tool(s, "vClearToolId2", &set.clear_tool2);
    // a start height, tabs, further operations or an extra depth would spoil the fit
    drop_keys(s, &["millStart", "tabs", "tabN", "tabPts", "tabMode", "ops", "restToolId"]);
    // a flat tip leaves wood in thin places: both pieces make room there for each other
    put(s, "vArea", json!("fit"));
    put(s, "vStart", json!(set.start()));
    // one run along the centre line: sharp corners, and both pieces have the same walls there
    if s.get("vCenter").is_none() {
        put(s, "vCenter", json!(true));
    }
    put(s, "inlay", tag(id, "f"));
}

fn px_points(l: &[P]) -> Vec<Value> {
    l.iter().map(|p| json!({ "x": p[0] * MM_TO_PX, "y": p[1] * MM_TO_PX })).collect()
}
fn polyline(id: String, points: Vec<Value>, extra: Value) -> Value {
    let mut s = json!({ "id": id, "type": "polyline", "points": points, "closed": true, "x": 0, "y": 0, "w": 0, "h": 0, "rotation": 0 });
    for (k, v) in extra.as_object().into_iter().flatten() {
        put(&mut s, k, v.clone());
    }
    crate::shapes::update_polyline_bounds(&mut s);
    s
}

/// The male bed: outline of the cleared area (with the link), mirrored plugs, cut-out. `old` = the pieces made before: their
/// feeds stay as long as the bit is the same, and an outline drawn by hand stays too
pub fn make_male(art: &Art, set: &Set, tools: &[Value], id: &str, female: &[&Value], outline: Option<&[P]>, old: &[Value], seed: &mut u64) -> Vec<Value> {
    let l = layout(set, art.size);
    let of = |part: &str| old.iter().find(|s| tag_of(s).is_some_and(|t| t.1 == part));
    // values of a bit chosen by hand for the old pieces
    let keep = |new: &mut Value, was: Option<&Value>| {
        let Some(was) = was.filter(|w| libdata::text(w, "toolId") == libdata::text(new, "toolId")) else { return };
        for k in ["cutData", "stepCut"] {
            if let Some(v) = was.get(k) {
                put(new, k, v.clone());
            }
        }
    };
    let mut milled = Map::new();
    milled.insert("millingMode".into(), json!("vplug"));
    milled.insert("millingDepth".into(), json!(-set.total()));
    milled.insert("vStart".into(), json!(set.start()));
    milled.insert("vCenter".into(), json!(true));
    if !set.male_v().is_empty() {
        milled.insert("toolId".into(), json!(set.male_v()));
    }
    if !set.male_clear().is_empty() {
        milled.insert("vClearToolId".into(), json!(set.male_clear()));
        if !set.male_clear2().is_empty() {
            milled.insert("vClearToolId2".into(), json!(set.male_clear2()));
        }
    }
    let group = format!("grp-{}", new_id(seed));
    milled.insert("groupId".into(), json!(group));
    // mirrored within its own box: x → max − x
    let map = |x: f64, y: f64| ((art.min[0] + art.size[0] - x / MM_TO_PX + l.art[0]) * MM_TO_PX, (y / MM_TO_PX - art.min[1] + l.art[1]) * MM_TO_PX);
    let f = |v: &Value, k: &str| v.get(k).and_then(Value::as_f64).unwrap_or(0.0);
    let mut plugs = Vec::new();
    for s in &art.shapes {
        let mut extra = Value::Object(milled.clone());
        put(&mut extra, "vArea", json!("in"));
        put(&mut extra, "inlay", tag(id, "m"));
        let mut p = if libdata::text(s, "type") == "circle" {
            let (x, y) = map(f(s, "x"), f(s, "y"));
            let mut c = json!({ "id": new_id(seed), "type": "circle", "x": x, "y": y, "w": f(s, "w"), "h": f(s, "w"), "rotation": 0 });
            for (k, v) in extra.as_object().unwrap() {
                put(&mut c, k, v.clone());
            }
            c
        } else {
            let pts = s.get("points").and_then(Value::as_array).cloned().unwrap_or_default();
            let pts = pts.iter().rev().map(|q| map(f(q, "x"), f(q, "y"))).map(|(x, y)| json!({ "x": x, "y": y })).collect();
            polyline(new_id(seed), pts, extra)
        };
        keep(&mut p, of("m"));
        plugs.push(p);
    }
    // outline of the area; one drawn by hand keeps its place around the artwork
    let by_hand = of("b").filter(|b| b.pointer("/inlay/bs").is_some_and(|v| *v != json!(signature(&[b])))).and_then(|b| {
        let was: Vec<Value> = old.iter().filter(|s| tag_of(s).is_some_and(|t| t.1 == "m")).cloned().collect();
        let (g, pts) = (group_bounds(&was)?, b.get("points")?.as_array()?);
        let d = [l.art[0] * MM_TO_PX - g.min_x, l.art[1] * MM_TO_PX - g.min_y];
        Some(pts.iter().map(|q| json!({ "x": f(q, "x") + d[0], "y": f(q, "y") + d[1] })).collect::<Vec<_>>())
    });
    let own = by_hand.is_some();
    let area = by_hand.unwrap_or_else(|| px_points(&round_rect(past_edge(set, &l, tools), 0.0)));
    let mut extra = Value::Object(milled);
    put(&mut extra, "vArea", json!("bound"));
    let mut bound = polyline(new_id(seed), area, extra);
    keep(&mut bound, of("m"));
    let mut link = tag(id, "b");
    link["set"] = serde_json::to_value(set).unwrap_or(Value::Null);
    link["fs"] = json!(signature(female));
    link["fk"] = json!(cut_key(female, tools));
    let m: Vec<&Value> = plugs.iter().collect();
    link["ms"] = json!(signature(&m));
    link["mk"] = json!(cut_key(&m, tools));
    link["bits"] = crate::inlaycut::snapshot(set, tools);
    link["bs"] = if own { Value::Array(vec![]) } else { json!(signature(&[&bound])) };
    put(&mut bound, "inlay", link);
    let mut out = vec![bound];
    out.extend(plugs);
    if set.cuts_male(&l) && !set.cut_bit().is_empty() {
        // on the outline itself: everything inside is already cleared, the groove runs outside of it
        let mut c = polyline(new_id(seed), px_points(&male_outline(set, art, &l, outline)), json!({ "toolId": set.cut_bit(), "groupId": group }));
        if let Some(was) = of("c") {
            keep(&mut c, Some(was));
        }
        cut_values(&mut c, set, set.mt, id);
        // tabs moved by hand stay as long as the wizard is not asked for something else
        let same_hold = of("b").is_some_and(|b| hold_of(&b["inlay"]["set"]) == set.hold);
        if let Some(was) = of("c").filter(|_| same_hold) {
            for k in HOLD_KEYS {
                match was.get(k) {
                    Some(v) => put(&mut c, k, v.clone()),
                    None => drop_keys(&mut c, &[k]),
                }
            }
        }
        out.push(c);
    }
    out
}

/// How the piece is held, from stored settings; older versions always left tabs
fn hold_of(set: &Value) -> &str {
    set.get("hold").and_then(Value::as_str).unwrap_or("tabs")
}

// ------------------------------------------------------------------ the linked operation

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    Ok,
    /// the pocket was changed: the plug has to be made again
    Stale,
    /// the plug itself was changed by hand and no longer fits
    Edited,
    /// a bit has another shape in the Library now
    Bit,
}
/// One inlay of the project
#[derive(Clone, Debug)]
pub struct Link {
    pub id: String,
    pub set: Set,
    pub female: usize,
    pub male: usize,
    pub state: State,
}
fn parts<'a>(p: &'a Project, bed: usize, id: &str, part: &str) -> Vec<&'a Value> {
    p.beds[bed].iter().filter(|s| tag_of(s) == Some((id, part))).collect()
}
/// Numbers of the shapes with one of these parts on a bed
pub fn numbers(p: &Project, bed: usize, id: &str, which: &str) -> BTreeSet<usize> {
    p.beds.get(bed).into_iter().flatten().enumerate().filter(|(_, s)| tag_of(s).is_some_and(|t| t.0 == id && which.contains(t.1))).map(|(i, _)| i).collect()
}
/// All complete inlays (outline and pocket are there)
pub fn links(p: &Project, tools: &[Value]) -> Vec<Link> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for (male, bed) in p.beds.iter().enumerate() {
        for b in bed {
            let Some((id, "b")) = tag_of(b) else { continue };
            let Some(female) = (0..p.beds.len()).find(|&i| p.beds[i].iter().any(|s| tag_of(s) == Some((id, "f")))) else { continue };
            if !seen.insert(id.to_string()) {
                continue;
            }
            let link = &b["inlay"];
            let mut set: Set = serde_json::from_value(link["set"].clone()).unwrap_or_default();
            set.hold = hold_of(&link["set"]).to_string();
            let sig = |k: &str| serde_json::from_value::<Vec<[f64; 6]>>(link[k].clone()).unwrap_or_default();
            let (f, m) = (parts(p, female, id, "f"), parts(p, male, id, "m"));
            let mut key = m.clone();
            key.push(b);
            let state = if bits(&f).is_none() || set.same_clear && bits(&key).is_some() && bits(&f) != bits(&key) {
                // other end mills for the pocket: the plug would still be cut with the old ones
                State::Stale
            } else if bits(&key).is_none() {
                // outline and plugs have to be cleared together
                State::Edited
            } else if !same_signature(&signature(&f), &sig("fs")) || link["fk"] != json!(cut_key(&f, tools)) {
                State::Stale
            } else if !same_signature(&signature(&m), &sig("ms")) || link["mk"] != json!(cut_key(&key, tools)) {
                State::Edited
            } else if !crate::inlaycut::reshaped(&link["bits"], tools).is_empty() {
                State::Bit
            } else {
                State::Ok
            };
            out.push(Link { id: id.to_string(), set, female, male, state });
        }
    }
    out
}

/// Board of the inlay piece on this bed: x, y, width, height, thickness, and whether nothing else lies on the bed
pub fn board_of(p: &Project, bed: usize) -> Option<([f64; 5], bool)> {
    let shapes = p.beds.get(bed)?;
    let link = |s: &Value| Some(serde_json::from_value::<Set>(s.get("inlay")?.get("set")?.clone()).ok()?);
    let ids: HashSet<&str> = shapes.iter().filter_map(|s| tag_of(s).map(|t| t.0)).collect();
    // several inlays on one bed: which board counts cannot be told
    let id = ids.iter().next().filter(|_| ids.len() == 1)?;
    if let Some(s) = shapes.iter().find(|s| tag_of(s).is_some_and(|t| t.1 == "b")).and_then(link) {
        return (s.mw > 0.0 && s.mh > 0.0).then(|| ([0.0, 0.0, s.mw, s.mh, s.mt], shapes.iter().all(|s| tag_of(s).is_some())));
    }
    let s = p.beds.iter().flatten().find(|s| tag_of(s) == Some((id, "b"))).and_then(link)?;
    (s.fw > 0.0 && s.fh > 0.0).then_some(([s.fx, s.fy, s.fw, s.fh, s.ft], false))
}

/// The end mills of these shapes, if all have the same ones
fn bits<'a>(shapes: &[&'a Value]) -> Option<[&'a str; 2]> {
    let of = |s: &'a Value| [libdata::text(s, "vClearToolId"), libdata::text(s, "vClearToolId2")];
    let first = of(shapes.first()?);
    shapes.iter().all(|s| of(s) == first).then_some(first)
}

/// Settings with what was changed at the pocket itself since (depth, bits)
pub fn taken_over(p: &Project, l: &Link, tools: &[Value]) -> Set {
    let mut set = l.set.clone();
    let f = parts(p, l.female, &l.id, "f");
    if let Some(d) = f.first().and_then(|s| s.get("millingDepth")).and_then(Value::as_f64).filter(|d| *d != 0.0) {
        if (d.abs() - set.depth).abs() > 1e-6 {
            set.depth = d.abs();
        }
    }
    if let Some(s) = f.first() {
        let v = libdata::text(s, "toolId");
        if !v.is_empty() {
            set.v_tool = v.to_string();
        }
        // other end mills chosen for the plug by hand stay; otherwise it follows the pocket
        let mut m = parts(p, l.male, &l.id, "m");
        m.extend(parts(p, l.male, &l.id, "b"));
        if let Some([a, b]) = bits(&m).filter(|b| *b != [set.male_clear(), set.male_clear2()] && bits(&f) != Some(*b)) {
            (set.same_clear, set.m_clear_tool, set.m_clear_tool2) = (false, a.to_string(), b.to_string());
        }
        set.clear_tool = libdata::text(s, "vClearToolId").to_string();
        set.clear_tool2 = libdata::text(s, "vClearToolId2").to_string();
    }
    // a direction chosen at a cut-out by hand stays
    if let Some(d) = parts(p, l.female, &l.id, "c").into_iter().chain(parts(p, l.male, &l.id, "c")).map(|s| libdata::text(s, "millDir")).find(|d| *d != set.cut_dir) {
        set.cut_dir = d.to_string();
    }
    // the outline for the cut-out was deleted
    if !matches!(set.f_cut.as_str(), "" | "rect") && !p.beds[l.female].iter().any(|s| id_of(s) == set.f_cut) {
        set.f_cut.clear();
    }
    // the pocket was moved on the bed: it stays there
    let own: Vec<Value> = f.iter().map(|s| (*s).clone()).collect();
    if let Some(b) = group_bounds(&own) {
        let now = [b.min_x / MM_TO_PX, b.min_y / MM_TO_PX];
        let at = set.female_at([b.max_x / MM_TO_PX - now[0], b.max_y / MM_TO_PX - now[1]], now);
        if set.f_place.is_empty() || (at[0] - now[0]).abs() > 0.01 || (at[1] - now[1]).abs() > 0.01 {
            set.f_place = "free".into();
            set.f_off = [now[0] - set.fx, now[1] - set.fy];
        }
    }
    // the feeds and depths it was made with stay
    let mine: Vec<&Value> = p.beds.iter().flatten().filter(|s| tag_of(s).is_some_and(|t| t.0 == l.id)).collect();
    let old = snap_of(&mine).is_null();
    if let Some(s) = f.first().filter(|_| old) {
        set.allow = libdata::num(s, "finishAllow").max(0.0);
        set.clear_dir = crate::inputs::clean_mill_dir(&json!(libdata::text(s, "millDir"))).to_string();
    }
    crate::inlaycut::keep(&mut set, snap_of(&mine), &mine, tools);
    set
}
/// the bits as they were when the pieces were made
fn snap_of<'a>(shapes: &[&'a Value]) -> &'a Value {
    shapes.iter().find_map(|s| s.pointer("/inlay/bits")).unwrap_or(&Value::Null)
}
/// (bits with other feeds or speeds in the Library than this inlay was made with, bits that have another shape now)
pub fn changed_bits(p: &Project, l: &Link, tools: &[Value]) -> (Vec<String>, Vec<String>) {
    let mine: Vec<&Value> = p.beds.iter().flatten().filter(|s| tag_of(s).is_some_and(|t| t.0 == l.id)).collect();
    let snap = snap_of(&mine);
    (crate::inlaycut::keep(&mut l.set.clone(), snap, &mine, tools), crate::inlaycut::reshaped(snap, tools))
}

/// Bring the artwork to its place on the female board. What lies around it on the bed (the outline of a lid, for instance)
/// moves along, so that the drawing keeps together
fn move_to_place(bed: &mut [Value], src: &[usize], set: &Set) {
    let own: Vec<Value> = src.iter().map(|&i| bed[i].clone()).collect();
    let Some(b) = group_bounds(&own) else { return };
    let now = [b.min_x / MM_TO_PX, b.min_y / MM_TO_PX];
    let at = set.female_at([b.max_x / MM_TO_PX - now[0], b.max_y / MM_TO_PX - now[1]], now);
    let d = [(at[0] - now[0]) * MM_TO_PX, (at[1] - now[1]) * MM_TO_PX];
    if d[0].abs() < 1e-6 && d[1].abs() < 1e-6 {
        return;
    }
    for (i, s) in bed.iter_mut().enumerate() {
        let near = || shape_bounds(s).is_some_and(|o| o.min_x < b.max_x && o.max_x > b.min_x && o.min_y < b.max_y && o.max_y > b.min_y);
        if src.contains(&i) || near() {
            translate_shape(s, d[0], d[1]);
        }
    }
}

/// Make or remake an inlay as ONE step of undo. `src` = numbers of the artwork on the female bed, `link` = the inlay to remake.
/// Answer: number of the male bed
pub fn build(ed: &mut Editor, p: &mut Project, set: &Set, src: &BTreeSet<usize>, link: Option<&Link>, tools: &[Value]) -> Option<usize> {
    let female = link.map_or(p.active, |l| l.female);
    let list: Vec<usize> = src.iter().copied().filter(|&i| p.beds[female].get(i).is_some_and(usable)).collect();
    if list.is_empty() {
        return None;
    }
    let before = p.beds.clone();
    let id = link.map_or_else(|| new_id(&mut ed.seed), |l| l.id.clone());
    move_to_place(&mut p.beds[female], &list, set);
    for &i in &list {
        make_female(&mut p.beds[female][i], set, &id);
    }
    let art: Vec<Value> = list.iter().map(|&i| p.beds[female][i].clone()).collect();
    let refs: Vec<&Value> = art.iter().collect();
    let read = Art::read(&refs);
    let cut = female_outline(set, &p.beds[female], read.min, &read);
    let mut set = set.clone();
    set.follow_outline(&read, cut.as_deref());
    let set = &set;
    female_cut(&mut p.beds[female], set, &read, &id, &mut ed.seed);
    let male = match link {
        Some(l) => l.male,
        None => p.add_bed(),
    };
    let mine = |s: &Value| tag_of(s).is_some_and(|t| t.0 == id && t.1 != "f");
    let old: Vec<Value> = p.beds[male].iter().filter(|s| mine(s)).cloned().collect();
    let new = make_male(&read, set, tools, &id, &refs, cut.as_deref(), &old, &mut ed.seed);
    p.beds[male].retain(|s| !mine(s));
    p.beds[male].extend(new);
    for s in p.beds.iter_mut().flatten().filter(|s| tag_of(s).is_some_and(|t| t.0 == id)) {
        crate::inlaycut::apply(s, set, tools);
    }
    keep_names(p, &before, &id);
    ed.record_free(p, before);
    ed.sel.clear();
    Some(male)
}

/// Made again: the names typed in the toolpath list and the cuts switched off there stay
fn keep_names(p: &mut Project, before: &[Vec<Value>], id: &str) {
    for (bed, old) in p.beds.iter_mut().zip(before) {
        let old: Vec<(&str, &Value)> = old.iter().filter_map(|s| tag_of(s).filter(|t| t.0 == id).map(|t| (t.1, s))).collect();
        for s in bed.iter_mut() {
            let Some(part) = tag_of(s).filter(|t| t.0 == id).map(|t| t.1.to_string()) else { continue };
            for (key, same) in [("pathName", part == "c"), ("pathOff", true)] {
                // a name counts for the whole piece, but the cut-out has its own
                let v = old.iter().filter(|o| if same { o.0 == part } else { o.0 != "c" }).find_map(|o| o.1.get(key));
                if let Some(v) = v.filter(|_| s.get(key).is_none()) {
                    put(s, key, v.clone());
                }
            }
        }
    }
}

/// Cut the link: both pieces stay as they are
pub fn unlink(ed: &mut Editor, p: &mut Project, id: &str) {
    let before = p.beds.clone();
    for s in p.beds.iter_mut().flatten() {
        if tag_of(s).is_some_and(|t| t.0 == id) {
            drop_keys(s, &["inlay"]);
        }
    }
    ed.record_free(p, before);
}
