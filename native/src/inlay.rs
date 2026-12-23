//! V-CARVE INLAY, THE WIZARD: three steps – pocket (female), plug (male), review with a test fit – and the list of the linked
//! inlays with their toolpaths. What is calculated is in inlaycalc.rs, the test fit in inlaysim.rs, the drawings in
//! inlaydraw.rs. The artwork stays on its bed and becomes the pocket, the mirrored plug gets a bed of its own; both together
//! are one step of undo.
use crate::inlaycalc::{self as calc, Art, Level, Link, Note, Set, State};
use crate::inlaydraw::{self as draw, View};
use crate::inlaysim::{self as sim, Fit};
use crate::libdata::{self, id_of};
use crate::pagelook::{self as look, Tone};
use crate::project::Project;
use crate::settings::Settings;
use crate::stockplate::Plate;
use crate::texts::Texts;
use crate::theme::{self, ACCENT, BG_INPUT, BG_PANEL, BORDER, BORDER_SUBTLE, DANGER, DIM, MUTED, ON_ACCENT, SUCCESS, TEXT, W, WARNING};
use crate::unitfld::{self, Kind};
use crate::{rpanel, App};
use eframe::egui::{self, pos2, vec2, Align2, Color32, Rect, RichText, Sense, Stroke, StrokeKind};
use serde_json::{json, Value};
use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::sync::mpsc::Receiver;

/// last used values and own presets
const SET_KEY: &str = "cnc_craft_inlay_set";
const PRESET_KEY: &str = "cnc_craft_inlay_presets";
/// presets that come with the program: text, angle of the V-bit, depth, gap, clearance, margin (mm)
const BUILT_IN: [(&str, f64, [f64; 4]); 3] = [
    ("inlay.pre0", 60.0, [3.81, 0.508, 1.016, 12.7]),
    ("inlay.pre1", 90.0, [2.54, 0.381, 0.762, 12.7]),
    ("inlay.pre2", 30.0, [5.08, 0.508, 1.016, 12.7]),
];

// ------------------------------------------------------------------ units

/// length for reading: "0.150" or "3.81"
pub fn num(mm: f64) -> String {
    let (v, d) = if unitfld::inch() { (mm / 25.4, 3) } else { (mm, 2) };
    let t = format!("{v:.d$}");
    if t.trim_start_matches('-').chars().all(|c| c == '0' || c == '.') { t.trim_start_matches('-').to_string() } else { t }
}
pub fn len(mm: f64) -> String {
    format!("{} {}", num(mm), unitfld::unit())
}
/// text with lengths in mm; `Texts` turns "{x} mm" into inches by itself
pub fn say(tx: &Texts, key: &str, mm: &[(&str, f64)], n: usize) -> String {
    let mut vars: Vec<(&str, String)> = mm.iter().map(|(k, v)| (*k, {
        // three decimals for small values, so that round inches stay round
        let t = if v.abs() < 10.0 { format!("{v:.3}") } else { format!("{v:.2}") };
        t.trim_end_matches('0').trim_end_matches('.').to_string()
    })).collect();
    vars.push(("n", n.to_string()));
    tx.tv(key, &vars)
}
fn note_text(tx: &Texts, n: &Note) -> String {
    say(tx, n.key, &n.mm, n.n)
}

// ------------------------------------------------------------------ state

/// What the open wizard works on
struct Wiz {
    step: usize,
    set: Set,
    female: usize,
    ids: Vec<String>,
    /// the inlay that is being changed; None = a new one
    link: Option<String>,
    name: String,
    shapes: Vec<Value>,
    /// the artwork as it lies on the bed, and at its place on the board
    raw: Art,
    art: Art,
    /// outlines around the artwork (inlaycalc::around), the one the pocket piece is cut out along (mm on its bed), and the one that
    /// has to fit on the board
    around: Vec<(String, [f64; 2], bool)>,
    cut: Option<Vec<[f64; 2]>>,
    lid: Option<Vec<[f64; 2]>>,
    /// the male board follows the suggested size until it is changed by hand
    auto_m: bool,
    view: View,
    exploded: bool,
    origin: bool,
    paths: bool,
    preset: String,
    preset_name: String,
    saving: bool,
    job: Option<Receiver<Result<Fit, String>>>,
    asked: Option<Set>,
    fit: Option<Result<Fit, String>>,
    cut_y: f64,
    pics: draw::Pics,
    /// dial positions of the router; bits with other values in the Library than this inlay was made with
    dial: Option<Vec<f64>>,
    changed: Vec<String>,
}
#[derive(Default)]
struct Dlg {
    wiz: Option<Box<Wiz>>,
    list: bool,
}
thread_local! {
    static DLG: RefCell<Dlg> = RefCell::new(Dlg::default());
    /// group of fields a click on a finding leads to, and since when it is shown (NaN = not yet)
    static JUMP: Cell<Option<(&'static str, f64)>> = const { Cell::new(None) };
}

fn ids_of(shapes: &[Value], which: &BTreeSet<usize>) -> Vec<String> {
    which.iter().filter_map(|&i| shapes.get(i)?.get("id")?.as_str().map(String::from)).collect()
}

/// a V-bit for this depth: the wished angle, otherwise the one closest to 60°; a cone that is too short comes last
fn pick_v(tools: &[Value], angle: f64, exact: bool, depth: f64) -> Option<&Value> {
    let off = |t: &Value| (libdata::num(t, "angle") - angle).abs();
    tools.iter().filter(|t| calc::is_v(t) && (!exact || off(t) < 0.51)).min_by(|a, b| {
        let k = |t: &Value| (calc::cone_depth(t) + 1e-6 < depth, off(t), libdata::num(t, "tipDia"));
        k(a).partial_cmp(&k(b)).unwrap_or(std::cmp::Ordering::Equal)
    })
}
/// an end mill to clear with: closest to 1/4″ (6 mm)
fn pick_clear(tools: &[Value]) -> Option<&Value> {
    tools.iter().filter(|t| calc::is_flat(t) && matches!(libdata::text(t, "type"), "" | "endmill")).min_by(|a, b| {
        let k = |t: &Value| (libdata::num(t, "diameter") - 6.35).abs();
        k(a).total_cmp(&k(b))
    })
}
fn start_set(st: &Settings, tools: &[Value]) -> Set {
    let mut s: Set = st.json(SET_KEY).and_then(|v| serde_json::from_value(v).ok()).unwrap_or_else(|| {
        // round numbers in the unit the user thinks in
        if unitfld::inch() { Set::default() } else { Set { depth: 3.8, gap: 0.5, clear: 1.0, margin: 12.0, sides: [12.0; 4], ft: 18.0, mt: 12.0, ..Set::default() } }
    });
    let set_bit = |id: &mut String, new: Option<&Value>| {
        if calc::tool(tools, id).is_none() {
            *id = new.map(|t| id_of(t).to_string()).unwrap_or_default();
        }
    };
    set_bit(&mut s.v_tool, pick_v(tools, 60.0, false, s.depth));
    set_bit(&mut s.clear_tool, pick_clear(tools));
    set_bit(&mut s.cut_tool, pick_clear(tools));
    s
}
/// Board of a bed as stored; without an own board the whole bed
fn read_board(st: &Settings, bed: usize, bed_mm: [f64; 2]) -> Option<[f64; 5]> {
    let p = Plate::load(st, "mill", bed, bed_mm)?;
    Some([p.x, p.y, p.w, p.h, p.thick]).filter(|b| b.iter().all(|v| v.is_finite()))
}
/// Board of the female bed as it is set up now
fn take_board(set: &mut Set, st: &Settings, female: usize, bed: [f64; 2]) {
    if let Some([x, y, w, h, t]) = read_board(st, female, bed) {
        (set.fx, set.fy, set.fw, set.fh) = (x, y, w, h);
        if t > 0.0 {
            set.ft = t;
        }
    }
}
impl Wiz {
    fn new(set: Set, female: usize, ids: Vec<String>) -> Wiz {
        Wiz {
            step: 0, set, female, ids, link: None, name: String::new(), shapes: vec![], raw: Art::default(), art: Art::default(), around: vec![], cut: None, lid: None, auto_m: true, view: View::Female, exploded: false, origin: false, paths: false,
            preset: String::new(), preset_name: String::new(), saving: false, job: None, asked: None, fit: None, cut_y: f64::NAN, pics: Default::default(),
            dial: crate::inlayui::dial_table(&Settings::load()), changed: vec![],
        }
    }
    /// numbers of the artwork on its bed
    fn src(&self, p: &Project) -> BTreeSet<usize> {
        p.beds.get(self.female).into_iter().flatten().enumerate().filter(|(_, s)| s.get("id").and_then(Value::as_str).is_some_and(|id| self.ids.iter().any(|i| i == id))).map(|(i, _)| i).collect()
    }
    /// read the artwork again when it was changed
    fn follow(&mut self, p: &Project) {
        let now: Vec<Value> = self.src(p).iter().map(|&i| p.beds[self.female][i].clone()).collect();
        if now != self.shapes {
            self.raw = Art::read(&now.iter().collect::<Vec<_>>());
            self.shapes = now;
            self.asked = None;
            self.fit = None;
            self.pics = Default::default();
        }
        self.art = self.raw.placed(&self.set);
        let bed = p.beds.get(self.female).map(Vec::as_slice).unwrap_or_default();
        self.around = calc::around(bed, &self.raw, &self.ids);
        self.cut = calc::female_outline(&self.set, bed, self.raw.min, &self.art);
        self.lid = self.cut.clone().or_else(|| {
            let lid = self.around.iter().find(|a| a.2)?;
            calc::female_outline(&Set { f_cut: lid.0.clone(), ..self.set.clone() }, bed, self.raw.min, &self.art)
        });
        let cut = self.cut.take();
        self.set.follow_outline(&self.art, cut.as_deref());
        self.cut = cut;
        if self.auto_m {
            let s = self.set.suggested(self.art.size);
            // rounded up a little, so that the value reads well and never is too small
            let q = if unitfld::inch() { 0.254 } else { 0.1 };
            (self.set.mw, self.set.mh) = ((s[0] / q - 1e-6).ceil() * q, (s[1] / q - 1e-6).ceil() * q);
        }
    }
    /// pull the artwork over the board, `k` points per mm. It stays on the board as long as it is not larger
    fn drag(&mut self, d: egui::Vec2, k: f64) {
        let (s, a) = (&mut self.set, &self.art);
        let at = [a.min[0] - s.fx + f64::from(d.x) / k, a.min[1] - s.fy - f64::from(d.y) / k];
        let keep = |v: f64, free: f64| if free >= 0.0 { v.clamp(0.0, free) } else { v };
        s.f_off = [keep(at[0], s.fw - a.size[0]), keep(at[1], s.fh - a.size[1])];
        s.f_place = "free".into();
        self.art = self.raw.placed(&self.set);
    }
    fn notes(&self, tools: &[Value], bed: [f64; 2]) -> [Vec<Note>; 2] {
        let mut f = calc::check_female(&self.set, &self.art, tools, bed);
        f.extend(self.lid.as_deref().and_then(|l| calc::check_outline(&self.set, l)));
        [f, if self.art.shapes.is_empty() { vec![] } else { calc::check_male(&self.set, &self.art, tools, bed) }]
    }
}
fn blocked(n: &[Note]) -> bool {
    n.iter().any(|n| n.level == Level::Error)
}

/// group of fields with a frame; one that a click on a finding leads to is scrolled to and lights up for a moment
fn spot<R>(ui: &mut egui::Ui, name: &'static str, body: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let r = ui.scope(|ui| look::card(ui, "", body));
    if let Some((_, since)) = JUMP.get().filter(|j| j.0 == name) {
        let now = ui.input(|i| i.time);
        if since.is_nan() {
            ui.scroll_to_rect(r.response.rect, Some(egui::Align::Center));
            JUMP.set(Some((name, now)));
        }
        let left = if since.is_nan() { 1.0 } else { (1.0 - (now - since) / 3.0) as f32 };
        if left > 0.0 {
            ui.painter().rect_stroke(r.response.rect, 8, Stroke::new(2.5, WARNING.gamma_multiply(left.sqrt())), StrokeKind::Inside);
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(40));
        } else {
            JUMP.set(None);
        }
    }
    r.inner
}
fn jump(w: &mut Wiz, (step, name): (usize, &'static str)) {
    w.step = step;
    w.view = if step == 1 { View::Male } else { View::Female };
    JUMP.set(Some((name, f64::NAN)));
}

enum Act {
    Generate,
    Preset(String),
    SavePreset(String),
    DelPreset(String),
}

// ------------------------------------------------------------------ building blocks of the window

/// number field for a length, as wide as its column, with the label above
pub fn field(ui: &mut egui::Ui, w: f32, label: &str, v: &mut f64) -> bool {
    let mut hit = false;
    ui.allocate_ui(vec2(w, 44.0), |ui| {
        ui.vertical(|ui| {
            ui.set_width(w);
            ui.spacing_mut().item_spacing.y = 4.0;
            let l = unitfld::label(label);
            ui.add(egui::Label::new(RichText::new(l.as_str()).font(theme::font(9.6, W::Regular)).color(MUTED)).truncate()).on_hover_text(&l);
            ui.spacing_mut().interact_size = vec2(w, 26.0);
            hit = unitfld::drag_len(ui, v, 0.0, 5000.0, 0.05, if unitfld::inch() { 1 } else { 2 }, Kind::Mm, false).changed();
        });
    });
    hit
}
fn fields(ui: &mut egui::Ui, list: &mut [(String, &mut f64)]) -> Option<usize> {
    let (n, gap) = (list.len() as f32, 10.0);
    let w = ((ui.available_width() - gap * (n - 1.0)) / n).floor();
    let mut hit = None;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        for (i, (l, v)) in list.iter_mut().enumerate() {
            if field(ui, w, l, v) {
                hit = Some(i);
            }
        }
    });
    hit
}
pub fn head(ui: &mut egui::Ui, title: &str, badge: &str) {
    ui.horizontal(|ui| {
        look::h3(ui, title);
        if !badge.is_empty() {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| pill(ui, badge, SUCCESS));
        }
    });
    ui.add_space(2.0);
}
fn pill(ui: &mut egui::Ui, text: &str, c: Color32) {
    let g = ui.painter().layout_no_wrap(text.to_string(), theme::font(9.0, W::Semi), c);
    let (r, _) = ui.allocate_exact_size(g.size() + vec2(14.0, 6.0), Sense::hover());
    ui.painter().rect_filled(r, 9, Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), 30));
    ui.painter().galley(r.center() - g.size() / 2.0, g, c);
}
fn title(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).font(theme::font(15.0, W::Bold)).color(TEXT));
}
pub fn small(ui: &mut egui::Ui, text: &str) {
    ui.add(egui::Label::new(RichText::new(text).font(theme::font(9.8, W::Regular)).color(MUTED)).wrap());
}
/// switch with its text; the text can be clicked too
pub fn switch(ui: &mut egui::Ui, on: &mut bool, text: &str) -> bool {
    let was = *on;
    ui.horizontal(|ui| {
        look::toggle(ui, on);
        if ui.add(egui::Label::new(RichText::new(text).color(TEXT)).sense(Sense::click())).clicked() {
            *on = !*on;
        }
    });
    was != *on
}
/// a bit with its picture; Some = another one was chosen
fn bit_row(ui: &mut egui::Ui, name: &str, label: &str, tools: &[Value], id: &str, fits: &dyn Fn(&Value) -> bool, none: &str, extra: &str) -> Option<String> {
    let mut out = None;
    let i = tools.iter().position(|t| !id.is_empty() && id_of(t) == id);
    ui.horizontal(|ui| {
        let (r, _) = ui.allocate_exact_size(vec2(46.0, 62.0), Sense::hover());
        ui.painter().rect_filled(r, 6, BG_PANEL);
        ui.painter().rect_stroke(r, 6, Stroke::new(1.0, BORDER_SUBTLE), StrokeKind::Inside);
        if let Some(i) = i {
            let g = crate::toolpic::side(&tools[i], 38.0, 54.0, false, "");
            crate::toolpic::paint_side(ui.painter(), r.min + vec2(4.0, 4.0), &g, Some(rpanel::tool_color(i)), TEXT, MUTED);
        }
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            ui.label(RichText::new(label).font(theme::font(9.6, W::Regular)).color(MUTED));
            let mut opts: Vec<(String, String)> = vec![(String::new(), none.to_string())];
            opts.extend(tools.iter().enumerate().filter(|(k, t)| fits(t) || Some(*k) == i).map(|(k, t)| (id_of(t).to_string(), rpanel::tool_label(tools, k))));
            out = rpanel::combo(ui, name, if i.is_some() { id } else { "" }, &opts, ui.available_width() - 4.0, true);
            let info = i.map(|i| {
                let t = &tools[i];
                let mut s = format!("Ø {}", len(libdata::num(t, "diameter")));
                if calc::is_v(t) {
                    s += &format!(" · {}°", libdata::fmt(libdata::num(t, "angle")));
                }
                if !extra.is_empty() {
                    s += &format!(" · {extra}");
                }
                s
            });
            small(ui, info.as_deref().unwrap_or(extra));
        });
    });
    out
}
/// "text ............ value"
pub fn value_row(ui: &mut egui::Ui, text: &str, value: &str, strong: bool) {
    ui.horizontal(|ui| {
        ui.add(egui::Label::new(RichText::new(text).font(theme::font(10.4, W::Regular)).color(MUTED)).truncate());
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| ui.label(RichText::new(value).font(theme::font(10.8, if strong { W::Bold } else { W::Semi })).color(TEXT)));
    });
}
fn calc_table(ui: &mut egui::Ui, tx: &Texts, s: &Set) {
    for (k, v, b) in [("inlay.cPocket", s.depth, false), ("inlay.gap", s.gap, false), ("inlay.cStart", s.start(), false), ("inlay.cFlat", s.clear, false), ("inlay.cTotal", s.total(), true), ("inlay.cBack", s.backing(), true)] {
        value_row(ui, no_unit(&tx.t(k)), &len(v), b);
    }
}
/// "Glue gap (mm)" → "Glue gap"
pub fn no_unit(t: &str) -> &str {
    t.split(" (").next().unwrap_or(t)
}

/// The three steps as tabs; a dot shows where something is missing
fn tabs(ui: &mut egui::Ui, tx: &Texts, step: usize, marks: [Option<Level>; 3]) -> Option<usize> {
    let (w, gap) = (ui.available_width(), 6.0);
    let (r, _) = ui.allocate_exact_size(vec2(w, 40.0), Sense::hover());
    ui.painter().rect_filled(r, 10, BG_INPUT);
    ui.painter().rect_stroke(r, 10, Stroke::new(1.0, BORDER), StrokeKind::Inside);
    let tw = (w - 4.0 * gap) / 3.0;
    let mut hit = None;
    for (i, k) in ["inlay.f", "inlay.m", "inlay.r"].iter().enumerate() {
        let t = Rect::from_min_size(pos2(r.min.x + gap + i as f32 * (tw + gap), r.min.y + 5.0), vec2(tw, 30.0));
        let resp = ui.interact(t, ui.scope_id().with(("inlay-tab", i)), Sense::click());
        let on = i == step;
        let p = ui.painter();
        if on || resp.hovered() {
            p.rect_filled(t, 7, if on { ACCENT } else { BG_PANEL });
        }
        let fg = if on { ON_ACCENT } else { MUTED };
        let g = p.layout_no_wrap(tx.t(k), theme::font(11.4, W::Semi), fg);
        let x = t.center().x - (g.size().x + 26.0) / 2.0;
        p.circle_stroke(pos2(x + 9.0, t.center().y), 9.0, Stroke::new(1.2, fg));
        p.text(pos2(x + 9.0, t.center().y), Align2::CENTER_CENTER, (i + 1).to_string(), theme::font(10.0, W::Bold), fg);
        let gx = x + 26.0 + g.size().x;
        p.galley(pos2(x + 26.0, t.center().y - g.size().y / 2.0), g, fg);
        if let Some(l) = marks[i] {
            p.circle_filled(pos2(gx + 10.0, t.center().y), 4.0, if l == Level::Error { DANGER } else { WARNING });
        }
        if resp.clicked() {
            hit = Some(i);
        }
    }
    hit
}

// ------------------------------------------------------------------ the steps

/// the smaller end mill for tight places; only offered when there is one
fn second_bit(ui: &mut egui::Ui, name: &str, tx: &Texts, tools: &[Value], first: &str, id: &mut String) {
    if calc::smaller(tools, first).next().is_none() && id.is_empty() {
        return;
    }
    ui.add_space(6.0);
    let fits = |t: &Value| calc::smaller(tools, first).any(|s| id_of(s) == id_of(t));
    if let Some(v) = bit_row(ui, name, &tx.t("inlay.clearBit2"), tools, id, &fits, &tx.t("inlay.noBit2"), &tx.t("inlay.bit2Info")) {
        *id = v;
    }
}

fn left_female(ui: &mut egui::Ui, w: &mut Wiz, tx: &Texts, tools: &[Value]) {
    spot(ui, "mat", |ui| {
        head(ui, &tx.t("inlay.mat"), &tx.t("inlay.curBed"));
        fields(ui, &mut [(tx.t("inlay.w"), &mut w.set.fw), (tx.t("inlay.h"), &mut w.set.fh), (tx.t("inlay.t"), &mut w.set.ft)]);
    });
    spot(ui, "place", |ui| {
        head(ui, &tx.t("inlay.place"), "");
        let known = matches!(w.set.f_place.as_str(), "center" | "bl" | "br" | "tl" | "tr");
        let mut opts: Vec<(String, String)> = ["center", "bl", "br", "tl", "tr"].iter().map(|k| (k.to_string(), tx.t(&format!("inlay.pl.{k}")))).collect();
        if !known {
            opts.insert(0, ("free".into(), tx.t("inlay.pl.free")));
        }
        if let Some(v) = rpanel::combo(ui, "inlay-fplace", if known { &w.set.f_place } else { "free" }, &opts, ui.available_width() - 4.0, true) {
            if v == "free" {
                w.set.f_off = [w.art.min[0] - w.set.fx, w.art.min[1] - w.set.fy];
            }
            w.set.f_place = v;
        }
        ui.add_space(4.0);
        let mut off = [w.art.min[0] - w.set.fx, w.art.min[1] - w.set.fy];
        let [x, y] = &mut off;
        if fields(ui, &mut [(tx.t("inlay.offL"), x), (tx.t("inlay.offB"), y)]).is_some() {
            w.set.f_off = off;
            w.set.f_place = "free".into();
        }
        ui.add_space(4.0);
        let (over, big) = off_board(w);
        if over && !big {
            if look::button_w(ui, &tx.t("inlay.fitBoard"), Tone::Primary, true, 0.0).clicked() {
                w.set.f_place = "center".into();
            }
        }
        small(ui, &tx.t("inlay.placeInfo"));
    });
    spot(ui, "set", |ui| {
        head(ui, &tx.t("inlay.set"), "");
        fields(ui, &mut [(tx.t("inlay.depth"), &mut w.set.depth), (tx.t("inlay.gap"), &mut w.set.gap), (tx.t("inlay.clear"), &mut w.set.clear)]);
        ui.add_space(4.0);
        small(ui, &tx.t("inlay.gapInfo"));
    });
    spot(ui, "tools", |ui| {
        head(ui, &tx.t("inlay.tools"), "");
        if let Some(id) = bit_row(ui, "inlay-c", &tx.t("inlay.clearBit"), tools, &w.set.clear_tool, &calc::is_flat, &tx.t("inlay.noBit"), &tx.t("inlay.p.fClear")) {
            w.set.clear_tool = id;
        }
        second_bit(ui, "inlay-c2", tx, tools, &w.set.clear_tool, &mut w.set.clear_tool2);
        ui.add_space(6.0);
        if let Some(id) = bit_row(ui, "inlay-v", &tx.t("inlay.vBit"), tools, &w.set.v_tool, &calc::is_v, &tx.t("inlay.noV"), &tx.t("inlay.p.fV")) {
            w.set.v_tool = id;
        }
    });
    cut_card(ui, w, tx, tools, false);
    let cuts = !w.set.f_cut.is_empty();
    spot(ui, "feeds", |ui| crate::inlayui::card(ui, &mut w.set, tx, tools, false, cuts, w.dial.as_deref(), &w.changed));
    look::card(ui, "", |ui| {
        let t = format!("{} {}", if w.origin { "▾" } else { "▸" }, tx.t("inlay.origin"));
        if ui.add(egui::Label::new(RichText::new(t).font(theme::font(11.4, W::Semi)).color(TEXT)).sense(Sense::click())).clicked() {
            w.origin = !w.origin;
        }
        if w.origin {
            ui.add_space(4.0);
            small(ui, &unitfld::label(&tx.t("inlay.originXY")));
            fields(ui, &mut [("X (mm)".into(), &mut w.set.fx), ("Y (mm)".into(), &mut w.set.fy)]);
            small(ui, &tx.t("inlay.originZ"));
        }
    });
}

/// (the artwork hangs over the edge of the female board, it is larger than the board)
fn off_board(w: &Wiz) -> (bool, bool) {
    let (s, a) = (&w.set, &w.art);
    let big = a.size[0] > s.fw + 0.01 || a.size[1] > s.fh + 0.01;
    let (x, y) = (a.min[0] - s.fx, a.min[1] - s.fy);
    (big || x < -0.01 || y < -0.01 || x + a.size[0] > s.fw + 0.01 || y + a.size[1] > s.fh + 0.01, big)
}

/// "Cut out the piece": outline, end mill and what holds the piece; the bit and the hold count for both pieces
fn cut_card(ui: &mut egui::Ui, w: &mut Wiz, tx: &Texts, tools: &[Value], male: bool) {
    spot(ui, "cut", |ui| {
        head(ui, &tx.t("inlay.cut"), "");
        ui.spacing_mut().item_spacing.y = 6.0;
        let mut on = if male { w.set.cutout } else { !w.set.f_cut.is_empty() };
        if switch(ui, &mut on, &tx.t(if male { "inlay.cutM" } else { "inlay.cutF" })) {
            if male {
                w.set.cutout = on;
                if !on && w.set.m_cut == "same" {
                    w.set.m_cut.clear();
                    w.set.area = "min".into();
                }
            } else {
                w.set.f_cut = match w.around.first() {
                    _ if !on => String::new(),
                    Some(a) => a.0.clone(),
                    None => "rect".into(),
                };
                if on && !(w.set.f_rect[0] > 0.0 && w.set.f_rect[1] > 0.0) {
                    let q = if unitfld::inch() { 6.35 } else { 5.0 };
                    w.set.f_rect = [((w.art.size[0] + 25.4) / q).ceil() * q, ((w.art.size[1] + 25.4) / q).ceil() * q, 0.0];
                }
            }
        }
        if !on {
            return;
        }
        let l = calc::layout(&w.set, w.art.size);
        let size: [f64; 2];
        if male {
            for (k, t, tip) in [("", "inlay.cutRect", "inlay.cutRectM"), ("same", "inlay.cutSame", if w.cut.is_some() { "inlay.cutSameTip" } else { "inlay.cutSameNo" })] {
                let can = k.is_empty() || w.cut.is_some();
                if look::option_box(ui, w.set.m_cut == k, can, true, &tx.t(t), "", &tx.t(tip)) && can && w.set.m_cut != k {
                    w.set.m_cut = k.into();
                    if k.is_empty() {
                        w.set.area = "min".into();
                    }
                }
            }
            if !w.set.cuts_male(&l) {
                look::box_note(ui, look::Note::Warn, &tx.t("inlay.cutNothing"));
                return;
            }
            size = [l.area[2] - l.area[0], l.area[3] - l.area[1]];
        } else {
            for (id, s, _) in w.around.iter().take(4) {
                let t = say(tx, "inlay.cutDrawn", &[("w", s[0]), ("h", s[1])], 0);
                if look::option_box(ui, w.set.f_cut == *id, true, true, &t, "", &tx.t("inlay.cutDrawnTip")) {
                    w.set.f_cut = id.clone();
                }
            }
            if look::option_box(ui, w.set.f_cut == "rect", true, true, &tx.t("inlay.cutRect"), "", &tx.t("inlay.cutRectF")) {
                w.set.f_cut = "rect".into();
            }
            if w.set.f_cut == "rect" {
                let [a, b, r] = &mut w.set.f_rect;
                fields(ui, &mut [(tx.t("inlay.w"), a), (tx.t("inlay.h"), b), (tx.t("inlay.cutR"), r)]);
                size = [w.set.f_rect[0], w.set.f_rect[1]];
            } else {
                size = w.around.iter().find(|a| a.0 == w.set.f_cut).map_or([0.0; 2], |a| a.1);
            }
        }
        let bit = w.set.cut_bit().to_string();
        if let Some(id) = bit_row(ui, if male { "inlay-cut-m" } else { "inlay-cut-f" }, &tx.t("inlay.cutBit"), tools, &bit, &calc::is_flat, &tx.t("inlay.cutNoBit"), "") {
            w.set.cut_tool = id;
        }
        ui.label(RichText::new(tx.t("rp.millDir")).font(theme::font(9.6, W::Regular)).color(MUTED)).on_hover_text(tx.t("rp.millDirTip"));
        let dirs: Vec<(String, String)> = [("", "default"), ("climb", "climb"), ("conventional", "conventional"), ("both", "both")].map(|(k, t)| (k.to_string(), tx.t(&format!("rp.millDir.{t}")))).into();
        if let Some(v) = rpanel::combo(ui, if male { "inlay-dir-m" } else { "inlay-dir-f" }, &w.set.cut_dir, &dirs, ui.available_width() - 4.0, true) {
            w.set.cut_dir = v;
        }
        if w.set.cut_dir == "both" {
            small(ui, &tx.t("rp.millDirBoth"));
        }
        ui.label(RichText::new(tx.t("inlay.hold")).font(theme::font(9.6, W::Regular)).color(MUTED));
        let opts: Vec<(String, String)> = ["through", "skin", "tabs"].iter().map(|k| (k.to_string(), tx.t(&format!("inlay.hold.{k}")))).collect();
        if let Some(v) = rpanel::combo(ui, if male { "inlay-hold-m" } else { "inlay-hold-f" }, &w.set.hold, &opts, ui.available_width() - 4.0, true) {
            w.set.hold = v;
        }
        match w.set.hold.as_str() {
            "through" => drop(fields(ui, &mut [(tx.t("inlay.over"), &mut w.set.over)])),
            "skin" => drop(fields(ui, &mut [(tx.t("inlay.skin"), &mut w.set.skin)])),
            _ => {}
        }
        // a vacuum table holds a small piece badly
        if w.set.hold == "through" && size[0] * size[1] < 100.0 * 100.0 {
            small(ui, &tx.t("inlay.cutSmall"));
        }
        small(ui, &tx.t("inlay.cutLast"));
    });
}

fn left_male(ui: &mut egui::Ui, w: &mut Wiz, tx: &Texts, tools: &[Value]) {
    spot(ui, "mat", |ui| {
        head(ui, &tx.t("inlay.mat"), &tx.t("inlay.ownBed"));
        if fields(ui, &mut [(tx.t("inlay.w"), &mut w.set.mw), (tx.t("inlay.h"), &mut w.set.mh), (tx.t("inlay.t"), &mut w.set.mt)]).is_some_and(|i| i < 2) {
            w.auto_m = false;
        }
        ui.add_space(4.0);
        let s = w.set.suggested(w.art.size);
        ui.horizontal(|ui| {
            small(ui, &say(tx, "inlay.suggest", &[("w", s[0]), ("h", s[1])], 0));
            if !w.auto_m && ui.small_button(tx.t("inlay.useIt")).clicked() {
                w.auto_m = true;
            }
        });
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new(tx.t("inlay.place")).color(TEXT));
            let opts: Vec<(String, String)> = ["center", "bl", "br", "tl", "tr"].iter().map(|k| (k.to_string(), tx.t(&format!("inlay.pl.{k}")))).collect();
            if let Some(v) = rpanel::combo(ui, "inlay-place", &w.set.place, &opts, 150.0, true) {
                w.set.place = v;
            }
        });
        small(ui, &tx.t("inlay.mirror"));
    });
    spot(ui, "area", |ui| {
        head(ui, &tx.t("inlay.area"), "");
        ui.spacing_mut().item_spacing.y = 6.0;
        if w.set.m_cut == "same" {
            small(ui, &tx.t("inlay.areaSame"));
            return;
        }
        for (k, t, tip) in [("min", "inlay.areaMin", "inlay.areaMinTip"), ("all", "inlay.areaAll", "inlay.areaAllTip"), ("custom", "inlay.areaOwn", "inlay.areaOwnTip")] {
            if look::option_box(ui, w.set.area == k, true, true, &tx.t(t), "", &tx.t(tip)) && w.set.area != k {
                if k == "custom" {
                    w.set.sides = [w.set.margin; 4];
                }
                w.set.area = k.into();
            }
        }
        if w.set.area == "custom" {
            let [l, r, b, t] = &mut w.set.sides;
            fields(ui, &mut [(tx.t("inlay.s0"), l), (tx.t("inlay.s1"), r), (tx.t("inlay.s2"), b), (tx.t("inlay.s3"), t)]);
        } else {
            fields(ui, &mut [(tx.t("inlay.margin"), &mut w.set.margin)]);
        }
        let l = calc::layout(&w.set, w.art.size);
        if l.area[0] <= 0.5 || l.area[1] <= 0.5 || w.set.mw - l.area[2] <= 0.5 || w.set.mh - l.area[3] <= 0.5 {
            // the centre goes half a bit past the edge, so its far side a whole one
            small(ui, &say(tx, "inlay.overEdge", &[("d", 2.0 * calc::over_edge(&w.set, tools))], 0));
        }
    });
    spot(ui, "tools", |ui| {
        head(ui, &tx.t("inlay.tools"), "");
        if switch(ui, &mut w.set.same_clear, &tx.t("inlay.sameClear")) && !w.set.same_clear {
            w.set.m_clear_tool = w.set.clear_tool.clone();
            w.set.m_clear_tool2 = w.set.clear_tool2.clone();
        }
        if !w.set.same_clear {
            if let Some(id) = bit_row(ui, "inlay-mc", &tx.t("inlay.clearBit"), tools, &w.set.m_clear_tool, &calc::is_flat, &tx.t("inlay.noBit"), &tx.t("inlay.p.mClear")) {
                w.set.m_clear_tool = id;
            }
            second_bit(ui, "inlay-mc2", tx, tools, &w.set.m_clear_tool, &mut w.set.m_clear_tool2);
        }
        if switch(ui, &mut w.set.same_v, &tx.t("inlay.sameV")) && !w.set.same_v {
            w.set.m_v_tool = w.set.v_tool.clone();
        }
        if !w.set.same_v {
            if let Some(id) = bit_row(ui, "inlay-mv", &tx.t("inlay.vBit"), tools, &w.set.m_v_tool, &calc::is_v, &tx.t("inlay.noV"), &tx.t("inlay.p.mV")) {
                w.set.m_v_tool = id;
            }
        }
    });
    cut_card(ui, w, tx, tools, true);
    let cuts = w.set.cuts_male(&calc::layout(&w.set, w.art.size));
    spot(ui, "feeds", |ui| crate::inlayui::card(ui, &mut w.set, tx, tools, true, cuts, w.dial.as_deref(), &w.changed));
    look::card(ui, "", |ui| {
        head(ui, &tx.t("inlay.calc"), "");
        calc_table(ui, tx, &w.set);
    });
}

/// right side of steps 1 and 2: top view, cross-section, insertion
fn right_side(ui: &mut egui::Ui, w: &mut Wiz, tx: &Texts, angle: f64, over: f64, bed_name: &str, height: f32) {
    let sec_h = (height * 0.30).clamp(160.0, 260.0);
    let top_h = (height - sec_h - 262.0).clamp(170.0, 420.0);
    look::card(ui, "", |ui| {
        ui.horizontal(|ui| {
            look::h3(ui, &tx.t("inlay.top"));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let all = [View::Female, View::Male, View::Joined];
                let names: Vec<(String, bool)> = ["inlay.f", "inlay.m", "inlay.joined"].iter().zip(all).map(|(k, v)| (tx.t(k), v == w.view)).collect();
                if let Some(i) = look::segmented_pad(ui, &names, 10.0, 24.0) {
                    w.view = all[i];
                }
            });
        });
        let drag = w.step == 0 && w.view == View::Female;
        let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), top_h), if drag { Sense::drag() } else { Sense::hover() });
        let l = calc::layout(&w.set, w.art.size);
        let cut = match w.view {
            View::Female => w.cut.clone(),
            View::Male if w.set.cuts_male(&l) => Some(calc::male_outline(&w.set, &w.art, &l, w.cut.as_deref())),
            _ => None,
        };
        let k = f64::from(draw::top_view(ui, r, &w.art, &w.set, w.view, cut.as_deref(), over, &mut w.pics, tx));
        if drag && k > 0.0 {
            let held = resp.dragged();
            let resp = resp.on_hover_cursor(if held { egui::CursorIcon::Grabbing } else { egui::CursorIcon::Grab });
            if resp.dragged() && resp.drag_delta() != egui::Vec2::ZERO {
                w.drag(resp.drag_delta(), k);
            }
        }
        ui.horizontal(|ui| {
            match w.view {
                View::Female => draw::legend(ui, &[(sim::FEMALE, tx.t("inlay.stock")), (draw::deep(sim::FEMALE), tx.t("inlay.pocket"))]),
                View::Male => draw::legend(ui, &[(sim::MALE, tx.t("inlay.plug")), (draw::deep(sim::MALE), tx.t("inlay.cleared"))]),
                View::Joined => draw::legend(ui, &[(sim::FEMALE, tx.t("inlay.stock")), (sim::MALE, tx.t("inlay.plug"))]),
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                small(ui, &if w.view == View::Male { tx.t("inlay.ownBed") } else { bed_name.to_string() });
            });
        });
    });
    look::card(ui, "", |ui| {
        ui.horizontal(|ui| {
            look::h3(ui, &tx.t("inlay.section"));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if let Some(i) = look::segmented_pad(ui, &[(tx.t("inlay.fitted"), !w.exploded), (tx.t("inlay.exploded"), w.exploded)], 10.0, 24.0) {
                    w.exploded = i == 1;
                }
            });
        });
        let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), sec_h), Sense::hover());
        draw::section(ui, r, &w.set, angle, w.exploded, tx);
        ui.horizontal(|ui| {
            draw::legend(ui, &[(sim::FEMALE, tx.t("inlay.f")), (sim::MALE, tx.t("inlay.m")), (sim::GLUE, no_unit(&tx.t("inlay.gap")).to_string())]);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| small(ui, &tx.t("inlay.schema")));
        });
    });
}

/// whole percent; 100 only when really nothing is left
fn pct(v: f64) -> f64 {
    if v > 0.995 { 100.0 } else { (v * 100.0).floor().min(99.0) }
}
/// size of a bit the way it is called in the workshop: 1/4″ or 6 mm
fn bit_size(t: &Value) -> String {
    let mm = libdata::num(t, "diameter");
    if !unitfld::inch() {
        return format!("{} mm", libdata::fmt(mm));
    }
    let n = (mm / 25.4 * 64.0).round();
    if n >= 1.0 && n < 64.0 && (mm / 25.4 * 64.0 - n).abs() < 0.02 {
        let mut q = (n as u32, 64);
        while q.0 % 2 == 0 {
            q = (q.0 / 2, q.1 / 2);
        }
        return format!("{}/{}″", q.0, q.1);
    }
    format!("{}″", num(mm))
}
/// Which bit clears what, in plain words: pocket, around the plug, walls
fn work_text(tx: &Texts, fit: &Fit, tools: &[Value]) -> String {
    let s = &fit.set;
    let mut out = vec![];
    for (key, cleared, bits) in [("F", fit.cleared[0], [s.clear_tool.as_str(), s.clear_tool2.as_str()]), ("M", fit.cleared[1], [s.male_clear(), s.male_clear2()])] {
        let Some(v) = cleared.map(pct) else { continue };
        let names: Vec<String> = bits.iter().filter_map(|id| calc::tool(tools, id)).map(bit_size).collect();
        let who = tx.tv(if names.len() > 1 { "inlay.two" } else { "inlay.one" }, &[("a", names.first().cloned().unwrap_or_default()), ("b", names.last().cloned().unwrap_or_default())]);
        let what = tx.t(&format!("inlay.cl{key}"));
        out.push(if v >= 100.0 { tx.tv("inlay.clAll", &[("what", what), ("bits", who)]) } else { tx.tv("inlay.clPart", &[("what", what), ("bits", who), ("p", v.to_string()), ("r", (100.0 - v).to_string())]) });
    }
    if !out.is_empty() {
        out.push(tx.t("inlay.clRest"));
    }
    out.join("\n")
}
/// a finding with a way to the place where it can be put right; true = clicked
fn link_note(ui: &mut egui::Ui, kind: look::Note, text: &str, go: &str) -> bool {
    let r = look::bar_note(ui, kind, &format!("{text}  → {go}"));
    let r = ui.interact(r.rect, r.id.with("go"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
    if r.hovered() {
        ui.painter().rect_stroke(r.rect, 6, Stroke::new(1.0, WARNING), StrokeKind::Inside);
    }
    r.clicked()
}

/// step 3: pictures of the milled pieces, true cross-section, result of the test fit
fn review(ui: &mut egui::Ui, w: &mut Wiz, tx: &Texts, tools: &[Value]) {
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            title(ui, &tx.t("inlay.rTitle"));
            small(ui, &tx.t("inlay.rDesc"));
        });
    });
    ui.add_space(8.0);
    let fit = match &w.fit {
        Some(Ok(f)) => f.clone(),
        Some(Err(e)) => {
            look::box_note(ui, look::Note::Danger, e);
            return;
        }
        None => {
            if w.job.is_some() {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(RichText::new(tx.t("inlay.running")).color(MUTED));
                });
            }
            return;
        }
    };
    let cw = ((ui.available_width() - 24.0) / 3.0).floor();
    let ph = (cw * 0.62).min(230.0);
    let mins = |t: f64| tx.tv("inlay.time", &[("t", format!("{:.0}", (t / 60.0).ceil()))]);
    let mut moved = None;
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 12.0;
        for (show, title, info) in [
            (sim::Show::Female, tx.t("inlay.fTitle"), format!("{} × {} · {}", num(fit.set.fw), len(fit.set.fh), mins(fit.female.time))),
            (sim::Show::Male, tx.t("inlay.mTitle"), format!("{} × {} · {}", num(fit.set.mw), len(fit.set.mh), mins(fit.male.time))),
            (sim::Show::Joined, tx.t("inlay.joined"), format!("{} {}", no_unit(&tx.t("inlay.gap")), len(fit.set.gap))),
        ] {
            ui.allocate_ui(vec2(cw, ph + 54.0), |ui| {
                ui.vertical(|ui| {
                    ui.set_width(cw);
                    look::h3(ui, &title);
                    let (_, resp) = ui.allocate_exact_size(vec2(cw, ph), Sense::click_and_drag());
                    moved = moved.or(draw::milled(ui, &resp, &fit, show, w.paths && show != sim::Show::Joined, w.cut_y, &mut w.pics));
                    small(ui, &info);
                    // which bit works how long, in its colour
                    let bits = match show {
                        sim::Show::Female => &fit.female.bits[..],
                        sim::Show::Male => &fit.male.bits[..],
                        sim::Show::Joined => &[],
                    };
                    for (k, name, t) in bits {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 5.0;
                            ui.spacing_mut().interact_size.y = 14.0;
                            let (r, _) = ui.allocate_exact_size(vec2(9.0, 12.0), Sense::hover());
                            ui.painter().circle_filled(r.center(), 4.0, crate::rpanel::tool_color(usize::from(*k)));
                            ui.add(egui::Label::new(RichText::new(format!("{name} · {}", mins(*t))).font(theme::font(9.4, W::Regular)).color(MUTED)).truncate());
                        });
                    }
                });
            });
        }
    });
    let (lo, hi) = (fit.art_min[1], fit.art_min[1] + fit.art_size[1]);
    if let Some(y) = moved {
        w.cut_y = y.clamp(lo, hi);
    }
    if !(w.cut_y >= lo && w.cut_y <= hi) {
        w.cut_y = (lo + hi) / 2.0;
    }
    small(ui, &tx.t("inlay.cutDrag"));
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        look::h3(ui, &tx.t("inlay.section"));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().slider_width = 180.0;
            ui.add(egui::Slider::new(&mut w.cut_y, lo..=hi).show_value(false));
            ui.spacing_mut().interact_size = vec2(74.0, 24.0);
            unitfld::drag_len(ui, &mut w.cut_y, lo, hi, 0.1, if unitfld::inch() { 1 } else { 2 }, Kind::Mm, false);
            small(ui, &unitfld::label(&tx.t("inlay.cutAt")));
        });
    });
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 150.0), Sense::hover());
    draw::real_section(ui, r, &fit, w.cut_y);
    ui.add_space(8.0);
    if fit.fits() {
        look::box_note(ui, look::Note::Ok, &say(tx, "inlay.fits", &[("g", fit.set.gap), ("c", fit.set.clear)], 0));
    } else {
        let (kind, key) = if fit.tight() { (look::Note::Warn, "inlay.tight") } else { (look::Note::Danger, "inlay.noFit") };
        let text = say(tx, key, &[("o", fit.overlap), ("x", fit.worst[0]), ("y", fit.worst[1])], 0);
        if link_note(ui, kind, &text, &tx.t("inlay.showIt")) {
            w.cut_y = fit.worst[1].clamp(lo, hi);
        }
    }
    // how much of the work each bit does
    let said = work_text(tx, &fit, tools);
    if !said.is_empty() {
        ui.add_space(6.0);
        look::box_note(ui, look::Note::Ok, &said);
    }
    if let Some((id, [f, m])) = &fit.better {
        if let Some(t) = tools.iter().find(|t| id_of(t) == id) {
            ui.add_space(6.0);
            let rows: Vec<String> = [("inlay.betterF", fit.cleared[0], f), ("inlay.betterM", fit.cleared[1], m)]
                .iter()
                .filter_map(|(k, a, b)| Some((k, pct((*a)?), pct((**b)?))))
                .filter(|r| r.2 > r.1)
                .map(|(k, a, b)| tx.tv(k, &[("a", a.to_string()), ("b", b.to_string())]))
                .collect();
            look::box_note(ui, look::Note::Warn, &format!("{}\n{}", tx.tv("inlay.better", &[("tool", bit_size(t)), ("name", libdata::text(t, "name").to_string())]), rows.join("\n")));
            ui.add_space(4.0);
            if look::button_w(ui, &tx.t("inlay.useBit2"), Tone::Plain, true, 0.0).clicked() {
                let s = &mut w.set;
                s.clear_tool2 = id.clone();
                if !s.same_clear {
                    s.m_clear_tool2 = id.clone();
                }
            }
        }
    }
    for (k, list) in [("inlay.f", &fit.female.warnings), ("inlay.m", &fit.male.warnings)] {
        for t in list {
            ui.add_space(6.0);
            look::box_note(ui, look::Note::Warn, &format!("{}: {t}", tx.t(k)));
        }
    }
}

impl App {
    /// Button "Inlay" and command `inlay`: open the wizard with the selection. A selected piece of an inlay opens that inlay
    pub(crate) fn inlay_open(&mut self) {
        if let Some(id) = self.inlay_selected() {
            return self.inlay_edit(&id, 0);
        }
        let sel = self.ed.sel.clone();
        if self.cur_mode() != "mill" || !sel.iter().any(|&i| self.project.shapes().get(i).is_some_and(calc::usable)) {
            self.log(self.tx.t("inlay.selectFirst"));
            return;
        }
        let tools = self.rp_tools();
        let st = Settings::load();
        let mut set = start_set(&st, &tools);
        let female = self.project.active;
        // the board of the last inlay says nothing about this bed
        (set.fx, set.fy, set.fw, set.fh) = (0.0, 0.0, self.project.bed[0], self.project.bed[1]);
        set.place = "center".into();
        set.f_place = "center".into();
        // neither do its outlines
        if set.m_cut == "same" {
            set.area = "min".into();
        }
        (set.f_cut, set.f_rect, set.m_cut) = (String::new(), [0.0; 3], String::new());
        take_board(&mut set, &st, female, self.project.bed);
        let mut w = Wiz::new(set, female, ids_of(self.project.shapes(), &sel));
        w.name = sel.iter().find_map(|&i| self.project.shapes()[i].get("name")?.as_str().map(String::from)).filter(|n| !n.is_empty()).unwrap_or_default();
        w.follow(&self.project);
        // one outline around the artwork that is already set to be cut out, such as a lid: that is meant to be the piece
        if let [a] = w.around.as_slice() {
            if a.2 {
                w.set.f_cut = a.0.clone();
                w.follow(&self.project);
            }
        }
        DLG.with(|d| d.borrow_mut().wiz = Some(Box::new(w)));
    }
    /// The inlay the selection belongs to
    pub(crate) fn inlay_selected(&self) -> Option<String> {
        let id = self.ed.sel.iter().find_map(|&i| calc::tag_of(self.project.shapes().get(i)?).map(|t| t.0.to_string()))?;
        self.inlay_link(&id).map(|l| l.id)
    }
    fn inlay_link(&self, id: &str) -> Option<Link> {
        calc::links(&self.project, &self.rp_tools()).into_iter().find(|l| l.id == id)
    }
    /// State of the selected inlay for the "Object" tab: text and colour
    pub(crate) fn inlay_state(&self) -> Option<(String, Color32)> {
        let id = self.ed.sel.iter().find_map(|&i| calc::tag_of(self.project.shapes().get(i)?).map(|t| t.0.to_string()))?;
        let l = self.inlay_link(&id)?;
        Some(state_text(&self.tx, l.state))
    }
    pub(crate) fn inlay_edit(&mut self, id: &str, step: usize) {
        let Some(l) = self.inlay_link(id) else { return };
        let ids = ids_of(&self.project.beds[l.female], &calc::numbers(&self.project, l.female, id, "f"));
        let mut w = Wiz::new(calc::taken_over(&self.project, &l, &self.rp_tools()), l.female, ids);
        w.changed = calc::changed_bits(&self.project, &l, &self.rp_tools()).0;
        w.link = Some(l.id);
        w.auto_m = false;
        w.step = step;
        w.follow(&self.project);
        DLG.with(|d| d.borrow_mut().wiz = Some(Box::new(w)));
    }
    /// Go to a bed and select these parts of the inlay there; the "Object" tab then shows their values
    fn inlay_show(&mut self, bed: usize, id: &str, parts: &str) {
        self.st.page = crate::shell::Page::Design;
        self.bed_switch(bed);
        if self.project.active == bed {
            self.ed.sel = calc::numbers(&self.project, bed, id, parts);
            self.st.rp_tab = 0;
            self.st.rp_sub[0] = 0;
            self.view.zoom_bed();
            self.refresh(false);
        }
    }
    /// The inlay on this bed whose pieces no longer belong together: open the list, "Regenerate both pieces" is ready there
    pub(crate) fn inlay_fix(&mut self) {
        self.st.page = crate::shell::Page::Design;
        DLG.with(|d| d.borrow_mut().list = true);
    }
    /// Entries of the right-click menu and the list
    pub(crate) fn inlay_command(&mut self, name: &str) -> bool {
        match name {
            "inlay" => self.inlay_open(),
            "inlayList" => DLG.with(|d| d.borrow_mut().list = true),
            _ => {
                let Some(what) = name.strip_prefix("inlay:") else { return false };
                if let Some(id) = self.inlay_selected() {
                    self.inlay_do(what, &id);
                }
            }
        }
        true
    }
    fn inlay_do(&mut self, what: &str, id: &str) {
        let Some(l) = self.inlay_link(id) else { return };
        match what {
            "edit" => self.inlay_edit(id, 0),
            "view" => self.inlay_edit(id, 2),
            "art" => self.inlay_show(l.female, id, "f"),
            "go" => {
                let other = if self.project.active == l.female { l.male } else { l.female };
                self.inlay_show(other, id, "fmbc");
            }
            "regen" => {
                // the boards come from the link: stored plates belong to the number of a bed, not to this project
                let set = calc::taken_over(&self.project, &l, &self.rp_tools());
                if let Err(Some(place)) = self.inlay_build(&set, None, Some(&l)) {
                    // something is missing: to the place in the wizard
                    self.inlay_edit(id, place.0);
                    JUMP.set(Some((place.1, f64::NAN)));
                }
            }
            "unlink" => {
                self.inlay_ask_unlink(id);
            }
            _ => {}
        }
    }

    /// Make both pieces. Answer: bed of the plug; otherwise what is missing, as far as the wizard can show the place (it is also in the
    /// log)
    fn inlay_build(&mut self, set: &Set, src: Option<BTreeSet<usize>>, link: Option<&Link>) -> Result<usize, Option<(usize, &'static str)>> {
        let tools = self.rp_tools();
        let female = link.map_or(self.project.active, |l| l.female);
        let src = src.unwrap_or_else(|| link.map(|l| calc::numbers(&self.project, l.female, &l.id, "f")).unwrap_or_default());
        let art = Art::read(&src.iter().filter_map(|&i| self.project.beds[female].get(i)).collect::<Vec<_>>()).placed(set);
        let bed = self.project.bed;
        let bad = calc::check_female(set, &art, &tools, bed).into_iter().map(|n| (n, false)).chain(calc::check_male(set, &art, &tools, bed).into_iter().map(|n| (n, true))).find(|n| n.0.level == Level::Error);
        if let Some((n, male)) = bad {
            let why = note_text(&self.tx, &n);
            self.log(self.tx.tv("inlay.regenNo", &[("why", why)]));
            return Err(Some(calc::place_of(&n, set, male).unwrap_or((0, ""))));
        }
        if self.bed_blocked(female) || link.is_some_and(|l| self.bed_blocked(l.male)) {
            return Err(None);
        }
        let n = art.shapes.len();
        let Some(male) = calc::build(&mut self.ed, &mut self.project, set, &src, link, &tools) else { return Err(None) };
        for (bed, key) in [(female, "inlay.bedF"), (male, "inlay.bedM")] {
            if self.project.bed_name(bed).is_empty() {
                let name = format!("{} – {}", self.tx.t("inlay.joined"), self.tx.t(key));
                self.project.set_bed_field(bed, "name", Some(json!(name)));
            }
        }
        // both boards, so that the simulation, the plate view and the checks know them
        let st = Settings::load();
        let mut store = vec![(SET_KEY.to_string(), serde_json::to_string(set).unwrap_or_default())];
        for (bed, b) in [(female, [set.fx, set.fy, set.fw, set.fh, set.ft]), (male, [0.0, 0.0, set.mw, set.mh, set.mt])] {
            let same = read_board(&st, bed, self.project.bed).is_some_and(|o| o.iter().zip(&b).all(|(a, b)| (a - b).abs() < 1e-6));
            if !same {
                if let Some(t) = sim::board_text(&st, bed, b) {
                    store.push((crate::stockplate::key("mill", bed), t));
                }
            }
        }
        rpanel::store_keys(self, &store.iter().map(|(k, v)| (k.as_str(), v.clone())).collect::<Vec<_>>());
        self.refresh(false);
        let name = |i: usize| self.project.bed_name(i);
        let msg = self.tx.tv("inlay.made", &[("n", n.to_string()), ("f", name(female)), ("m", name(male))]);
        self.log(msg);
        Ok(male)
    }

    pub(crate) fn inlay_window(&mut self, ctx: &egui::Context) {
        let mut d = DLG.with(|d| std::mem::take(&mut *d.borrow_mut()));
        if let Some(mut w) = d.wiz.take() {
            if self.wizard(ctx, &mut w) {
                d.wiz = Some(w);
            }
        }
        let run = if d.list { self.inlay_list(ctx, &mut d.list) } else { None };
        DLG.with(|x| *x.borrow_mut() = d);
        if let Some((what, id)) = run {
            match what.strip_prefix("path:") {
                Some(p) => {
                    let (bed, parts) = p.split_once(':').unwrap_or(("0", ""));
                    self.inlay_show(bed.parse().unwrap_or(0), &id, parts);
                }
                None => self.inlay_do(&what, &id),
            }
        }
    }

    /// The wizard; false = closed
    fn wizard(&mut self, ctx: &egui::Context, w: &mut Wiz) -> bool {
        w.follow(&self.project);
        if w.shapes.is_empty() {
            return false;
        }
        let tools = self.rp_tools();
        let [nf, nm] = w.notes(&tools, self.project.bed);
        let bad = blocked(&nf) || blocked(&nm);
        // the review starts by itself and again after every change
        if let Some(rx) = &w.job {
            match rx.try_recv() {
                Ok(r) => {
                    w.job = None;
                    w.fit = Some(r);
                    w.pics.milled.clear();
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    w.job = None;
                    w.fit = Some(Err(self.tx.t("sim.noProgram")));
                }
                Err(_) => ctx.request_repaint_after(std::time::Duration::from_millis(80)),
            }
        }
        if w.step == 2 && !bad && w.job.is_none() && w.asked.as_ref() != Some(&w.set) {
            w.asked = Some(w.set.clone());
            w.fit = None;
            let (tx, rx) = std::sync::mpsc::channel();
            let (p, st, set, female, src, tools, lang, inch) = (self.project.clone(), Settings::load(), w.set.clone(), w.female, w.src(&self.project), tools.clone(), self.tx.lang.clone(), unitfld::inch());
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                unitfld::set(inch);
                let _ = tx.send(sim::run(&p, &st, &Texts::new(&lang), &set, female, &src, &tools));
                ctx.request_repaint();
            });
            w.job = Some(rx);
        }
        let screen = ctx.content_rect().size();
        let size = vec2((screen.x - 60.0).clamp(640.0, 1120.0), (screen.y - 96.0).clamp(420.0, 880.0));
        let (mut open, mut close, mut act) = (true, false, None);
        let own: Vec<(String, Set)> = presets(&Settings::load());
        let bed_name = {
            let n = self.project.bed_name(w.female);
            if n.is_empty() { self.tx.tv("bed.name", &[("n", (w.female + 1).to_string())]) } else { n }
        };
        let tx = &self.tx;
        let worst = |n: &[Note]| n.iter().map(|n| n.level).min();
        theme::window(tx.t("inlay.title")).id(egui::Id::unique("inlay-dlg")).collapsible(false).resizable(false).open(&mut open).show(ctx, |ui| {
            ui.set_width(size.x);
            ui.set_height(size.y);
            let full = ui.available_rect_before_wrap();
            // head: artwork, size, preset, unit
            ui.horizontal(|ui| {
                let name = if w.name.is_empty() { bed_name.clone() } else { w.name.clone() };
                ui.label(RichText::new(name).font(theme::font(12.6, W::Semi)).color(TEXT));
                ui.label(RichText::new(format!("{} × {}", len(w.art.size[0]), len(w.art.size[1]))).color(MUTED));
                small(ui, &tx.tv("inlay.counts", &[("n", w.art.shapes.len().to_string()), ("k", w.art.islands().to_string())]));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    pill(ui, unitfld::unit(), ACCENT);
                    preset_bar(ui, w, tx, &own, &mut act);
                });
            });
            ui.add_space(6.0);
            let marks = [worst(&nf), worst(&nm), match &w.fit {
                Some(Ok(f)) if !f.fits() => Some(if f.tight() { Level::Warn } else { Level::Error }),
                Some(Err(_)) => Some(Level::Error),
                _ => None,
            }];
            if let Some(i) = tabs(ui, tx, w.step, marks) {
                w.step = i;
                w.view = if i == 1 { View::Male } else { View::Female };
            }
            ui.add_space(10.0);
            let all = nf.iter().map(|n| (n, false)).chain(nm.iter().map(|n| (n, true)));
            let notes: Vec<(&Note, bool)> = match w.step {
                0 => all.filter(|n| !n.1).collect(),
                1 => all.filter(|n| n.1).collect(),
                _ => all.filter(|n| n.0.level == Level::Error || n.0.key.starts_with("inlay.e.out")).collect(),
            };
            let note_h = [0.0, 44.0][notes.len().min(1)] + if notes.len() > 1 { 32.0 } else { 0.0 };
            let top = ui.cursor().min.y;
            let body = Rect::from_min_max(pos2(full.min.x, top), pos2(full.max.x, full.max.y - 56.0 - note_h));
            ui.scope_builder(egui::UiBuilder::new().max_rect(body), |ui| {
                if w.step == 2 {
                    egui::ScrollArea::vertical().id_salt("inlay-r").auto_shrink([false, false]).show(ui, |ui| {
                        ui.set_width(ui.available_width() - 12.0);
                        if !bad {
                            review(ui, w, tx, &tools);
                        }
                    });
                    return;
                }
                let lw = (body.width() * 0.40).clamp(300.0, 420.0);
                ui.scope_builder(egui::UiBuilder::new().max_rect(Rect::from_min_max(body.min, pos2(body.min.x + lw, body.max.y))), |ui| {
                    egui::ScrollArea::vertical().id_salt(("inlay-l", w.step)).auto_shrink([false, false]).show(ui, |ui| {
                        ui.set_width(ui.available_width() - 12.0);
                        let (t, s) = if w.step == 0 { ("inlay.fTitle", "inlay.fDesc") } else { ("inlay.mTitle", "inlay.mDesc") };
                        title(ui, &tx.t(t));
                        small(ui, &tx.t(s));
                        ui.add_space(8.0);
                        if w.step == 0 {
                            left_female(ui, w, tx, &tools);
                        } else {
                            left_male(ui, w, tx, &tools);
                        }
                    });
                });
                ui.scope_builder(egui::UiBuilder::new().max_rect(Rect::from_min_max(pos2(body.min.x + lw + 12.0, body.min.y), body.max)), |ui| {
                    egui::ScrollArea::vertical().id_salt("inlay-v").auto_shrink([false, false]).show(ui, |ui| {
                        ui.set_width(ui.available_width() - 8.0);
                        let angle = calc::tool(&tools, &w.set.v_tool).map_or(60.0, |t| libdata::num(t, "angle")).clamp(10.0, 150.0);
                        right_side(ui, w, tx, angle, 2.0 * calc::over_edge(&w.set, &tools), &bed_name, body.height());
                        look::card(ui, "", |ui| value_row(ui, &tx.t("inlay.insert"), &len(w.set.start()), true));
                    });
                });
            });
            if !notes.is_empty() {
                let r = Rect::from_min_max(pos2(full.min.x, body.max.y + 6.0), pos2(full.max.x, body.max.y + note_h));
                ui.scope_builder(egui::UiBuilder::new().max_rect(r), |ui| {
                    egui::ScrollArea::vertical().id_salt("inlay-n").auto_shrink([false, false]).show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 4.0;
                        let mut l = notes.clone();
                        l.sort_by_key(|n| n.0.level);
                        for (n, male) in l {
                            let kind = if n.level == Level::Error { look::Note::Danger } else { look::Note::Warn };
                            match calc::place_of(n, &w.set, male) {
                                Some(p) => {
                                    if link_note(ui, kind, &note_text(tx, n), &tx.t("inlay.fixIt")) {
                                        jump(w, p);
                                    }
                                }
                                None => drop(look::bar_note(ui, kind, &note_text(tx, n))),
                            }
                        }
                    });
                });
            }
            let r = Rect::from_min_max(pos2(full.min.x, full.max.y - 54.0), full.max);
            ui.scope_builder(egui::UiBuilder::new().max_rect(r), |ui| {
                let cancel = tx.t(if w.step == 0 { "dlg.cancel" } else { "inlay.back" });
                let ok = tx.t(if w.step == 2 { "inlay.generate" } else { "inlay.next" });
                let ready = w.step < 2 || !bad;
                let (c, k) = look::footer(ui, &cancel, &ok, ready, |ui| {
                    if w.step == 2 {
                        let tone = if w.paths { Tone::Amber } else { Tone::Plain };
                        if look::button_w(ui, &tx.t("inlay.preview"), tone, matches!(w.fit, Some(Ok(_))), 120.0).clicked() {
                            w.paths = !w.paths;
                        }
                    }
                });
                if c && w.step == 0 {
                    close = true;
                } else if c {
                    w.step -= 1;
                    w.view = if w.step == 1 { View::Male } else { View::Female };
                }
                if k && w.step == 2 {
                    act = Some(Act::Generate);
                } else if k {
                    w.step += 1;
                    w.view = View::Male;
                }
            });
        });
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            close = true;
        }
        match act {
            Some(Act::Generate) => {
                let link = w.link.as_deref().and_then(|id| self.inlay_link(id));
                if link.is_none() {
                    self.bed_switch(w.female);
                    if self.project.active != w.female {
                        return true;
                    }
                }
                let src = w.src(&self.project);
                if let Ok(male) = self.inlay_build(&w.set, Some(src), link.as_ref()) {
                    // the mirrored plug is what is new: show it
                    if let Some(l) = calc::links(&self.project, &tools).into_iter().find(|l| l.male == male) {
                        self.inlay_show(male, &l.id, "mbc");
                    }
                    return false;
                }
            }
            Some(Act::Preset(id)) => self.inlay_preset(w, &id, &own, &tools),
            Some(Act::SavePreset(name)) => {
                let mut l: Vec<(String, Set)> = own.into_iter().filter(|p| p.0 != name).collect();
                l.push((name.clone(), w.set.clone()));
                self.inlay_presets_store(&l);
                w.preset = format!("own:{name}");
            }
            Some(Act::DelPreset(name)) => {
                let l: Vec<(String, Set)> = own.into_iter().filter(|p| p.0 != name).collect();
                self.inlay_presets_store(&l);
                w.preset.clear();
            }
            None => {}
        }
        open && !close
    }

    /// Pictures (lookscene.rs): open the wizard with everything on the bed; `make` generates and shows the list
    pub(crate) fn look_inlay(&mut self, step: usize, v: &Value) {
        if v["edit"] == true {
            let Some(id) = calc::links(&self.project, &self.rp_tools()).first().map(|l| l.id.clone()) else { return };
            self.inlay_edit(&id, step);
        } else {
            self.ed.sel = (0..self.project.shapes().len()).collect();
            self.inlay_open();
        }
        let Some(mut w) = DLG.with(|d| d.borrow_mut().wiz.take()) else { return };
        let mut now = serde_json::to_value(&w.set).unwrap_or(Value::Null);
        for (k, x) in v["set"].as_object().into_iter().flatten() {
            now[k] = x.clone();
        }
        w.set = serde_json::from_value(now).unwrap_or_default();
        w.auto_m = v["set"].get("mw").is_none() && v["edit"] != true;
        w.exploded = v["exploded"] == true;
        w.paths = v["paths"] == true;
        w.view = if step == 1 { View::Male } else { View::Female };
        w.step = step.min(2);
        w.follow(&self.project);
        if let Some(k) = ["cut", "size", "tools", "feeds"].into_iter().find(|k| v["spot"] == *k) {
            jump(&mut w, (step.min(2), k));
        }
        if v["make"] == true {
            let src = w.src(&self.project);
            let ok = self.inlay_build(&w.set, Some(src), None).is_ok();
            DLG.with(|d| d.borrow_mut().list = ok && v["show"].is_null());
            if let Some((l, parts)) = calc::links(&self.project, &self.rp_tools()).first().zip(v["show"].as_str()) {
                self.inlay_show(l.male, &l.id, parts);
            }
        } else {
            DLG.with(|d| d.borrow_mut().wiz = Some(w));
        }
    }

    fn inlay_presets_store(&mut self, l: &[(String, Set)]) {
        let v: Vec<Value> = l.iter().map(|(n, s)| json!({ "name": n, "set": s })).collect();
        rpanel::store_keys(self, &[(PRESET_KEY, Value::Array(v).to_string())]);
    }
    /// Take bits, depths and margins of a preset; boards and artwork stay
    fn inlay_preset(&mut self, w: &mut Wiz, id: &str, own: &[(String, Set)], tools: &[Value]) {
        let s = &mut w.set;
        if let Some((_, p)) = id.strip_prefix("own:").and_then(|n| own.iter().find(|p| p.0 == n)) {
            *s = Set { fw: s.fw, fh: s.fh, ft: s.ft, fx: s.fx, fy: s.fy, f_place: s.f_place.clone(), f_off: s.f_off, mw: s.mw, mh: s.mh, mt: s.mt, f_cut: s.f_cut.clone(), f_rect: s.f_rect, m_cut: s.m_cut.clone(), ..p.clone() };
        } else if let Some((_, a, v)) = BUILT_IN.iter().find(|b| b.0 == id) {
            let Some(bit) = pick_v(tools, *a, true, v[0]) else {
                self.log(self.tx.tv("inlay.preNoBit", &[("a", libdata::fmt(*a))]));
                return;
            };
            [s.depth, s.gap, s.clear, s.margin] = *v;
            s.sides = [v[3]; 4];
            s.v_tool = id_of(bit).to_string();
            (s.same_v, s.same_clear, s.area) = (true, true, "min".into());
            if calc::tool(tools, &s.clear_tool).is_none() {
                s.clear_tool = pick_clear(tools).map(|t| id_of(t).to_string()).unwrap_or_default();
            }
        }
        w.preset = id.to_string();
    }

    /// The linked inlays with their toolpaths; Some = (action, inlay)
    fn inlay_list(&mut self, ctx: &egui::Context, open: &mut bool) -> Option<(String, String)> {
        let tools = self.rp_tools();
        let links = calc::links(&self.project, &tools);
        let tx = &self.tx;
        let mut run = None;
        let mut stay = true;
        theme::window(tx.t("inlay.a.list")).id(egui::Id::unique("inlay-list")).collapsible(false).resizable(false).open(&mut stay).show(ctx, |ui| {
            ui.set_width(560.0);
            if links.is_empty() {
                look::empty_box(ui, &tx.t("inlay.none"));
                return;
            }
            egui::ScrollArea::vertical().max_height((ctx.content_rect().height() - 180.0).max(200.0)).show(ui, |ui| {
                for l in &links {
                    let bed = |i: usize| {
                        let n = self.project.bed_name(i);
                        let t = tx.tv("bed.name", &[("n", (i + 1).to_string())]);
                        if n.is_empty() { t } else { format!("{t} – {n}") }
                    };
                    look::card(ui, "", |ui| {
                        ui.horizontal(|ui| {
                            look::h3(ui, &tx.t("inlay.link"));
                            let (t, c) = state_text(tx, l.state);
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| pill(ui, &t, c));
                        });
                        for (i, male) in [(l.female, false), (l.male, true)] {
                            ui.add_space(6.0);
                            ui.label(RichText::new(bed(i)).font(theme::font(10.8, W::Semi)).color(TEXT));
                            for r in path_rows(&self.project, l, &tools, male) {
                                let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 24.0), Sense::click());
                                let p = ui.painter();
                                p.rect_filled(rect, 5, if resp.hovered() { BG_PANEL } else { Color32::TRANSPARENT });
                                let state = if male { l.state } else { State::Ok };
                                let (t, c) = if r.on { state_text(tx, state) } else { (tx.t("inlay.st.off"), DIM) };
                                p.circle_filled(pos2(rect.min.x + 12.0, rect.center().y), 4.5, c);
                                let f = theme::font(10.4, W::Regular);
                                p.text(pos2(rect.min.x + 26.0, rect.center().y), Align2::LEFT_CENTER, tx.t(r.key), f.clone(), if r.on { TEXT } else { DIM });
                                let clip = p.with_clip_rect(Rect::from_min_max(pos2(rect.min.x + 190.0, rect.min.y), pos2(rect.max.x - 140.0, rect.max.y)));
                                clip.text(pos2(rect.min.x + 190.0, rect.center().y), Align2::LEFT_CENTER, &r.tool, f.clone(), MUTED);
                                p.text(pos2(rect.max.x - 8.0, rect.center().y), Align2::RIGHT_CENTER, t, f, c);
                                if resp.on_hover_text(tx.t("inlay.pathTip")).double_clicked() {
                                    run = Some((format!("path:{i}:{}", r.parts), l.id.clone()));
                                }
                            }
                        }
                        ui.add_space(8.0);
                        ui.horizontal_wrapped(|ui| {
                            for (k, what) in ACTIONS {
                                let tone = if what == "regen" && l.state != State::Ok { Tone::Primary } else { Tone::Plain };
                                if look::button_w(ui, &tx.t(k), tone, true, 0.0).clicked() {
                                    run = Some((what.to_string(), l.id.clone()));
                                }
                            }
                        });
                    });
                }
            });
            small(ui, &tx.t("inlay.pathTip"));
        });
        *open = stay;
        run
    }
}

/// what can be done with a linked inlay: text, action
pub const ACTIONS: [(&str, &str); 6] =
    [("inlay.a.edit", "edit"), ("inlay.a.art", "art"), ("inlay.a.regen", "regen"), ("inlay.a.view", "view"), ("inlay.a.go", "go"), ("inlay.a.unlink", "unlink")];

pub fn state_text(tx: &Texts, s: State) -> (String, Color32) {
    match s {
        State::Ok => (tx.t("inlay.st.ok"), SUCCESS),
        State::Stale => (tx.t("inlay.st.stale"), WARNING),
        State::Edited => (tx.t("inlay.st.edited"), WARNING),
        State::Bit => (tx.t("inlay.st.bit"), WARNING),
    }
}
struct Row {
    key: &'static str,
    parts: &'static str,
    tool: String,
    on: bool,
}
/// Toolpaths of one bed as they really are there (the bits are read from the shapes, not from the settings)
fn path_rows(p: &Project, l: &Link, tools: &[Value], male: bool) -> Vec<Row> {
    let bed = if male { l.male } else { l.female };
    let first = |part: &str| calc::numbers(p, bed, &l.id, part).first().map(|&i| &p.beds[bed][i]);
    let bit = |s: Option<&Value>, k: &str| s.and_then(|s| tools.iter().position(|t| id_of(t) == libdata::text(s, k) && !id_of(t).is_empty())).map(|i| rpanel::tool_label(tools, i)).unwrap_or_default();
    let row = |key, parts, tool: String| Row { key, parts, on: !tool.is_empty(), tool };
    if !male {
        let mut l = vec![row("inlay.p.fClear", "f", bit(first("f"), "vClearToolId")), row("inlay.p.fClear2", "f", bit(first("f"), "vClearToolId2")), row("inlay.p.fV", "f", bit(first("f"), "toolId"))];
        l.push(row("inlay.p.fCut", "c", bit(first("c"), "toolId")));
        return l;
    }
    vec![row("inlay.p.mClear", "mb", bit(first("b"), "vClearToolId")), row("inlay.p.mClear2", "mb", bit(first("b"), "vClearToolId2")), row("inlay.p.mV", "mb", bit(first("m"), "toolId")), row("inlay.p.mCut", "c", bit(first("c"), "toolId"))]
}

fn presets(st: &Settings) -> Vec<(String, Set)> {
    let list = st.json(PRESET_KEY).and_then(|v| v.as_array().cloned()).unwrap_or_default();
    list.iter().filter_map(|p| Some((p.get("name")?.as_str()?.to_string(), serde_json::from_value(p.get("set")?.clone()).ok()?))).collect()
}
/// choose and save presets (drawn from right to left)
fn preset_bar(ui: &mut egui::Ui, w: &mut Wiz, tx: &Texts, own: &[(String, Set)], act: &mut Option<Act>) {
    if w.saving {
        let name = w.preset_name.trim().to_string();
        if ui.add_enabled(!name.is_empty(), egui::Button::new("✔")).clicked() {
            *act = Some(Act::SavePreset(name));
            w.saving = false;
        }
        if ui.button("✖").clicked() {
            w.saving = false;
        }
        ui.add(theme::line(&mut w.preset_name).hint_text(tx.t("inlay.presetName")).desired_width(180.0));
        return;
    }
    if ui.button(tx.t("inlay.presetSave")).on_hover_text(tx.t("inlay.presetTip")).clicked() {
        w.saving = true;
        w.preset_name = w.preset.strip_prefix("own:").unwrap_or("").to_string();
    }
    if let Some(n) = w.preset.strip_prefix("own:") {
        if ui.button("🗑").on_hover_text(tx.t("cm.delete")).clicked() {
            *act = Some(Act::DelPreset(n.to_string()));
        }
    }
    let mut opts = vec![(String::new(), tx.t("inlay.presetNone"))];
    opts.extend(BUILT_IN.iter().map(|b| (b.0.to_string(), tx.t(b.0))));
    opts.extend(own.iter().map(|p| (format!("own:{}", p.0), p.0.clone())));
    if let Some(id) = rpanel::combo(ui, "inlay-preset", &w.preset, &opts, 230.0, true) {
        *act = Some(Act::Preset(id));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jsmath::to_fixed;

    // The inlay of older versions (pocket and plug side by side, only a groove around the plug). Projects from then must keep
    // giving the same G-code
    /// Tasche + Stecker: Originale werden V-Carve-Taschen, Stecker hinten dran und ausgewählt. Gibt die Meldung zurück
    fn make(shapes: &mut Vec<Value>, sel: &mut BTreeSet<usize>, depth: f64, gap: f64, ids: &[Value], tx: &Texts) -> Option<String> {
        let pick = sel.iter().copied().filter(|&i| shapes.get(i).is_some_and(calc::usable)).collect::<Vec<_>>();
        if pick.is_empty() {
            return None;
        }
        let mut copy: Vec<Value> = pick.iter().map(|&i| shapes[i].clone()).collect();
        let plugs = crate::rules::inlay_parts(&mut copy, depth, gap, ids)?;
        for (k, &i) in pick.iter().enumerate() {
            let Some(o) = shapes[i].as_object_mut() else { continue };
            o.insert("millingMode".into(), copy[k].get("millingMode").cloned().unwrap_or(Value::Null));
            o.insert("millingDepth".into(), copy[k].get("millingDepth").cloned().unwrap_or(Value::Null));
            o.shift_remove("vStart");
        }
        let start = shapes.len();
        shapes.extend(plugs);
        *sel = (start..shapes.len()).collect();
        Some(tx.tv("inlay.done", &[("n", pick.len().to_string()), ("p", to_fixed(depth, 1)), ("s", to_fixed((depth - gap).max(0.0), 1))]))
    }

    /// Zwilling: tests/fixtures/inlay-twins.json aus node native/tests/inlay-fixtures.ts
    #[test]
    fn same_inlay_and_gcode_as_the_app() {
        use crate::gcode::Job;
        use std::collections::HashMap;
        let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/inlay-twins.json")).expect("recorded results in native/tests/fixtures");
        let cases: Vec<Value> = serde_json::from_str(&text).unwrap();
        assert!(cases.len() >= 2);
        let mut bad = vec![];
        for c in &cases {
            let name = c["name"].as_str().unwrap();
            let tx = Texts::new(c["lang"].as_str().unwrap());
            let mut project = crate::project::Project::parse(&c["project"].to_string()).ok().unwrap();
            let mut shapes = project.shapes().to_vec();
            let ids: Vec<&str> = c["sel"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
            let mut sel: BTreeSet<usize> = shapes.iter().enumerate().filter(|(_, s)| ids.contains(&s["id"].as_str().unwrap_or(""))).map(|(i, _)| i).collect();
            let num = |k: &str, d: f64| c[k].as_str().and_then(|v| v.replace(',', ".").trim().parse::<f64>().ok()).filter(|v| *v != 0.0).unwrap_or(d);
            let (depth, gap) = (num("depth", 3.0).max(0.5), num("gap", 0.0).max(0.0));
            let new_ids: Vec<Value> = c["newIds"].as_array().unwrap().clone();
            let msg = make(&mut shapes, &mut sel, depth, gap, &new_ids, &tx);
            if msg.as_deref() != c["log"].as_str() {
                bad.push(format!("{name}: message {msg:?} / app {:?}", c["log"]));
            }
            let selected: Vec<Value> = sel.iter().map(|&i| shapes[i]["id"].clone()).collect();
            if json!(selected) != c["selected"] {
                bad.push(format!("{name}: selection {selected:?}"));
            }
            let norm = |v: &Value| -> Value { serde_json::from_str(&crate::linkedcopies::js_json(v)).unwrap() };
            let after: Vec<Value> = shapes.iter().map(norm).collect();
            let want: Vec<Value> = c["after"].as_array().unwrap().iter().map(norm).collect();
            if after != want {
                let at = after.iter().zip(&want).position(|(a, b)| a != b);
                bad.push(format!("{name}: shapes differ at {at:?}: native {:?} / app {:?}", at.map(|i| &after[i]), at.map(|i| &want[i])));
            }
            *project.shapes_mut() = shapes;
            let map: HashMap<String, String> = serde_json::from_value(c["settings"].clone()).unwrap();
            let settings = Settings::from_map(map);
            match (Job { project: &project, settings: &settings, tx: &tx, grbl: None }).make() {
                Ok(m) => {
                    if m.gcode != c["gcode"].as_str().map(str::to_string) {
                        bad.push(format!("{name}: G-code differs"));
                    }
                }
                Err(r) => bad.push(format!("{name}: refused {r:?}")),
            }
        }
        assert!(bad.is_empty(), "{}", bad.join("\n"));
    }
}
