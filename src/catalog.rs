//! The catalog: every sentence that a set of Home Assistant custom sentence files can express.
//!
//! Each sentence is expanded from its template and labelled with its intent and slot values, so a nearest
//! neighbour gives both. The surface forms of each slot value ("gästrummet", "i morgon") are collected for the
//! lexical slot check.
//!
//! The labels follow what hassil's recogniser gives the Python catalog: a sentence gets the slot values of the
//! first reading (in the order hassil tries templates and list values) that expresses the same text, plus that
//! block's fixed `slots`. Blocks with `requires_context` never match without a context, so their sentences get no
//! slot values of their own.
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use unicode_normalization::UnicodeNormalization;

use crate::template::{Entity, Expander, Expr, SlotList, TextValue, is_template, parse_sentence};

/// Lower case, punctuation removed, single spaces. Used for matching and for the slot check.
pub fn norm(text: &str) -> String {
    let lower = text.to_lowercase();
    let kept: String = lower
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '_' || c.is_whitespace() || c == '-' {
                c
            } else {
                ' '
            }
        })
        .collect();
    kept.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Directories expand to the YAML files below them, in a stable order.
pub fn sentence_files(paths: &[PathBuf]) -> Result<Vec<PathBuf>> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
        for entry in std::fs::read_dir(dir).with_context(|| dir.display().to_string())? {
            let path = entry?.path();
            if path.is_dir() {
                walk(&path, out)?;
            } else if path.extension().is_some_and(|e| e == "yaml") {
                out.push(path);
            }
        }
        Ok(())
    }
    let mut out = vec![];
    for p in paths {
        if p.is_dir() {
            let mut found = vec![];
            walk(p, &mut found)?;
            found.sort();
            out.extend(found);
        } else {
            out.push(p.clone());
        }
    }
    if out.is_empty() {
        bail!(
            "no sentence files in {}",
            paths
                .iter()
                .map(|p| p.display().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    Ok(out)
}

/// Merge custom sentence files the way Home Assistant does: intents' data lists are concatenated.
pub fn merge(docs: Vec<Value>) -> Value {
    let (mut language, mut intents, mut lists, mut rules) = (Value::Null, Map::new(), Map::new(), Map::new());
    for d in docs {
        if language.is_null() {
            language = d.get("language").cloned().unwrap_or(Value::Null);
        }
        if let Some(Value::Object(m)) = d.get("intents") {
            for (name, intent) in m {
                let entry = intents
                    .entry(name.clone())
                    .or_insert_with(|| serde_json::json!({"data": []}));
                if let (Some(Value::Array(acc)), Some(Value::Array(data))) = (entry.get_mut("data"), intent.get("data"))
                {
                    acc.extend(data.iter().cloned());
                }
            }
        }
        for (key, acc) in [("lists", &mut lists), ("expansion_rules", &mut rules)] {
            if let Some(Value::Object(m)) = d.get(key) {
                acc.extend(m.clone());
            }
        }
    }
    serde_json::json!({"language": language, "intents": intents, "lists": lists, "expansion_rules": rules})
}

#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub text: String,
    pub intent: String,
    pub slots: Map<String, Value>,
}

/// A template with one free-text slot. The fixed text on each side anchors extraction of the slot.
#[derive(Debug, Clone, PartialEq)]
pub struct WildcardRow {
    pub before: String,
    pub after: String,
    pub slot: String,
    pub intent: String,
    pub slots: Map<String, Value>,
}

pub struct Catalog {
    pub sha: String,
    pub files: Vec<String>,
    pub language: Option<String>,
    pub rows: Vec<Row>,
    pub wildcard_rows: Vec<WildcardRow>,
    /// slot -> (surface form, value), in first-seen order.
    pub surface: HashMap<String, Vec<(String, Value)>>,
    /// Slots an intent can have, and the slots every one of its sentences has (required).
    pub intent_slots: BTreeMap<String, BTreeSet<String>>,
    pub required: HashMap<String, BTreeSet<String>>,
}

/// hassil's `normalize_text` and `remove_punctuation` for plain (non-template) list values.
fn plain_value(text: &str) -> String {
    const PUNCT: &str = ".。,，?¿？؟!¡！;；:：’…—–―";
    let text: String = crate::template::normalize_whitespace(text)
        .nfc()
        .collect::<String>()
        .replace('’', "'");
    text.split(' ')
        .map(|w| {
            let w = w.trim_start_matches(|c| PUNCT.contains(c));
            let dots_inside = w.trim_end_matches('.').contains('.');
            w.trim_end_matches(|c: char| PUNCT.contains(c) && !(c == '.' && dots_inside))
        })
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn parse_list(name: &str, def: &Value) -> Result<SlotList> {
    if let Some(values) = def.get("values") {
        let values = values
            .as_array()
            .ok_or_else(|| anyhow!("list {name}: values must be a list"))?;
        let mut out = vec![];
        for v in values {
            out.push(match v {
                Value::String(s) if is_template(s) => TextValue {
                    text_in: parse_sentence(s)?,
                    value_out: None,
                },
                Value::String(s) => TextValue {
                    text_in: Expr::Text(plain_value(s)),
                    value_out: Some(v.clone()),
                },
                Value::Object(o) => {
                    let text_in = o
                        .get("in")
                        .and_then(Value::as_str)
                        .ok_or_else(|| anyhow!("list {name}: value without 'in'"))?;
                    TextValue {
                        text_in: if is_template(text_in) {
                            parse_sentence(text_in)?
                        } else {
                            Expr::Text(plain_value(text_in))
                        },
                        value_out: o.get("out").filter(|v| !v.is_null()).cloned(),
                    }
                }
                Value::Number(_) | Value::Bool(_) => {
                    let s = v.to_string();
                    TextValue {
                        text_in: Expr::Text(plain_value(&s)),
                        value_out: Some(v.clone()),
                    }
                }
                _ => bail!("list {name}: unsupported value {v}"),
            });
        }
        return Ok(SlotList::Text(out));
    }
    if let Some(r) = def.get("range") {
        if r.get("fractions").is_some_and(|f| !f.is_null()) {
            bail!("list {name}: range fractions are not supported");
        }
        let int = |k: &str, default: Option<i64>| -> Result<i64> {
            r.get(k)
                .and_then(Value::as_i64)
                .or(default)
                .ok_or_else(|| anyhow!("list {name}: range needs '{k}'"))
        };
        if r.get("words").and_then(Value::as_bool).unwrap_or(true) {
            eprintln!("warning: list {name}: numbers are expanded as digits only, not as words");
        }
        return Ok(SlotList::Range {
            start: int("from", None)?,
            stop: int("to", None)?,
            step: int("step", Some(1))?.max(1),
            multiplier: r.get("multiplier").and_then(Value::as_f64),
        });
    }
    if def.get("wildcard").and_then(Value::as_bool).unwrap_or(false) {
        return Ok(SlotList::Wildcard);
    }
    bail!("list {name}: unknown list type")
}

fn parse_rules(rules: Option<&Value>) -> Result<HashMap<String, Expr>> {
    let mut out = HashMap::new();
    if let Some(Value::Object(m)) = rules {
        for (name, body) in m {
            let body = body
                .as_str()
                .ok_or_else(|| anyhow!("expansion rule {name} must be a string"))?;
            out.insert(name.clone(), parse_sentence(body)?);
        }
    }
    Ok(out)
}

struct Sampled {
    text: String,
    intent: String,
    entities: Vec<Entity>,
    eligible: bool,
    /// Template number, then the choices within it: the order hassil's recogniser would find this reading.
    order: (usize, Vec<u32>),
}

/// The sentence files, their contents, and a short hash of all of it.
fn read_files(paths: &[PathBuf]) -> Result<(Vec<PathBuf>, Vec<Vec<u8>>, String)> {
    let files = sentence_files(paths)?;
    let mut contents = vec![];
    for f in &files {
        contents.push(std::fs::read(f).with_context(|| f.display().to_string())?);
    }
    let sha = Sha256::digest(contents.concat())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>()[..12]
        .to_string();
    Ok((files, contents, sha))
}

impl Catalog {
    pub fn load(paths: &[PathBuf]) -> Result<Self> {
        let (files, contents, sha) = read_files(paths)?;
        let mut docs = vec![];
        for (f, bytes) in files.iter().zip(&contents) {
            let doc: Value = serde_norway::from_slice::<Option<Value>>(bytes)
                .with_context(|| f.display().to_string())?
                .unwrap_or(Value::Object(Map::new()));
            docs.push(doc);
        }
        let mut catalog = Self::from_doc(&merge(docs))?;
        catalog.sha = sha;
        catalog.files = files.iter().map(|f| f.display().to_string()).collect();
        Ok(catalog)
    }

    /// The `sha` that `load` would give these paths now, without parsing them.
    pub fn sha_of(paths: &[PathBuf]) -> Result<String> {
        Ok(read_files(paths)?.2)
    }

    pub fn from_doc(doc: &Value) -> Result<Self> {
        const FREE_SENTINEL: &str = "haintentfreevalue";
        let language = doc.get("language").and_then(Value::as_str).map(str::to_string);
        let mut lists = HashMap::new();
        let mut wildcards = BTreeSet::new();
        if let Some(Value::Object(m)) = doc.get("lists") {
            for (name, def) in m {
                let list = parse_list(name, def)?;
                if matches!(list, SlotList::Wildcard) {
                    wildcards.insert(name.clone());
                }
                lists.insert(name.clone(), list);
            }
        }
        let rules = parse_rules(doc.get("expansion_rules"))?;

        let mut sampled: Vec<Sampled> = vec![];
        let mut wildcard_rows = Vec::new();
        let mut template_no = 0usize;
        if let Some(Value::Object(intents)) = doc.get("intents") {
            for (intent, def) in intents {
                for data in def.get("data").and_then(Value::as_array).into_iter().flatten() {
                    let mut local_rules = rules.clone();
                    local_rules.extend(parse_rules(data.get("expansion_rules"))?);
                    // A block's own lists can replace a top-level wildcard list.
                    let mut local_wildcards = wildcards.clone();
                    if let Some(Value::Object(m)) = data.get("lists") {
                        for (name, def) in m {
                            local_wildcards.remove(name);
                            if def.get("wildcard").and_then(Value::as_bool).unwrap_or(false) {
                                local_wildcards.insert(name.clone());
                            }
                        }
                    }
                    let eligible = data
                        .get("requires_context")
                        .is_none_or(|c| c.as_object().is_none_or(|m| m.is_empty()));
                    let fixed: Vec<Entity> = match data.get("slots") {
                        Some(Value::Object(m)) => m
                            .iter()
                            .map(|(k, v)| Entity {
                                name: k.clone(),
                                value: v.clone(),
                                text: String::new(),
                            })
                            .collect(),
                        _ => vec![],
                    };
                    let mut block_lists = lists.clone();
                    if let Some(Value::Object(m)) = data.get("lists") {
                        for (name, def) in m {
                            block_lists.insert(name.clone(), parse_list(name, def)?);
                        }
                    }
                    for sentence in data.get("sentences").and_then(Value::as_array).into_iter().flatten() {
                        template_no += 1;
                        let sentence = sentence
                            .as_str()
                            .ok_or_else(|| anyhow!("intent {intent}: sentence must be a string"))?;
                        let expr = parse_sentence(sentence)?;
                        let mut names = vec![];
                        expr.list_names(&local_rules, 0, &mut names);
                        let free: Vec<&String> = names.iter().filter(|n| local_wildcards.contains(*n)).collect();
                        if !free.is_empty() {
                            if !eligible {
                                continue;
                            }
                            // Only one free slot, bounded by fixed words on both sides, is unambiguous enough to
                            // extract. Expand the rest of the template normally with a temporary marker.
                            if free.len() != 1 {
                                continue;
                            }
                            let mut sentinel_lists = block_lists.clone();
                            sentinel_lists.insert(
                                free[0].to_string(),
                                SlotList::Text(vec![TextValue {
                                    text_in: Expr::Text(FREE_SENTINEL.into()),
                                    value_out: Some(Value::String(FREE_SENTINEL.into())),
                                }]),
                            );
                            let expander = Expander {
                                lists: &sentinel_lists,
                                rules: &local_rules,
                            };
                            for s in expander.sample(&expr, 0).with_context(|| format!("intent {intent}"))? {
                                let Some((before, after)) = s.text.split_once(FREE_SENTINEL) else {
                                    continue;
                                };
                                let (before, after) = (norm(before), norm(after));
                                if before.is_empty() || after.is_empty() || after.contains(FREE_SENTINEL) {
                                    continue;
                                }
                                let Some(slot) = s.entities.iter().find(|e| e.text == FREE_SENTINEL) else {
                                    continue;
                                };
                                let mut slots = Map::new();
                                for e in s.entities.iter().chain(&fixed) {
                                    if e.text != FREE_SENTINEL {
                                        slots.insert(e.name.clone(), e.value.clone());
                                    }
                                }
                                wildcard_rows.push(WildcardRow {
                                    before,
                                    after,
                                    slot: slot.name.clone(),
                                    intent: intent.clone(),
                                    slots,
                                });
                            }
                            continue;
                        }
                        let expander = Expander {
                            lists: &block_lists,
                            rules: &local_rules,
                        };
                        for s in expander.sample(&expr, 0).with_context(|| format!("intent {intent}"))? {
                            let mut entities = s.entities;
                            for f in &fixed {
                                if !entities.iter().any(|e| e.name == f.name) {
                                    entities.push(f.clone());
                                }
                            }
                            let order = (template_no, s.key);
                            sampled.push(Sampled {
                                text: s.text,
                                intent: intent.clone(),
                                entities,
                                eligible,
                                order,
                            });
                        }
                    }
                }
            }
        }

        // Label each sentence like hassil's recogniser: the first eligible reading that expresses the same text.
        let mut first: HashMap<String, usize> = HashMap::new();
        for (i, s) in sampled.iter().enumerate() {
            if s.eligible {
                let best = first.entry(norm(&s.text)).or_insert(i);
                if s.order < sampled[*best].order {
                    *best = i;
                }
            }
        }
        let mut rows = Vec::with_capacity(sampled.len());
        let mut surface: HashMap<String, Vec<(String, Value)>> = HashMap::new();
        for s in &sampled {
            let entities: &[Entity] = first.get(&norm(&s.text)).map_or(&[], |&i| &sampled[i].entities);
            let mut slots = Map::new();
            for e in entities {
                let forms = surface.entry(e.name.clone()).or_default();
                let key = norm(&e.text);
                match forms.iter_mut().find(|(k, _)| *k == key) {
                    Some(entry) => entry.1 = e.value.clone(),
                    None => forms.push((key, e.value.clone())),
                }
                slots.insert(e.name.clone(), e.value.clone());
            }
            rows.push(Row {
                text: s.text.trim().to_string(),
                intent: s.intent.clone(),
                slots,
            });
        }

        let mut intent_slots: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        let mut required: HashMap<String, BTreeSet<String>> = HashMap::new();
        for row in &rows {
            let names: BTreeSet<String> = row.slots.keys().cloned().collect();
            intent_slots
                .entry(row.intent.clone())
                .or_default()
                .extend(names.iter().cloned());
            let req = required.entry(row.intent.clone()).or_insert_with(|| names.clone());
            req.retain(|n| names.contains(n));
        }
        Ok(Self {
            sha: String::new(),
            files: vec![],
            language,
            rows,
            wildcard_rows,
            surface,
            intent_slots,
            required,
        })
    }

    /// The catalog as JSON, for comparing with the Python implementation (tools/parity).
    pub fn dump(&self) -> Value {
        let set = |s: &BTreeSet<String>| s.iter().cloned().collect::<Vec<_>>();
        serde_json::json!({
            "sha": self.sha,
            "language": self.language,
            "rows": self.rows.iter().map(|r| serde_json::json!({"text": r.text, "intent": r.intent, "slots": r.slots})).collect::<Vec<_>>(),
            "surface": self.surface.iter().map(|(k, v)| (k.clone(), v.iter().map(|(s, val)| serde_json::json!([s, val])).collect::<Vec<_>>())).collect::<BTreeMap<_, _>>(),
            "intent_slots": self.intent_slots.iter().map(|(k, v)| (k.clone(), set(v))).collect::<BTreeMap<_, _>>(),
            "required": self.required.iter().map(|(k, v)| (k.clone(), set(v))).collect::<BTreeMap<_, _>>(),
        })
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn example() -> Catalog {
        Catalog::load(&[PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/examples/sentences/sv"
        ))])
        .unwrap()
    }

    #[test]
    fn expands_and_labels() {
        let c = example();
        assert!(c.rows.len() > 500);
        assert_eq!(c.language.as_deref(), Some("sv"));
        let row = c.rows.iter().find(|r| r.intent == "Element").unwrap();
        assert!(["kontor", "gastrum"].contains(&row.slots["rum"].as_str().unwrap()));
    }

    #[test]
    fn required_and_optional_slots() {
        let c = example();
        assert_eq!(c.required["Element"], BTreeSet::from(["rum".to_string()]));
        assert_eq!(c.required["ElprisExtrem"], BTreeSet::from(["extrem".to_string()]));
        assert_eq!(
            c.intent_slots["ElprisExtrem"],
            BTreeSet::from(["dag".to_string(), "extrem".to_string()])
        );
    }

    #[test]
    fn merge_concatenates_intent_data() {
        let a = serde_json::json!({"language": "sv", "intents": {"X": {"data": [{"sentences": ["a"]}]}}});
        let b =
            serde_json::json!({"intents": {"X": {"data": [{"sentences": ["b"]}]}}, "lists": {"l": {"values": ["v"]}}});
        let m = merge(vec![a, b]);
        assert_eq!(m["intents"]["X"]["data"].as_array().unwrap().len(), 2);
        assert_eq!(m["language"], "sv");
        assert!(m["lists"].get("l").is_some());
    }

    #[test]
    fn directory_and_hash_are_stable() {
        let dir = std::env::temp_dir().join(format!("him-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = concat!(env!("CARGO_MANIFEST_DIR"), "/examples/sentences/sv/energi.yaml");
        std::fs::copy(src, dir.join("a.yaml")).unwrap();
        assert_eq!(Catalog::load(std::slice::from_ref(&dir)).unwrap().sha, example().sha);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn norm_text() {
        assert_eq!(norm("  Laddar bilen, just NU? "), "laddar bilen just nu");
    }

    #[test]
    fn wildcard_requires_two_anchors_and_no_context() {
        let doc = serde_json::json!({
            "lists": {"thing": {"wildcard": true}},
            "intents": {"Test": {"data": [
                {"sentences": ["add {thing} to test"]},
                {"sentences": ["add {thing}"]},
                {"sentences": ["put {thing} in test"], "requires_context": {"area": "kitchen"}}
            ]}}
        });
        let catalog = Catalog::from_doc(&doc).unwrap();
        assert_eq!(catalog.wildcard_rows.len(), 1);
        assert_eq!(catalog.wildcard_rows[0].before, "add");
        assert_eq!(catalog.wildcard_rows[0].after, "to test");
    }
}
