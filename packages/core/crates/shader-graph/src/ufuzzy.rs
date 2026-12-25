//! A port of uFuzzy 1.0.19 (MIT, Leon Sorokin): the fuzzy matcher the add
//! menu searches with. Patterns run on a backtracking engine, and the
//! ranking of results follows uFuzzy's. Lengths and offsets are in bytes:
//! identical to UTF-16 units for the ASCII names the menu holds.

use std::cell::RefCell;
use std::cmp::Ordering;
use std::rc::Rc;
use std::sync::OnceLock;

use rustc_hash::{FxHashMap, FxHashSet};

use fancy_regex::{Captures, Regex};

/// An unbounded repeat count.
pub const INF: usize = usize::MAX;

const EXACT_HERE: &str = "eexxaacctt";
const INTRA_CHARS: &str = "[a-z\\d']";

static QUOTED_RE: OnceLock<Option<Regex>> = OnceLock::new();
static CONTRS_RE: OnceLock<Option<Regex>> = OnceLock::new();
static INTER_SPLIT_RE: OnceLock<Option<Regex>> = OnceLock::new();
static TRIM_RE: OnceLock<Option<Regex>> = OnceLock::new();
static NEG_RE: OnceLock<Option<Regex>> = OnceLock::new();
static PUNCT_RE: OnceLock<Option<Regex>> = OnceLock::new();

fn fixed<'a>(cell: &'a OnceLock<Option<Regex>>, pattern: &str) -> Option<&'a Regex> {
    cell.get_or_init(|| Regex::new(pattern).ok()).as_ref()
}

/// How many compiled query patterns are kept. A keystroke's patterns mostly
/// repeat the last one's, so a few serve most searches.
const PATTERNS_KEPT: usize = 64;

thread_local! {
    static PATTERNS: RefCell<FxHashMap<String, Option<Rc<Regex>>>> = RefCell::default();
}

/// `pattern` compiled, or `None` when it doesn't compile; each source is compiled once while kept.
fn compile(pattern: &str) -> Option<Rc<Regex>> {
    PATTERNS.with(|cache| {
        let mut cache = cache.borrow_mut();
        if let Some(found) = cache.get(pattern) {
            return found.clone();
        }
        if cache.len() >= PATTERNS_KEPT {
            cache.clear();
        }
        let compiled = Regex::new(pattern).ok().map(Rc::new);
        cache.insert(pattern.to_owned(), compiled.clone());
        compiled
    })
}

fn quoted_re() -> Option<&'static Regex> {
    fixed(&QUOTED_RE, "\".+?\"")
}

fn contrs_re() -> Option<&'static Regex> {
    fixed(&CONTRS_RE, "(?i)'[a-z]{1,2}\\b")
}

fn inter_split_re() -> Option<&'static Regex> {
    fixed(&INTER_SPLIT_RE, "[^A-Za-z\\d']+")
}

fn trim_re() -> Option<&'static Regex> {
    fixed(&TRIM_RE, "^[^A-Za-z\\d']+|[^A-Za-z\\d']+$")
}

fn neg_re() -> Option<&'static Regex> {
    fixed(&NEG_RE, "(?i)(?:\\s+|^)-(?:[a-z\\d']+|\".+?\")")
}

fn punct_re() -> Option<&'static Regex> {
    fixed(&PUNCT_RE, "\\p{P}")
}

/// Replaces each match of `re` with what `with` gives for its text.
fn replace_all(re: &Regex, text: &str, mut with: impl FnMut(&str) -> String) -> String {
    let mut out = String::new();
    let mut last = 0;
    for m in re.find_iter(text).flatten() {
        out.push_str(sub(text, last, m.start()));
        out.push_str(&with(m.as_str()));
        last = m.end();
    }
    out.push_str(sub(text, last, text.len()));
    out
}

/// The pieces of `text` between the matches of `re`, with captured groups kept between them.
fn split_on<'a>(re: &Regex, text: &'a str) -> Vec<&'a str> {
    let mut out = Vec::new();
    let mut last = 0;
    for m in re.find_iter(text).flatten() {
        out.push(sub(text, last, m.start()));
        last = m.end();
    }
    out.push(sub(text, last, text.len()));
    out
}

/// `text[from..to]`, clamped to its length; empty when the range is backwards.
fn sub(text: &str, from: usize, to: usize) -> &str {
    let to = to.min(text.len());
    let from = from.min(to);
    text.get(from..to).unwrap_or("")
}

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if ".*+?^${}()|[]\\".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// The text inside the quotes of an exact term (`"..."`).
fn unquote(part: &str) -> &str {
    sub(part, 1, part.len().saturating_sub(1))
}

fn lazy_repeat(chars: &str, limit: usize) -> String {
    match limit {
        0 => String::new(),
        1 => format!("{chars}??"),
        INF => format!("{chars}*?"),
        n => format!("{chars}{{0,{n}}}?"),
    }
}

fn is_inter_bound(byte: u8) -> bool {
    !byte.is_ascii_alphanumeric()
}

/// Whether two adjacent bytes make a boundary inside a word: `a1`, `1a`, `aB`.
fn is_intra_bound(first: u8, second: u8) -> bool {
    (first.is_ascii_alphabetic() && second.is_ascii_digit())
        || (first.is_ascii_digit() && second.is_ascii_alphabetic())
        || (first.is_ascii_lowercase() && second.is_ascii_uppercase())
}

/// The uFuzzy settings the menu uses: whether a term's letters may be skipped
/// (`intra_ins`, `INF` for any number) or one edit away (`intra_mode` 1).
#[derive(Clone, Copy, Debug)]
pub struct UFuzzy {
    intra_mode: u8,
    intra_ins: usize,
    intra_sub: usize,
    intra_trn: usize,
    intra_del: usize,
}

/// What `search` learned about each matched haystack item, in the order of `idx`.
#[derive(Clone, Debug, Default)]
pub struct Info {
    pub idx: Vec<usize>,
    pub start: Vec<usize>,
    pub chars: Vec<usize>,
    pub cases: Vec<usize>,
    pub terms: Vec<usize>,
    pub inter_ins: Vec<usize>,
    pub intra_ins: Vec<usize>,
    pub inter_lft2: Vec<usize>,
    pub inter_lft1: Vec<usize>,
    /// `[start, end)` offset pairs of the matched letters, in the item.
    pub ranges: Vec<Vec<usize>>,
}

impl Info {
    fn append(&mut self, other: Info) {
        self.idx.extend(other.idx);
        self.start.extend(other.start);
        self.chars.extend(other.chars);
        self.cases.extend(other.cases);
        self.terms.extend(other.terms);
        self.inter_ins.extend(other.inter_ins);
        self.intra_ins.extend(other.intra_ins);
        self.inter_lft2.extend(other.inter_lft2);
        self.inter_lft1.extend(other.inter_lft1);
        self.ranges.extend(other.ranges);
    }
}

/// A search's matches: `info` describes them and `order` ranks them, best first.
pub struct Ranked {
    pub info: Info,
    pub order: Vec<usize>,
}

#[derive(Clone, Copy)]
struct Rules {
    lft: usize,
    rgt: usize,
    ins: usize,
    sub: usize,
    trn: usize,
    del: usize,
}

struct Query {
    re: Rc<Regex>,
    parts: Vec<String>,
    contrs: Vec<String>,
}

impl UFuzzy {
    pub const fn new(
        intra_mode: u8,
        intra_ins: usize,
        intra_sub: usize,
        intra_trn: usize,
        intra_del: usize,
    ) -> Self {
        Self {
            intra_mode,
            intra_ins,
            intra_sub,
            intra_trn,
            intra_del,
        }
    }

    /// Terms of `needle`, lowercased unless `keep_case`; quoted terms stay whole.
    pub fn split(&self, needle: &str) -> Vec<String> {
        self.split_with(needle, false)
    }

    fn split_with(&self, needle: &str, keep_case: bool) -> Vec<String> {
        let Some(quoted) = quoted_re() else {
            return Vec::new();
        };
        let mut exacts: Vec<String> = Vec::new();
        let mut text = replace_all(quoted, needle, |m| {
            exacts.push(m.to_owned());
            EXACT_HERE.to_owned()
        });
        if let Some(trim) = trim_re() {
            text = replace_all(trim, &text, |_| String::new());
        }
        if !keep_case {
            text = text.to_lowercase();
        }
        text = split_camel(&text);
        let Some(inter) = inter_split_re() else {
            return Vec::new();
        };
        let mut j = 0;
        split_on(inter, &text)
            .into_iter()
            .filter(|t| !t.is_empty())
            .map(|v| {
                if v == EXACT_HERE {
                    let exact = exacts.get(j).cloned().unwrap_or_else(|| v.to_owned());
                    j += 1;
                    exact
                } else {
                    v.to_owned()
                }
            })
            .collect()
    }

    fn rules(&self, part: &str) -> Rules {
        let mut rules = Rules {
            lft: 1,
            rgt: INF,
            ins: 0,
            sub: 0,
            trn: 0,
            del: 0,
        };
        if part.bytes().any(|b| !b.is_ascii_digit()) {
            let len = part.len();
            if len <= 4 {
                if len >= 3 {
                    rules.trn = self.intra_trn.min(1);
                    if len == 4 {
                        rules.ins = self.intra_ins.min(1);
                    }
                }
            } else {
                rules.ins = self.intra_ins;
                rules.sub = self.intra_sub;
                rules.trn = self.intra_trn;
                rules.del = self.intra_del;
            }
        }
        rules
    }

    fn prep(&self, needle: &str, capt: u8) -> Option<Query> {
        let split = self.split(needle);
        if split.is_empty() {
            return None;
        }
        let mut contrs = vec![String::new(); split.len()];
        let contrs_re = contrs_re()?;
        let parts: Vec<String> = split
            .iter()
            .enumerate()
            .map(|(pi, p)| {
                let mut last = String::new();
                let stripped = replace_all(contrs_re, p, |m| {
                    last = m.to_owned();
                    String::new()
                });
                contrs[pi] = last;
                stripped
            })
            .collect();

        let tpls: Vec<String> = if self.intra_mode == 1 {
            parts
                .iter()
                .enumerate()
                .map(|(pi, p)| self.typo_tpl(p, &contrs[pi]))
                .collect()
        } else {
            let mut ins_tpl = lazy_repeat(INTRA_CHARS, self.intra_ins);
            if capt == 2 && self.intra_ins > 0 {
                ins_tpl = format!(")({ins_tpl})(");
            }
            parts
                .iter()
                .enumerate()
                .map(|(pi, p)| {
                    if p.starts_with('"') {
                        return escape(unquote(p));
                    }
                    let chars: Vec<char> = p.chars().collect();
                    let joined: Vec<String> = chars
                        .iter()
                        .enumerate()
                        .map(|(i, c)| {
                            let mut c = c.to_string();
                            if self.intra_ins == 1
                                && i == 0
                                && chars.len() > 1
                                && chars[i] != chars[i + 1]
                            {
                                c.push_str(&format!("(?!{c})"));
                            }
                            c
                        })
                        .collect();
                    format!("{}{}", joined.join(&ins_tpl), contrs[pi])
                })
                .collect()
        };

        let inter_tpl = lazy_repeat(".", INF);
        let re_tpl = if capt > 0 {
            let inner = format!("({})", tpls.join(&format!(")({inter_tpl})(")));
            format!("(.??){inner}(.*)")
        } else {
            tpls.join(&inter_tpl)
        };
        let re = compile(&format!("(?i){re_tpl}"))?;
        Some(Query { re, parts, contrs })
    }

    /// A term's pattern allowing single edits, one run of letters or digits at a time.
    fn typo_tpl(&self, part: &str, contr: &str) -> String {
        if part.starts_with('"') {
            return escape(unquote(part));
        }
        let mut out = String::new();
        for run in digit_runs(part) {
            let rules = self.rules(run);
            if rules.ins + rules.sub + rules.trn + rules.del == 0 {
                out.push_str(run);
                out.push_str(contr);
                continue;
            }
            let cs: Vec<char> = run.chars().collect();
            let n = cs.len();
            let lft_end = rules.lft.min(n);
            let rgt_start = rules.rgt.min(n);
            let mut lft: String = cs[..lft_end].iter().collect();
            let rgt: String = cs[rgt_start..].iter().collect();
            let chars = &cs[lft_end..rgt_start];
            let count = chars.len();
            if rules.ins == 1
                && lft.chars().count() == 1
                && chars.first().map(|c| c.to_string()) != Some(lft.clone())
            {
                lft.push_str(&format!("(?!{lft})"));
            }
            let at = |range: std::ops::Range<usize>| -> String { chars[range].iter().collect() };
            let mut variants = vec![run.to_owned()];
            if rules.sub > 0 {
                for i in 0..count {
                    variants.push(format!(
                        "{lft}{}{INTRA_CHARS}{}{rgt}",
                        at(0..i),
                        at(i + 1..count)
                    ));
                }
            }
            if rules.trn > 0 {
                for i in 0..count.saturating_sub(1) {
                    if chars[i] != chars[i + 1] {
                        variants.push(format!(
                            "{lft}{}{}{}{}{rgt}",
                            at(0..i),
                            chars[i + 1],
                            chars[i],
                            at(i + 2..count)
                        ));
                    }
                }
            }
            if rules.del > 0 {
                for i in 0..count {
                    variants.push(format!("{lft}{}?{}{rgt}", at(0..i + 1), at(i + 1..count)));
                }
            }
            if rules.ins > 0 {
                let ins_tpl = lazy_repeat(INTRA_CHARS, 1);
                for i in 0..count {
                    variants.push(format!("{lft}{}{ins_tpl}{}{rgt}", at(0..i), at(i..count)));
                }
            }
            out.push_str(&format!("(?:{})", variants.join("|")));
            out.push_str(contr);
        }
        out
    }

    /// The items of `haystack` (or of `subset`) that `needle` matches.
    /// `None` when the needle has no terms.
    pub fn filter(
        &self,
        haystack: &[&str],
        needle: &str,
        subset: Option<&[usize]>,
    ) -> Option<Vec<usize>> {
        let query = self.prep(needle, 0)?;
        let candidates: Vec<usize> = match subset {
            Some(s) => s.to_vec(),
            None => (0..haystack.len()).collect(),
        };
        Some(
            candidates
                .into_iter()
                .filter(|&i| {
                    haystack
                        .get(i)
                        .is_some_and(|h| query.re.is_match(h).unwrap_or(false))
                })
                .collect(),
        )
    }

    fn info(&self, idxs: &[usize], haystack: &[&str], needle: &str) -> Option<Info> {
        let query = self.prep(needle, 1)?;
        let query_r = self.prep(needle, 2)?;
        let cased = self.split_with(needle, true);
        let parts_len = query.parts.len();
        let terms: Vec<String> = (0..parts_len)
            .map(|j| term_of(&query.parts[j], &query.contrs[j]))
            .collect();
        let terms_cased: Vec<String> = (0..parts_len)
            .map(|j| {
                let part = cased.get(j).map_or(query.parts[j].as_str(), String::as_str);
                term_of(part, &query.contrs[j])
            })
            .collect();

        let mut info = Info::default();
        for &hi in idxs {
            let Some(mhstr) = haystack.get(hi).copied() else {
                continue;
            };
            let bytes = mhstr.as_bytes();
            let Some(caps) = query.re.captures(mhstr).ok().flatten() else {
                continue;
            };
            let mut m = groups(&caps);
            let index = caps.get(0).map_or(0, |g| g.start());
            let mut start = index + m[1].len();
            let mut id_acc = start;
            let (mut lft2, mut lft1, mut terms_n, mut matched, mut cases, mut inter, mut intra) =
                (0usize, 0usize, 0usize, 0usize, 0usize, 0usize, 0usize);
            let mut refine: Vec<usize> = Vec::new();

            for j in 0..parts_len {
                let k = 2 + 2 * j;
                let term = &terms[j];
                let term_cased = &terms_cased[j];
                let term_len = term.len();
                let mut group = m[k].to_lowercase();
                let mut group_len = group.len();
                let mut full = group == *term;

                if m[k] == *term_cased {
                    cases += 1;
                }
                if !full
                    && m[k + 1].len() >= term_len
                    && let Some(idx_of) = m[k + 1].to_lowercase().find(term.as_str())
                {
                    refine.extend([id_acc, group_len, idx_of, term_len]);
                    id_acc += refine_match(&mut m, k, idx_of, term_len);
                    group = term.clone();
                    group_len = term_len;
                    full = true;
                    if j == 0 {
                        start = id_acc;
                    }
                }

                if full {
                    let lft_idx = id_acc.checked_sub(1);
                    let rgt_idx = id_acc + group_len;
                    let is_pre = match lft_idx {
                        None => {
                            lft2 += 1;
                            true
                        }
                        Some(l) if bytes.get(l).is_none_or(|&b| is_inter_bound(b)) => {
                            lft2 += 1;
                            true
                        }
                        Some(l) => {
                            let pair = (bytes.get(l).copied(), bytes.get(l + 1).copied());
                            if let (Some(a), Some(b)) = pair {
                                if is_intra_bound(a, b) {
                                    lft1 += 1;
                                    true
                                } else {
                                    false
                                }
                            } else {
                                false
                            }
                        }
                    };
                    let is_suf = if rgt_idx >= bytes.len() || is_inter_bound(bytes[rgt_idx]) {
                        true
                    } else {
                        rgt_idx > 0 && is_intra_bound(bytes[rgt_idx - 1], bytes[rgt_idx])
                    };
                    matched += term_len;
                    if is_pre && is_suf {
                        terms_n += 1;
                    }
                }

                if group_len > term_len {
                    intra += group_len - term_len;
                }
                if j > 0 {
                    inter += m[k - 1].len();
                }
                if j + 1 < parts_len {
                    id_acc += group_len + m[k + 1].len();
                }
            }

            let m2 = match query_r.re.captures(mhstr).ok().flatten() {
                Some(c) => groups_and_index(&c),
                None => continue,
            };
            let (mut m2, index2) = m2;
            let mut acc = index2 + m2[1].len();
            let mut ri = 0usize;
            let mut i = 2;
            while i < m2.len() {
                let len = m2[i].len();
                if ri + 4 <= refine.len() && refine[ri] == acc {
                    let group_len = refine[ri + 1];
                    let idx_of = refine[ri + 2];
                    let term_len = refine[ri + 3];
                    let mut j = i;
                    let mut v = String::new();
                    let mut taken = 0;
                    while taken < group_len && j < m2.len() {
                        v.push_str(&m2[j]);
                        taken += m2[j].len();
                        j += 1;
                    }
                    m2.splice(i..j, [v]);
                    acc += refine_match(&mut m2, i, idx_of, term_len);
                    ri += 4;
                } else {
                    acc += len;
                    i += 1;
                }
            }

            let mut ranges = Vec::new();
            let mut acc = index2 + m2[1].len();
            let (mut from, mut to) = (acc, acc);
            for (i, part) in m2.iter().enumerate().skip(2) {
                acc += part.len();
                if i % 2 == 0 {
                    to = acc;
                } else if !part.is_empty() {
                    ranges.push(from);
                    ranges.push(to);
                    from = acc;
                    to = acc;
                }
            }
            if to > from {
                ranges.push(from);
                ranges.push(to);
            }

            info.idx.push(hi);
            info.inter_lft2.push(lft2);
            info.inter_lft1.push(lft1);
            info.chars.push(matched);
            info.terms.push(terms_n);
            info.cases.push(cases);
            info.inter_ins.push(inter);
            info.intra_ins.push(intra);
            info.start.push(start);
            info.ranges.push(ranges);
        }
        Some(info)
    }

    /// Ranks the items of `info` best first, as uFuzzy's default sort does.
    fn sort(info: &Info, haystack: &[&str]) -> Vec<usize> {
        let mut order: Vec<usize> = (0..info.idx.len()).collect();
        let prefix = |i: usize| {
            info.terms[i] as f64 + info.inter_lft2[i] as f64 + 0.5 * info.inter_lft1[i] as f64
        };
        order.sort_by(|&a, &b| {
            info.chars[b]
                .cmp(&info.chars[a])
                .then(info.intra_ins[a].cmp(&info.intra_ins[b]))
                .then(prefix(b).partial_cmp(&prefix(a)).unwrap_or(Ordering::Equal))
                .then(info.inter_ins[a].cmp(&info.inter_ins[b]))
                .then(info.start[a].cmp(&info.start[b]))
                .then(info.cases[b].cmp(&info.cases[a]))
                .then_with(|| {
                    let text = |i: usize| haystack.get(info.idx[i]).copied().unwrap_or("");
                    collate(text(a), text(b))
                })
        });
        order
    }

    /// Items matching `needle`, ranked. Terms may be out of order when there are
    /// at most `out_of_order` of them (`0` for none). `None` when nothing can be
    /// ranked: no terms, or more matches than `info_thresh`.
    pub fn search(
        &self,
        haystack: &[&str],
        needle: &str,
        out_of_order: usize,
        info_thresh: usize,
    ) -> Option<Ranked> {
        let mut negs: Vec<String> = Vec::new();
        let neg_re = neg_re()?;
        let needle = replace_all(neg_re, needle, |m| {
            let trimmed = m.trim();
            let neg = sub(trimmed, 1, trimmed.len());
            let neg = if neg.starts_with('"') {
                escape(unquote(neg))
            } else {
                match punct_re() {
                    Some(p) => replace_all(p, neg, |_| String::new()),
                    None => neg.to_owned(),
                }
            };
            if !neg.is_empty() {
                negs.push(neg);
            }
            String::new()
        });
        let terms = self.split(&needle);
        let negs_re = if negs.is_empty() {
            None
        } else {
            Some(compile(&format!("(?i){}", negs.join("|")))?)
        };
        if terms.is_empty() {
            return None;
        }

        let mut needles: Vec<String> = vec![needle.clone()];
        let mut matches: Vec<Vec<usize>>;
        let all: Vec<usize> = (0..haystack.len()).collect();
        // More terms than `out_of_order` are matched in the order typed, not out of it.
        if out_of_order > 0 && terms.len() > 1 && terms.len() <= out_of_order {
            let mut longest_first = terms.clone();
            longest_first.sort_by_key(|term| std::cmp::Reverse(term.len()));
            let mut pre = all.clone();
            for term in &longest_first {
                if pre.is_empty() {
                    return None;
                }
                pre = self.filter(haystack, term, Some(&pre)).unwrap_or_default();
            }
            needles = permute(&terms).iter().map(|p| p.join(" ")).collect();
            matches = Vec::with_capacity(needles.len());
            let mut matched_so_far: FxHashSet<usize> = FxHashSet::default();
            for needle_i in &needles {
                if matched_so_far.len() < pre.len() {
                    let remaining: Vec<usize> = pre
                        .iter()
                        .copied()
                        .filter(|i| !matched_so_far.contains(i))
                        .collect();
                    let found = self
                        .filter(haystack, needle_i, Some(&remaining))
                        .unwrap_or_default();
                    matched_so_far.extend(found.iter().copied());
                    matches.push(found);
                } else {
                    matches.push(Vec::new());
                }
            }
        } else {
            matches = vec![self.filter(haystack, &needle, None)?];
        }

        if let Some(re) = &negs_re {
            for list in &mut matches {
                list.retain(|&i| {
                    !haystack
                        .get(i)
                        .is_some_and(|h| re.is_match(h).unwrap_or(false))
                });
            }
        }

        let count: usize = matches.iter().map(Vec::len).sum();
        if count > info_thresh {
            return None;
        }
        let mut info = Info::default();
        let mut order: Vec<usize> = Vec::new();
        for (ni, idxs) in matches.iter().enumerate() {
            if idxs.is_empty() {
                continue;
            }
            let needle_i = needles.get(ni).map_or(needle.as_str(), String::as_str);
            let part = self.info(idxs, haystack, needle_i)?;
            let offset = order.len();
            order.extend(Self::sort(&part, haystack).into_iter().map(|i| i + offset));
            info.append(part);
        }
        Some(Ranked { info, order })
    }
}

/// `part`'s term as the search sees it: its quotes off, or with its contraction.
fn term_of(part: &str, contr: &str) -> String {
    if part.starts_with('"') {
        unquote(part).to_owned()
    } else {
        format!("{part}{contr}")
    }
}

/// `text` with each run of letters-or-digits and each run of anything else as its own piece.
fn digit_runs(text: &str) -> Vec<&str> {
    let mut runs = Vec::new();
    let mut start = 0;
    let mut prev: Option<bool> = None;
    for (i, c) in text.char_indices() {
        let digit = c.is_ascii_digit();
        if prev.is_some_and(|p| p != digit) {
            runs.push(sub(text, start, i));
            start = i;
        }
        prev = Some(digit);
    }
    if start < text.len() {
        runs.push(sub(text, start, text.len()));
    }
    runs
}

/// Splits each lowercase letter followed by an uppercase one, as `[a-z][A-Z]` does.
fn split_camel(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len() + 4);
    let mut i = 0;
    while i < bytes.len() {
        if i + 1 < bytes.len() && bytes[i].is_ascii_lowercase() && bytes[i + 1].is_ascii_uppercase()
        {
            out.push(bytes[i] as char);
            out.push(' ');
            out.push(bytes[i + 1] as char);
            i += 2;
        } else {
            out.push_str(text.get(i..i + 1).unwrap_or(""));
            i += 1;
        }
    }
    out
}

/// A match's groups: the whole match, then each capture group.
fn groups(caps: &Captures<'_, str>) -> Vec<String> {
    (0..caps.len())
        .map(|g| {
            caps.get(g)
                .map_or_else(String::new, |m| m.as_str().to_owned())
        })
        .collect()
}

fn groups_and_index(caps: &Captures<'_, str>) -> (Vec<String>, usize) {
    let index = caps.get(0).map_or(0, |g| g.start());
    (groups(caps), index)
}

/// Moves the match of group `k` into the junk before it, so the group holds the term.
fn refine_match(m: &mut [String], k: usize, idx_in_next: usize, term_len: usize) -> usize {
    if k == 0 || k + 1 >= m.len() {
        return 0;
    }
    let next = m[k + 1].clone();
    let prepend = format!("{}{}", m[k], sub(&next, 0, idx_in_next));
    m[k - 1].push_str(&prepend);
    m[k] = sub(&next, idx_in_next, idx_in_next + term_len).to_owned();
    m[k + 1] = sub(&next, idx_in_next + term_len, next.len()).to_owned();
    prepend.len()
}

/// Every ordering of `items`, in the order uFuzzy's own permutation gives them.
fn permute(items: &[String]) -> Vec<Vec<String>> {
    let mut arr = items.to_vec();
    let length = arr.len();
    let mut result = vec![arr.clone()];
    let mut c = vec![0usize; length];
    let mut i = 1;
    while i < length {
        if c[i] < i {
            let k = if i % 2 == 1 { c[i] } else { 0 };
            arr.swap(i, k);
            c[i] += 1;
            i = 1;
            result.push(arr.clone());
        } else {
            c[i] = 0;
            i += 1;
        }
    }
    result
}

/// Orders two strings for ASCII names: punctuation, then digits by value, then
/// letters ignoring case.
pub fn collate(a: &str, b: &str) -> Ordering {
    collation_key(a).cmp(&collation_key(b))
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Token {
    Symbol(u32),
    Number((usize, String)),
    Letter(char),
}

const SYMBOL_ORDER: &str = " _-,;:!?.'\"()[]{}@*/\\&#%`^+<=>|~$";

fn collation_key(text: &str) -> Vec<Token> {
    let mut out = Vec::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c.is_ascii_digit() {
            let mut digits = String::from(c);
            while let Some(d) = chars.peek().copied().filter(char::is_ascii_digit) {
                digits.push(d);
                chars.next();
            }
            let stripped = digits.trim_start_matches('0').to_owned();
            out.push(Token::Number((stripped.len(), stripped)));
        } else if c.is_ascii_alphabetic() {
            out.push(Token::Letter(c.to_ascii_lowercase()));
        } else {
            let rank = SYMBOL_ORDER
                .find(c)
                .map_or(SYMBOL_ORDER.len() as u32 + c as u32, |i| i as u32);
            out.push(Token::Symbol(rank));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exact() -> UFuzzy {
        UFuzzy::new(0, 0, 0, 0, 0)
    }

    #[test]
    fn splits_terms_and_keeps_quoted_ones_whole() {
        assert_eq!(
            exact().split("Vec2 \"a b\" value"),
            vec!["vec2", "\"a b\"", "value"]
        );
        assert_eq!(exact().split("fooBar"), vec!["foobar"]);
    }

    #[test]
    fn permutes_like_the_javascript_permute() {
        let items: Vec<String> = ["a", "b", "c"].iter().map(|s| (*s).to_owned()).collect();
        let joined: Vec<String> = permute(&items).iter().map(|p| p.concat()).collect();
        assert_eq!(joined, vec!["abc", "bac", "cab", "acb", "bca", "cba"]);
    }

    #[test]
    fn matches_letters_with_skips() {
        let haystack = ["Smoothstep", "Sine"];
        let found = UFuzzy::new(0, INF, 0, 0, 0).filter(&haystack, "smst", None);
        assert_eq!(found, Some(vec![0]));
    }
}
