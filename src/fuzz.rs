//! `partial_ratio` as in rapidfuzz 3: the best Indel similarity (0–100) of the shorter string against every
//! alignment in the longer one. The slot thresholds are calibrated on rapidfuzz's exact scores, so this follows
//! its short-needle algorithm and its floating-point formula; tests/fixtures/partial_ratio.json checks it.
//!
//! rapidfuzz switches to a faster, approximate search when the shorter string is longer than 64 characters.
//! Here every needle gets the exact search; slot surface forms are far shorter than that.
use std::collections::{HashMap, HashSet};

/// Longest common subsequence of a needle (as bit masks per character) and a window.
fn lcs(masks: &HashMap<char, Vec<u64>>, len1: usize, window: &[char]) -> usize {
    let words = len1.div_ceil(64);
    if words == 1 {
        let mut s: u64 = !0;
        for c in window {
            let m = masks.get(c).map_or(0, |m| m[0]);
            let u = s & m;
            s = s.wrapping_add(u) | (s - u);
        }
        let mask = if len1 == 64 { !0 } else { (1u64 << len1) - 1 };
        return (!s & mask).count_ones() as usize;
    }
    // Multi-word bit-parallel LCS (Hyyrö), with carries between words.
    let mut s = vec![!0u64; words];
    for c in window {
        let m = masks.get(c);
        let mut carry = 0u64;
        for w in 0..words {
            let mw = m.map_or(0, |m| m[w]);
            let u = s[w] & mw;
            let (sum1, c1) = s[w].overflowing_add(u);
            let (sum2, c2) = sum1.overflowing_add(carry);
            carry = (c1 || c2) as u64;
            s[w] = sum2 | (s[w] - u);
        }
    }
    let mut total = 0;
    for (w, sw) in s.iter().enumerate() {
        let bits = (len1 - w * 64).min(64);
        let mask = if bits == 64 { !0 } else { (1u64 << bits) - 1 };
        total += (!sw & mask).count_ones() as usize;
    }
    total
}

fn similarity(masks: &HashMap<char, Vec<u64>>, len1: usize, window: &[char]) -> f64 {
    let lensum = len1 + window.len();
    if lensum == 0 {
        return 1.0;
    }
    let dist = lensum - 2 * lcs(masks, len1, window);
    1.0 - dist as f64 / lensum as f64
}

/// Assumes `s1.len() <= s2.len()`.
fn partial_impl(s1: &[char], s2: &[char]) -> f64 {
    let (len1, len2) = (s1.len(), s2.len());
    if len1 == 0 {
        return 0.0; // nothing to align (both empty is 100, handled by the caller)
    }
    let chars: HashSet<char> = s1.iter().copied().collect();
    let mut masks: HashMap<char, Vec<u64>> = HashMap::new();
    for (i, &c) in s1.iter().enumerate() {
        masks.entry(c).or_insert_with(|| vec![0; len1.div_ceil(64)])[i / 64] |= 1 << (i % 64);
    }
    let mut best = 0.0f64;
    let mut consider = |window: &[char]| -> bool {
        let r = similarity(&masks, len1, window);
        if r > best {
            best = r;
        }
        best == 1.0
    };
    for i in 1..len1 {
        if chars.contains(&s2[i - 1]) && consider(&s2[..i]) {
            return 100.0;
        }
    }
    for i in 0..len2 - len1 {
        if chars.contains(&s2[i + len1 - 1]) && consider(&s2[i..i + len1]) {
            return 100.0;
        }
    }
    for i in len2 - len1..len2 {
        if chars.contains(&s2[i]) && consider(&s2[i..]) {
            return 100.0;
        }
    }
    best * 100.0
}

pub fn partial_ratio(a: &str, b: &str) -> f64 {
    let (s1, s2): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    if s1.is_empty() && s2.is_empty() {
        return 100.0;
    }
    let (shorter, longer) = if s1.len() <= s2.len() { (&s1, &s2) } else { (&s2, &s1) };
    let mut score = partial_impl(shorter, longer);
    if score != 100.0 && s1.len() == s2.len() {
        score = score.max(partial_impl(longer, shorter));
    }
    score
}

/// Full-string Indel similarity. Unlike `partial_ratio`, extra words at a boundary are penalized.
pub fn ratio(a: &str, b: &str) -> f64 {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    if a.is_empty() && b.is_empty() {
        return 100.0;
    }
    let mut previous = vec![0usize; b.len() + 1];
    for &left in &a {
        let mut current = vec![0usize; b.len() + 1];
        for (j, &right) in b.iter().enumerate() {
            current[j + 1] = if left == right {
                previous[j] + 1
            } else {
                previous[j + 1].max(current[j])
            };
        }
        previous = current;
    }
    200.0 * previous[b.len()] as f64 / (a.len() + b.len()) as f64
}

#[cfg(test)]
mod tests {
    use super::partial_ratio;

    #[test]
    fn known_values() {
        assert_eq!(partial_ratio("this is a test", "this is a test!"), 100.0);
        assert_eq!(partial_ratio("", "abc"), 0.0);
        assert_eq!(partial_ratio("", ""), 100.0);
    }

    /// Scores from rapidfuzz itself (tools/parity/compare.py --fixture), compared exactly.
    #[test]
    fn same_as_rapidfuzz() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/partial_ratio.json");
        let cases: Vec<(String, String, f64)> = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        assert!(cases.len() > 1000);
        let wrong: Vec<_> = cases
            .iter()
            .filter(|(a, b, want)| partial_ratio(a, b) != *want)
            .take(5)
            .collect();
        assert!(wrong.is_empty(), "differs from rapidfuzz: {wrong:?}");
    }
}
