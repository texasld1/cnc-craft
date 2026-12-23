//! V-CARVE INLAY, THE CUT PARAMETERS of the wizard: depth per pass, feeds and speed of every bit, only for this inlay. An empty value
//! means "as in the Library". When the pieces are made, all values are written to the shapes: a later change of the bit in the
//! Library does not change a finished inlay. The wizard then shows the values it was made with.
use crate::inlaycalc::{self as calc, Set};
use crate::libdata::{self, id_of};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// Own values of one bit. The same bit has the same values for both pieces
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct Own {
    /// "c1" | "c2" (clearing), "v" (V-bit), "cut" (cut-out)
    pub role: String,
    pub tool: String,
    /// mm, mm/min, rpm
    pub step: Option<f64>,
    pub feed: Option<f64>,
    pub plunge: Option<f64>,
    pub rpm: Option<f64>,
    /// all passes equally deep
    pub even: bool,
    /// a light last pass (mm), 0 = none
    pub last: f64,
}
/// Values that count
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Vals {
    pub step: f64,
    pub feed: f64,
    pub plunge: f64,
    pub rpm: f64,
}
/// One bit of a piece: role, id, how deep it mills (mm)
#[derive(Clone, Debug, PartialEq)]
pub struct Use {
    pub role: &'static str,
    pub tool: String,
    pub depth: f64,
}

/// depth of a cut through this board, without a skin that stays
fn through(set: &Set, thick: f64) -> f64 {
    thick + match set.hold.as_str() {
        "skin" => -set.skin,
        _ => set.over.max(0.0),
    }
}
/// The bits of a piece in the order they are used; `cuts` = the piece is cut out
pub fn uses(set: &Set, male: bool, cuts: bool) -> Vec<Use> {
    let (a, b, v, d, t) = if male { (set.male_clear(), set.male_clear2(), set.male_v(), set.total(), set.mt) } else { (set.clear_tool.as_str(), set.clear_tool2.as_str(), set.v_tool.as_str(), set.depth, set.ft) };
    let mut out = vec![];
    for (role, id, depth, on) in [("c1", a, d, true), ("c2", b, d, !a.is_empty()), ("v", v, d, true), ("cut", set.cut_bit(), through(set, t), cuts)] {
        if on && !id.is_empty() {
            out.push(Use { role, tool: id.to_string(), depth });
        }
    }
    out
}
pub fn library(t: &Value) -> Vals {
    Vals { step: libdata::num(t, "stepZ").abs(), feed: libdata::num(t, "feedrate"), plunge: libdata::num(t, "plungeFeed"), rpm: libdata::num(t, "rpm") }
}
pub fn own<'a>(set: &'a Set, role: &str, tool: &str) -> Option<&'a Own> {
    set.own.iter().find(|o| o.role == role && o.tool == tool)
}
/// The entry of this bit, made when it is missing
pub fn own_mut<'a>(set: &'a mut Set, role: &str, tool: &str) -> &'a mut Own {
    let i = set.own.iter().position(|o| o.role == role && o.tool == tool).unwrap_or_else(|| {
        set.own.push(Own { role: role.into(), tool: tool.into(), ..Own::default() });
        set.own.len() - 1
    });
    &mut set.own[i]
}
pub fn vals(set: &Set, role: &str, t: &Value) -> Vals {
    let l = library(t);
    let o = own(set, role, id_of(t));
    let pick = |v: fn(&Own) -> Option<f64>, l: f64| o.and_then(v).filter(|v| v.is_finite() && *v > 0.0).unwrap_or(l);
    Vals { step: pick(|o| o.step, l.step), feed: pick(|o| o.feed, l.feed), plunge: pick(|o| o.plunge, l.plunge), rpm: pick(|o| o.rpm, l.rpm) }
}
/// How deep each pass goes down (mm): `step` at most, or all the same; at the end a light one
pub fn steps(depth: f64, step: f64, even: bool, last: f64) -> Vec<f64> {
    if !(depth > 0.0) || !(step > 0.0) {
        return vec![];
    }
    let step = step.max(0.05);
    let last = if last > 0.0 && last < depth - 0.05 { last } else { 0.0 };
    let main = depth - last;
    let n = ((main / step - 1e-3).ceil().max(1.0) as usize).min(10_000);
    let mut out = if even { vec![main / n as f64; n] } else { vec![step; n - 1] };
    if !even {
        out.push(main - step * (n - 1) as f64);
    }
    if last > 0.0 {
        out.push(last);
    }
    out
}
/// passes of this bit; the V-bit has its light last pass from the finishing allowance
pub fn passes(set: &Set, u: &Use, t: &Value) -> Vec<f64> {
    let o = own(set, u.role, &u.tool);
    // no pass is deeper than the flutes are long
    let f = libdata::num(t, "fluteLen");
    let step = vals(set, u.role, t).step;
    let step = if f > 0.0 && u.role != "v" { step.min(f) } else { step };
    steps(u.depth, step, o.is_some_and(|o| o.even), o.filter(|_| u.role != "v").map_or(0.0, |o| o.last))
}

/// Values as they are stored at a shape
fn data(set: &Set, u: &Use, t: &Value) -> Option<Value> {
    let v = vals(set, u.role, t);
    let p = passes(set, u, t);
    if ![v.step, v.feed, v.plunge, v.rpm, libdata::num(t, "diameter")].iter().all(|v| v.is_finite() && *v > 0.0) || p.is_empty() {
        return None;
    }
    // equal passes: slightly more, so that rounding never makes one pass more
    let even = own(set, u.role, &u.tool).is_some_and(|o| o.even);
    let step = if even { p[0] + 1e-6 } else { v.step };
    let mut c = json!({ "toolId": u.tool, "d": t["diameter"], "feedrate": v.feed, "rpm": v.rpm, "stepZ": step, "plungeFeed": v.plunge, "label": "Inlay", "src": "" });
    if own(set, u.role, &u.tool).is_some_and(|o| o.last > 0.0) && u.role != "v" && (2..=crate::milljob::STEP_LIST_MAX).contains(&p.len()) {
        c["list"] = json!(p);
    }
    Some(c)
}
/// Write the values to a shape of an inlay (pocket, plug, outline of the area, cut-out)
pub fn apply(s: &mut Value, set: &Set, tools: &[Value]) {
    let Some(part) = calc::tag_of(s).map(|t| t.1.to_string()) else { return };
    let male = match part.as_str() {
        "f" => false,
        "m" | "b" => true,
        "c" => {
            let depth = libdata::num(s, "millingDepth").abs() - if set.hold == "skin" { set.skin } else { 0.0 };
            let u = Use { role: "cut", tool: set.cut_bit().to_string(), depth };
            put(s, "cutData", None);
            put(s, "stepCut", None);
            if let Some((t, mut c)) = calc::tool(tools, &u.tool).and_then(|t| Some((t, data(set, &u, t)?))) {
                let list = c.as_object_mut().and_then(|c| c.shift_remove("list"));
                if let Some(l) = list {
                    let z = l.as_array().and_then(|l| l.last()).cloned();
                    put(s, "stepCut", Some(json!({ "d": t["diameter"], "ty": libdata::text(t, "type"), "z": z, "list": l })));
                }
                put(s, "cutData", Some(c));
            }
            put(s, "millBackLast", (set.cut_dir == "both" && set.back_last).then(|| json!(true)));
            return;
        }
        _ => return,
    };
    for k in ["cutData", "stepCut", "clearCut", "clearCut2"] {
        put(s, k, None);
    }
    for u in uses(set, male, false) {
        let key = match u.role {
            "c1" => "clearCut",
            "c2" => "clearCut2",
            _ => "cutData",
        };
        put(s, key, calc::tool(tools, &u.tool).and_then(|t| data(set, &u, t)));
    }
    let allow = set.allow.clamp(0.0, 5.0);
    put(s, "finishAllow", (allow > 0.0).then(|| json!(allow)));
    put(s, "vFinishFeed", (allow > 0.0 && set.v_feed > 0.0).then(|| json!(set.v_feed)));
    let dir = crate::inputs::clean_mill_dir(&json!(set.clear_dir));
    put(s, "millDir", (!dir.is_empty()).then(|| json!(dir)));
    put(s, "millBackLast", (dir == "both" && set.back_last).then(|| json!(true)));
}
fn put(s: &mut Value, k: &str, v: Option<Value>) {
    let Some(o) = s.as_object_mut() else { return };
    match v {
        Some(v) => drop(o.insert(k.into(), v)),
        None => drop(o.shift_remove(k)),
    }
}

/// What decides about the cut, to notice a bit that was changed in the Library
const SHAPE: [&str; 4] = ["diameter", "angle", "tipDia", "cornerR"];
const VALUES: [&str; 4] = ["stepZ", "feedrate", "plungeFeed", "rpm"];
fn all_uses(set: &Set) -> Vec<Use> {
    let mut l = uses(set, false, true);
    l.extend(uses(set, true, true));
    l
}
/// The bits as they are now, kept with the inlay
pub fn snapshot(set: &Set, tools: &[Value]) -> Value {
    let mut seen: Vec<String> = vec![];
    let mut out = vec![];
    for u in all_uses(set) {
        let Some(t) = calc::tool(tools, &u.tool).filter(|_| !seen.contains(&u.tool)) else { continue };
        let mut m = json!({ "id": u.tool, "type": libdata::text(t, "type") });
        for k in SHAPE.iter().chain(&VALUES) {
            m[*k] = json!(libdata::num(t, k));
        }
        out.push(m);
        seen.push(u.tool);
    }
    Value::Array(out)
}
fn list(snap: &Value) -> impl Iterator<Item = &Value> {
    snap.as_array().into_iter().flatten()
}
/// Names of the bits that have another shape now than when the pieces were made
pub fn reshaped(snap: &Value, tools: &[Value]) -> Vec<String> {
    let fam = |t: &Value| if libdata::text(t, "type").is_empty() { "endmill".to_string() } else { libdata::text(t, "type").to_string() };
    list(snap)
        .filter_map(|b| calc::tool(tools, libdata::text(b, "id")).map(|t| (b, t)))
        .filter(|(b, t)| fam(b) != fam(t) || SHAPE.iter().any(|k| (libdata::num(b, k) - libdata::num(t, k)).abs() > 1e-3))
        .map(|(_, t)| libdata::text(t, "name").to_string())
        .collect()
}
/// The values the pieces were made with stay, also when the Library has others now: those become own values of this inlay.
/// Answer: names of the bits with other values in the Library
pub fn keep(set: &mut Set, snap: &Value, shapes: &[&Value], tools: &[Value]) -> Vec<String> {
    let mut changed: Vec<String> = vec![];
    let near = |a: f64, b: f64| (a - b).abs() < 1e-3;
    for u in all_uses(set) {
        let Some(t) = calc::tool(tools, &u.tool) else { continue };
        let now = library(t);
        if let Some(b) = list(snap).find(|b| libdata::text(b, "id") == u.tool) {
            let was = library(b);
            let own = own(set, u.role, &u.tool).cloned().unwrap_or_default();
            let mut diff = false;
            for (mine, was, now, k) in [(own.step, was.step, now.step, 0), (own.feed, was.feed, now.feed, 1), (own.plunge, was.plunge, now.plunge, 2), (own.rpm, was.rpm, now.rpm, 3)] {
                if mine.is_none() && was > 0.0 && !near(was, now) {
                    set_one(own_mut(set, u.role, &u.tool), k, was);
                    diff = true;
                }
            }
            if diff && !changed.contains(&libdata::text(t, "name").to_string()) {
                changed.push(libdata::text(t, "name").to_string());
            }
            continue;
        }
        // made before these values were kept: what was chosen by hand at the shapes
        if !snap.is_null() || own(set, u.role, &u.tool).is_some() {
            continue;
        }
        let of = |s: &&&Value| calc::tag_of(s).is_some_and(|t| (t.1 == "c") == (u.role == "cut")) && libdata::text(s, "toolId") == u.tool && (s.get("cutData").is_some() || s.get("stepCut").is_some());
        if matches!(u.role, "v" | "cut") {
            for s in shapes.iter().filter(of) {
                let cut = s.get("cutData").filter(|c| libdata::text(c, "toolId") == u.tool).map(library);
                let step = crate::milljob::step_cut(s, Some(t), "outside").0;
                for (k, v, now) in [(0, step.or(cut.map(|c| c.step)), now.step), (1, cut.map(|c| c.feed), now.feed), (2, cut.map(|c| c.plunge), now.plunge), (3, cut.map(|c| c.rpm), now.rpm)] {
                    if let Some(v) = v.filter(|v| *v > 0.0 && !near(*v, now)) {
                        set_one(own_mut(set, u.role, &u.tool), k, v);
                    }
                }
                // the first shape with values of its own decides
                if own(set, u.role, &u.tool).is_some() {
                    break;
                }
            }
        }
    }
    changed
}
/// 0 step, 1 feed, 2 plunge feed, 3 speed
pub fn set_one(o: &mut Own, k: usize, v: f64) {
    *[&mut o.step, &mut o.feed, &mut o.plunge, &mut o.rpm][k] = Some(v);
}
/// Deeper than half the width of the bit: too much for wood
pub fn too_deep(u: &Use, t: &Value, deepest: f64) -> bool {
    u.role != "v" && deepest > libdata::num(t, "diameter") / 2.0 + 0.02
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tools() -> Vec<Value> {
        vec![
            json!({ "id": "v", "name": "V 60", "type": "vbit", "diameter": 12, "angle": 60, "tipDia": 0, "stepZ": 1.5, "feedrate": 1500, "plungeFeed": 500, "rpm": 18000 }),
            json!({ "id": "e", "name": "Quarter", "type": "endmill", "diameter": 6, "stepZ": 2, "feedrate": 2000, "plungeFeed": 600, "rpm": 16000, "fluteLen": 25 }),
            json!({ "id": "s", "name": "Eighth", "type": "endmill", "diameter": 3, "stepZ": 1, "feedrate": 1200, "plungeFeed": 400, "rpm": 18000, "fluteLen": 12 }),
        ]
    }
    fn set() -> Set {
        Set { v_tool: "v".into(), clear_tool: "e".into(), clear_tool2: "s".into(), cut_tool: "e".into(), depth: 4.0, ..Set::default() }
    }
    fn sum(l: &[f64]) -> f64 {
        l.iter().sum()
    }

    #[test]
    fn passes_add_up() {
        assert_eq!(steps(4.0, 1.5, false, 0.0), [1.5, 1.5, 1.0]);
        let e = steps(4.0, 1.5, true, 0.0);
        assert!(e.len() == 3 && e.iter().all(|s| (s - 4.0 / 3.0).abs() < 1e-9));
        let l = steps(4.0, 1.5, true, 0.25);
        assert!(l.len() == 4 && (sum(&l) - 4.0).abs() < 1e-9 && l[3] == 0.25, "{l:?}");
        // a last pass as deep as everything is none
        assert_eq!(steps(0.2, 1.5, true, 0.25), [0.2]);
        assert!(steps(0.0, 1.0, true, 0.0).is_empty() && steps(1.0, 0.0, true, 0.0).is_empty());
        assert_eq!(steps(3.0, 1.0, false, 0.0).len(), 3);
    }

    #[test]
    fn own_values_go_to_the_shapes_and_back() {
        let t = tools();
        let mut s = set();
        let o = own_mut(&mut s, "c1", "e");
        (o.step, o.feed, o.even, o.last) = (Some(1.1), Some(900.0), true, 0.25);
        s.allow = 0.2;
        s.v_feed = 700.0;
        s.clear_dir = "both".into();
        s.back_last = true;
        let mut f = json!({ "id": "a", "toolId": "v", "inlay": { "id": "i", "part": "f" } });
        apply(&mut f, &s, &t);
        assert_eq!((f["clearCut"]["feedrate"].as_f64(), f["clearCut"]["list"].as_array().map(Vec::len)), (Some(900.0), Some(5)));
        assert_eq!((&f["clearCut2"]["feedrate"], &f["cutData"]["stepZ"], &f["vFinishFeed"], &f["millDir"], &f["millBackLast"]), (&json!(1200.0), &json!(1.5), &json!(700.0), &json!("both"), &json!(true)));
        let snap = snapshot(&s, &t);
        // nothing changed: nothing to keep
        let mut same = s.clone();
        assert!(keep(&mut same, &snap, &[&f], &t).is_empty() && same.own == s.own);
        // another feed in the library: the finished inlay keeps the one it was made with
        let mut lib = t.clone();
        lib[0]["feedrate"] = json!(3000);
        lib[1]["feedrate"] = json!(5000);
        let mut now = s.clone();
        assert_eq!(keep(&mut now, &snap, &[&f], &lib), ["V 60", "Quarter"]);
        assert_eq!((vals(&now, "v", &lib[0]).feed, vals(&now, "c1", &lib[1]).feed, vals(&now, "cut", &lib[1]).feed), (1500.0, 900.0, 2000.0));
        assert!(reshaped(&snap, &lib).is_empty());
        lib[1]["type"] = json!("bullnose");
        assert_eq!(reshaped(&snap, &lib), ["Quarter"]);
    }

    #[test]
    fn cut_out_gets_its_list() {
        let t = tools();
        let mut s = set();
        (s.hold, s.over) = ("through".into(), 0.25);
        let mut c = json!({ "id": "c", "toolId": "e", "millingMode": "outside", "millingDepth": -12.25, "inlay": { "id": "i", "part": "c" } });
        apply(&mut c, &s, &t);
        assert!(c.get("stepCut").is_none() && c["cutData"]["stepZ"] == json!(2.0));
        own_mut(&mut s, "cut", "e").last = 0.25;
        apply(&mut c, &s, &t);
        let list = crate::milljob::step_list(&c, Some(&t[1]), "outside");
        assert!((sum(&list) - 12.25).abs() < 1e-9 && list.len() == 7, "{list:?}");
        let old = json!({ "id": "c", "toolId": "e", "cutData": { "toolId": "e", "feedrate": 777, "stepZ": 2, "rpm": 16000, "plungeFeed": 600 }, "inlay": { "id": "i", "part": "c" } });
        let mut n = set();
        keep(&mut n, &Value::Null, &[&old], &t);
        assert_eq!(n.own, [Own { role: "cut".into(), tool: "e".into(), feed: Some(777.0), ..Own::default() }]);
    }

    #[test]
    fn half_the_width_is_the_limit_in_wood() {
        let t = tools();
        let s = set();
        let u = &uses(&s, true, true)[1];
        assert_eq!((u.role, u.depth), ("c2", s.total()));
        assert!(!too_deep(u, &t[2], 1.5) && too_deep(u, &t[2], 1.6));
    }
}
