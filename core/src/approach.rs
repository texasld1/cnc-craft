//! COMING DOWN: two changes to a finished milling program, both without touching a single cut:
//!
//! - the height for moves above the wood (`from` → `to`),
//! - `fast`: a straight plunge from up there first goes down with G0 to just above the wood and only from there with the plunge
//!   feed. Where the same bit already was at exactly this place, it goes down to just above the depth it had reached: there is
//!   nothing left in its way, not even a holding tab. After a tool change nothing counts any more.
use crate::jsmath::to_fixed;
use std::collections::HashMap;

/// distance to the untouched wood, and to a depth that is already cut (mm)
const ABOVE_WOOD: f64 = 1.0;
const ABOVE_CUT: f64 = 0.5;

/// Words of a line without its comments; None = more than one G word or something that is no plain move
fn words(line: &str) -> Vec<(u8, f64)> {
    let mut out = Vec::new();
    let mut depth = 0;
    let mut text = String::with_capacity(line.len());
    for c in line.chars() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            ';' if depth == 0 => break,
            _ if depth == 0 => text.push(c),
            _ => {}
        }
    }
    for w in text.split_ascii_whitespace() {
        if let (Some(l), Ok(v)) = (w.bytes().next(), w.get(1..).unwrap_or("").parse::<f64>()) {
            out.push((l.to_ascii_uppercase(), v));
        }
    }
    out
}

pub fn run(gcode: &str, from: f64, to: f64, fast: bool) -> String {
    let to = if to.is_finite() { to.clamp(1.0, 100.0) } else { from };
    let mut out = String::with_capacity(gcode.len() + gcode.len() / 20);
    // where the bit is, how it moves, and how deep it was at every place it stopped at
    let (mut p, mut motion) = ([f64::NAN; 3], 0.0);
    let mut deep: HashMap<(i64, i64), f64> = HashMap::new();
    let key = |x: f64, y: f64| ((x * 1000.0).round() as i64, (y * 1000.0).round() as i64);
    for (i, line) in gcode.split('\n').enumerate() {
        if i > 0 {
            out.push('\n');
        }
        let w = words(line);
        let get = |l: u8| w.iter().find(|x| x.0 == l).map(|x| x.1);
        // another bit, or somebody turned at the machine
        if get(b'M').is_some_and(|m| m == 0.0 || m == 6.0) || get(b'T').is_some() {
            deep.clear();
        }
        for g in w.iter().filter(|x| x.0 == b'G').map(|x| x.1) {
            if (0.0..=3.0).contains(&g) {
                motion = g;
            }
        }
        let (x, y, z) = (get(b'X'), get(b'Y'), get(b'Z'));
        if x.is_none() && y.is_none() && z.is_none() {
            out.push_str(line);
            continue;
        }
        let mut line = line.to_string();
        let mut to_z = z;
        if motion == 0.0 && x.is_none() && z.is_some_and(|z| (z - from).abs() < 1e-9) && from != to {
            for old in [to_fixed(from, 3), to_fixed(from, 2), crate::jsmath::js_num(from)] {
                let (a, b) = (format!("Z{old}"), format!("Z{}", to_fixed(to, 2)));
                if line.split(' ').any(|w| w == a) {
                    line = line.replacen(&a, &b, 1);
                    break;
                }
            }
            to_z = Some(to);
        }
        if fast && motion == 1.0 && x.is_none() && y.is_none() && p.iter().all(|v| v.is_finite()) {
            if let Some(z) = z {
                let t = match deep.get(&key(p[0], p[1])) {
                    Some(d) => d + ABOVE_CUT,
                    None => ABOVE_WOOD,
                };
                if p[2] > t + 0.01 && z < t - 0.01 {
                    out.push_str(&format!("G0 Z{}\n", to_fixed(t, 2)));
                }
            }
        }
        out.push_str(&line);
        p = [x.unwrap_or(p[0]), y.unwrap_or(p[1]), to_z.unwrap_or(p[2])];
        if motion != 0.0 && p[2] < 0.0 && p[0].is_finite() && p[1].is_finite() {
            let d = deep.entry(key(p[0], p[1])).or_insert(0.0);
            *d = d.min(p[2]);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINE: &str = "G0 Z5.00\nG0 X1.000 Y2.000\nG1 Z-1.000 F300\nG1 F800\nG1 X9.000 Y2.000\nG0 Z5.00\nG0 X1.000 Y2.000\nG1 Z-2.000 F300\nG1 X9.000 Y2.000\nG0 Z5.00";

    #[test]
    fn comes_down_fast_and_plunges_the_rest() {
        let g = run(LINE, 5.0, 5.0, true);
        assert_eq!(
            g,
            "G0 Z5.00\nG0 X1.000 Y2.000\nG0 Z1.00\nG1 Z-1.000 F300\nG1 F800\nG1 X9.000 Y2.000\nG0 Z5.00\nG0 X1.000 Y2.000\nG0 Z-0.50\nG1 Z-2.000 F300\nG1 X9.000 Y2.000\nG0 Z5.00"
        );
        // a new bit knows nothing about the hole of the old one
        let g = run(&LINE.replace("G1 X9.000 Y2.000\nG0 Z5.00\nG0 X1", "G1 X9.000 Y2.000\nG0 Z5.00\nM0 (bit)\nG0 X1"), 5.0, 5.0, true);
        assert!(g.contains("G0 X1.000 Y2.000\nG0 Z1.00\nG1 Z-2.000 F300"), "{g}");
        // a place it only passed sideways without stopping does not count, and stepping down at depth stays as it is
        assert_eq!(run("G0 Z5.00\nG0 X1.000 Y0.000\nG1 Z-1.000 F3\nG1 Z-2.000 F3", 5.0, 5.0, true), "G0 Z5.00\nG0 X1.000 Y0.000\nG0 Z1.00\nG1 Z-1.000 F3\nG1 Z-2.000 F3");
    }

    #[test]
    fn other_height_above_the_wood() {
        let g = run("G0 Z5.00 (safe Z5.00)\nG0 Z5.000\nG0 Z5\nG0 Z1.00\nG1 Z5.00 F3", 5.0, 12.7, false);
        assert_eq!(g, "G0 Z12.70 (safe Z5.00)\nG0 Z12.70\nG0 Z12.70\nG0 Z1.00\nG1 Z5.00 F3");
        assert_eq!(run(LINE, 5.0, 5.0, false), LINE);
        // never into the wood
        assert!(run("G0 Z5.00", 5.0, -3.0, false).contains("Z1.00"));
        // lower than the first step of coming down: nothing to add
        assert_eq!(run("G0 Z5.00\nG0 X1 Y1\nG1 Z-1 F3", 5.0, 1.0, true), "G0 Z1.00\nG0 X1 Y1\nG1 Z-1 F3");
    }
}
