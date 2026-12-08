//! Home Assistant sentence templates: parsing and expansion, ported from hassil 3.13 (`parser.py`,
//! `parse_expression.py`, `sample.py`), https://github.com/OHF-Voice/hassil, licensed under the Apache License 2.0
//! (licenses/hassil-Apache-2.0.txt). Changes: rewritten in Rust, expansion records slot values and the order
//! hassil's recogniser would try them, number ranges give digits only.
//!
//! The parser follows hassil chunk by chunk, so the same template gives the same sentences in the same order,
//! with the same whitespace. Expansion also records the slot values each sentence was built from; the catalog
//! uses them instead of running hassil's recogniser on every sentence.
use std::collections::HashMap;

use anyhow::{Result, anyhow, bail};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq)]
pub enum Expr {
    /// Literal text, escapes removed, whitespace kept (hassil's `original_text`).
    Text(String),
    Seq(Vec<Expr>),
    Alt(Vec<Expr>),
    Perm(Vec<Expr>),
    /// `{list}`, `{list:slot}`, `{list:@slot}` or `{@list}` (a capture adds no slot value).
    List {
        list: String,
        slot: String,
        capture: bool,
    },
    /// `<rule>`
    Rule(String),
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    Word,
    Group,
    Opt,
    List,
    Rule,
    Alt,
    Perm,
}

const ESCAPE: char = '\\';

fn kind_of(c: char) -> Kind {
    match c {
        '(' => Kind::Group,
        '[' => Kind::Opt,
        '{' => Kind::List,
        '<' => Kind::Rule,
        '|' => Kind::Alt,
        ';' => Kind::Perm,
        _ => Kind::Word,
    }
}

fn find_end_delimiter(text: &[char], start: usize, open: char, close: char) -> Option<usize> {
    let (mut depth, mut escaped) = (1i32, false);
    for (i, &c) in text[start..].iter().enumerate() {
        if escaped {
            escaped = false;
            continue;
        }
        if c == ESCAPE {
            escaped = true;
            continue;
        }
        if c == close {
            depth -= 1;
            if depth == 0 {
                return Some(start + i + 1);
            }
        }
        if c == open {
            depth += 1;
        }
    }
    None
}

/// A word runs to the next delimiter, or past its trailing spaces to the start of the next word.
fn find_end_word(text: &[char]) -> usize {
    let (mut escaped, mut separator) = (false, false);
    for (i, &c) in text.iter().enumerate() {
        if escaped {
            escaped = false;
            continue;
        }
        if c == ESCAPE {
            escaped = true;
            continue;
        }
        if i > 0 && c == ' ' {
            separator = true;
            continue;
        }
        if separator {
            return i;
        }
        if "|;([{<)]}>".contains(c) {
            return i;
        }
    }
    text.len()
}

/// The next chunk at the start of `text`: its kind and end index.
fn next_chunk(text: &[char]) -> Result<Option<(Kind, usize)>> {
    let Some(&first) = text.first() else {
        return Ok(None);
    };
    let kind = kind_of(first);
    let end = match kind {
        Kind::Word => find_end_word(text),
        Kind::Alt | Kind::Perm => 1,
        _ => {
            let close = match kind {
                Kind::Group => ')',
                Kind::Opt => ']',
                Kind::List => '}',
                _ => '>',
            };
            find_end_delimiter(text, 1, first, close)
                .ok_or_else(|| anyhow!("no closing '{close}' in: {}", text.iter().collect::<String>()))?
        }
    };
    Ok(Some((kind, end)))
}

fn remove_escapes(text: &[char]) -> String {
    let mut out = String::with_capacity(text.len());
    let mut it = text.iter().peekable();
    while let Some(&c) = it.next() {
        if c == ESCAPE && it.peek().is_some_and(|&&n| n != '\n') {
            out.push(*it.next().unwrap());
        } else {
            out.push(c);
        }
    }
    out
}

fn inner(text: &[char]) -> Result<&[char]> {
    if text.len() <= 2 {
        bail!("empty delimiters: {}", text.iter().collect::<String>());
    }
    Ok(&text[1..text.len() - 1])
}

fn parse_group(chunk: &[char]) -> Result<Expr> {
    let mut grp = Expr::Seq(vec![]);
    let mut rest = inner(chunk)?;
    while let Some((kind, end)) = next_chunk(rest)? {
        if end == 0 {
            bail!("cannot parse: {}", chunk.iter().collect::<String>());
        }
        match kind {
            Kind::Alt => {
                grp = match grp {
                    Expr::Alt(items) => Expr::Alt(items),
                    other => Expr::Alt(vec![other]),
                };
                if let Expr::Alt(items) = &mut grp {
                    items.push(Expr::Seq(vec![]));
                }
            }
            Kind::Perm => {
                grp = match grp {
                    Expr::Perm(items) => Expr::Perm(items),
                    other => Expr::Perm(vec![other]),
                };
                if let Expr::Perm(items) = &mut grp {
                    items.push(Expr::Seq(vec![]));
                }
            }
            _ => {
                let item = parse_chunk(kind, &rest[..end])?;
                match &mut grp {
                    Expr::Alt(items) | Expr::Perm(items) => match items.last_mut() {
                        Some(Expr::Seq(seq)) => seq.push(item),
                        _ => bail!("cannot parse: {}", chunk.iter().collect::<String>()),
                    },
                    Expr::Seq(items) => items.push(item),
                    _ => unreachable!(),
                }
            }
        }
        rest = &rest[end..];
    }
    if let Expr::Perm(items) = &mut grp {
        // Permutation items are joined with spaces.
        for item in items {
            let Expr::Seq(seq) = item else {
                bail!("cannot parse: {}", chunk.iter().collect::<String>())
            };
            seq.insert(0, Expr::Text(" ".into()));
            seq.push(Expr::Text(" ".into()));
        }
    }
    Ok(grp)
}

fn parse_chunk(kind: Kind, text: &[char]) -> Result<Expr> {
    Ok(match kind {
        Kind::Word => Expr::Text(remove_escapes(text)),
        Kind::Group => parse_group(text)?,
        Kind::Opt => {
            let mut items = match parse_group(text)? {
                Expr::Alt(items) => items,
                other => vec![other],
            };
            items.push(Expr::Text(String::new()));
            Expr::Alt(items)
        }
        Kind::List => {
            let name: Vec<char> = remove_escapes(text).chars().collect();
            let name: String = inner(&name)?.iter().collect();
            if let Some((list, slot)) = name.split_once(':') {
                match slot.strip_prefix('@') {
                    Some(slot) => Expr::List {
                        list: list.into(),
                        slot: slot.into(),
                        capture: true,
                    },
                    None => Expr::List {
                        list: list.into(),
                        slot: slot.into(),
                        capture: false,
                    },
                }
            } else if let Some(list) = name.strip_prefix('@') {
                Expr::List {
                    list: list.into(),
                    slot: list.into(),
                    capture: true,
                }
            } else {
                Expr::List {
                    list: name.clone(),
                    slot: name,
                    capture: false,
                }
            }
        }
        Kind::Rule => {
            let name: Vec<char> = remove_escapes(text).chars().collect();
            Expr::Rule(inner(&name)?.iter().collect())
        }
        Kind::Alt | Kind::Perm => unreachable!(),
    })
}

/// Parse one sentence template, as hassil's `parse_sentence`.
pub fn parse_sentence(text: &str) -> Result<Expr> {
    let wrapped: Vec<char> = format!("({})", text.trim()).chars().collect();
    match next_chunk(&wrapped)? {
        Some((Kind::Group, end)) if end == wrapped.len() => {}
        _ => bail!("not a valid template: {text}"),
    }
    let grp = parse_group(&wrapped).map_err(|e| anyhow!("{e} (template: {text})"))?;
    // Unpack a redundant group.
    if let Expr::Seq(items) | Expr::Alt(items) | Expr::Perm(items) = &grp
        && items.len() == 1
        && matches!(items[0], Expr::Seq(_) | Expr::Alt(_) | Expr::Perm(_))
    {
        return Ok(items[0].clone());
    }
    Ok(grp)
}

/// True if the text has template syntax (hassil's `is_template`).
pub fn is_template(text: &str) -> bool {
    text.lines()
        .next()
        .unwrap_or("")
        .contains(['(', ')', '{', '}', '<', '>', '[', ']', '|', '@'])
}

impl Expr {
    /// Names of the lists referenced, through rules but not through list values (hassil's `list_names`).
    pub fn list_names(&self, rules: &HashMap<String, Expr>, depth: usize, out: &mut Vec<String>) {
        if depth > MAX_DEPTH {
            return;
        }
        match self {
            Expr::List { list, .. } => out.push(list.clone()),
            Expr::Seq(items) | Expr::Alt(items) | Expr::Perm(items) => {
                items.iter().for_each(|i| i.list_names(rules, depth + 1, out))
            }
            Expr::Rule(name) => {
                if let Some(body) = rules.get(name) {
                    body.list_names(rules, depth + 1, out)
                }
            }
            Expr::Text(_) => {}
        }
    }
}

#[derive(Debug, Clone)]
pub struct TextValue {
    pub text_in: Expr,
    /// `None`: the value is the text that was said (hassil uses the matched text).
    pub value_out: Option<Value>,
}

#[derive(Debug, Clone)]
pub enum SlotList {
    Text(Vec<TextValue>),
    /// Numbers as digits. hassil also spells them out in words, which needs number rules per language; that is
    /// not ported.
    Range {
        start: i64,
        stop: i64,
        step: i64,
        multiplier: Option<f64>,
    },
    Wildcard,
}

/// A slot value and the text it was expressed with.
#[derive(Debug, Clone, PartialEq)]
pub struct Entity {
    pub name: String,
    pub value: Value,
    pub text: String,
}

/// One expanded sentence: its text, the slot values it was built from, and the order in which hassil's
/// recogniser would try the choices that produced it (lower is tried first).
#[derive(Debug, Clone)]
pub struct Sample {
    pub text: String,
    pub entities: Vec<Entity>,
    pub key: Vec<u32>,
}

const MAX_DEPTH: usize = 64;

pub struct Expander<'a> {
    pub lists: &'a HashMap<String, SlotList>,
    pub rules: &'a HashMap<String, Expr>,
}

/// hassil's `normalize_whitespace`: every run of whitespace becomes one space.
pub fn normalize_whitespace(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_space = false;
    for c in text.chars() {
        if c.is_whitespace() {
            if !in_space {
                out.push(' ');
            }
            in_space = true;
        } else {
            out.push(c);
            in_space = false;
        }
    }
    out
}

fn product(lists: &[Vec<Sample>]) -> Vec<Sample> {
    let mut acc = vec![Sample {
        text: String::new(),
        entities: vec![],
        key: vec![],
    }];
    for list in lists {
        let mut next = Vec::with_capacity(acc.len() * list.len());
        for a in &acc {
            for b in list {
                let mut s = a.clone();
                s.text.push_str(&b.text);
                s.entities.extend(b.entities.iter().cloned());
                s.key.extend(&b.key);
                next.push(s);
            }
        }
        acc = next;
    }
    acc
}

/// Index permutations of 0..n in lexicographic order, as `itertools.permutations`.
fn permutations(n: usize) -> Vec<Vec<usize>> {
    if n == 0 {
        return vec![vec![]];
    }
    let mut out = vec![];
    for first in 0..n {
        for rest in permutations(n - 1) {
            let mut p = vec![first];
            p.extend(rest.into_iter().map(|i| if i >= first { i + 1 } else { i }));
            out.push(p);
        }
    }
    out
}

/// The order hassil's recogniser tries a list's values in: plain-text values first (from its index, shortest
/// first), then templates and values that do not case-fold to the same length, in list order.
fn recognition_ranks(values: &[TextValue]) -> Vec<u32> {
    let indexed = |v: &TextValue| match &v.text_in {
        Expr::Text(t) if !t.trim().is_empty() => {
            let t = t.trim_start();
            t.chars()
                .all(|c| c != 'ß' && c.to_lowercase().count() == 1)
                .then(|| t.chars().count())
        }
        _ => None,
    };
    let mut order: Vec<(usize, usize, usize)> = values
        .iter()
        .enumerate()
        .map(|(i, v)| match indexed(v) {
            Some(len) => (0, len, i),
            None => (1, 0, i),
        })
        .collect();
    order.sort();
    let mut ranks = vec![0; values.len()];
    for (rank, &(_, _, i)) in order.iter().enumerate() {
        ranks[i] = rank as u32;
    }
    ranks
}

fn prefixed(choice: usize, mut samples: Vec<Sample>) -> Vec<Sample> {
    for s in &mut samples {
        s.key.insert(0, choice as u32);
    }
    samples
}

impl Expander<'_> {
    /// Every text the expression can express, in hassil's order, with the slot values used.
    pub fn sample(&self, expr: &Expr, depth: usize) -> Result<Vec<Sample>> {
        if depth > MAX_DEPTH {
            bail!("templates nested too deep (a rule that refers to itself?)");
        }
        Ok(match expr {
            Expr::Text(t) => vec![Sample {
                text: t.clone(),
                entities: vec![],
                key: vec![],
            }],
            Expr::Alt(items) => {
                let mut out = vec![];
                for (i, item) in items.iter().enumerate() {
                    out.extend(prefixed(i, self.sample(item, depth + 1)?));
                }
                out
            }
            Expr::Seq(items) => {
                let lists = items
                    .iter()
                    .map(|i| self.sample(i, depth + 1))
                    .collect::<Result<Vec<_>>>()?;
                let mut out = product(&lists);
                out.iter_mut().for_each(|s| s.text = normalize_whitespace(&s.text));
                out
            }
            Expr::Perm(items) => {
                let lists = items
                    .iter()
                    .map(|i| self.sample(i, depth + 1))
                    .collect::<Result<Vec<_>>>()?;
                let mut out = vec![];
                for (n, p) in permutations(lists.len()).into_iter().enumerate() {
                    let ordered: Vec<Vec<Sample>> = p.iter().map(|&i| lists[i].clone()).collect();
                    let mut samples = prefixed(n, product(&ordered));
                    samples
                        .iter_mut()
                        .for_each(|s| s.text = normalize_whitespace(&s.text).trim().to_string());
                    out.extend(samples);
                }
                out
            }
            Expr::Rule(name) => {
                let body = self
                    .rules
                    .get(name)
                    .ok_or_else(|| anyhow!("missing expansion rule <{name}>"))?;
                self.sample(body, depth + 1)?
            }
            Expr::List { list, slot, capture } => {
                let values = self
                    .lists
                    .get(list)
                    .ok_or_else(|| anyhow!("missing slot list {{{list}}}"))?;
                let entity = |value: Value, text: &str| Entity {
                    name: slot.clone(),
                    value,
                    text: text.into(),
                };
                match values {
                    SlotList::Text(values) => {
                        let ranks = recognition_ranks(values);
                        let mut out = vec![];
                        for (v, &rank) in values.iter().zip(&ranks) {
                            for mut s in prefixed(rank as usize, self.sample(&v.text_in, depth + 1)?) {
                                if !capture {
                                    let said = s.text.trim().to_string();
                                    let value = v.value_out.clone().unwrap_or_else(|| Value::String(said.clone()));
                                    s.entities.push(entity(value, &said));
                                }
                                out.push(s);
                            }
                        }
                        out
                    }
                    SlotList::Range {
                        start,
                        stop,
                        step,
                        multiplier,
                    } => {
                        let mut out = vec![];
                        let mut n = *start;
                        while n <= *stop {
                            let value = match multiplier {
                                Some(m) => serde_json::json!(n as f64 * m),
                                None => serde_json::json!(n),
                            };
                            let text = n.to_string();
                            let entities = if *capture { vec![] } else { vec![entity(value, &text)] };
                            out.push(Sample {
                                text,
                                entities,
                                key: vec![],
                            });
                            n += step;
                        }
                        out
                    }
                    SlotList::Wildcard => vec![Sample {
                        text: format!("{{{list}}}"),
                        entities: vec![],
                        key: vec![],
                    }],
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(template: &str) -> Vec<String> {
        let (lists, rules) = (HashMap::new(), HashMap::new());
        let e = Expander {
            lists: &lists,
            rules: &rules,
        };
        e.sample(&parse_sentence(template).unwrap(), 0)
            .unwrap()
            .into_iter()
            .map(|s| s.text.trim().to_string())
            .collect()
    }

    #[test]
    fn alternatives_and_optionals() {
        assert_eq!(texts("(a|b) c [d]"), ["a c d", "a c", "b c d", "b c"]);
    }

    #[test]
    fn permutations_in_order() {
        assert_eq!(texts("(a;b c)"), ["a b c", "b c a"]);
    }

    #[test]
    fn escapes() {
        assert_eq!(texts(r"a \(b\)"), ["a (b)"]);
    }

    #[test]
    fn errors() {
        assert!(parse_sentence("(a").is_err());
        assert!(parse_sentence("a {}").is_err());
    }
}
