//! TOOLPATH LIST AND TOOLPATHS IN THE DRAWING (calculation: pathlist.rs). The list stands in the "Job" tab: one row per cut with a check
//! mark, bit, time, a name that can be typed and a small arrow that opens the values to edit. While that tab is open the drawing shows
//! the ways of the bits: a green square where a cut starts (can be dragged on outlines), arrows for the direction, solid where the bit
//! cuts and dashed where it moves above the wood.
use crate::editcmd as ec;
use crate::jobtab::Shown;
use crate::libdata::{self, id_of};
use crate::pagelook::{self as look, Tone};
use crate::pathlist::{self as list, Edit, Model, Row};
use crate::settings::Settings;
use crate::simtab::fmt_time;
use crate::texts::Texts;
use crate::theme::{self, ACCENT, BG_INPUT, BG_PANEL, BORDER, MUTED, SUCCESS, TEXT, W, WARNING};
use crate::unitfld::{self, Kind};
use crate::{rpanel, rpsect, App};
use eframe::egui::{self, pos2, vec2, Color32, Pos2, Rect, RichText, Sense, Shape, Stroke, StrokeKind, Vec2};
use serde_json::Value;
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// "1" / "0": toolpaths shown (drawing and simulation)
pub const SHOW: &str = "cnc_craft_show_paths";
/// wait this long after a change before calculating again
const WAIT: Duration = Duration::from_millis(350);
/// distance of the arrows on the screen
const ARROW_EVERY: f32 = 64.0;
/// so many moves at most get arrows and lines; larger jobs (photos, reliefs) would slow down the drawing
const MOVES_MAX: usize = 600_000;

type Sig = (u64, usize, u64);
#[derive(Default)]
struct St {
    model: Option<Arc<Model>>,
    /// what `model` was calculated for
    of: Option<Sig>,
    job: Option<(Sig, Receiver<Model>)>,
    seen: Option<(Sig, Instant)>,
    touched: u64,
    /// row that is picked, the one that is open, the one whose name is typed
    pick: Option<String>,
    open: Option<String>,
    name: Option<(String, String, bool)>,
    /// a click on the name of the picked row: renames when no second click follows
    soon: Option<(String, Instant)>,
    /// value that is being changed in the open row
    typed: Option<(String, usize, f64)>,
    show: Option<bool>,
    /// start point that is dragged: shape, place in the drawing
    start: Option<(String, Pos2)>,
    todo: Option<(String, ec::CutPick)>,
}
thread_local! {
    static ST: RefCell<St> = RefCell::new(St::default());
}
fn st<R>(f: impl FnOnce(&mut St) -> R) -> R {
    ST.with(|s| f(&mut s.borrow_mut()))
}
/// Pictures and tests (lookscene.rs): opens the quick edit of this row
pub(crate) fn open_row(key: &str) {
    st(|s| s.open = Some(key.to_string()));
}
/// The drawing changed (App::refresh)
pub(crate) fn touch() {
    st(|s| s.touched += 1);
}
pub(crate) fn shown() -> bool {
    st(|s| *s.show.get_or_insert_with(|| Settings::load().get(SHOW).as_deref() != Some("0")))
}

/// Direction of the ways, always the same number of points apart whatever the zoom. Where many passes lie on top of each other, every
/// direction is drawn once
pub struct Arrows {
    run: f32,
    seen: HashMap<(i32, i32), u8>,
}
impl Arrows {
    pub fn new() -> Self {
        Arrows { run: ARROW_EVERY * 0.6, seen: HashMap::new() }
    }
    /// a new way starts
    pub fn lift(&mut self) {
        self.run = ARROW_EVERY * 0.6;
    }
    pub fn line(&mut self, a: Pos2, b: Pos2, clip: Rect, mut put: impl FnMut(Pos2, Vec2)) {
        let l = a.distance(b);
        if !(l > 0.01) || !l.is_finite() {
            return;
        }
        // far away from the picture: nothing to see
        if a.x.max(b.x) < clip.min.x || a.x.min(b.x) > clip.max.x || a.y.max(b.y) < clip.min.y || a.y.min(b.y) > clip.max.y {
            return;
        }
        let d = (b - a) / l;
        let mut at = ARROW_EVERY - self.run;
        let mut n = 0;
        while at < l && n < 400 {
            let p = a + d * at;
            if clip.contains(p) {
                let side = ((d.angle() / std::f32::consts::FRAC_PI_4).round() as i32).rem_euclid(8);
                let cell = self.seen.entry(((p.x / 26.0).floor() as i32, (p.y / 26.0).floor() as i32)).or_insert(0);
                let near = (1u8 << side) | (1u8 << ((side + 1) % 8)) | (1u8 << ((side + 7) % 8));
                if *cell & near == 0 && cell.count_ones() < 2 {
                    *cell |= 1 << side;
                    put(p, d);
                }
            }
            at += ARROW_EVERY;
            n += 1;
        }
        self.run = if n > 0 { l - (at - ARROW_EVERY) } else { self.run + l };
    }
}
pub fn arrow(p: &egui::Painter, at: Pos2, d: Vec2, col: Color32) {
    arrow_k(p, at, d, col, 1.0);
}
pub fn arrow_k(p: &egui::Painter, at: Pos2, d: Vec2, col: Color32, k: f32) {
    let d = d * k;
    let q = vec2(-d.y, d.x);
    let edge = Stroke::new(1.0, Color32::from_black_alpha(150));
    p.add(Shape::convex_polygon(vec![at + d * 6.0, at - d * 4.0 + q * 4.2, at - d * 4.0 - q * 4.2], col, edge));
}
pub fn start_mark(p: &egui::Painter, at: Pos2, big: bool) {
    start_size(p, at, if big { 11.0 } else { 8.0 });
}
pub fn start_size(p: &egui::Painter, at: Pos2, size: f32) {
    let r = Rect::from_center_size(at, Vec2::splat(size));
    p.rect_filled(r, 1, SUCCESS);
    p.rect_stroke(r, 1, Stroke::new(1.0, Color32::from_black_alpha(170)), StrokeKind::Outside);
}
/// Arrows and start points of a program that is shown move by move (simulation). A start point is where a bit goes into the wood after
/// it was lifted; those that would lie on one another on the screen are drawn once
pub fn program_marks(p: &egui::Painter, clip: Rect, g: &crate::gcodesim::Program, bits: &[u8], at: impl Fn([f32; 3]) -> Pos2) {
    let n = g.x0.len().min(bits.len());
    if n > MOVES_MAX {
        return;
    }
    let mut arrows = Arrows::new();
    let mut seen = std::collections::HashSet::new();
    let (mut up, mut starts) = (true, vec![]);
    for i in 0..n {
        if g.kind[i] != crate::gcodesim::MOVE_CUT {
            up = true;
            arrows.lift();
            continue;
        }
        // straight down only
        if g.x0[i] == g.x1[i] && g.y0[i] == g.y1[i] {
            continue;
        }
        let (a, b) = (at([g.x0[i], g.y0[i], g.z0[i]]), at([g.x1[i], g.y1[i], g.z1[i]]));
        if std::mem::take(&mut up) && clip.contains(a) && seen.insert(((a.x / 9.0) as i32, (a.y / 9.0) as i32)) {
            starts.push(a);
        }
        arrows.line(a, b, clip, |q, d| arrow(p, q, d, rpanel::tool_color(usize::from(bits[i]))));
    }
    starts.into_iter().for_each(|a| start_mark(p, a, false));
}
/// What the signs mean. `at` = lower left corner
pub fn legend(p: &egui::Painter, at: Pos2, tx: &Texts, bits: &[(Color32, String)]) {
    let f = theme::font(9.4, W::Regular);
    let mut items: Vec<(u8, Color32, String)> = vec![(0, SUCCESS, tx.t("pl.leg.start")), (1, TEXT, tx.t("pl.leg.cut")), (2, MUTED, tx.t("pl.leg.air")), (3, TEXT, tx.t("pl.leg.dir"))];
    items.extend(bits.iter().map(|b| (4, b.0, b.1.clone())));
    let g: Vec<_> = items.iter().map(|i| p.layout_no_wrap(i.2.clone(), f.clone(), TEXT)).collect();
    let (w, h) = (g.iter().map(|g| g.size().x).fold(0.0, f32::max) + 42.0, g.len() as f32 * 15.0 + 8.0);
    let r = Rect::from_min_size(at - vec2(0.0, h), vec2(w, h));
    p.rect_filled(r, 6, BG_PANEL.gamma_multiply(0.92));
    p.rect_stroke(r, 6, Stroke::new(1.0, BORDER), StrokeKind::Inside);
    for (k, ((kind, col, _), g)) in items.iter().zip(g).enumerate() {
        let y = r.min.y + 4.0 + 15.0 * (k as f32 + 0.5);
        let (a, b) = (pos2(r.min.x + 8.0, y), pos2(r.min.x + 28.0, y));
        match kind {
            0 => start_mark(p, pos2(r.min.x + 18.0, y), false),
            1 => drop(p.line_segment([a, b], Stroke::new(2.0, *col))),
            2 => drop(p.extend(Shape::dashed_line(&[a, b], Stroke::new(1.2, *col), 4.0, 3.0))),
            3 => arrow(p, pos2(r.min.x + 17.0, y), vec2(1.0, 0.0), *col),
            _ => drop(p.circle_filled(pos2(r.min.x + 18.0, y), 4.5, *col)),
        }
        p.galley(pos2(r.min.x + 34.0, y - g.size().y / 2.0), g, TEXT);
    }
}
fn color(r: &Row) -> Color32 {
    r.tool.map_or(MUTED, rpanel::tool_color)
}

/// value being changed in the open row: goes to the shapes when the field is left, so that it is one step of undo
fn field(ui: &mut egui::Ui, key: &str, k: usize, v: f64, len: Option<Kind>, own: bool, w: f32) -> Option<f64> {
    let mut x = st(|s| s.typed.as_ref().filter(|t| t.0 == key && t.1 == k).map(|t| t.2)).unwrap_or(v);
    let r = ui.scope(|ui| {
        if own {
            ui.visuals_mut().override_text_color = Some(WARNING);
        }
        ui.spacing_mut().interact_size = vec2(w, 22.0);
        match len {
            Some(Kind::Mm) => unitfld::drag_len(ui, &mut x, 0.02, 500.0, 0.05, 2, Kind::Mm, true),
            Some(kind) => unitfld::drag_len(ui, &mut x, 1.0, 100_000.0, 25.0, 0, kind, true),
            None => ui.add(crate::calcnum::dv(egui::DragValue::new(&mut x)).range(1.0..=100_000.0).speed(100.0).max_decimals(0)),
        }
    });
    let r = r.inner;
    if r.changed() {
        st(|s| s.typed = Some((key.into(), k, x)));
    }
    let done = !r.dragged() && !r.has_focus();
    let t = if done { st(|s| s.typed.take_if(|t| t.0 == key && t.1 == k)) } else { None };
    t.map(|t| t.2).filter(|x| (x - v).abs() > 1e-6)
}

enum Act {
    On(Vec<(Vec<String>, String)>, bool),
    Edit(usize, Edit),
    Rename(usize, String),
    Settings(usize),
    Pick(usize),
    Order(usize, usize),
    Reset,
    Sim(usize),
    Save(usize),
    Show(bool),
    Bed(usize),
}

impl App {
    fn paths_sig(&self) -> Sig {
        (st(|s| s.touched), self.project.active, crate::settings::generation())
    }
    /// Every frame: calculate again when something changed and somebody looks, take the result
    pub(crate) fn paths_tick(&mut self, ctx: &egui::Context) {
        if let Some((id, pick)) = st(|s| s.todo.take()) {
            self.rp_change(|shapes, _, _| {
                if let Some(o) = shapes.iter_mut().find(|s| libdata::text(s, "id") == id).and_then(Value::as_object_mut) {
                    match pick {
                        ec::CutPick::Start(f) => drop(o.insert("cutStart".into(), serde_json::json!(f))),
                        ec::CutPick::Dir(d) => drop(o.insert("cutDir".into(), d.into())),
                    }
                }
            });
        }
        if !self.paths_wanted() {
            return;
        }
        let sig = self.paths_sig();
        let start = st(|s| {
            match s.job.as_ref().map(|(g, r)| (*g, r.try_recv())) {
                Some((g, Ok(m))) => {
                    (s.model, s.of, s.job) = (Some(Arc::new(m)), Some(g), None);
                    ctx.request_repaint();
                }
                Some((_, Err(TryRecvError::Disconnected))) => {
                    (s.model, s.of, s.job) = (Some(Arc::default()), Some(sig), None);
                }
                _ => {}
            }
            if s.of == Some(sig) || s.job.is_some() {
                return false;
            }
            if s.seen.as_ref().is_none_or(|x| x.0 != sig) {
                s.seen = Some((sig, Instant::now()));
            }
            ctx.request_repaint_after(WAIT);
            s.seen.as_ref().is_some_and(|x| x.1.elapsed() >= WAIT || s.model.is_none())
        });
        if !start {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let (p, set, lang, inch, c) = (self.project.clone(), Settings::load(), self.tx.lang.clone(), unitfld::inch(), ctx.clone());
        let ok = std::thread::Builder::new().name("toolpaths".into()).spawn(move || {
            unitfld::set(inch);
            let _ = tx.send(list::build(&p, &set, &Texts::new(&lang)));
            c.request_repaint();
        });
        if ok.is_ok() {
            st(|s| s.job = Some((sig, rx)));
        }
    }
    /// Colour number of the bit of every move of a program, and the bits in the order in which they are used
    pub(crate) fn program_bits(&self, g: &crate::gcodesim::Program, sect: &[i32], tools: &[Option<serde_json::Value>]) -> (Vec<u8>, Vec<(Color32, String)>) {
        let lib = self.rp_tools();
        let col: Vec<u8> = tools
            .iter()
            .enumerate()
            .map(|(k, t)| (t.as_ref().and_then(|t| lib.iter().position(|x| libdata::id_of(x) == libdata::id_of(t) && !libdata::id_of(t).is_empty())).unwrap_or(k) % 8) as u8)
            .collect();
        let of = |line: u32| sect.get(line as usize).map_or(0, |s| (*s).max(0) as usize).min(col.len().saturating_sub(1));
        let bits = g.line.iter().map(|l| col.get(of(*l)).copied().unwrap_or(0)).collect();
        let mut names: Vec<(Color32, String)> = vec![];
        for (t, c) in tools.iter().zip(&col) {
            let n = t.as_ref().map(|t| libdata::text(t, "name").to_string()).unwrap_or_default();
            let x = (rpanel::tool_color(usize::from(*c)), n);
            if !x.1.is_empty() && !names.contains(&x) {
                names.push(x);
            }
        }
        (bits, names)
    }
    /// the one switch for ways in the drawing and in the simulation
    pub(crate) fn show_paths(&mut self, on: bool) {
        rpanel::store_keys(self, &[(SHOW, if on { "1" } else { "0" }.into())]);
        st(|s| s.show = Some(on));
    }
    fn paths_wanted(&self) -> bool {
        self.st.page == crate::shell::Page::Design && self.st.rp_tab == 1 && self.project.bed_mode(self.project.active) == "mill" && !self.project.laser_step()
    }

    pub(crate) fn paths_section(&mut self, ui: &mut egui::Ui) {
        let t = self.tx.t("pl.title");
        rpsect::show(ui, "pl.title", &t, false, |ui| self.paths_body(ui));
    }

    fn paths_body(&mut self, ui: &mut egui::Ui) {
        let mut act: Option<Act> = None;
        let w = ui.available_width();
        // which bed
        if self.project.beds.len() > 1 {
            let opts: Vec<(String, String)> = (0..self.project.beds.len()).map(|i| (i.to_string(), self.bed_label(i))).collect();
            if let Some(v) = rpsect::plain_row(ui, &self.tx.t("pl.bed"), "", |ui| rpanel::combo(ui, "pl-bed", &self.project.active.to_string(), &opts, 150.0, true)) {
                act = v.parse().ok().map(Act::Bed);
            }
        }
        let Some(m) = st(|s| s.model.clone().filter(|_| s.of.is_some_and(|o| o.1 == self.project.active))) else {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(RichText::new(self.tx.t("pl.wait")).font(theme::font(9.6, W::Regular)).color(MUTED));
            });
            self.paths_act(ui.ctx(), &Model::default(), act);
            return;
        };
        if m.rows.is_empty() {
            let t = if m.none.is_empty() { self.tx.t("tool.noShapes") } else { m.none.clone() };
            ui.add(egui::Label::new(RichText::new(t).font(theme::font(9.4, W::Regular)).color(MUTED)).wrap());
            self.paths_act(ui.ctx(), &m, act);
            return;
        }
        // all on/off, total time, show in the drawing
        ui.horizontal(|ui| {
            let on = m.rows.iter().filter(|r| r.on).count();
            let mut all = on == m.rows.len();
            if ui.add(egui::Checkbox::without_text(&mut all).indeterminate(on > 0 && on < m.rows.len())).on_hover_text(self.tx.t("pl.allTip")).changed() {
                act = Some(Act::On(m.rows.iter().map(|r| (r.ids.clone(), r.part.clone())).collect(), on < m.rows.len()));
            }
            ui.label(RichText::new(self.tx.tv("pl.total", &[("n", on.to_string()), ("t", fmt_time(m.total))])).font(theme::font(10.0, W::Semi)).color(TEXT));
            if self.paths_busy() {
                ui.add(egui::Spinner::new().size(12.0));
            }
        });
        let mut show = shown();
        if rpsect::check(ui, &self.tx.t("pl.show"), &mut show, true).on_hover_text(self.tx.t("pl.showTip")).changed() {
            act = Some(Act::Show(show));
        }
        ui.add_space(3.0);
        let mut rects: Vec<Rect> = vec![];
        let mut drag: Option<(usize, bool)> = None;
        let tools = self.rp_tools();
        for (i, r) in m.rows.iter().enumerate() {
            let key = r.key();
            let picked = st(|s| s.pick.as_deref() == Some(key.as_str()));
            let open = st(|s| s.open.as_deref() == Some(key.as_str()));
            let (rect, _) = ui.allocate_exact_size(vec2(w, 40.0), Sense::hover());
            let resp = ui.interact(rect, egui::Id::unique(("pl-row", i)), if m.rows.len() > 1 { Sense::click_and_drag() } else { Sense::click() });
            rects.push(rect);
            if resp.dragged() || resp.drag_stopped() {
                drag = Some((i, resp.drag_stopped()));
            }
            let p = ui.painter().clone();
            p.rect_filled(rect, 7, BG_INPUT);
            if picked || resp.hovered() {
                p.rect_stroke(rect, 7, Stroke::new(1.0, if picked { ACCENT } else { BORDER }), StrokeKind::Inside);
            }
            // check mark
            let c = Rect::from_center_size(pos2(rect.min.x + 15.0, rect.center().y), Vec2::splat(20.0));
            let mut on = r.on;
            if ui.put(c, egui::Checkbox::without_text(&mut on)).on_hover_text(self.tx.t("pl.onTip")).changed() {
                act = Some(Act::On(vec![(r.ids.clone(), r.part.clone())], on));
            }
            let fade = if r.on { 1.0 } else { 0.45 };
            p.circle_filled(pos2(rect.min.x + 33.0, rect.center().y), 5.5, color(r).gamma_multiply(fade));
            // arrow of the quick edit
            let ar = Rect::from_min_max(pos2(rect.max.x - 26.0, rect.min.y), rect.max);
            let a = ui.interact(ar, egui::Id::unique(("pl-open", i)), Sense::click());
            rpsect::arrow(&p, ar.center(), 1.6, open, if a.hovered() { TEXT } else { MUTED });
            if a.on_hover_text(self.tx.t("pl.openTip")).clicked() {
                st(|s| {
                    s.open = (!open).then(|| key.clone());
                    s.typed = None;
                });
                act = Some(Act::Pick(i));
            }
            // time
            let t = p.layout_no_wrap(if r.on { fmt_time(r.time) } else { self.tx.t("inlay.st.off") }, theme::font(9.6, W::Regular), MUTED);
            let tx0 = ar.min.x - t.size().x;
            p.galley(pos2(tx0, rect.min.y + 21.0), t, MUTED);
            // name, bit
            let x0 = rect.min.x + 45.0;
            let name_r = Rect::from_min_max(pos2(x0, rect.min.y + 3.0), pos2(ar.min.x, rect.min.y + 20.0));
            let naming = st(|s| s.name.as_ref().filter(|n| n.0 == key).map(|n| (n.1.clone(), n.2)));
            if let Some((mut text, fresh)) = naming {
                let e = ui.put(name_r, theme::line(&mut text).hint_text(r.base.clone()).font(theme::font(10.2, W::Semi)).margin(vec2(3.0, 1.0)));
                if fresh {
                    e.request_focus();
                }
                let esc = ui.input(|i| i.key_pressed(egui::Key::Escape));
                let end = e.lost_focus() && !fresh;
                st(|s| s.name = (!end && !esc).then(|| (key.clone(), text.clone(), false)));
                if end && !esc {
                    act = Some(Act::Rename(i, text));
                }
            } else {
                let lock = if r.inlay.is_some() { 15.0 } else { 0.0 };
                if lock > 0.0 {
                    self.icons.paint(ui.ctx(), &p, "lock", Rect::from_center_size(pos2(x0 + 5.0, rect.min.y + 11.5), Vec2::splat(11.0)), MUTED.gamma_multiply(fade));
                }
                let g = p.layout_no_wrap(r.name.clone(), theme::font(10.2, W::Semi), TEXT.gamma_multiply(fade));
                p.with_clip_rect(name_r).galley(pos2(x0 + lock, rect.min.y + 4.0), g, TEXT);
            }
            let bit = r.tool.and_then(|t| tools.get(t)).map_or("–".into(), |t| libdata::text(t, "name").to_string());
            let g = p.layout_no_wrap(bit, theme::font(9.4, W::Regular), MUTED);
            p.with_clip_rect(Rect::from_min_max(pos2(x0, rect.min.y), pos2(tx0 - 4.0, rect.max.y))).galley(pos2(x0, rect.min.y + 21.0), g, MUTED);
            let on_name = resp.interact_pointer_pos().is_some_and(|q| name_r.contains(q));
            if resp.double_clicked() {
                st(|s| s.soon = None);
                act = Some(Act::Settings(i));
            } else if resp.clicked() {
                if picked && on_name {
                    st(|s| s.soon = Some((key.clone(), Instant::now())));
                } else {
                    act = Some(Act::Pick(i));
                }
            }
            let due = st(|s| s.soon.as_ref().filter(|x| x.0 == key).map(|x| x.1.elapsed() > Duration::from_millis(320)));
            let f2 = picked && !ui.ctx().egui_wants_keyboard_input() && ui.input(|i| i.key_pressed(egui::Key::F2));
            if due == Some(true) || f2 {
                let t = if r.typed { r.base.clone() } else { String::new() };
                st(|s| (s.soon, s.name) = (None, Some((key.clone(), t, true))));
                ui.ctx().request_repaint();
            } else if due == Some(false) {
                ui.ctx().request_repaint_after(Duration::from_millis(60));
            }
            let resp = resp.on_hover_text(self.tx.t(if r.inlay.is_some() { "pl.rowTipLock" } else { "pl.rowTip" }));
            resp.context_menu(|ui| {
                for (k, a) in [("pl.simOnly", Act::Sim(i)), ("pl.saveOnly", Act::Save(i)), ("pl.all", Act::Settings(i))] {
                    let k = if k == "pl.all" && r.inlay.is_some() { "nat.inlay.editW" } else { k };
                    if ui.button(self.tx.t(k)).clicked() {
                        act = Some(a);
                    }
                }
                if ui.button(self.tx.t("pl.rename")).clicked() {
                    let t = if r.typed { r.base.clone() } else { String::new() };
                    st(|s| s.name = Some((key.clone(), t, true)));
                }
            });
            if open {
                if let Some(a) = self.paths_quick(ui, r, i, &tools) {
                    act = Some(a);
                }
            }
            ui.add_space(4.0 - ui.spacing().item_spacing.y);
        }
        if let (Some((from, done)), Some(y)) = (drag, ui.input(|i| i.pointer.latest_pos().map(|p| p.y))) {
            let to = rects.iter().position(|r| y < r.center().y).unwrap_or(rects.len());
            let line = if to < rects.len() { rects[to].min.y - 2.0 } else { rects[rects.len() - 1].max.y + 2.0 };
            if !done {
                ui.painter().hline(rects[0].x_range(), line, Stroke::new(2.0, ACCENT));
            } else if to != from && to != from + 1 {
                act = Some(Act::Order(from, to));
            }
        }
        for (a, b) in list::missing(&m.rows) {
            look::box_note(ui, look::Note::Warn, &self.tx.tv("pl.missing", &[("a", a), ("b", b)]));
        }
        if !self.project.bed_entry(self.project.active).and_then(|b| b.get(list::ORDER)).is_none_or(Value::is_null) && ui.link(RichText::new(self.tx.t("nat.order.reset")).font(theme::font(9.2, W::Regular))).clicked() {
            act = Some(Act::Reset);
        }
        self.paths_act(ui.ctx(), &m, act);
    }
    fn paths_busy(&self) -> bool {
        st(|s| s.of) != Some(self.paths_sig())
    }

    /// The small drop-down of a row
    fn paths_quick(&mut self, ui: &mut egui::Ui, r: &Row, i: usize, tools: &[Value]) -> Option<Act> {
        let tx = &self.tx;
        let mut act = None;
        let key = r.key();
        let table = crate::inlayui::dial_table(&Settings::load());
        let dial = crate::inlayui::dial_text(tx, table.as_deref(), r.vals.rpm);
        let small = |ui: &mut egui::Ui, t: &str| drop(ui.add(egui::Label::new(RichText::new(t).font(theme::font(9.4, W::Regular)).color(MUTED)).wrap()));
        let mill = matches!(r.mode.as_str(), "outside" | "inside" | "on-line" | "pocket" | "vcarve" | "vplug" | "face");
        // the unit is behind the number here, not in the label
        let bare = |s: &str| s.split(" (").next().unwrap_or("").to_string();
        rpsect::card(ui, |ui| {
            if r.inlay.is_some() {
                small(ui, &tx.t("nat.inlay.locked"));
                small(ui, &crate::inlayui::passes_text(tx, &r.passes));
                small(ui, &format!("{}: {} · {}: {}", bare(&tx.t("inlay.cp.feed")), libdata::feed_unit(r.vals.feed), bare(&tx.t("inlay.cp.plunge")), libdata::feed_unit(r.vals.plunge)));
                small(ui, &format!("{} rpm {}", r.vals.rpm, dial));
                if look::button_w(ui, &tx.t("nat.inlay.editW"), Tone::Primary, true, ui.available_width()).clicked() {
                    act = Some(Act::Settings(i));
                }
                return;
            }
            // bits that can do this step
            let first = r.ids.first().and_then(|id| self.project.shapes().iter().find(|s| libdata::text(s, "id") == id)).map(|s| libdata::text(s, "vClearToolId").to_string()).unwrap_or_default();
            let opts: Vec<(String, String)> = tools
                .iter()
                .enumerate()
                .filter(|(k, t)| {
                    Some(*k) == r.tool
                        || match r.part.as_str() {
                            "clear1" => !crate::milljob::leaves_ridges(t),
                            "clear2" => !crate::milljob::leaves_ridges(t) && crate::inlaycalc::smaller(tools, &first).any(|x| id_of(x) == id_of(t)),
                            "main" if matches!(r.mode.as_str(), "vcarve" | "vplug") => libdata::num(t, "angle") > 0.0,
                            _ => !libdata::is_knife(t),
                        }
                })
                .map(|(k, t)| (id_of(t).to_string(), rpanel::tool_label(tools, k)))
                .collect();
            let cur = r.tool.map(|t| id_of(&tools[t]).to_string()).unwrap_or_default();
            if let Some(v) = rpanel::combo(ui, "pl-bit", &cur, &opts, ui.available_width() - 4.0, true) {
                act = Some(Act::Edit(i, Edit::Tool(v)));
            }
            let op = list::op_of(&r.part).is_some();
            let mut line = |ui: &mut egui::Ui, k: usize, label: &str, v: f64, kind: Option<Kind>, own: bool| {
                rpsect::plain_row(ui, &bare(&tx.t(label)), "", |ui| field(ui, &key, k, v, kind, own, 92.0)).map(|v| if k == 9 { Edit::Depth(v) } else { Edit::Val(k, v) }).inspect(|e| act = Some(Act::Edit(i, e.clone())))
            };
            if !matches!(r.mode.as_str(), "chamfer" | "roundover") && !matches!(r.part.as_str(), "rest") {
                line(ui, 9, "lathe.depth", r.depth.abs(), Some(Kind::Mm), false);
            }
            if list::data_key(&r.part).is_some() && !op {
                line(ui, 0, "inlay.cp.step", r.vals.step, Some(Kind::Mm), r.own[0]);
                if mill {
                    small(ui, &crate::inlayui::passes_text(tx, &r.passes));
                }
                line(ui, 1, "inlay.cp.feed", r.vals.feed, Some(Kind::MmMin), r.own[1]);
                line(ui, 2, "inlay.cp.plunge", r.vals.plunge, Some(Kind::MmMin), r.own[2]);
                line(ui, 3, "inlay.cp.rpm", r.vals.rpm, None, r.own[3]);
                if !dial.is_empty() {
                    small(ui, &dial);
                }
            }
            if mill && r.part != "rest" {
                let dirs: Vec<(String, String)> = [("", "default"), ("climb", "climb"), ("conventional", "conventional"), ("both", "both")].map(|(k, t)| (k.to_string(), tx.t(&format!("rp.millDir.{t}")))).into();
                if let Some(v) = rpsect::plain_row(ui, &tx.t("rp.millDir"), &tx.t("rp.millDirTip"), |ui| rpanel::combo(ui, "pl-dir", &r.dir, &dirs, 110.0, true)) {
                    act = Some(Act::Edit(i, Edit::Dir(v)));
                }
            }
            if r.own.contains(&true) && ui.link(RichText::new(tx.t("inlay.cp.back")).font(theme::font(9.6, W::Regular))).clicked() {
                act = Some(Act::Edit(i, Edit::Library));
            }
            if look::button_w(ui, &tx.t("pl.all"), Tone::Plain, true, ui.available_width()).clicked() {
                act = Some(Act::Settings(i));
            }
        });
        act
    }

    fn paths_act(&mut self, ctx: &egui::Context, m: &Model, act: Option<Act>) {
        let Some(a) = act else { return };
        match a {
            Act::Bed(b) => self.bed_go(b),
            Act::Show(on) => self.show_paths(on),
            Act::On(l, on) => self.rp_change(|shapes, _, _| l.iter().for_each(|(ids, part)| list::set_on(shapes, ids, part, on))),
            Act::Rename(i, name) => {
                let Some(r) = m.rows.get(i) else { return };
                // an inlay has one name for everything of a piece
                self.rp_change(|shapes, _, _| {
                    let mut ids = r.ids.clone();
                    if let Some(id) = r.inlay.as_deref() {
                        let cut = |s: &Value| crate::inlaycalc::tag_of(s).filter(|t| t.0 == id).map(|t| t.1 == "c");
                        let mine = shapes.iter().find(|s| r.ids.iter().any(|i| i == libdata::text(s, "id"))).and_then(cut);
                        ids = shapes.iter().filter(|s| cut(s).is_some() && cut(s) == mine).map(|s| libdata::text(s, "id").to_string()).collect();
                    }
                    list::rename(shapes, &ids, &r.part, &name);
                });
            }
            Act::Edit(i, e) => {
                let Some(r) = m.rows.get(i) else { return };
                let tools = self.rp_tools();
                let active = r.tool;
                self.rp_change(|shapes, _, _| list::edit(shapes, &r.ids, &r.part, &tools, active, &e));
            }
            Act::Pick(i) | Act::Settings(i) => {
                let Some(r) = m.rows.get(i) else { return };
                st(|s| s.pick = Some(r.key()));
                self.ed.sel = self.project.shapes().iter().enumerate().filter(|(_, s)| r.ids.iter().any(|i| i == libdata::text(s, "id"))).map(|(i, _)| i).collect::<BTreeSet<usize>>();
                if matches!(a, Act::Settings(_)) {
                    if let Some(id) = &r.inlay {
                        let male = crate::inlaycalc::links(&self.project, &self.rp_tools()).iter().any(|l| l.id == *id && l.male == self.project.active);
                        self.inlay_edit(id, usize::from(male));
                    } else {
                        (self.st.rp_tab, self.st.rp_sub[0]) = (0, 0);
                    }
                }
            }
            Act::Order(from, to) => {
                let (tools, ids) = list::moved(&m.rows, from, to);
                let known = crate::gcode::Job { project: &self.project, settings: &Settings::load(), tx: &self.tx, grbl: None }.file_tool_ids();
                let t: Vec<String> = tools.into_iter().map(|t| t.and_then(|t| known.get(t)).cloned().unwrap_or_default()).collect();
                crate::toolorder::store(&mut self.project, &t);
                self.project.set_bed_field(self.project.active, list::ORDER, Some(serde_json::json!(ids)));
                crate::jobout::forget();
                self.refresh(false);
            }
            Act::Reset => {
                crate::toolorder::store(&mut self.project, &[]);
                self.project.set_bed_field(self.project.active, list::ORDER, None);
                crate::jobout::forget();
                self.refresh(false);
            }
            Act::Sim(i) | Act::Save(i) => {
                let Some(r) = m.rows.get(i) else { return };
                let was = self.project.shapes().to_vec();
                list::only(self.project.shapes_mut(), &r.ids, &r.part);
                let out: Shown = if matches!(a, Act::Sim(_)) { self.simulate_gcode() } else { self.save_gcode() };
                *self.project.shapes_mut() = was;
                ctx.data_mut(|d| d.insert_temp(egui::Id::unique("nat-job-tab"), out));
            }
        }
    }

    /// The ways of the bits over the drawing
    pub(crate) fn paths_overlay(&self, ui: &egui::Ui, p: &egui::Painter, vr: Rect) {
        if !self.paths_wanted() || !shown() {
            return;
        }
        let Some(m) = st(|s| s.model.clone().filter(|_| s.of.is_some_and(|o| o.1 == self.project.active))) else { return };
        if m.hidden || m.moves.is_empty() || m.moves.len() > MOVES_MAX {
            return;
        }
        let scr = |q: [f32; 3]| self.view.to_screen(vr, q[0] * 2.0, q[1] * 2.0);
        let pick = st(|s| s.pick.clone());
        let picked = pick.as_ref().is_some_and(|k| m.rows.iter().any(|r| r.key() == *k));
        let clip = vr.expand(20.0);
        let mut starts: Vec<(Pos2, &str, bool)> = vec![];
        let mut order: Vec<&Row> = m.rows.iter().filter(|r| r.on).collect();
        order.sort_by_key(|r| Some(r.key()) == pick);
        for r in order {
            let hi = Some(r.key()) == pick;
            let col = if picked && !hi { color(r).gamma_multiply(0.4) } else { color(r) };
            let mut arrows = Arrows::new();
            let mut marks: Vec<(Pos2, Vec2)> = vec![];
            for run in &r.runs {
                let mut line: Vec<Pos2> = vec![];
                let mut first = true;
                let flush = |line: &mut Vec<Pos2>| {
                    if line.len() > 1 {
                        p.add(Shape::line(std::mem::take(line), Stroke::new(if hi { 2.6 } else { 1.3 }, col)));
                    }
                    line.clear();
                };
                for v in &m.moves[run.from..run.to] {
                    let (a, b) = (scr(v.a), scr(v.b));
                    if !v.cut {
                        flush(&mut line);
                        arrows.lift();
                        if a.distance(b) > 3.0 && Rect::from_two_pos(a, b).intersects(clip) {
                            p.extend(Shape::dashed_line(&[a, b], Stroke::new(1.0, MUTED), 5.0, 4.0));
                        }
                        continue;
                    }
                    if std::mem::take(&mut first) {
                        starts.push((a, &run.id, r.outline()));
                    }
                    if line.is_empty() {
                        line.push(a);
                    }
                    // less than a point on the screen: no need for a line of its own
                    if line.last().is_some_and(|l| l.distance(b) >= 0.8) {
                        line.push(b);
                    }
                    if line.len() > 2000 {
                        flush(&mut line);
                        line.push(b);
                    }
                    arrows.line(a, b, vr, |at, d| marks.push((at, d)));
                }
                flush(&mut line);
            }
            marks.iter().for_each(|(at, d)| arrow(p, *at, *d, col));
        }
        // start points; those of outlines can be dragged
        let mut n = 0;
        for (at, id, free) in starts {
            let held = st(|s| s.start.clone()).filter(|x| x.0 == id);
            if !vr.contains(at) && held.is_none() {
                continue;
            }
            n += 1;
            let shape = if free && n < 300 { self.project.shapes().iter().position(|s| libdata::text(s, "id") == id).filter(|&i| ec::has_contour(&self.project.shapes()[i])) } else { None };
            let Some(i) = shape else {
                start_mark(p, at, false);
                continue;
            };
            let resp = ui.interact(Rect::from_center_size(at, Vec2::splat(18.0)), egui::Id::unique(("pl-start", id)), Sense::click_and_drag());
            if resp.hovered() || resp.dragged() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
            }
            if let (true, Some(q)) = (resp.dragged() || resp.drag_stopped(), resp.interact_pointer_pos()) {
                let w = self.view.to_world(vr, q);
                let s = &self.project.shapes()[i];
                let got = ec::cut_click(self.project.shapes(), &[i], crate::shapes::Pt { x: w[0], y: w[1] }, f64::INFINITY).map(|c| c.1);
                let on_line = match &got {
                    Some(ec::CutPick::Start(f)) => ec::start_point(s, *f).map(|q| self.view.to_screen(vr, q.x as f32, q.y as f32)),
                    _ => None,
                };
                if resp.drag_stopped() {
                    st(|s| (s.start, s.todo) = (None, got.map(|g| (id.to_string(), g))));
                    ui.ctx().request_repaint();
                } else {
                    st(|s| s.start = Some((id.to_string(), on_line.unwrap_or(q))));
                }
            }
            let resp = resp.on_hover_text(self.tx.t("pl.startTip"));
            match st(|s| s.start.clone()).filter(|x| x.0 == id) {
                Some((_, q)) => start_mark(p, q, true),
                None => start_mark(p, at, resp.hovered()),
            }
        }
        legend(p, pos2(vr.min.x + 52.0, vr.max.y - 48.0), &self.tx, &[]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arrows_keep_their_distance() {
        let r = Rect::from_min_size(Pos2::ZERO, Vec2::splat(1000.0));
        let count = |f: &mut dyn FnMut(&mut Arrows, &mut Vec<(Pos2, Vec2)>)| {
            let (mut a, mut l) = (Arrows::new(), vec![]);
            f(&mut a, &mut l);
            l
        };
        // one long line, or the same line in small pieces: the same arrows
        let one = count(&mut |a, l| a.line(pos2(0.0, 10.0), pos2(640.0, 10.0), r, |p, d| l.push((p, d))));
        assert_eq!(one.len(), 10);
        let many = count(&mut |a, l| (0..64).for_each(|i| a.line(pos2(i as f32 * 10.0, 10.0), pos2(i as f32 * 10.0 + 10.0, 10.0), r, |p, d| l.push((p, d)))));
        assert_eq!(many.len(), 10);
        assert!(one.iter().zip(&many).all(|(a, b)| a.0.distance(b.0) < 0.1));
        // second pass at another depth on top of it: nothing new; the way back: arrows the other way
        let twice = count(&mut |a, l| (0..2).for_each(|_| { a.lift(); a.line(pos2(0.0, 10.0), pos2(640.0, 10.0), r, |p, d| l.push((p, d))) }));
        assert_eq!(twice.len(), 10);
        let back = count(&mut |a, l| { a.line(pos2(0.0, 10.0), pos2(640.0, 10.0), r, |p, d| l.push((p, d))); a.line(pos2(640.0, 10.0), pos2(0.0, 10.0), r, |p, d| l.push((p, d))) });
        assert!(back.iter().filter(|x| x.1.x < 0.0).count() >= 9, "{}", back.len());
        // outside of the picture: none
        assert!(count(&mut |a, l| a.line(pos2(0.0, -50.0), pos2(640.0, -50.0), r, |p, d| l.push((p, d)))).is_empty());
    }
}
