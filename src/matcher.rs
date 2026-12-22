//! Matching a free, often misheard, question against the catalog.
//!
//! 1. A bi-encoder embeds the catalog once (cached on disk) and the question per request; cosine similarity.
//! 2. The intent comes from the nearest neighbour; the best sentence per intent gives the margin to the runner-up.
//! 3. Slot values are checked against the raw text (fuzzy), because embeddings barely separate names and days.
//! 4. Decision: sure (answer), unsure (answer the most likely reading, or ask again if a required slot is
//!    guessed), none (ask again). See docs/architecture.md.
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::Instant;

use anyhow::Result;
use serde::Serialize;
use serde_json::{Map, Value, json};

use crate::catalog::{Catalog, norm};
use crate::encoder::Encoder;
use crate::fuzz::{partial_ratio, ratio};

/// Presets: name -> (Hugging Face id, prefix, thresholds). Thresholds are calibrated with --eval; see
/// docs/evaluation.md. Any other BERT sentence-transformers model can be given with --model and --prefix.
pub const PRESETS: [(&str, &str, &str, Thresholds); 2] = [
    (
        "e5-small",
        "intfloat/multilingual-e5-small",
        "query: ",
        Thresholds {
            sure: 0.91,
            margin: 0.0,
            unsure: 0.86,
        },
    ),
    (
        "kb-sbert",
        "KBLab/sentence-bert-swedish-cased",
        "",
        Thresholds {
            sure: 0.87,
            margin: 0.0,
            unsure: 0.60,
        },
    ),
];
pub const SLOT_SURE: f64 = 85.0; // fuzzy score for a slot value that is clearly in the text
pub const SLOT_WEAK: f64 = 55.0; // required slots: weaker hit accepted when it leads the runner-up value ...
pub const SLOT_LEAD: f64 = 12.0; // ... by at least this much

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Thresholds {
    pub sure: f64,
    pub margin: f64,
    pub unsure: f64,
}

impl Thresholds {
    pub fn decide(&self, score: f64, margin: f64) -> &'static str {
        if score >= self.sure && margin >= self.margin {
            "sure"
        } else if score >= self.unsure {
            "unsure"
        } else {
            "none"
        }
    }
}

pub struct Matcher {
    pub catalog: Catalog,
    pub encoder: Arc<dyn Encoder>,
    pub thresholds: Thresholds,
    pub emb: Vec<Vec<f32>>,
    /// intent -> row indices, in the order intents first appear.
    by_intent: Vec<(String, Vec<usize>)>,
}

fn round(x: f64, digits: i32) -> f64 {
    let f = 10f64.powi(digits);
    (x * f).round() / f
}

fn dot(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

/// The catalog embeddings, from the cache if this model has embedded these files before.
fn embeddings(catalog: &Catalog, encoder: &dyn Encoder, cache_dir: Option<&Path>) -> Result<Vec<Vec<f32>>> {
    let cache: Option<PathBuf> =
        cache_dir.map(|d| d.join(format!("{}-{}.f32", encoder.name().replace('/', "--"), catalog.sha)));
    let n = catalog.rows.len();
    if n == 0 {
        return Ok(vec![]);
    }
    if let Some(path) = &cache
        && let Ok(bytes) = std::fs::read(path)
        && n > 0
        && !bytes.is_empty()
        && bytes.len() % (4 * n) == 0
    {
        let floats: Vec<f32> = bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| f32::from_le_bytes(*b))
            .collect();
        return Ok(floats.chunks(floats.len() / n).map(<[f32]>::to_vec).collect());
    }
    let texts: Vec<String> = catalog.rows.iter().map(|r| norm(&r.text)).collect();
    let emb = encoder.encode(&texts)?;
    // Without a writable cache the service still works; it only embeds the catalog again at the next start.
    if let Some(path) = &cache {
        let bytes: Vec<u8> = emb.iter().flatten().flat_map(|f| f.to_le_bytes()).collect();
        let tmp = path.with_extension("part");
        let written = std::fs::create_dir_all(path.parent().unwrap())
            .and_then(|_| std::fs::write(&tmp, bytes))
            .and_then(|_| std::fs::rename(&tmp, path));
        if let Err(e) = written {
            eprintln!("warning: cannot write the embedding cache {}: {e}", path.display());
        }
    }
    Ok(emb)
}

impl Matcher {
    pub fn new(
        catalog: Catalog,
        encoder: Arc<dyn Encoder>,
        thresholds: Thresholds,
        cache_dir: Option<&Path>,
    ) -> Result<Self> {
        let emb = embeddings(&catalog, encoder.as_ref(), cache_dir)?;
        let mut by_intent: Vec<(String, Vec<usize>)> = vec![];
        for (i, r) in catalog.rows.iter().enumerate() {
            match by_intent.iter_mut().find(|(name, _)| *name == r.intent) {
                Some((_, idx)) => idx.push(i),
                None => by_intent.push((r.intent.clone(), vec![i])),
            }
        }
        Ok(Self {
            catalog,
            encoder,
            thresholds,
            emb,
            by_intent,
        })
    }

    /// Slot values visible in the raw text, and the names of those found with a clear hit.
    ///
    /// A clear hit is fuzzy >= SLOT_SURE. For required slots (names, rooms) a weaker hit that clearly leads the
    /// runner-up value is also used, but it does not count as clear. Optional slots (a day) need a clear hit, so
    /// they are not added by chance.
    pub fn slots_in(&self, text: &str, intent: &str) -> (Map<String, Value>, BTreeSet<String>) {
        let (mut found, mut clear, t) = (Map::new(), BTreeSet::new(), norm(text));
        let empty = BTreeSet::new();
        let required = self.catalog.required.get(intent).unwrap_or(&empty);
        for name in self.catalog.intent_slots.get(intent).unwrap_or(&empty) {
            let mut per: Vec<(Value, f64)> = vec![];
            for (surface, value) in self.catalog.surface.get(name).into_iter().flatten() {
                let s = partial_ratio(surface, &t);
                match per.iter_mut().find(|(v, _)| v == value) {
                    Some(entry) => entry.1 = entry.1.max(s),
                    None => per.push((value.clone(), s)),
                }
            }
            per.sort_by(|a, b| b.1.total_cmp(&a.1)); // stable: ties keep first-seen order
            let Some((v1, s1)) = per.first().cloned() else {
                continue;
            };
            let s2 = per.get(1).map_or(0.0, |p| p.1);
            if s1 >= SLOT_SURE || (required.contains(name) && s1 >= SLOT_WEAK && s1 - s2 >= SLOT_LEAD) {
                found.insert(name.clone(), v1);
            }
            if s1 >= SLOT_SURE {
                clear.insert(name.clone());
            }
        }
        (found, clear)
    }

    pub fn match_text(&self, text: &str) -> Result<Value> {
        let t0 = Instant::now();
        let free = self.match_wildcard(text);
        let rows = &self.catalog.rows;
        if rows.is_empty() {
            return Ok(free.unwrap_or_else(|| {
                json!({
                    "intent": "", "slots": {}, "canonical": "", "score": 0.0, "margin": 0.0,
                    "decision": "none", "slot_unsure": false, "alternatives": [], "ms": 0.0,
                })
            }));
        }
        let q = self.encoder.encode(&[norm(text)])?.remove(0);
        let sims: Vec<f32> = self.emb.iter().map(|e| dot(e, &q)).collect();
        // Best sentence per intent, then intents by that score (stable).
        let mut ranked: Vec<(&str, f64, usize)> = self
            .by_intent
            .iter()
            .map(|(intent, idx)| {
                let j = idx
                    .iter()
                    .copied()
                    .fold(idx[0], |b, i| if sims[i] > sims[b] { i } else { b });
                (intent.as_str(), sims[j] as f64, j)
            })
            .collect();
        ranked.sort_by(|a, b| b.1.total_cmp(&a.1));
        let (intent, score, idx) = ranked[0];
        let margin = if ranked.len() > 1 { score - ranked[1].1 } else { score };

        let (found, clear) = self.slots_in(text, intent);
        let mut slots = rows[idx].slots.clone();
        slots.extend(found);
        // A required slot value (a name, a room) that is not clearly in the text is a guess: never "sure".
        let slot_unsure = self
            .catalog
            .required
            .get(intent)
            .is_some_and(|r| r.iter().any(|n| !clear.contains(n)));
        let canonical = (0..rows.len())
            .filter(|&i| rows[i].intent == intent && rows[i].slots == slots)
            .fold(None, |best: Option<usize>, i| match best {
                Some(b) if sims[i] <= sims[b] => Some(b),
                _ => Some(i),
            })
            .unwrap_or(idx);

        let mut decision = self.thresholds.decide(score, margin);
        if slot_unsure && decision == "sure" {
            decision = "unsure";
        }
        let alternatives: Vec<Value> = ranked[1..ranked.len().min(4)]
            .iter()
            .map(|&(it, s, i)| json!({"intent": it, "score": round(s, 3), "text": rows[i].text}))
            .collect();
        let fixed = json!({
            "intent": intent, "slots": slots, "canonical": rows[canonical].text,
            "score": round(score, 3), "margin": round(margin, 3),
            "decision": decision, "slot_unsure": slot_unsure,
            "alternatives": alternatives,
            "ms": round(t0.elapsed().as_secs_f64() * 1000.0, 1),
        });
        // An exact fixed sentence wins. Otherwise a bounded free-text reading may be more precise than
        // an embedding match, which cannot extract an unseen slot value.
        if norm(&rows[canonical].text) == norm(text) && fixed["decision"] == "sure" {
            return Ok(fixed);
        }
        if let Some(free) = free
            && (free["decision"] == "sure" || fixed["decision"] == "none")
        {
            return Ok(free);
        }
        Ok(fixed)
    }

    /// Find a single free-text slot between two fixed parts of a template. The product is copied from the
    /// transcription, never invented by the embedding model. This deliberately does not support a slot at an
    /// unbounded edge or multiple free slots, where the boundaries cannot be determined safely.
    fn match_wildcard(&self, text: &str) -> Option<Value> {
        let normalized = norm(text);
        let words: Vec<&str> = normalized.split_whitespace().collect();
        if words.len() < 3 {
            return None;
        }
        let mut best: Option<(f64, &crate::catalog::WildcardRow, String)> = None;
        for row in &self.catalog.wildcard_rows {
            for start in 1..words.len() - 1 {
                for end in start + 1..words.len() {
                    if end - start > 8 {
                        break;
                    }
                    let before = words[..start].join(" ");
                    let after = words[end..].join(" ");
                    let score = ratio(&row.before, &before).min(ratio(&row.after, &after));
                    if score < 70.0 || best.as_ref().is_some_and(|(current, _, _)| score <= *current) {
                        continue;
                    }
                    best = Some((score, row, words[start..end].join(" ")));
                }
            }
        }
        let (score, row, product) = best?;
        let mut slots = row.slots.clone();
        slots.insert(row.slot.clone(), Value::String(product));
        let sure = score >= 80.0;
        Some(json!({
            "intent": row.intent, "slots": slots,
            "canonical": format!("{} {{{}}} {}", row.before, row.slot, row.after),
            "score": round(score / 100.0, 3), "margin": 0.0,
            "decision": if sure { "sure" } else { "unsure" },
            "slot_unsure": !sure, "alternatives": [], "ms": 0.0,
        }))
    }
}

/// The matcher in use. When the sentence files change, a new matcher replaces it as a whole; a request keeps the
/// one it started with.
pub struct Current(RwLock<Arc<Matcher>>);

impl Current {
    pub fn new(matcher: Matcher) -> Self {
        Self(RwLock::new(Arc::new(matcher)))
    }

    pub fn get(&self) -> Arc<Matcher> {
        self.0.read().unwrap().clone()
    }

    /// Load the sentence files again if their content changed, with the same model and thresholds. On an error
    /// (a file being saved, a typo) the current matcher stays. Ok(true) if it was replaced.
    pub fn reload(&self, paths: &[PathBuf], cache_dir: Option<&Path>) -> Result<bool> {
        let old = self.get();
        if Catalog::sha_of(paths)? == old.catalog.sha {
            return Ok(false);
        }
        let catalog = Catalog::load(paths)?;
        let new = Matcher::new(catalog, old.encoder.clone(), old.thresholds, cache_dir)?;
        *self.0.write().unwrap() = Arc::new(new);
        Ok(true)
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::catalog::tests::example;

    /// Character trigrams hashed into 512 dimensions: similar spelling gives similar vectors.
    pub struct TrigramEncoder;

    impl Encoder for TrigramEncoder {
        fn name(&self) -> &str {
            "fake/trigram"
        }

        fn encode(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
            Ok(texts
                .iter()
                .map(|t| {
                    let mut v = vec![0f32; 512];
                    let t = format!("  {t} ");
                    let bytes = t.as_bytes();
                    let chars: Vec<(usize, char)> = t.char_indices().collect();
                    for w in chars.windows(3) {
                        let end = w[2].0 + w[2].1.len_utf8();
                        v[(crc32fast::hash(&bytes[w[0].0..end]) % 512) as usize] += 1.0;
                    }
                    let n = v.iter().map(|x| x * x).sum::<f32>().sqrt().max(1e-9);
                    v.iter().map(|x| x / n).collect()
                })
                .collect())
        }
    }

    pub fn matcher_with(sure: f64, unsure: f64) -> Matcher {
        Matcher::new(
            example(),
            Arc::new(TrigramEncoder),
            Thresholds {
                sure,
                margin: 0.0,
                unsure,
            },
            None,
        )
        .unwrap()
    }

    pub fn matcher() -> Matcher {
        matcher_with(0.95, 0.5)
    }

    fn shopping_matcher() -> Matcher {
        let doc = json!({
            "language": "es",
            "lists": {"producto": {"wildcard": true}},
            "intents": {"CompraPrueba": {"data": [{
                "sentences": ["(añade|añadir) {producto} a (la compra|la lista de la compra)"]
            }]}}
        });
        Matcher::new(
            Catalog::from_doc(&doc).unwrap(),
            Arc::new(TrigramEncoder),
            Thresholds {
                sure: 0.95,
                margin: 0.05,
                unsure: 0.5,
            },
            None,
        )
        .unwrap()
    }

    #[test]
    fn wildcard_copies_free_product() {
        let matcher = shopping_matcher();
        let exact = matcher.match_text("añadir leche a la compra").unwrap();
        assert_eq!(exact["intent"], "CompraPrueba");
        assert_eq!(exact["slots"]["producto"], "leche");
        assert_eq!(exact["decision"], "sure");
        let fuzzy = matcher.match_text("a añadir papaderas a compra").unwrap();
        assert_eq!(fuzzy["slots"]["producto"], "papaderas");
        assert_eq!(fuzzy["decision"], "sure");
        assert_eq!(matcher.match_text("enciende la luz").unwrap()["decision"], "none");
    }

    #[test]
    fn exact_sentence_is_sure() {
        let m = matcher().match_text("vad kostar elen just nu").unwrap();
        assert_eq!(
            (m["intent"].as_str(), m["decision"].as_str()),
            (Some("ElprisNu"), Some("sure"))
        );
    }

    #[test]
    fn slot_from_text_wins_and_canonical_has_it() {
        let m = matcher().match_text("hur mycket drar elementet i gästrummet").unwrap();
        assert_eq!(m["slots"], json!({"rum": "gastrum"}));
        assert!(m["canonical"].as_str().unwrap().contains("gästrummet"));
        assert_eq!(m["slot_unsure"], false);
    }

    #[test]
    fn optional_slot_needs_a_clear_hit() {
        let m = matcher();
        let r = m.match_text("när är elen billigast").unwrap();
        assert_eq!(r["slots"]["extrem"], "min");
        assert!(
            !m.slots_in("när är elen billigast", "ElprisExtrem")
                .0
                .contains_key("dag")
        );
    }

    #[test]
    fn guessed_required_slot_is_never_sure() {
        let m = matcher_with(0.0, 0.0).match_text("går elementet i köket").unwrap();
        assert_eq!(m["intent"], "Element");
        assert_eq!(m["slot_unsure"], true);
        assert_eq!(m["decision"], "unsure");
    }

    #[test]
    fn unrelated_text_is_none() {
        assert_eq!(matcher().match_text("xq zv wk").unwrap()["decision"], "none");
    }

    #[test]
    fn thresholds() {
        let t = Thresholds {
            sure: 0.9,
            margin: 0.05,
            unsure: 0.8,
        };
        assert_eq!(t.decide(0.95, 0.10), "sure");
        assert_eq!(t.decide(0.95, 0.01), "unsure");
        assert_eq!(t.decide(0.85, 0.10), "unsure");
        assert_eq!(t.decide(0.70, 0.10), "none");
    }

    #[test]
    fn cache() {
        let dir = std::env::temp_dir().join(format!("him-cache-{}", std::process::id()));
        let th = Thresholds {
            sure: 0.9,
            margin: 0.0,
            unsure: 0.5,
        };
        let a = Matcher::new(example(), Arc::new(TrigramEncoder), th, Some(&dir)).unwrap();
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        let b = Matcher::new(example(), Arc::new(TrigramEncoder), th, Some(&dir)).unwrap();
        assert_eq!(a.emb, b.emb);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn reload_when_the_files_change() {
        let dir = std::env::temp_dir().join(format!("him-reload-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.yaml");
        let write = |intent: &str| {
            let yaml =
                format!("language: sv\nintents:\n  {intent}:\n    data:\n      - sentences: [\"tänd lampan\"]\n");
            std::fs::write(&file, yaml).unwrap();
        };
        write("Lampa");
        let paths = [dir.clone()];
        let th = Thresholds {
            sure: 0.9,
            margin: 0.0,
            unsure: 0.5,
        };
        let m = Matcher::new(Catalog::load(&paths).unwrap(), Arc::new(TrigramEncoder), th, None).unwrap();
        let current = Current::new(m);
        assert!(!current.reload(&paths, None).unwrap(), "unchanged files");

        write("Ljus");
        assert!(current.reload(&paths, None).unwrap());
        assert_eq!(current.get().match_text("tänd lampan").unwrap()["intent"], "Ljus");

        std::fs::write(&file, "intents: [").unwrap();
        assert!(current.reload(&paths, None).is_err());
        assert_eq!(
            current.get().match_text("tänd lampan").unwrap()["intent"],
            "Ljus",
            "the old one stays"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
}
