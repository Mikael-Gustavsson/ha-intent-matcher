//! `--eval`: run a labelled test set through the matcher, count the outcomes, and search for `sure` thresholds.
//!
//! Test set: a YAML list of `{text, intent, slots?}`; `intent: null` means outside the catalog. Outcomes, following
//! the client policy in docs/architecture.md:
//!
//! * sure right: right intent and slot values, decision `sure`: answered directly.
//! * sure wrong: a wrong answer with `sure`, or an out-of-catalog question with `sure`: the worst outcome.
//! * guess right: `unsure`; the most likely reading is answered ("I understood that as ..."), and it was right.
//! * guess wrong: as above but wrong, or an out-of-catalog question. Home Assistant's own sentences (the time,
//!   timers) are tried before the matcher and are not visible here.
//! * ask again: `none`, or `unsure` with a guessed required slot.
use std::fmt::Write;
use std::io::Read;

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use serde_json::{Map, Value};

use crate::matcher::{Matcher, Thresholds};

#[derive(Deserialize)]
pub struct Case {
    text: String,
    intent: Option<String>,
    #[serde(default)]
    slots: Map<String, Value>,
}

const OUTCOMES: [&str; 5] = ["sure right", "sure wrong", "guess right", "guess wrong", "ask again"];

/// Reads a test set from a file, or from standard input when the path is `-`.
pub fn load(path: &str) -> Result<Vec<Case>> {
    let text = if path == "-" {
        let mut s = String::new();
        std::io::stdin().read_to_string(&mut s)?;
        s
    } else {
        std::fs::read_to_string(path).with_context(|| format!("--eval {path}"))?
    };
    let cases: Vec<Case> = serde_norway::from_str(&text).with_context(|| format!("test set {path}"))?;
    if cases.is_empty() {
        bail!("test set {path} is empty");
    }
    Ok(cases)
}

fn correct(case: &Case, m: &Value) -> bool {
    case.intent.as_deref().is_some_and(|i| m["intent"] == i)
        && case.slots.iter().all(|(k, v)| m["slots"].get(k) == Some(v))
}

fn outcome(case: &Case, m: &Value, th: &Thresholds) -> usize {
    let mut d = th.decide(m["score"].as_f64().unwrap_or(0.0), m["margin"].as_f64().unwrap_or(0.0));
    let slot_unsure = m["slot_unsure"] == true;
    if d == "sure" && slot_unsure {
        d = "unsure";
    }
    if d == "none" || (d == "unsure" && slot_unsure) {
        return 4;
    }
    match (d == "sure", correct(case, m)) {
        (true, true) => 0,
        (true, false) => 1,
        (false, true) => 2,
        (false, false) => 3,
    }
}

fn tally(res: &[(&Case, Value)], th: &Thresholds) -> [usize; 5] {
    let mut t = [0; 5];
    for (c, m) in res {
        t[outcome(c, m, th)] += 1;
    }
    t
}

fn counts(t: &[usize; 5]) -> String {
    OUTCOMES
        .iter()
        .zip(t)
        .map(|(o, n)| format!("{o} {n}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The report: counts with the matcher's thresholds, optionally one line per case, and the best `sure` thresholds.
pub fn report(m: &Matcher, cases: &[Case], details: bool) -> Result<String> {
    let th = m.thresholds;
    let mut res = Vec::with_capacity(cases.len());
    for c in cases {
        res.push((c, m.match_text(&c.text)?));
    }
    let inside = cases.iter().filter(|c| c.intent.is_some()).count();
    let top1 = res.iter().filter(|(c, r)| correct(c, r)).count();
    let mut ms: Vec<f64> = res.iter().map(|(_, r)| r["ms"].as_f64().unwrap_or(0.0)).collect();
    ms.sort_by(f64::total_cmp);

    let mut out = String::new();
    writeln!(
        out,
        "{}: {} cases ({inside} in catalog), catalog {} sentences",
        m.encoder.name(),
        cases.len(),
        m.catalog.rows.len()
    )?;
    writeln!(
        out,
        "  top-1 {top1}/{inside}, median {} ms, thresholds sure {} margin {} unsure {}",
        ms[ms.len() / 2],
        th.sure,
        th.margin,
        th.unsure
    )?;
    writeln!(out, "  {}", counts(&tally(&res, &th)))?;
    if details {
        for (c, r) in &res {
            let o = outcome(c, r, &th);
            let flag = if o == 1 || o == 3 { "✘" } else { "✔" };
            let slots = r["slots"]
                .as_object()
                .filter(|s| !s.is_empty())
                .map(|s| format!(" {}", Value::from(s.clone())));
            let expected = match &c.intent {
                Some(i) if !correct(c, r) => format!("  (expected {i})"),
                _ => String::new(),
            };
            writeln!(
                out,
                "  {flag} {:11} {:.3} {:+.3} {:?} -> {}{}{expected}",
                OUTCOMES[o],
                r["score"].as_f64().unwrap_or(0.0),
                r["margin"].as_f64().unwrap_or(0.0),
                c.text,
                r["intent"].as_str().unwrap_or(""),
                slots.unwrap_or_default()
            )?;
        }
    }

    let mut scores: Vec<f64> = res
        .iter()
        .map(|(_, r)| (r["score"].as_f64().unwrap_or(0.0) * 100.0).round() / 100.0)
        .collect();
    scores.sort_by(f64::total_cmp);
    scores.dedup();
    let mut grid = Vec::new();
    for &sure in &scores {
        for margin in [0.0, 0.02, 0.04] {
            let t = tally(
                &res,
                &Thresholds {
                    sure,
                    margin,
                    unsure: th.unsure,
                },
            );
            grid.push((t[1], std::cmp::Reverse(t[0]), sure, margin));
        }
    }
    grid.sort_by(|a, b| {
        (a.0, a.1)
            .cmp(&(b.0, b.1))
            .then(a.2.total_cmp(&b.2))
            .then(a.3.total_cmp(&b.3))
    });
    writeln!(
        out,
        "  best 'sure' thresholds (fewest sure wrong, then most sure right):"
    )?;
    for (wrong, right, sure, margin) in grid.iter().take(5) {
        writeln!(
            out,
            "    sure>={sure:.2} margin>={margin:.2}: sure right {}, sure wrong {wrong}",
            right.0
        )?;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::matcher::tests::matcher;

    fn cases(yaml: &str) -> Vec<Case> {
        serde_norway::from_str(yaml).unwrap()
    }

    #[test]
    fn outcomes() {
        let m = matcher();
        let set = cases(
            r#"
- {text: "vad kostar elen just nu", intent: ElprisNu}
- {text: "vad kostar elen just nu", intent: Sol}
- {text: "hur mycket drar elementet i gästrummet", intent: Element, slots: {rum: gastrum}}
- {text: "xq zv wk", intent: null}
"#,
        );
        let res: Vec<_> = set.iter().map(|c| (c, m.match_text(&c.text).unwrap())).collect();
        let got: Vec<&str> = res
            .iter()
            .map(|(c, r)| OUTCOMES[outcome(c, r, &m.thresholds)])
            .collect();
        assert_eq!(got[0], "sure right");
        assert_eq!(got[1], "sure wrong");
        assert!(correct(res[2].0, &res[2].1));
        assert_eq!(got[3], "ask again");
    }

    #[test]
    fn report_lists_counts_details_and_grid() {
        let set = cases(r#"[{text: "vad kostar elen just nu", intent: ElprisNu}, {text: "xq zv wk", intent: null}]"#);
        let r = report(&matcher(), &set, true).unwrap();
        assert!(r.contains("2 cases (1 in catalog)"), "{r}");
        assert!(r.contains("top-1 1/1"), "{r}");
        assert!(
            r.contains("sure right 1, sure wrong 0, guess right 0, guess wrong 0, ask again 1"),
            "{r}"
        );
        assert!(r.contains("✔ sure right"), "{r}");
        assert!(r.contains("best 'sure' thresholds"), "{r}");
    }

    #[test]
    fn empty_set_is_an_error() {
        let p = std::env::temp_dir().join(format!("him-eval-{}.yaml", std::process::id()));
        std::fs::write(&p, "[]").unwrap();
        assert!(load(p.to_str().unwrap()).is_err());
        std::fs::remove_file(p).unwrap();
    }
}
