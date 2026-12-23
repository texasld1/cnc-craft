//! TOOLPATH LIST, THE CALCULATION: one row per cut of the active mill bed, with its bit, time and the way the bit takes. Everything comes
//! from the real G-code (gcode.rs `make_marked`: a comment line in front of every step of every shape), so list, drawing and machine
//! show the same. Shapes with the same values share a row. The window for it: pathui.rs.
use crate::gcode::Job;
use crate::inlaycalc as calc;
use crate::jobtext::js_number;
use crate::libdata::{self, id_of};
use crate::milljob::{is_off, Lib};
use crate::project::Project;
use crate::settings::Settings;
use crate::texts::{plain, Texts};
use crate::{gcodesim, inlaycut};
use serde_json::{json, Value};
use std::collections::HashMap;

/// Field of the bed in the project file: ids of the shapes in the order chosen by hand
pub const ORDER: &str = "pathOrder";

/// One movement of the bit in mm
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Move {
    pub a: [f32; 3],
    pub b: [f32; 3],
    pub cut: bool,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Vals {
    pub step: f64,
    pub feed: f64,
    pub plunge: f64,
    pub rpm: f64,
}
#[derive(Clone, Debug)]
pub struct Row {
    /// "main" | "rest" | "clear1" | "clear2" | "op1" …
    pub part: String,
    pub ids: Vec<String>,
    /// name for all steps of these shapes, as shown (typed or automatic)
    pub base: String,
    pub typed: bool,
    pub name: String,
    pub mode: String,
    pub tool: Option<usize>,
    pub on: bool,
    pub time: f64,
    /// as in the project (negative = down)
    pub depth: f64,
    pub vals: Vals,
    /// which of `vals` differ from the Library
    pub own: [bool; 4],
    pub passes: Vec<f64>,
    pub dir: String,
    pub inlay: Option<String>,
    pub runs: Vec<Run>,
}
/// Way of one shape: range of Model::moves
#[derive(Clone, Debug)]
pub struct Run {
    pub from: usize,
    pub to: usize,
    pub id: String,
}
impl Row {
    /// a cut along an outline: its start point can be moved
    pub fn outline(&self) -> bool {
        self.part == "main" && self.inlay.is_none() && matches!(self.mode.as_str(), "outside" | "inside" | "on-line")
    }
    pub fn key(&self) -> String {
        format!("{}|{}", self.ids.first().map_or("", String::as_str), self.part)
    }
}
#[derive(Clone, Debug, Default)]
pub struct Model {
    pub rows: Vec<Row>,
    pub moves: Vec<Move>,
    /// time of the rows that are on, with the moves between them (s)
    pub total: f64,
    /// why there is no list
    pub none: String,
    /// the drawing lies elsewhere in the G-code (rotary axis)
    pub hidden: bool,
}

fn text<'a>(s: &'a Value, k: &str) -> &'a str {
    libdata::text(s, k)
}
fn mode_of(s: &Value) -> &str {
    Some(text(s, "millingMode")).filter(|m| !m.is_empty()).unwrap_or("outside")
}
fn split_id(id: &str) -> (&str, Option<usize>) {
    match id.rsplit_once("#op") {
        Some((a, n)) => n.parse().map_or((id, None), |n| (a, Some(n))),
        None => (id, None),
    }
}
/// "op2" → 1
pub fn op_of(part: &str) -> Option<usize> {
    part.strip_prefix("op")?.parse::<usize>().ok()?.checked_sub(1)
}
pub fn part_text(part: &str, tx: &Texts) -> String {
    match part {
        "clear1" | "clear2" | "rest" => tx.t(&format!("pl.{part}")),
        _ => String::new(),
    }
}
fn typed_name(s: &Value, part: &str) -> String {
    let v = if op_of(part).is_some() { s.get("opNames").and_then(|n| n.get(part)).and_then(Value::as_str) } else { s.get("pathName").and_then(Value::as_str) };
    v.unwrap_or("").trim().to_string()
}
fn mode_text(m: &str, tx: &Texts) -> String {
    let k = match m {
        "outside" => "pl.cutout",
        "inside" => "rp.modeInside",
        "on-line" => "rp.modeOnLine",
        "pocket" => "rp.modePocket",
        "vcarve" => "rp.modeVcarve",
        "vplug" => "pl.plug",
        "drill" => "rp.modeDrill",
        "face" => "rp.modeFace",
        m => return tx.t(&format!("ops.kind.{m}")),
    };
    tx.t(k)
}
/// name of a step of a shape, as in the messages: the typed one, else what it is
fn plain_name(s: &Value, part: &str, tx: &Texts) -> String {
    let n = typed_name(s, part);
    let base = if !n.is_empty() {
        n
    } else if let Some(t) = calc::tag_of(s) {
        inlay_name(t.1, tx)
    } else if let Some(i) = op_of(part) {
        crate::opspanel::extra_ops(s).get(i).map_or(String::new(), |o| mode_text(text(o, "kind"), tx))
    } else {
        mode_text(mode_of(s), tx)
    };
    let p = part_text(part, tx);
    if p.is_empty() { base } else { format!("{base} [{p}]") }
}
fn inlay_name(part: &str, tx: &Texts) -> String {
    let (side, cut) = match part {
        "f" => ("inlay.fTitle", false),
        "c" => ("inlay.fTitle", true),
        _ => ("inlay.mTitle", false),
    };
    if cut { tx.t("pl.cutout") } else { format!("{} – {}", tx.t("rp.inlay"), tx.t(side)) }
}
/// Steps that are switched off, for the warning with every job; each name once
pub fn off_names(shapes: &[Value], _tools: &[Value], _active: Option<usize>, tx: &Texts) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for s in shapes {
        for p in s.get("pathOff").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
            let there = match p {
                "main" => true,
                "clear1" => !text(s, "vClearToolId").is_empty(),
                "clear2" => !text(s, "vClearToolId2").is_empty(),
                "rest" => !text(s, "restToolId").is_empty(),
                _ => op_of(p).is_some_and(|i| i < crate::opspanel::extra_ops(s).len()),
            };
            // the outline around a plug is no cut of its own
            let helper = calc::tag_of(s).is_some_and(|t| t.1 == "b");
            let n = plain_name(s, p, tx);
            if there && !helper && !out.contains(&n) {
                out.push(n);
            }
        }
    }
    out
}

/// Which cuts of the project use this bit: "Pocket", "Inlay – Male [Clear 1]"; each once
pub fn used_by(p: &Project, id: &str, tx: &Texts) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for s in p.beds.iter().flatten().filter(|s| calc::tag_of(s).is_none_or(|t| t.1 != "b")) {
        let mut parts: Vec<String> = [("toolId", "main"), ("vClearToolId", "clear1"), ("vClearToolId2", "clear2"), ("restToolId", "rest")].iter().filter(|(k, _)| text(s, k) == id).map(|x| x.1.to_string()).collect();
        parts.extend(crate::opspanel::extra_ops(s).iter().enumerate().filter(|(_, o)| text(o, "toolId") == id).map(|(i, _)| format!("op{}", i + 1)));
        for n in parts.iter().map(|k| plain_name(s, k, tx)) {
            if !out.contains(&n) {
                out.push(n);
            }
        }
    }
    out
}

/// The field with own values of a step
pub fn data_key(part: &str) -> Option<&'static str> {
    match part {
        "main" => Some("cutData"),
        "clear1" => Some("clearCut"),
        "clear2" => Some("clearCut2"),
        _ => None,
    }
}
fn library(t: &Value) -> Vals {
    let n = |k: &str| js_number(t.get(k)).abs();
    Vals { step: n("stepZ"), feed: n("feedrate"), plunge: n("plungeFeed"), rpm: n("rpm") }
}
fn values(s: &Value, part: &str, t: &Value) -> (Vals, [bool; 4], Vec<f64>) {
    let l = library(t);
    let mut v = l;
    if let Some(c) = data_key(part).and_then(|k| s.get(k)).filter(|c| crate::mprof::fits(c, Some(t))) {
        let c = library(c);
        let pick = |a: f64, b: f64| if a.is_finite() && a > 0.0 { a } else { b };
        v = Vals { step: pick(c.step, l.step), feed: pick(c.feed, l.feed), plunge: pick(c.plunge, l.plunge), rpm: pick(c.rpm, l.rpm) };
    }
    let mut list = vec![];
    if part == "main" {
        if let Some(z) = crate::milljob::step_cut(s, Some(t), mode_of(s)).0 {
            v.step = z;
        }
        list = crate::milljob::step_list(s, Some(t), mode_of(s));
    }
    let near = |a: f64, b: f64| (a - b).abs() < 1e-3;
    (v, [!near(v.step, l.step), !near(v.feed, l.feed), !near(v.plunge, l.plunge), !near(v.rpm, l.rpm)], list)
}

/// The list and the ways of the bed that is shown. Slow for large jobs: runs in a thread of its own
pub fn build(p: &Project, st: &Settings, tx: &Texts) -> Model {
    let job = Job { project: p, settings: st, tx, grbl: None };
    let made = match job.make_marked() {
        Ok(m) => m,
        Err(r) => return Model { none: tx.tv("nat.gc.refuse", &[("what", r.what(tx))]), ..Default::default() },
    };
    let Some(g) = made.gcode else { return Model { none: plain(&made.none), ..Default::default() } };
    let prog = gcodesim::parse(&g, &crate::simtab::options());
    let lib = job.libraries();
    model(p.shapes(), &lib.tools, lib.tool, &g, &prog, tx, crate::gcodesteps::Rotary::load(st).on)
}

pub fn model(shapes: &[Value], tools: &[Value], active: Option<usize>, g: &str, prog: &gcodesim::Program, tx: &Texts, hidden: bool) -> Model {
    // lines of the G-code → step
    let mut keys: Vec<(String, String)> = vec![];
    let mut known: HashMap<(String, String), usize> = HashMap::new();
    let mut of_line: Vec<u32> = vec![];
    let mut now = u32::MAX;
    for l in g.split('\n') {
        if let Some(k) = l.trim_end().strip_prefix("(@path") {
            now = match k.trim().trim_end_matches(')').rsplit_once('|') {
                Some((id, part)) => {
                    let k = (id.to_string(), part.to_string());
                    *known.entry(k.clone()).or_insert_with(|| {
                        keys.push(k);
                        keys.len() - 1
                    }) as u32
                }
                None => u32::MAX,
            };
        }
        of_line.push(now);
    }
    let by_id: HashMap<&str, &Value> = shapes.iter().map(|s| (text(s, "id"), s)).collect();
    let lib = Lib { list: tools, len: tools.len(), active };
    // rows: shapes with the same values together
    let mut rows: Vec<Row> = vec![];
    let mut row_of: Vec<Option<usize>> = vec![None; keys.len()];
    let mut same: HashMap<String, usize> = HashMap::new();
    // names with a number, in the order of the drawing
    let mut groups: Vec<(String, String)> = vec![];
    for (k, (id, step)) in keys.iter().enumerate() {
        let (base, op) = split_id(id);
        let Some(s) = by_id.get(base) else { continue };
        let ops = if op.is_some() { crate::opspanel::extra_ops(s) } else { vec![] };
        let o = op.and_then(|n| ops.get(n - 1));
        let part = op.map_or(step.clone(), |n| format!("op{n}"));
        let find = |id: &str| tools.iter().position(|t| id_of(t) == id && !id.is_empty());
        let tool = match (o, step.as_str()) {
            (Some(o), _) => find(text(o, "toolId")).or(active).or((!tools.is_empty()).then_some(0)),
            (_, "clear1") => find(text(s, "vClearToolId")),
            (_, "clear2") => find(text(s, "vClearToolId2")),
            (_, "rest") => find(text(s, "restToolId")),
            _ => lib.for_shape(s),
        };
        let mode = o.map_or(mode_of(s), |o| text(o, "kind")).to_string();
        let inlay = calc::tag_of(s).map(|t| (t.0.to_string(), if t.1 == "c" { "c" } else { "p" }));
        let depth = libdata::num(o.unwrap_or(s), if op.is_some() { "depth" } else { "millingDepth" });
        let typed = typed_name(s, &part);
        // everything that belongs together gets the same number, whatever the step
        let group = match &inlay {
            Some((id, p)) => format!("{id}|{p}|{typed}"),
            None => {
                let f = ["cutData", "clearCut", "clearCut2", "stepCut", "millDir", "finishAllow", "vStart", "startH", "vClearToolId", "vClearToolId2", "restToolId", "toolId"];
                let v: Vec<&Value> = f.iter().map(|f| s.get(*f).unwrap_or(&Value::Null)).collect();
                format!("{mode}|{:.3}|{typed}|{}|{}", depth, op.unwrap_or(0), if op.is_some() { json!(o) } else { json!(v) })
            }
        };
        let t = tool.map(|i| &tools[i]);
        let i = *same.entry(format!("{group}|{part}")).or_insert_with(|| {
            let (vals, own, list) = t.map_or((library(&Value::Null), [false; 4], vec![]), |t| values(s, &part, t));
            let passes = match list.is_empty() {
                true => inlaycut::steps(depth.abs(), vals.step, false, 0.0),
                false => from_list(depth.abs(), &list),
            };
            let auto = match calc::tag_of(s) {
                Some(t) => inlay_name(t.1, tx),
                None => mode_text(&mode, tx),
            };
            let named = if typed.is_empty() { auto } else { typed.clone() };
            if !groups.iter().any(|g| g.0 == group) {
                groups.push((group.clone(), if typed.is_empty() { named.clone() } else { String::new() }));
            }
            rows.push(Row { part: part.clone(), ids: vec![], base: named, typed: !typed.is_empty(), name: group.clone(), mode: mode.clone(), tool, on: !is_off(s, &part), time: 0.0, depth, vals, own, passes,
                dir: crate::inputs::clean_mill_dir(o.unwrap_or(s).get("millDir").unwrap_or(&Value::Null)).to_string(), inlay: inlay.as_ref().map(|i| i.0.clone()), runs: vec![] });
            rows.len() - 1
        });
        let r = &mut rows[i];
        if !r.ids.iter().any(|x| x == base) {
            r.ids.push(base.to_string());
        }
        r.on |= !is_off(s, &part);
        row_of[k] = Some(i);
    }
    for r in &mut rows {
        // "Pocket 1", "Pocket 2": only when there is more than one
        if let Some((_, auto)) = groups.iter().find(|g| g.0 == r.name).filter(|g| !g.1.is_empty()) {
            let all: Vec<&String> = groups.iter().filter(|g| g.1 == *auto).map(|g| &g.0).collect();
            if all.len() > 1 {
                r.base = format!("{auto} {}", all.iter().position(|g| **g == r.name).unwrap_or(0) + 1);
            }
        }
        let p = part_text(&r.part, tx);
        r.name = if p.is_empty() { r.base.clone() } else { format!("{} [{p}]", r.base) };
    }
    // the ways and times
    let n = prog.x0.len();
    let mut moves = Vec::with_capacity(n);
    let mut total = prog.total_time;
    let mut last = u32::MAX;
    for i in 0..n {
        moves.push(Move { a: [prog.x0[i], prog.y0[i], prog.z0[i]], b: [prog.x1[i], prog.y1[i], prog.z1[i]], cut: prog.kind[i] == gcodesim::MOVE_CUT });
        let k = of_line.get(prog.line[i] as usize).copied().unwrap_or(u32::MAX);
        let was = std::mem::replace(&mut last, k);
        let Some(r) = row_of.get(k as usize).copied().flatten() else { continue };
        let r = &mut rows[r];
        r.time += f64::from(prog.dur[i]);
        match r.runs.last_mut() {
            Some(l) if l.to == i && was == k => l.to = i + 1,
            _ => r.runs.push(Run { from: i, to: i + 1, id: split_id(&keys[k as usize].0).0.to_string() }),
        }
    }
    for r in rows.iter().filter(|r| !r.on) {
        total -= r.time;
    }
    // steps that turned out to have nothing to mill stay in the list only when they are off or the only one
    rows.retain(|r| !r.runs.is_empty() || !r.on);
    Model { rows, moves, total: total.max(0.0), none: String::new(), hidden }
}
/// Passes of a list typed by hand: the last value repeats down to the depth
pub fn from_list(depth: f64, list: &[f64]) -> Vec<f64> {
    let (mut z, mut out) = (0.0, vec![]);
    while z < depth - 1e-6 && out.len() < 10_000 {
        let s = list.get(out.len()).or(list.last()).copied().unwrap_or(depth).max(0.05).min(depth - z);
        out.push(s);
        z += s;
    }
    out
}

/// Cuts that are on although one before them, that makes room for them, is off: (this one, the missing one)
pub fn missing(rows: &[Row]) -> Vec<(String, String)> {
    let mut out = vec![];
    for r in rows.iter().filter(|r| r.on) {
        let first: &[&str] = match r.part.as_str() {
            "main" if matches!(r.mode.as_str(), "vcarve" | "vplug") => &["clear1", "clear2"],
            "clear2" => &["clear1"],
            "rest" => &["main"],
            _ => &[],
        };
        for o in rows.iter().filter(|o| !o.on && first.contains(&o.part.as_str()) && o.ids.iter().any(|i| r.ids.contains(i))) {
            out.push((r.name.clone(), o.name.clone()));
        }
    }
    out
}

/// Rows in a new order: bits in the order they come up now (index in the library), and the ids of the shapes
pub fn moved(rows: &[Row], from: usize, to: usize) -> (Vec<Option<usize>>, Vec<String>) {
    let mut l: Vec<&Row> = rows.iter().collect();
    let r = l.remove(from.min(rows.len() - 1));
    l.insert(if to > from { to - 1 } else { to }.min(l.len()), r);
    let (mut tools, mut ids) = (vec![], vec![]);
    // the moved row leads its bit: other rows with the same bit do not hold it back
    for (k, x) in l.iter().enumerate() {
        let mine = x.tool == r.tool && x.key() != r.key();
        if mine && l[k..].iter().any(|y| y.key() == r.key()) {
            continue;
        }
        if !tools.contains(&x.tool) {
            tools.push(x.tool);
        }
    }
    for i in l.iter().flat_map(|x| &x.ids) {
        if !ids.contains(i) {
            ids.push(i.clone());
        }
    }
    (tools, ids)
}

// ------------------------------------------------------------------ changes to the shapes

fn mine<'a>(shapes: &'a mut [Value], ids: &'a [String]) -> impl Iterator<Item = &'a mut Value> {
    shapes.iter_mut().filter(|s| ids.iter().any(|i| i == text(s, "id")))
}
fn put(s: &mut Value, k: &str, v: Option<Value>) {
    let Some(o) = s.as_object_mut() else { return };
    match v {
        Some(v) => drop(o.insert(k.into(), v)),
        None => drop(o.shift_remove(k)),
    }
}
pub fn set_on(shapes: &mut [Value], ids: &[String], part: &str, on: bool) {
    for s in mine(shapes, ids) {
        let mut l: Vec<Value> = s.get("pathOff").and_then(Value::as_array).cloned().unwrap_or_default();
        l.retain(|x| x.as_str() != Some(part));
        if !on {
            l.push(json!(part));
        }
        put(s, "pathOff", (!l.is_empty()).then_some(Value::Array(l)));
    }
}
/// Name for all steps of these shapes (an additional operation has its own); empty = automatic
pub fn rename(shapes: &mut [Value], ids: &[String], part: &str, name: &str) {
    let name: String = name.trim().chars().take(60).collect();
    for s in mine(shapes, ids) {
        let v = (!name.is_empty()).then(|| json!(name));
        if op_of(part).is_none() {
            put(s, "pathName", v);
            continue;
        }
        let mut o = s.get("opNames").cloned().filter(Value::is_object).unwrap_or(json!({}));
        put(&mut o, part, v);
        put(s, "opNames", o.as_object().is_some_and(|o| !o.is_empty()).then_some(o));
    }
}
#[derive(Clone, Debug, PartialEq)]
pub enum Edit {
    Tool(String),
    /// mm, positive
    Depth(f64),
    /// 0 step, 1 feed, 2 plunge feed, 3 speed
    Val(usize, f64),
    Dir(String),
    Library,
}
/// Quick edit of a row. Own values belong to the bit they were typed for: another bit starts with its own
pub fn edit(shapes: &mut [Value], ids: &[String], part: &str, tools: &[Value], active: Option<usize>, e: &Edit) {
    let op = op_of(part);
    for s in mine(shapes, ids).filter(|s| !crate::inlaylock::part(s)) {
        if let Some(i) = op {
            let Some(o) = s.get_mut("ops").and_then(|l| l.get_mut(i)) else { continue };
            match e {
                Edit::Tool(id) => o["toolId"] = json!(id),
                Edit::Depth(d) => o["depth"] = json!(-d.abs()),
                Edit::Dir(d) => put(o, "millDir", (!d.is_empty()).then(|| json!(d))),
                _ => {}
            }
            continue;
        }
        match e {
            Edit::Tool(id) => {
                let k = match part {
                    "clear1" => "vClearToolId",
                    "clear2" => "vClearToolId2",
                    "rest" => "restToolId",
                    _ => "toolId",
                };
                put(s, k, Some(json!(id)));
            }
            Edit::Depth(d) => {
                crate::livevars::drop_key(s, "depth");
                put(s, "millingDepth", Some(json!(-d.abs())));
            }
            Edit::Dir(d) => put(s, "millDir", (!d.is_empty()).then(|| json!(d))),
            Edit::Library => {
                if let Some(k) = data_key(part) {
                    put(s, k, None);
                }
                if part == "main" {
                    // the distance between the paths is no value of this list
                    let over = s.get("stepCut").and_then(|c| c.get("over")).cloned();
                    match over {
                        Some(o) => {
                            let c = &s["stepCut"];
                            s["stepCut"] = json!({ "d": c["d"], "ty": c["ty"], "over": o });
                        }
                        None => put(s, "stepCut", None),
                    }
                }
            }
            Edit::Val(k, v) => {
                let Some(key) = data_key(part) else { continue };
                let lib = Lib { list: tools, len: tools.len(), active };
                let at = |id: &str| tools.iter().find(|t| id_of(t) == id);
                let t = match part {
                    "clear1" => at(text(s, "vClearToolId")),
                    "clear2" => at(text(s, "vClearToolId2")),
                    _ => lib.for_shape(s).map(|i| &tools[i]),
                };
                let Some(t) = t.cloned() else { continue };
                if *k == 0 && part == "main" {
                    let i = std::collections::BTreeSet::from([0]);
                    crate::stepcut::apply(std::slice::from_mut(s), &i, &lib, &crate::stepcut::Change::Down(vec![*v]));
                    continue;
                }
                // a list of passes and the other values of the bit stay as they are
                let mut c = s.get(key).filter(|c| crate::mprof::fits(c, Some(&t))).cloned().unwrap_or_else(|| {
                    let l = library(&t);
                    json!({ "toolId": id_of(&t), "d": t["diameter"], "feedrate": l.feed, "rpm": l.rpm, "stepZ": l.step, "plungeFeed": l.plunge, "label": text(&t, "name"), "src": "" })
                });
                c[["stepZ", "feedrate", "plungeFeed", "rpm"][*k]] = json!(v);
                if *k == 0 {
                    put(&mut c, "list", None);
                }
                put(s, key, Some(c));
            }
        }
    }
}
/// Only these steps, all others off (simulate or save one cut)
pub fn only(shapes: &mut [Value], ids: &[String], part: &str) {
    for s in shapes.iter_mut() {
        let mine = ids.iter().any(|i| i == text(s, "id"));
        let mut all: Vec<String> = ["main", "clear1", "clear2", "rest"].map(String::from).to_vec();
        all.extend((1..=crate::opspanel::extra_ops(s).len()).map(|i| format!("op{i}")));
        all.retain(|p| !(mine && p == part));
        put(s, "pathOff", Some(json!(all)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sq(id: &str, x: f64, more: Value) -> Value {
        let p = |x: f64, y: f64| json!({ "x": x, "y": y });
        let mut s = json!({ "id": id, "type": "polyline", "closed": true, "x": x, "y": 20.0, "w": 60.0, "h": 60.0, "points": [p(x, 20.0), p(x + 60.0, 20.0), p(x + 60.0, 80.0), p(x, 80.0)], "millingDepth": -3 });
        for (k, v) in more.as_object().unwrap() {
            s[k] = v.clone();
        }
        s
    }
    fn tools() -> Vec<Value> {
        let t = |id: &str, name: &str, d: f64| json!({ "id": id, "name": name, "type": "endmill", "diameter": d, "flutes": 2, "feedrate": 800, "plungeFeed": 300, "rpm": 18000, "stepZ": 1, "fluteLen": 20, "length": 40, "angle": 0, "tipDia": 0, "cornerR": 0 });
        vec![t("a", "Quarter", 6.35), t("b", "Eighth", 3.175)]
    }
    fn project(shapes: Vec<Value>) -> Project {
        let p = json!({ "format": "cnc-craft-project", "version": 1, "machineMode": "mill", "shapes": shapes, "tools": tools() });
        Project::parse(&p.to_string()).ok().unwrap()
    }
    fn list(shapes: Vec<Value>) -> Model {
        build(&project(shapes), &Settings::from_map([("cnc_craft_tool_library".to_string(), json!(tools()).to_string())].into_iter().collect()), &Texts::new("en"))
    }

    #[test]
    fn one_row_per_cut_with_time_and_way() {
        let m = list(vec![
            sq("1", 0.0, json!({ "toolId": "a", "millingMode": "pocket" })),
            sq("2", 100.0, json!({ "toolId": "a", "millingMode": "pocket" })),
            sq("3", 200.0, json!({ "toolId": "a", "millingMode": "pocket", "millingDepth": -2, "restToolId": "b" })),
            sq("4", 300.0, json!({ "toolId": "b", "millingMode": "outside", "pathName": "Lid" })),
        ]);
        let names: Vec<&str> = m.rows.iter().map(|r| r.name.as_str()).collect();
        assert!(names.contains(&"Pocket 1") && names.contains(&"Pocket 2") && names.contains(&"Lid"), "{names:?} {}", m.none);
        assert!(names.iter().any(|n| n.starts_with("Pocket 2 [")), "{names:?}");
        let r = m.rows.iter().find(|r| r.name == "Pocket 1").unwrap();
        assert_eq!((r.ids.len(), r.passes.len(), r.tool), (2, 3, Some(0)));
        assert!(m.rows.iter().all(|r| r.time > 1.0 && r.runs.iter().all(|x| x.from < x.to)));
        assert!(m.total >= m.rows.iter().map(|r| r.time).sum::<f64>() - 1.0);
        // the ways lie at the shapes: 30 mm wide from x = 0 and from x = 50
        let xs: Vec<f32> = r.runs.iter().flat_map(|x| m.moves[x.from..x.to].iter()).filter(|v| v.cut).map(|v| v.b[0]).collect();
        assert!(xs.iter().all(|x| (3.0..=27.0).contains(x) || (53.0..=77.0).contains(x)), "{xs:?}");
    }

    #[test]
    fn off_and_missing() {
        let mut l = vec![sq("1", 0.0, json!({ "toolId": "a", "millingMode": "pocket", "restToolId": "b" })), sq("2", 200.0, json!({ "toolId": "b", "millingMode": "outside" }))];
        let all = list(l.clone());
        assert!(missing(&all.rows).is_empty());
        set_on(&mut l, &["1".into()], "main", false);
        let m = list(l.clone());
        assert_eq!(missing(&m.rows).len(), 1);
        assert!(m.total < all.total - 1.0);
        assert_eq!(off_names(&l, &tools(), None, &Texts::new("en")), ["Pocket"]);
        set_on(&mut l, &["1".into()], "main", true);
        assert!(l[0].get("pathOff").is_none());
        only(&mut l, &["1".into()], "rest");
        assert!(!is_off(&l[0], "rest") && is_off(&l[0], "main") && is_off(&l[1], "main"));
    }

    #[test]
    fn quick_edit_changes_only_this_job() {
        let mut l = vec![sq("1", 0.0, json!({ "toolId": "a", "millingMode": "pocket" }))];
        let ids = vec!["1".to_string()];
        for e in [Edit::Val(0, 0.5), Edit::Val(1, 1200.0), Edit::Val(3, 20000.0), Edit::Depth(2.0), Edit::Dir("both".into())] {
            edit(&mut l, &ids, "main", &tools(), None, &e);
        }
        let m = list(l.clone());
        let r = &m.rows[0];
        assert_eq!((r.vals, r.own, r.passes.len(), r.dir.as_str()), (Vals { step: 0.5, feed: 1200.0, plunge: 300.0, rpm: 20000.0 }, [true, true, false, true], 4, "both"));
        edit(&mut l, &ids, "main", &tools(), None, &Edit::Library);
        assert!(l[0].get("cutData").is_none() && l[0].get("stepCut").is_none());
        // another bit: values typed for the old one do not count
        edit(&mut l, &ids, "main", &tools(), None, &Edit::Val(1, 1200.0));
        edit(&mut l, &ids, "main", &tools(), None, &Edit::Tool("b".into()));
        assert_eq!(list(l).rows[0].own, [false; 4]);
    }

    #[test]
    fn names_and_order() {
        let mut l = vec![sq("1", 0.0, json!({ "ops": [{ "kind": "chamfer", "depth": -1 }] })), sq("2", 100.0, json!({}))];
        rename(&mut l, &["1".into()], "main", " Tree ");
        rename(&mut l, &["1".into()], "op1", "Edge");
        assert_eq!((l[0]["pathName"].as_str(), l[0]["opNames"]["op1"].as_str()), (Some("Tree"), Some("Edge")));
        rename(&mut l, &["1".into()], "main", "");
        rename(&mut l, &["1".into()], "op1", "");
        assert!(l[0].get("pathName").is_none() && l[0].get("opNames").is_none());
        let m = list(vec![sq("1", 0.0, json!({ "toolId": "a", "millingMode": "pocket" })), sq("2", 200.0, json!({ "toolId": "b", "millingMode": "pocket" })), sq("3", 400.0, json!({ "toolId": "a", "millingMode": "pocket", "millingDepth": -1 }))]);
        let first = m.rows.iter().position(|r| r.ids == ["2"]).unwrap();
        let (tools, ids) = moved(&m.rows, first, 0);
        assert_eq!((tools[0], ids[0].as_str()), (Some(1), "2"));
        assert_eq!(from_list(3.0, &[0.5, 1.0]), [0.5, 1.0, 1.0, 0.5]);
    }
}
