//! V-CARVE INLAY, THE LOCK: the two pieces of an inlay only fit each other as they were calculated together. So everything that
//! belongs to one is changed in the wizard (inlay.rs) and nowhere else. This is checked at one place, where every change of the drawing
//! becomes a step of undo (edit.rs): whatever changed a part of an inlay is taken back there and said. Allowed are moving a whole piece
//! on its bed, switching its cuts on and off, names and the drawing layer.
use crate::inlaycalc::tag_of;
use crate::project::Project;
use crate::shapes::{shape_bounds, translate_shape};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

/// Fields that do not change what is milled
const FREE: [&str; 6] = ["pathOff", "pathName", "opNames", "name", crate::drawlayers::ID, "tabPts"];

/// Inlays with both pieces: only those are locked
pub fn whole<'a>(shapes: impl Iterator<Item = &'a Value>) -> HashSet<String> {
    let (mut f, mut b) = (HashSet::new(), HashSet::new());
    for (id, part) in shapes.filter_map(tag_of) {
        match part {
            "f" => f.insert(id.to_string()),
            "b" => b.insert(id.to_string()),
            _ => false,
        };
    }
    f.intersection(&b).cloned().collect()
}
pub fn locked(p: &Project, s: &Value) -> bool {
    tag_of(s).is_some_and(|t| whole(p.beds.iter().flatten()).contains(t.0))
}
/// Part of an inlay, without looking whether it is complete (for lists that skip these shapes)
pub fn part(s: &Value) -> bool {
    tag_of(s).is_some()
}

/// Same values; numbers may differ by rounding. `free` fields are not compared
fn same(a: &Value, b: &Value, top: bool) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => (x.as_f64().unwrap_or(0.0) - y.as_f64().unwrap_or(0.0)).abs() < 1e-4,
        (Value::Array(x), Value::Array(y)) => x.len() == y.len() && x.iter().zip(y).all(|(a, b)| same(a, b, false)),
        (Value::Object(x), Value::Object(y)) => {
            let ok = |k: &String| top && FREE.contains(&k.as_str());
            x.iter().filter(|(k, _)| !ok(k)).all(|(k, v)| y.get(k).is_some_and(|w| same(v, w, false))) && y.keys().all(|k| ok(k) || x.contains_key(k))
        }
        _ => a == b,
    }
}
fn at(s: &Value) -> Option<[f64; 2]> {
    shape_bounds(s).map(|b| [b.min_x, b.min_y])
}

/// Put back what a command changed at the parts of these inlays on one bed. A part that was only moved takes its whole piece along.
/// Answer: how many shapes were put back
pub fn hold(before: &[Value], now: &mut Vec<Value>, ids: &HashSet<String>) -> usize {
    let mut pieces: HashMap<&str, Vec<&Value>> = HashMap::new();
    for s in before {
        if let Some((id, _)) = tag_of(s).filter(|t| ids.contains(t.0)) {
            pieces.entry(id).or_default().push(s);
        }
    }
    let mut n = 0;
    for list in pieces.values() {
        if list.iter().all(|w| now.contains(w)) {
            continue;
        }
        let key = |s: &Value| s.get("id").and_then(Value::as_str).unwrap_or("").to_string();
        let map: HashMap<String, usize> = now.iter().enumerate().map(|(i, s)| (key(s), i)).collect();
        // where to: every part that moved has to have moved the same way
        let mut way: Option<[f64; 2]> = None;
        let mut fits = true;
        for was in list {
            let Some(s) = map.get(&key(was)).map(|&i| &now[i]) else { continue };
            let (Some(a), Some(b)) = (at(was), at(s)) else { continue };
            let d = [b[0] - a[0], b[1] - a[1]];
            if d[0].abs() < 1e-4 && d[1].abs() < 1e-4 {
                continue;
            }
            let mut there = (*was).clone();
            translate_shape(&mut there, d[0], d[1]);
            fits &= same(&there, s, true) && way.is_none_or(|w| (w[0] - d[0]).abs() < 1e-3 && (w[1] - d[1]).abs() < 1e-3);
            way = Some(d);
        }
        let way = way.filter(|_| fits);
        for was in list {
            let mut there = (*was).clone();
            if let Some(d) = way {
                translate_shape(&mut there, d[0], d[1]);
            }
            match map.get(&key(was)) {
                Some(&i) if same(&there, &now[i], true) => {}
                Some(&i) => {
                    // only moved along: nothing to complain about
                    if way.is_none() || !same(was, &now[i], true) {
                        n += 1;
                    }
                    for k in FREE {
                        match now[i].get(k).cloned() {
                            Some(v) => there[k] = v,
                            None => drop(there.as_object_mut().and_then(|o| o.shift_remove(k))),
                        }
                    }
                    now[i] = there;
                }
                None => {
                    now.push(there);
                    n += 1;
                }
            }
        }
    }
    n
}

/// Delete an inlay with both pieces; an outline of the drawing that was used for cutting out stays, as it was before
pub fn delete(p: &mut Project, id: &str) {
    for bed in &mut p.beds {
        for s in bed.iter_mut().filter(|s| tag_of(s) == Some((id, "c"))) {
            if s.pointer("/inlay/own").is_some() {
                crate::inlaycalc::give_back(s);
            }
        }
        bed.retain(|s| tag_of(s).is_none_or(|t| t.0 != id));
    }
}

/// Note for the log
pub fn note(n: usize) -> crate::editcmd::Msg {
    crate::editcmd::Msg::nums("nat.inlay.kept", &[("n", n as f64)])
}

/// Only for tests and pictures: a part of an inlay
#[cfg(test)]
fn sq(id: &str, x: f64, part: &str) -> Value {
    let p = |x: f64, y: f64| serde_json::json!({ "x": x, "y": y });
    serde_json::json!({ "id": id, "type": "polyline", "closed": true, "x": x, "y": 0.0, "w": 10.0, "h": 10.0, "points": [p(x, 0.0), p(x + 10.0, 0.0), p(x + 10.0, 10.0)], "millingMode": "vcarve", "inlay": { "id": "i", "part": part } })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ids() -> HashSet<String> {
        ["i".to_string()].into()
    }

    #[test]
    fn values_and_shape_stay_names_and_switches_change() {
        let was = vec![sq("a", 0.0, "f"), json!({ "id": "x", "w": 1 })];
        let mut now = was.clone();
        now[0]["millingDepth"] = json!(-9);
        now[0]["pathOff"] = json!(["main"]);
        now[1]["w"] = json!(2);
        assert_eq!(hold(&was, &mut now, &ids()), 1);
        assert!(now[0].get("millingDepth").is_none() && now[0]["pathOff"] == json!(["main"]) && now[1]["w"] == 2);
        // only allowed fields: nothing to say
        let before = now.clone();
        now[0]["pathName"] = json!("Lid");
        assert_eq!(hold(&before, &mut now, &ids()), 0);
        assert_eq!(now[0]["pathName"], "Lid");
        // stretched and deleted
        let mut now = was.clone();
        now[0]["points"][1]["x"] = json!(20.0);
        now[0]["w"] = json!(20.0);
        assert_eq!((hold(&was, &mut now, &ids()), &now), (1, &was));
        now.remove(0);
        assert_eq!(hold(&was, &mut now, &ids()), 1);
        assert_eq!(now[1], was[0]);
        // without the other piece nothing is locked
        let mut now = was.clone();
        now[0]["millingDepth"] = json!(-9);
        assert_eq!(hold(&was, &mut now, &HashSet::new()), 0);
        assert_eq!(whole(was.iter()).len(), 0);
        assert!(whole([sq("a", 0.0, "f"), sq("b", 0.0, "b")].iter()).contains("i"));
    }

    #[test]
    fn a_moved_part_takes_its_piece_along() {
        let was = vec![sq("a", 0.0, "f"), sq("b", 30.0, "f"), sq("c", 60.0, "c")];
        let mut now = was.clone();
        translate_shape(&mut now[1], 5.0, 7.0);
        assert_eq!(hold(&was, &mut now, &ids()), 0);
        let x: Vec<f64> = now.iter().map(|s| at(s).unwrap()[0]).collect();
        assert_eq!(x, [5.0, 35.0, 65.0]);
        // apart from each other: back
        let mut now = was.clone();
        translate_shape(&mut now[0], 5.0, 0.0);
        translate_shape(&mut now[1], -5.0, 0.0);
        assert_eq!((hold(&was, &mut now, &ids()), &now), (2, &was));
    }
}
