//! V-CARVE INLAY, PARTS OF THE WINDOW: the card "Cut parameters" of the wizard (values: inlaycut.rs), and what the "Object" tab shows for
//! a part of an inlay: its values to read and the way into the wizard (the lock itself: inlaylock.rs). Deleting and unlinking ask first.
use crate::inlay::{head, len, num, say, small, value_row};
use crate::inlaycalc::{self as calc, Set};
use crate::inlaycut::{self as cut, Use};
use crate::libdata::{self, id_of};
use crate::pagelook::{self as look, Tone};
use crate::texts::Texts;
use crate::theme::{self, MUTED, TEXT, W, WARNING};
use crate::unitfld::{self, Kind};
use crate::{rpanel, App};
use eframe::egui::{self, vec2, RichText, Sense};
use serde_json::Value;
use std::cell::RefCell;

/// "0.04, 0.08 … 0.15 in": how deep it is after every pass
pub fn passes_text(tx: &Texts, steps: &[f64]) -> String {
    let mut z = 0.0;
    let l: Vec<String> = steps
        .iter()
        .map(|s| {
            z += s;
            num(z)
        })
        .collect();
    let list = if l.len() > 6 { format!("{} … {}", l[..4].join(", "), l[l.len() - 1]) } else { l.join(", ") };
    tx.tv(if l.len() == 1 { "nat.step.pass1" } else { "nat.step.passes" }, &[("n", l.len().to_string()), ("list", format!("{list} {}", unitfld::unit()))])
}
/// dial of the router for this speed; empty when no router is chosen in the settings
pub fn dial_text(tx: &Texts, table: Option<&[f64]>, rpm: f64) -> String {
    let Some(t) = table.filter(|_| rpm > 0.0) else { return String::new() };
    let d = crate::inputs::dial_for(rpm, t);
    let n = |v: &Value| crate::jsmath::js_num(v.as_f64().unwrap_or(0.0));
    match d["out"].as_str().filter(|o| !o.is_empty()) {
        Some(o) => tx.tv(&format!("tl.dialOut.{o}"), &[("pos", n(&d["pos"])), ("rpm", n(&d["rpm"]))]),
        None => tx.tv("inlay.cp.dial", &[("pos", n(&d["pos"]))]),
    }
}
pub fn dial_table(st: &crate::settings::Settings) -> Option<Vec<f64>> {
    let ts = st.json("cnc_craft_tool_settings")?;
    let t = |k: &str| ts.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    crate::inputs::dial_table(&t("router"), &t("dial"))
}
fn role_text(tx: &Texts, u: &Use) -> String {
    tx.t(&format!("inlay.cp.{}", u.role))
}
/// number field with its label above; yellow = differs from the Library
fn cell(ui: &mut egui::Ui, w: f32, label: &str, v: &mut f64, kind: Option<Kind>, own: bool) -> bool {
    let mut hit = false;
    ui.allocate_ui(vec2(w, 44.0), |ui| {
        ui.vertical(|ui| {
            ui.set_width(w);
            ui.spacing_mut().item_spacing.y = 4.0;
            let l = unitfld::label(label);
            ui.add(egui::Label::new(RichText::new(l.as_str()).font(theme::font(9.4, W::Regular)).color(if own { WARNING } else { MUTED })).truncate()).on_hover_text(&l);
            if own {
                ui.visuals_mut().override_text_color = Some(WARNING);
            }
            let digits = if kind == Some(Kind::Mm) { 2 } else { 0 };
            let speed = if kind == Some(Kind::Mm) { 0.05 } else { 50.0 };
            let was = *v;
            hit = unitfld::drag_mm(ui, v, speed, Some((if kind == Some(Kind::Mm) { 0.05 } else { 1.0 }, 100_000.0)), kind, Some([w, 26.0]), |d| if kind.is_some_and(|k| k != Kind::Mm) && unitfld::inch() { d.max_decimals(1) } else if kind.is_some() && unitfld::inch() { d.max_decimals(3) } else { d.max_decimals(digits) });
            hit &= (*v - was).abs() > 1e-9;
        });
    });
    hit
}

/// The card: every bit of this piece, then what counts for the whole inlay
pub fn card(ui: &mut egui::Ui, set: &mut Set, tx: &Texts, tools: &[Value], male: bool, cuts: bool, dial: Option<&[f64]>, changed: &[String]) {
    head(ui, &tx.t("inlay.cp.title"), "");
    small(ui, &tx.t("inlay.cp.info"));
    if !changed.is_empty() {
        look::box_note(ui, look::Note::Warn, &tx.tv("inlay.cp.changed", &[("names", changed.join(", "))]));
    }
    for u in cut::uses(set, male, cuts) {
        let Some((i, t)) = tools.iter().enumerate().find(|(_, t)| id_of(t) == u.tool) else { continue };
        ui.add_space(8.0);
        let o = cut::own(set, u.role, &u.tool).cloned().unwrap_or_default();
        let v = cut::vals(set, u.role, t);
        ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(vec2(12.0, 12.0), Sense::hover());
            ui.painter().circle_filled(r.center(), 5.0, rpanel::tool_color(i));
            ui.label(RichText::new(role_text(tx, &u)).font(theme::font(11.0, W::Semi)).color(TEXT));
            ui.add(egui::Label::new(RichText::new(libdata::text(t, "name")).font(theme::font(9.8, W::Regular)).color(MUTED)).truncate());
        });
        let w = ((ui.available_width() - 24.0) / 4.0).floor();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            for (k, key, mut x, kind, own) in [
                (0, "inlay.cp.step", v.step, Some(Kind::Mm), o.step.is_some()),
                (1, "inlay.cp.feed", v.feed, Some(Kind::MmMin), o.feed.is_some()),
                (2, "inlay.cp.plunge", v.plunge, Some(Kind::MmMin), o.plunge.is_some()),
                (3, "inlay.cp.rpm", v.rpm, None, o.rpm.is_some()),
            ] {
                if cell(ui, w, &tx.t(key), &mut x, kind, own) {
                    cut::set_one(cut::own_mut(set, u.role, &u.tool), k, x);
                }
            }
        });
        let p = cut::passes(set, &u, t);
        let d = dial_text(tx, dial, v.rpm);
        small(ui, &if d.is_empty() { passes_text(tx, &p) } else { format!("{} · {d}", passes_text(tx, &p)) });
        ui.horizontal_wrapped(|ui| {
            let mut even = o.even;
            if ui.checkbox(&mut even, tx.t("inlay.cp.even")).on_hover_text(tx.t("inlay.cp.evenTip")).changed() {
                cut::own_mut(set, u.role, &u.tool).even = even;
            }
            // the V-bit gets its light last pass from the finishing allowance below
            if u.role != "v" {
                let mut light = o.last > 0.0;
                if ui.checkbox(&mut light, tx.t("inlay.cp.last")).on_hover_text(tx.t("inlay.cp.lastTip")).changed() {
                    cut::own_mut(set, u.role, &u.tool).last = if light { 0.254 } else { 0.0 };
                }
                if light && o.last > 0.0 {
                    let mut l = o.last;
                    ui.spacing_mut().interact_size = vec2(58.0, 20.0);
                    if unitfld::drag_len(ui, &mut l, 0.05, 5.0, 0.02, 2, Kind::Mm, true).changed() {
                        cut::own_mut(set, u.role, &u.tool).last = l;
                    }
                }
            }
        });
        let deepest = p.iter().copied().fold(0.0, f64::max);
        if cut::too_deep(&u, t, deepest) {
            look::box_note(ui, look::Note::Warn, &say(tx, "inlay.cp.deep", &[("m", libdata::num(t, "diameter") / 2.0)], 0));
        }
        if o != (cut::Own { role: o.role.clone(), tool: o.tool.clone(), ..Default::default() }) && ui.link(RichText::new(tx.t("inlay.cp.back")).font(theme::font(9.6, W::Regular))).clicked() {
            set.own.retain(|x| !(x.role == u.role && x.tool == u.tool));
        }
    }
    ui.add_space(10.0);
    look::h3(ui, &tx.t("inlay.cp.whole"));
    let w = ((ui.available_width() - 10.0) / 2.0).floor();
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        ui.allocate_ui(vec2(w, 44.0), |ui| crate::inlay::field(ui, w, &tx.t("inlay.cp.allow"), &mut set.allow));
        if set.allow > 0.0 {
            let v = calc::tool(tools, if male { set.male_v() } else { &set.v_tool }).map_or(0.0, |t| cut::vals(set, "v", t).feed);
            let mut x = if set.v_feed > 0.0 { set.v_feed } else { v };
            if cell(ui, w, &tx.t("rp.finishFeed"), &mut x, Some(Kind::MmMin), set.v_feed > 0.0) {
                set.v_feed = x;
            }
        }
    });
    small(ui, &tx.t("inlay.cp.allowInfo"));
    ui.label(RichText::new(tx.t("inlay.cp.dir")).font(theme::font(9.6, W::Regular)).color(MUTED));
    let dirs: Vec<(String, String)> = [("", "default"), ("climb", "climb"), ("conventional", "conventional"), ("both", "both")].map(|(k, t)| (k.to_string(), tx.t(&format!("rp.millDir.{t}")))).into();
    if let Some(v) = rpanel::combo(ui, if male { "inlay-cdir-m" } else { "inlay-cdir-f" }, &set.clear_dir, &dirs, ui.available_width() - 4.0, true) {
        set.clear_dir = v;
    }
    if set.clear_dir == "both" || cuts && set.cut_dir == "both" {
        ui.label(RichText::new(tx.t("rp.backAt")).font(theme::font(9.6, W::Regular)).color(MUTED)).on_hover_text(tx.t("rp.backAtTip"));
        let opts = [(String::new(), tx.t("rp.backAt.every")), ("last".to_string(), tx.t("rp.backAt.last"))];
        if let Some(v) = rpanel::combo(ui, if male { "inlay-back-m" } else { "inlay-back-f" }, if set.back_last { "last" } else { "" }, &opts, ui.available_width() - 4.0, true) {
            set.back_last = v == "last";
        }
    }
}

thread_local! {
    /// question that is open: "delete" | "unlink" and the inlay
    static ASK: RefCell<Option<(&'static str, String)>> = const { RefCell::new(None) };
}

impl App {
    /// Selection contains parts of a complete inlay: its id, and whether nothing else is selected
    pub(crate) fn inlay_locked_sel(&self) -> Option<(String, bool)> {
        let all = crate::inlaylock::whole(self.project.beds.iter().flatten());
        if all.is_empty() {
            return None;
        }
        let mine: Vec<Option<&str>> = self.ed.sel.iter().filter_map(|&i| self.project.shapes().get(i)).map(|s| calc::tag_of(s).map(|t| t.0).filter(|t| all.contains(*t))).collect();
        let first = mine.iter().flatten().next()?.to_string();
        Some((first.clone(), mine.iter().all(|m| *m == Some(first.as_str()))))
    }
    /// Delete was asked for: with a part of an inlay in the selection a question comes first. true = it did
    pub(crate) fn inlay_ask_delete(&mut self) -> bool {
        let Some((id, _)) = self.inlay_locked_sel() else { return false };
        ASK.with(|a| *a.borrow_mut() = Some(("delete", id)));
        true
    }
    pub(crate) fn inlay_ask_unlink(&mut self, id: &str) {
        ASK.with(|a| *a.borrow_mut() = Some(("unlink", id.to_string())));
    }
    pub(crate) fn inlay_question(&mut self, ctx: &egui::Context) {
        let Some((what, id)) = ASK.with(|a| a.borrow().clone()) else { return };
        let (title, text, yes) = if what == "delete" { ("nat.inlay.delTitle", "nat.inlay.delText", "nat.inlay.delYes") } else { ("inlay.a.unlink", "nat.inlay.unText", "inlay.a.unlink") };
        let buttons = [(self.tx.t("dlg.cancel"), true), (self.tx.t(yes), false)];
        let Some(hit) = crate::startgate::question(ctx, "inlay-ask", &self.tx.t(title), &self.tx.t(text), &buttons, 0, false) else { return };
        ASK.with(|a| *a.borrow_mut() = None);
        if hit != 1 {
            return;
        }
        if what == "unlink" {
            calc::unlink(&mut self.ed, &mut self.project, &id);
            self.log(self.tx.t("inlay.unlinked"));
        } else {
            let before = self.project.beds.clone();
            crate::inlaylock::delete(&mut self.project, &id);
            self.ed.sel.clear();
            self.ed.record_free(&mut self.project, before);
        }
        self.refresh(false);
    }

    /// "Object" tab for a part of an inlay: the values to read and one way to change them
    pub(crate) fn inlay_locked_card(&mut self, ui: &mut egui::Ui, id: &str) {
        let tools = self.rp_tools();
        let Some(l) = calc::links(&self.project, &tools).into_iter().find(|l| l.id == id) else { return };
        let male = self.project.active == l.male;
        let set = calc::taken_over(&self.project, &l, &tools);
        let cuts = !calc::numbers(&self.project, self.project.active, id, "c").is_empty();
        let dial = dial_table(&crate::settings::Settings::load());
        let (state, c) = crate::inlay::state_text(&self.tx, l.state);
        let (tx, icons) = (&self.tx, &mut self.icons);
        let mut go = false;
        crate::rpsect::show(ui, "inlay.joined", &tx.t(if male { "inlay.mTitle" } else { "inlay.fTitle" }), false, |ui| {
            crate::rpsect::card(ui, |ui| {
                ui.horizontal(|ui| {
                    let (r, _) = ui.allocate_exact_size(vec2(13.0, 13.0), Sense::hover());
                    icons.paint(ui.ctx(), ui.painter(), "lock", r, MUTED);
                    ui.label(RichText::new(state).font(theme::font(10.2, W::Semi)).color(c));
                });
                small(ui, &tx.t("nat.inlay.locked"));
                ui.add_space(4.0);
                value_row(ui, crate::inlay::no_unit(&tx.t("inlay.depth")), &len(if male { set.total() } else { set.depth }), true);
                for u in cut::uses(&set, male, cuts) {
                    let Some((i, t)) = tools.iter().enumerate().find(|(_, t)| id_of(t) == u.tool) else { continue };
                    let v = cut::vals(&set, u.role, t);
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        let (r, _) = ui.allocate_exact_size(vec2(10.0, 12.0), Sense::hover());
                        ui.painter().circle_filled(r.center(), 5.0, rpanel::tool_color(i));
                        ui.add(egui::Label::new(RichText::new(format!("{} · {}", role_text(tx, &u), rpanel::tool_label(&tools, i))).font(theme::font(9.8, W::Semi)).color(TEXT)).truncate());
                    });
                    let feed = libdata::feed_unit(v.feed);
                    let dial = dial_text(tx, dial.as_deref(), v.rpm);
                    small(ui, &format!("{} · {feed} · {} rpm{}", passes_text(tx, &cut::passes(&set, &u, t)), crate::jsmath::js_num(v.rpm), if dial.is_empty() { String::new() } else { format!(" · {dial}") }));
                }
            });
            ui.add_space(6.0);
            go = look::button_w(ui, &tx.t("nat.inlay.editW"), Tone::Primary, true, ui.available_width()).clicked();
        });
        if go {
            self.inlay_edit(id, usize::from(male));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passes_and_dial_read_well() {
        unitfld::set(true);
        let tx = Texts::new("en");
        assert!(passes_text(&tx, &[1.016; 4]).contains("0.040, 0.080, 0.120, 0.160 in"), "{}", passes_text(&tx, &[1.016; 4]));
        assert!(passes_text(&tx, &[1.016; 9]).contains("0.160 … 0.360 in"));
        unitfld::set(false);
        let t = crate::inputs::dial_table("dewalt", "").unwrap();
        assert!(dial_text(&tx, Some(&t), 18200.0).contains('2'));
        assert!(dial_text(&tx, None, 18200.0).is_empty());
        assert!(dial_text(&tx, Some(&t), 9000.0).contains("16000"));
    }
}
