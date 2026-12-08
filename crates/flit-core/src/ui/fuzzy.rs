use std::ops::Range;

const HIT: i32 = 16;
const RUN: i32 = 24;
const WORD: i32 = 20;
const FIRST: i32 = 12;
const GAP: i32 = 1;
const LEAD: i32 = 1;
const MAX_LEN: usize = 1024;
const NONE: i32 = i32::MIN / 4;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Match {
    pub score: i32,
    pub ranges: Vec<Range<usize>>,
}

fn word_start(prev: Option<char>, c: char) -> bool {
    match prev {
        None => true,
        Some(p) => !p.is_alphanumeric() || (p.is_lowercase() && c.is_uppercase()) || (p.is_alphabetic() != c.is_alphabetic()),
    }
}

fn fold(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

#[derive(Default)]
struct Scratch {
    q: Vec<char>,
    chars: Vec<(usize, char)>,
    lower: Vec<char>,
    bonus: Vec<i32>,
    score: Vec<i32>,
    from: Vec<usize>,
    at: Vec<usize>,
}

thread_local! {
    static SCRATCH: std::cell::RefCell<Scratch> = std::cell::RefCell::new(Scratch::default());
}

pub fn fuzzy(query: &str, text: &str) -> Option<Match> {
    const KEPT_CELLS: usize = 1 << 15;
    SCRATCH.with(|s| match s.try_borrow_mut() {
        Ok(mut s) => {
            let found = fuzzy_in(&mut s, query, text);
            if s.score.capacity() > KEPT_CELLS {
                *s = Scratch::default();
            }
            found
        }
        Err(_) => fuzzy_in(&mut Scratch::default(), query, text),
    })
}

fn fuzzy_in(sc: &mut Scratch, query: &str, text: &str) -> Option<Match> {
    let Scratch { q, chars, lower, bonus, score, from, at } = sc;
    q.clear();
    q.extend(query.chars().filter(|c| !c.is_whitespace()).map(fold));
    if q.is_empty() {
        return Some(Match { score: 0, ranges: Vec::new() });
    }
    chars.clear();
    chars.extend(text.char_indices().take(MAX_LEN));
    let n = chars.len();
    if q.len() > n {
        return None;
    }
    lower.clear();
    lower.extend(chars.iter().map(|&(_, c)| fold(c)));
    bonus.clear();
    bonus.extend((0..n).map(|j| if word_start(j.checked_sub(1).map(|p| chars[p].1), chars[j].1) { WORD } else { 0 }));
    let m = q.len();
    score.clear();
    score.resize(m * n, NONE);
    from.clear();
    from.resize(m * n, usize::MAX);
    for (i, &qc) in q.iter().enumerate() {
        let (mut best, mut best_at) = (NONE, usize::MAX);
        for j in 0..n {
            if i > 0 && j >= 2 {
                let prev = score[(i - 1) * n + j - 2];
                if prev > NONE && prev - GAP > best - GAP {
                    best_at = j - 2;
                }
                best = (best - GAP).max(prev - GAP);
            } else if i > 0 {
                best = (best - GAP).max(NONE);
            }
            if lower[j] != qc {
                continue;
            }
            let own = HIT + bonus[j];
            if i == 0 {
                score[j] = own + if j == 0 { FIRST } else { -(LEAD * j as i32).min(HIT) };
                continue;
            }
            let run = if j > 0 { score[(i - 1) * n + j - 1] } else { NONE };
            let (via_run, via_gap) = (if run > NONE { run + RUN } else { NONE }, best);
            if via_run == NONE && via_gap <= NONE {
                continue;
            }
            let k = i * n + j;
            if via_run >= via_gap {
                (score[k], from[k]) = (via_run + own, j - 1);
            } else {
                (score[k], from[k]) = (via_gap + own, best_at);
            }
        }
    }
    let last = (m - 1) * n;
    let (end, total) = (0..n).map(|j| (j, score[last + j])).filter(|&(_, s)| s > NONE).max_by_key(|&(j, s)| (s, std::cmp::Reverse(j)))?;
    at.clear();
    at.resize(m, 0);
    let mut j = end;
    for i in (0..m).rev() {
        at[i] = j;
        j = from[i * n + j];
    }
    let mut ranges: Vec<Range<usize>> = Vec::new();
    for &j in at.iter() {
        let (start, c) = chars[j];
        let r = start..start + c.len_utf8();
        match ranges.last_mut() {
            Some(prev) if prev.end == r.start => prev.end = r.end,
            _ => ranges.push(r),
        }
    }
    Some(Match { score: total, ranges })
}

#[cfg(test)]
#[path = "../../test/ui/fuzzy.rs"]
mod tests;
