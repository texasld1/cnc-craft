//! LIBRARY, MILLING BITS: a saved bit is shown as data; "Edit tool" unlocks it. Saving asks whether to change this bit or to keep it and
//! save a new one, says when the open project uses it, and asks for a better name when the name is taken or no longer fits the type.
//! Leaving with unsaved changes asks first.
use crate::libdata::{self, id_of, Kind, Libs};
use crate::pagelook::{self as look, Tone};
use crate::texts::Texts;
use crate::theme::{self, MUTED, TEXT, W};
use crate::App;
use eframe::egui::{self, RichText};
use serde_json::{json, Value};

#[derive(Default)]
pub struct Ask {
    /// question on saving: name for the new bit
    pub save: Option<String>,
    /// unsaved changes: what was clicked
    pub leave: Option<(&'static str, String)>,
    /// answered: do it now
    pub go: Option<(&'static str, String)>,
}

fn same_name(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}
/// Is there another bit with this name?
pub fn taken(tools: &[Value], name: &str, but: &str) -> bool {
    tools.iter().any(|t| id_of(t) != but && same_name(libdata::text(t, "name"), name))
}
/// Name for a new bit made from an old one: the typed name when it is free and was changed, else one that says what the bit is
pub fn name_for(old: &Value, new: &Value, tools: &[Value], tx: &Texts) -> String {
    let typed = libdata::text(new, "name").trim().to_string();
    let retyped = libdata::text(old, "type") != libdata::text(new, "type");
    if !typed.is_empty() && !taken(tools, &typed, "") && !(retyped && same_name(&typed, libdata::text(old, "name"))) {
        return typed;
    }
    let auto = libdata::auto_name(new, tx);
    let base = if retyped || typed.is_empty() { auto } else { typed };
    (1..).map(|i| if i == 1 { base.clone() } else { format!("{base} ({i})") }).find(|n| !taken(tools, n, "")).unwrap_or(base)
}
/// Do the two differ in anything that is saved?
pub fn changed(old: &Value, new: &Value) -> bool {
    let clean = |v: &Value| {
        let mut v = v.clone();
        crate::libtab::strip_ui(&mut v);
        if let Some(o) = v.as_object_mut() {
            o.remove("updated");
            o.remove("device");
        }
        Libs::sanitize(Kind::Tools, &v).unwrap_or(v)
    };
    clean(old) != clean(new)
}

impl App {
    fn tool_pair(&mut self) -> Option<(Value, Value)> {
        let (id, d) = match &self.lib.draft {
            Some((Kind::Tools, id, d)) if !id.is_empty() && self.lib.editing => (id.clone(), d.clone()),
            _ => return None,
        };
        let (l, _) = self.lib.parts(&self.tx)?;
        l.lib(Kind::Tools).get(&id).cloned().map(|o| (o, d))
    }
    pub(crate) fn tool_unsaved(&mut self) -> bool {
        self.tool_pair().is_some_and(|(o, d)| changed(&o, &d))
    }
    /// "Save" was clicked at a saved bit: true = a question is open (or there was nothing to save)
    pub(crate) fn tool_ask_save(&mut self) -> bool {
        let Some((old, mut new)) = self.tool_pair() else { return false };
        if !changed(&old, &new) {
            self.lib.draft = None;
            return true;
        }
        crate::libtab::strip_ui(&mut new);
        if crate::libtab::bad_tool_field(&new).is_some() {
            // the usual way marks the field
            return false;
        }
        let tools = self.lib_tools();
        self.lib.ask.save = Some(name_for(&old, &new, &tools, &self.tx));
        true
    }
    pub(crate) fn lib_tools(&mut self) -> Vec<Value> {
        self.lib.parts(&self.tx).map(|(l, _)| l.lib(Kind::Tools).items.clone()).unwrap_or_default()
    }

    pub(crate) fn tool_questions(&mut self, ctx: &egui::Context) {
        if self.lib.ask.leave.is_some() {
            self.tool_leave(ctx);
        }
        let Some(mut name) = self.lib.ask.save.clone() else { return };
        let Some((old, new)) = self.tool_pair() else {
            self.lib.ask.save = None;
            return;
        };
        let tools = self.lib_tools();
        let id = id_of(&old).to_string();
        let used = crate::pathlist::used_by(&self.project, &id, &self.tx);
        let tx = &self.tx;
        let retyped = libdata::text(&old, "type") != libdata::text(&new, "type");
        let mine = libdata::text(&new, "name").trim().to_string();
        let mut hit = "";
        look::modal(ctx, "tool-save", 470.0, |ui| {
            ui.spacing_mut().item_spacing.y = 8.0;
            ui.label(RichText::new(tx.t("tl.saveQ")).font(theme::font(13.0, W::Bold)).color(TEXT));
            if retyped {
                let t = |v: &Value| tx.t(&format!("tl.type.{}", libdata::text(v, "type")));
                look::box_note(ui, look::Note::Warn, &tx.tv("tl.saveType", &[("name", libdata::text(&old, "name").into()), ("a", t(&old)), ("b", t(&new))]));
            }
            if !used.is_empty() {
                let list = if used.len() > 5 { format!("{} …", used[..5].join(", ")) } else { used.join(", ") };
                look::box_note(ui, look::Note::Warn, &tx.tv("tl.saveUsed", &[("list", list)]));
            }
            ui.label(RichText::new(tx.t("tl.saveName")).font(theme::font(9.8, W::Regular)).color(MUTED));
            ui.add(theme::line(&mut name).desired_width(f32::INFINITY));
            let free = !name.trim().is_empty() && !taken(&tools, &name, "");
            if !free {
                ui.label(RichText::new(tx.t("tl.nameTaken")).font(theme::font(9.8, W::Regular)).color(theme::WARNING));
            }
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let w = (ui.available_width() - 16.0) / 3.0;
                let tone = |on: bool| if on { Tone::Primary } else { Tone::Plain };
                if look::button_w(ui, &tx.t("tl.saveNew"), tone(retyped), free, w).clicked() {
                    hit = "new";
                }
                // a name another bit has already: this bit cannot take it either
                if look::button_w(ui, &tx.t("tl.saveSame"), tone(!retyped), !taken(&tools, &mine, &id), w).on_hover_text(tx.tv("tl.saveSameTip", &[("name", libdata::text(&old, "name").into())])).clicked() {
                    hit = "same";
                }
                if look::button_w(ui, &tx.t("dlg.cancel"), Tone::Plain, true, w).clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    hit = "no";
                }
            });
        });
        self.lib.ask.save = Some(name.clone());
        match hit {
            "new" => {
                if let Some((_, id, d)) = &mut self.lib.draft {
                    id.clear();
                    d["name"] = json!(name.trim());
                }
                self.lib_save(Kind::Tools);
            }
            "same" => self.lib_save(Kind::Tools),
            "no" => {}
            _ => return,
        }
        self.lib.ask.save = None;
    }

    fn tool_leave(&mut self, ctx: &egui::Context) {
        let name = self.tool_pair().map(|p| libdata::text(&p.0, "name").to_string()).unwrap_or_default();
        let buttons = [(self.tx.t("tl.leaveStay"), true), (self.tx.t("tl.leaveDrop"), false)];
        let Some(hit) = crate::startgate::question(ctx, "tool-leave", &self.tx.t("tl.leaveQ"), &self.tx.tv("tl.leaveText", &[("name", name)]), &buttons, 0, false) else { return };
        let what = self.lib.ask.leave.take();
        if hit != 1 {
            return;
        }
        self.lib.draft = None;
        self.lib.editing = false;
        match what {
            Some(("view", k)) => self.lib.show_kind(&k),
            w => self.lib.ask.go = w,
        }
        ctx.request_repaint();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bit(id: &str, name: &str, ty: &str) -> Value {
        json!({ "id": id, "name": name, "type": ty, "diameter": 6.35, "flutes": 2, "cornerR": 0 })
    }
    #[test]
    fn a_new_bit_gets_a_name_of_its_own() {
        let tx = Texts::new("en");
        let tools = vec![bit("a", "Quarter", "endmill"), bit("b", "Quarter (2)", "endmill")];
        // same type, name not changed: number behind it
        assert_eq!(name_for(&tools[0], &bit("a", "Quarter", "endmill"), &tools, &tx), "Quarter (3)");
        assert_eq!(name_for(&tools[0], &bit("a", "Quarter down", "endmill"), &tools, &tx), "Quarter down");
        // other type under the old name: says what it is now
        let n = name_for(&tools[0], &bit("a", "Quarter", "ball"), &tools, &tx);
        assert!(!n.contains("Quarter") && n == libdata::auto_name(&bit("a", "", "ball"), &tx), "{n}");
        assert!(taken(&tools, " quarter ", "b") && !taken(&tools, "Quarter", "a"));
    }
    #[test]
    fn only_real_changes_count() {
        let t = crate::libtab::new_tool("endmill");
        let mut d = t.clone();
        d["_real"] = json!("3");
        assert!(!changed(&t, &d));
        d["feedrate"] = json!(1234);
        assert!(changed(&t, &d));
    }
}
