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
use crate::shapes::{group_bounds, is_closed_shape, shape_to_paths, Bounds};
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
    pub depth: f64,
    pub gap: f64,
    pub clear: f64,
    /// ids in the tool library; empty clearing bit = the V-bit clears on its own
    pub clear_tool: String,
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
    pub cutout: bool,
}
impl Default for Set {
    fn default() -> Self {
        Set {
            fw: 300.0, fh: 200.0, ft: 19.05, fx: 0.0, fy: 0.0, depth: 3.81, gap: 0.508, clear: 1.016, clear_tool: String::new(), v_tool: String::new(),
            mw: 0.0, mh: 0.0, mt: 12.7, margin: 12.7, sides: [12.7; 4], area: "min".into(), place: "center".into(),
            same_v: true, same_clear: true, m_v_tool: String::new(), m_clear_tool: String::new(), cutout: true,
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
    matches!(libdata::text(t, "type"), "" | "endmill" | "bullnose" | "facemill") && libdata::num(t, "diameter") > 0.0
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
        out.push(err("inlay.e.sizeF", &[("w", set.fw), ("h", set.fh)]));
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
    out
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
    let cut = set.cutout && l.rim;
    if !(set.same_clear && set.male_clear().is_empty()) {
        flute(&mut out, tools, set.male_clear(), if cut { set.mt } else { set.total() }, !set.same_clear);
    }
    if cut && tool(tools, set.male_clear()).is_none() {
        out.push(err("inlay.e.cutTool", &[]));
    }
    if l.rim && !set.cutout {
        out.push(warn("inlay.e.rim", &[]));
    }
    out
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
    // a start height, tabs, further operations or an extra depth would spoil the fit
    drop_keys(s, &["vStart", "vArea", "millStart", "tabs", "tabN", "tabPts", "tabMode", "ops", "restToolId"]);
    // one run along the centre line: sharp corners, and both pieces have the same walls there
    if s.get("vCenter").is_none() {
        put(s, "vCenter", json!(true));
    }
    put(s, "inlay", tag(id, "f"));
}

fn rect_points(a: [f64; 4]) -> Vec<Value> {
    [[a[0], a[1]], [a[2], a[1]], [a[2], a[3]], [a[0], a[3]]].iter().map(|p| json!({ "x": p[0] * MM_TO_PX, "y": p[1] * MM_TO_PX })).collect()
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
pub fn make_male(art: &Art, set: &Set, tools: &[Value], id: &str, female: &[&Value], old: &[Value], seed: &mut u64) -> Vec<Value> {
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
    let area = by_hand.unwrap_or_else(|| rect_points(l.area));
    let mut extra = Value::Object(milled);
    put(&mut extra, "vArea", json!("bound"));
    let mut bound = polyline(new_id(seed), area.clone(), extra);
    keep(&mut bound, of("m"));
    let mut link = tag(id, "b");
    link["set"] = serde_json::to_value(set).unwrap_or(Value::Null);
    link["fs"] = json!(signature(female));
    link["fk"] = json!(cut_key(female, tools));
    let m: Vec<&Value> = plugs.iter().collect();
    link["ms"] = json!(signature(&m));
    link["mk"] = json!(cut_key(&m, tools));
    link["bs"] = if own { Value::Array(vec![]) } else { json!(signature(&[&bound])) };
    put(&mut bound, "inlay", link);
    let mut out = vec![bound];
    out.extend(plugs);
    if set.cutout && l.rim && !set.male_clear().is_empty() {
        // on the outline itself: everything inside is already cleared, the groove runs outside of it
        let mut c = polyline(
            new_id(seed),
            area,
            json!({ "millingMode": "outside", "millingDepth": -(set.mt + 0.3), "toolId": set.male_clear(), "groupId": group, "inlay": tag(id, "c"),
                "tabMode": "auto", "tabN": 4, "tabLen": 6, "tabH": (set.backing() / 2.0).clamp(0.8, 2.0) }),
        );
        if let Some(was) = of("c") {
            keep(&mut c, Some(was));
            for k in ["tabMode", "tabN", "tabLen", "tabH", "tabPts", "skinH", "skinCut"] {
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

// ------------------------------------------------------------------ the linked operation

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    Ok,
    /// the pocket was changed: the plug has to be made again
    Stale,
    /// the plug itself was changed by hand and no longer fits
    Edited,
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
            let set: Set = serde_json::from_value(link["set"].clone()).unwrap_or_default();
            let sig = |k: &str| serde_json::from_value::<Vec<[f64; 6]>>(link[k].clone()).unwrap_or_default();
            let (f, m) = (parts(p, female, id, "f"), parts(p, male, id, "m"));
            let mut key = m.clone();
            key.push(b);
            let state = if !same_signature(&signature(&f), &sig("fs")) || link["fk"] != json!(cut_key(&f, tools)) {
                State::Stale
            } else if !same_signature(&signature(&m), &sig("ms")) || link["mk"] != json!(cut_key(&key, tools)) {
                State::Edited
            } else {
                State::Ok
            };
            out.push(Link { id: id.to_string(), set, female, male, state });
        }
    }
    out
}

/// Settings with what was changed at the pocket itself since (depth, bits)
pub fn taken_over(p: &Project, l: &Link) -> Set {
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
        set.clear_tool = libdata::text(s, "vClearToolId").to_string();
    }
    set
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
    for &i in &list {
        make_female(&mut p.beds[female][i], set, &id);
    }
    let art: Vec<Value> = list.iter().map(|&i| p.beds[female][i].clone()).collect();
    let refs: Vec<&Value> = art.iter().collect();
    let read = Art::read(&refs);
    let male = match link {
        Some(l) => l.male,
        None => p.add_bed(),
    };
    let mine = |s: &Value| tag_of(s).is_some_and(|t| t.0 == id && t.1 != "f");
    let old: Vec<Value> = p.beds[male].iter().filter(|s| mine(s)).cloned().collect();
    let new = make_male(&read, set, tools, &id, &refs, &old, &mut ed.seed);
    p.beds[male].retain(|s| !mine(s));
    p.beds[male].extend(new);
    ed.record_beds(p, before);
    ed.sel.clear();
    Some(male)
}

/// Cut the link: both pieces stay as they are
pub fn unlink(ed: &mut Editor, p: &mut Project, id: &str) {
    let before = p.beds.clone();
    for s in p.beds.iter_mut().flatten() {
        if tag_of(s).is_some_and(|t| t.0 == id) {
            drop_keys(s, &["inlay"]);
        }
    }
    ed.record_beds(p, before);
}
