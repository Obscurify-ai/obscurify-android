//! Local conversation search: BM25 word-prefix keyword ranking fused by reciprocal rank with
//! local `BAAI/bge-small-en-v1.5` semantic embeddings (int8 on CPU, nothing leaves the device).
//! Shared between the Android/iPhone app and the browser worker (`chatsearch/`, compiled to wasm).

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

pub const CHUNK_CHARS: usize = 800;
const DIM: usize = 384;
const INTER: usize = 1536;
const HEADS: usize = 12;
const HEAD_DIM: usize = 32;
const LAYERS: usize = 12;
const MAX_SEQ: usize = 512;
const CLS_ID: usize = 101;
const SEP_ID: usize = 102;
const UNK_ID: usize = 100;
const QUERY_PREFIX: &str = "Represent this sentence for searching relevant passages: ";

const K1: f64 = 1.2;
const B: f64 = 0.75;
const RRF: f64 = 20.0;
const REC_KW: f64 = 2.0;
const REC_SEM: f64 = 0.04;
const REC_HALF_DAYS: f64 = 3.0;

const STOP: &[&str] = &[
    "a", "an", "and", "are", "as", "at", "be", "but", "by", "do", "does", "for", "from", "had",
    "has", "have", "how", "i", "if", "in", "into", "is", "it", "its", "me", "my", "of", "on",
    "or", "our", "so", "that", "the", "their", "them", "then", "there", "these", "they", "this",
    "to", "was", "we", "were", "what", "when", "where", "which", "who", "why", "will", "with",
    "you", "your", "about", "can", "did", "not", "no", "yes", "just",
];

#[derive(Serialize, Deserialize, Clone, Default)]
pub struct DocMsg {
    pub idx: usize,
    pub you: bool,
    pub text: String,
    #[serde(default)]
    pub at: i64,
    #[serde(skip)]
    pub text_lower: String,
}

#[derive(Serialize, Deserialize, Clone, Default)]
pub struct Doc {
    pub id: String,
    pub title: String,
    pub updated: i64,
    pub messages: Vec<DocMsg>,
    #[serde(skip)]
    pub title_lower: String,
}

impl Doc {
    pub fn prepare(&mut self) {
        if self.title_lower.is_empty() && !self.title.is_empty() {
            self.title_lower = self.title.to_lowercase();
        }
        for m in &mut self.messages {
            if m.text_lower.is_empty() && !m.text.is_empty() {
                m.text_lower = m.text.to_lowercase();
            }
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Default, Debug, PartialEq)]
pub struct Hit {
    pub id: String,
    pub msg_idx: Option<usize>,
    pub you: bool,
    pub snip: String,
    pub find: String,
}

#[derive(Clone)]
pub struct PieceTodo {
    pub id: String,
    pub seq: i32,
    pub part: u32,
    pub hash: u64,
    pub text: String,
}

type VecKey = (String, i32, u32);
type VecVal = (u64, Box<[i8; DIM]>);

/// Compact persisted store of unit-normalized 384-dim embeddings quantized to `i8` (`[-127, 127]`).
#[derive(Default, Clone)]
pub struct VecStore {
    /// `(id, seq, part)` (`seq == -1` is the title) -> `(content_hash, i8[384])`.
    entries: HashMap<VecKey, VecVal>,
}

impl VecStore {
    pub fn new() -> Self {
        Self::default()
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    pub fn retain_ids(&mut self, keep: &HashSet<String>) -> bool {
        let before = self.entries.len();
        self.entries.retain(|(id, _, _), _| keep.contains(id));
        self.entries.len() != before
    }

    pub fn remove_doc(&mut self, target: &str) -> bool {
        let before = self.entries.len();
        self.entries.retain(|(id, _, _), _| id != target);
        self.entries.len() != before
    }

    pub fn put(&mut self, id: String, seq: i32, part: u32, hash: u64, vec: &[f32; DIM]) {
        let mut q = Box::new([0i8; DIM]);
        for (dst, &v) in q.iter_mut().zip(vec.iter()) {
            *dst = (v.clamp(-1.0, 1.0) * 127.0).round() as i8;
        }
        self.entries.insert((id, seq, part), (hash, q));
    }

    /// Fast check for whether any piece in `docs` is missing from the store.
    pub fn has_missing(&self, docs: &[Doc]) -> bool {
        for d in docs {
            if self.piece_needed(&d.id, -1, 0, &d.title) {
                return true;
            }
            for m in &d.messages {
                for (p, chunk) in char_chunks(&m.text, CHUNK_CHARS).into_iter().enumerate() {
                    if self.piece_needed(&d.id, m.idx as i32, p as u32, &chunk) {
                        return true;
                    }
                }
            }
        }
        false
    }

    fn piece_needed(&self, id: &str, seq: i32, part: u32, raw: &str) -> bool {
        let t = raw.trim();
        if t.chars().count() < 3 {
            return false;
        }
        let h = fnv1a(t.as_bytes());
        let key = (id.to_string(), seq, part);
        !self.entries.get(&key).is_some_and(|(old, _)| *old == h)
    }

    /// Pieces in `docs` missing from the store or whose text changed, shortest first.
    pub fn missing(&self, docs: &[Doc]) -> Vec<PieceTodo> {
        let mut out = Vec::new();
        for d in docs {
            self.push_if_needed(&d.id, -1, 0, &d.title, &mut out);
            for m in &d.messages {
                for (p, chunk) in char_chunks(&m.text, CHUNK_CHARS).into_iter().enumerate() {
                    self.push_if_needed(&d.id, m.idx as i32, p as u32, &chunk, &mut out);
                }
            }
        }
        out.sort_by_key(|x| x.text.len());
        out
    }

    fn push_if_needed(&self, id: &str, seq: i32, part: u32, raw: &str, out: &mut Vec<PieceTodo>) {
        let t = raw.trim();
        if t.chars().count() < 3 {
            return;
        }
        let h = fnv1a(t.as_bytes());
        let key = (id.to_string(), seq, part);
        if self.entries.get(&key).is_some_and(|(old, _)| *old == h) {
            return;
        }
        out.push(PieceTodo { id: key.0, seq, part, hash: h, text: t.to_string() });
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(12 + self.entries.len() * (DIM + 28));
        out.extend_from_slice(b"OBS_VEC1");
        out.extend_from_slice(&(self.entries.len() as u32).to_le_bytes());
        for ((id, seq, part), (hash, q)) in &self.entries {
            let b = id.as_bytes();
            if b.len() > u16::MAX as usize {
                continue;
            }
            out.extend_from_slice(&(b.len() as u16).to_le_bytes());
            out.extend_from_slice(b);
            out.extend_from_slice(&seq.to_le_bytes());
            out.extend_from_slice(&part.to_le_bytes());
            out.extend_from_slice(&hash.to_le_bytes());
            let bytes: &[u8; DIM] = unsafe { &*(q.as_ref() as *const [i8; DIM] as *const [u8; DIM]) };
            out.extend_from_slice(bytes);
        }
        out
    }

    pub fn from_bytes(bytes: &[u8]) -> Self {
        if bytes.len() < 12 || &bytes[..8] != b"OBS_VEC1" {
            return Self::default();
        }
        let count = u32::from_le_bytes(bytes[8..12].try_into().unwrap()) as usize;
        let mut cur = 12;
        let mut entries = HashMap::with_capacity(count.min(16384));
        for _ in 0..count {
            if cur + 2 > bytes.len() {
                break;
            }
            let id_len = u16::from_le_bytes(bytes[cur..cur + 2].try_into().unwrap()) as usize;
            cur += 2;
            if cur + id_len + 16 + DIM > bytes.len() {
                break;
            }
            let Ok(id) = std::str::from_utf8(&bytes[cur..cur + id_len]).map(str::to_string) else {
                break;
            };
            cur += id_len;
            let seq = i32::from_le_bytes(bytes[cur..cur + 4].try_into().unwrap());
            let part = u32::from_le_bytes(bytes[cur + 4..cur + 8].try_into().unwrap());
            let hash = u64::from_le_bytes(bytes[cur + 8..cur + 16].try_into().unwrap());
            cur += 16;
            let mut q = Box::new([0i8; DIM]);
            for (dst, &b) in q.iter_mut().zip(&bytes[cur..cur + DIM]) {
                *dst = b as i8;
            }
            cur += DIM;
            entries.insert((id, seq, part), (hash, q));
        }
        Self { entries }
    }

    /// Ranks `docs` by their closest piece to `qv` (`[f32; 384]` unit vector).
    pub fn rank(&self, qv: &[f32; DIM], docs: &[Doc]) -> Vec<SemHit> {
        if self.entries.is_empty() {
            return Vec::new();
        }
        let mut qq = [0i8; DIM];
        for (dst, &v) in qq.iter_mut().zip(qv.iter()) {
            *dst = (v.clamp(-1.0, 1.0) * 127.0).round() as i8;
        }
        let doc_ids: HashSet<&str> = docs.iter().map(|d| d.id.as_str()).collect();
        // id -> (best overall sim incl. title, best message sim, best msg seq, best msg part)
        let mut best: HashMap<&str, (f64, f64, i32, u32)> = HashMap::new();
        let inv = 1.0 / (127.0 * 127.0);
        for ((id, seq, part), (_, v)) in &self.entries {
            if !doc_ids.contains(id.as_str()) {
                continue;
            }
            let sim = dot_i8(v.as_slice(), &qq) as f64 * inv;
            let entry = best.entry(id.as_str()).or_insert((-2.0, -2.0, -1, 0));
            if sim > entry.0 {
                entry.0 = sim;
            }
            if *seq >= 0 && sim > entry.1 {
                entry.1 = sim;
                entry.2 = *seq;
                entry.3 = *part;
            }
        }
        let by_id: HashMap<&str, &Doc> = docs.iter().map(|d| (d.id.as_str(), d)).collect();
        let mut out = Vec::with_capacity(best.len());
        for (id, (sim, _, seq, part)) in best {
            let Some(doc) = by_id.get(id) else { continue };
            let msg_pos = if seq >= 0 {
                doc.messages.iter().position(|m| m.idx as i32 == seq)
            } else {
                None
            };
            out.push(SemHit { id: id.to_string(), sim, msg_pos, part: part as usize });
        }
        out.sort_by(|a, b| b.sim.total_cmp(&a.sim));
        out
    }
}

#[derive(Clone)]
pub struct SemHit {
    pub id: String,
    pub sim: f64,
    pub msg_pos: Option<usize>,
    pub part: usize,
}

struct KwHit {
    id: String,
    score: f64,
    msg_pos: Option<usize>,
    all: bool,
    one: bool,
    title_ratio: f64,
}

fn is_stop(w: &str) -> bool {
    STOP.contains(&w)
}

fn tokens(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for c in s.chars() {
        if c.is_alphanumeric() {
            for lc in c.to_lowercase() {
                cur.push(lc);
            }
        } else if !cur.is_empty() {
            out.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Occurrences of `term` in lowercase `lower` at word starts (`"flick"` matches `"flickering"`).
fn count_prefix(lower: &str, term: &str) -> usize {
    if term.is_empty() {
        return 0;
    }
    let mut n = 0;
    let mut from = 0;
    while let Some(rel) = lower[from..].find(term) {
        let idx = from + rel;
        let boundary = idx == 0 || !lower[..idx].chars().next_back().is_some_and(char::is_alphanumeric);
        if boundary {
            n += 1;
        }
        from = idx + term.len();
    }
    n
}

fn fresh(at_ms: i64, now_ms: i64) -> f64 {
    if at_ms <= 0 {
        return 0.0;
    }
    let age_days = ((now_ms - at_ms).max(0) as f64) / 86_400_000.0;
    0.5f64.powf(age_days / REC_HALF_DAYS)
}

fn keyword_rank(q: &str, docs: &[Doc], now_ms: i64) -> Vec<KwHit> {
    let mut seen_q = HashSet::new();
    let all_terms: Vec<String> = tokens(q).into_iter().filter(|t| seen_q.insert(t.clone())).collect();
    let content: Vec<String> = all_terms.iter().filter(|t| !is_stop(t)).cloned().collect();
    let ts = if content.is_empty() { all_terms } else { content };
    if ts.is_empty() {
        return Vec::new();
    }

    type MsgHit = (usize, usize, Vec<usize>);
    let mut total_msgs = 0usize;
    let mut total_len = 0usize;
    let mut df = vec![0usize; ts.len()];
    let mut per: Vec<(usize, Vec<MsgHit>, Vec<usize>)> = Vec::new();

    for (di, d) in docs.iter().enumerate() {
        let mut hits = Vec::new();
        for (mi, m) in d.messages.iter().enumerate() {
            let tmp_l;
            let l: &str = if m.text_lower.is_empty() && !m.text.is_empty() {
                tmp_l = m.text.to_lowercase();
                &tmp_l
            } else {
                &m.text_lower
            };
            total_msgs += 1;
            total_len += l.len();
            let mut any = false;
            let tf: Vec<usize> = ts
                .iter()
                .map(|t| {
                    if !l.contains(t.as_str()) {
                        return 0;
                    }
                    let c = count_prefix(l, t);
                    if c > 0 {
                        any = true;
                    }
                    c
                })
                .collect();
            if any {
                for (i, &c) in tf.iter().enumerate() {
                    if c > 0 {
                        df[i] += 1;
                    }
                }
                hits.push((mi, l.len(), tf));
            }
        }
        let tmp_tl;
        let tl: &str = if d.title_lower.is_empty() && !d.title.is_empty() {
            tmp_tl = d.title.to_lowercase();
            &tmp_tl
        } else {
            &d.title_lower
        };
        let ttf: Vec<usize> = ts.iter().map(|t| count_prefix(tl, t)).collect();
        if !hits.is_empty() || ttf.iter().any(|&c| c > 0) {
            per.push((di, hits, ttf));
        }
    }

    let avg = (total_len as f64) / (total_msgs.max(1) as f64);
    let n_f = total_msgs as f64;
    let idf: Vec<f64> = df
        .iter()
        .map(|&d| (1.0 + (n_f - d as f64 + 0.5) / (d as f64 + 0.5)).ln())
        .collect();
    let bm = |tf: &[usize], l: usize| -> f64 {
        tf.iter().enumerate().fold(0.0, |s, (i, &c)| {
            if c == 0 {
                s
            } else {
                let cf = c as f64;
                s + idf[i] * cf * (K1 + 1.0) / (cf + K1 * (1.0 - B + B * (l as f64) / avg.max(1.0)))
            }
        })
    };

    let mut out = Vec::with_capacity(per.len());
    for (di, hits, ttf) in per {
        let d = &docs[di];
        let mut best_pos: Option<usize> = None;
        let mut best_tf: Option<Vec<usize>> = None;
        let mut best_len = 0usize;
        let mut bs = -1.0f64;
        let mut bn = 0usize;
        let mut seen = vec![false; ts.len()];
        for (i, &c) in ttf.iter().enumerate() {
            if c > 0 {
                seen[i] = true;
            }
        }
        for (mi, l_len, tf) in &hits {
            for (i, &c) in tf.iter().enumerate() {
                if c > 0 {
                    seen[i] = true;
                }
            }
            let n_present = tf.iter().filter(|&&c| c > 0).count();
            let s = (n_present as f64) * 100.0 + bm(tf, *l_len);
            if s >= bs {
                bs = s;
                best_pos = Some(*mi);
                best_tf = Some(tf.clone());
                best_len = *l_len;
                bn = n_present;
            }
        }
        let cover = (seen.iter().filter(|&&x| x).count() as f64) / (ts.len() as f64);
        let title_ratio = (ttf.iter().filter(|&&c| c > 0).count() as f64) / (ts.len() as f64);
        let msg_bm = best_tf.as_deref().map_or(0.0, |tf| bm(tf, best_len) / 3.0);
        let msg_at = best_pos
            .and_then(|p| d.messages.get(p))
            .map(|m| if m.at > 0 { m.at } else { d.updated })
            .unwrap_or(d.updated);
        let score = title_ratio * 8.0
            + cover * 4.0
            + msg_bm
            + (1.0 + hits.len() as f64).ln() * 0.3
            + REC_KW * fresh(msg_at, now_ms);
        out.push(KwHit {
            id: d.id.clone(),
            score,
            msg_pos: best_pos,
            all: (cover - 1.0).abs() < 1e-9,
            one: (title_ratio - 1.0).abs() < 1e-9 || bn == ts.len(),
            title_ratio,
        });
    }
    let updated_of: HashMap<&str, i64> = docs.iter().map(|d| (d.id.as_str(), d.updated)).collect();
    out.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| updated_of.get(b.id.as_str()).cmp(&updated_of.get(a.id.as_str())))
    });
    out
}

/// Hybrid search (keyword + optional semantic vector hits fused by reciprocal rank).
/// When `vecs` or `qv` is `None`, keyword ranking answers on its own with zero delay.
pub fn search(
    q: &str,
    docs: &[Doc],
    vecs: Option<&VecStore>,
    qv: Option<&[f32; DIM]>,
    limit: usize,
    recent: bool,
    now_ms: i64,
) -> Vec<Hit> {
    let q = q.trim();
    if q.is_empty() || docs.is_empty() {
        return Vec::new();
    }
    let kw = keyword_rank(q, docs, now_ms);
    let mut sem = match (vecs, qv) {
        (Some(vs), Some(v)) => vs.rank(v, docs),
        _ => Vec::new(),
    };

    let by_id: HashMap<&str, &Doc> = docs.iter().map(|d| (d.id.as_str(), d)).collect();
    struct Fused<'a> {
        s: f64,
        kw: Option<&'a KwHit>,
        sem: Option<SemHit>,
    }
    let mut scores: HashMap<String, Fused<'_>> = HashMap::new();

    for (i, h) in kw.iter().enumerate() {
        let entry = scores.entry(h.id.clone()).or_insert(Fused { s: 0.0, kw: None, sem: None });
        entry.s += 1.0 / (RRF + i as f64);
        entry.kw = Some(h);
    }

    if !sem.is_empty() {
        let mut scored_sem: Vec<(f64, SemHit)> = sem
            .drain(..)
            .filter_map(|h| {
                let d = by_id.get(h.id.as_str())?;
                let at = h
                    .msg_pos
                    .and_then(|p| d.messages.get(p))
                    .map(|m| if m.at > 0 { m.at } else { d.updated })
                    .unwrap_or(d.updated);
                Some((h.sim + REC_SEM * fresh(at, now_ms), h))
            })
            .collect();
        scored_sem.sort_by(|a, b| b.0.total_cmp(&a.0));
        let top = scored_sem.first().map_or(0.0, |x| x.0);
        let kept: Vec<SemHit> = scored_sem
            .into_iter()
            .filter(|(r, h)| *r >= top - 0.12 && h.sim > 0.45)
            .map(|(_, h)| h)
            .collect();
        for (i, h) in kept.into_iter().enumerate() {
            let entry = scores.entry(h.id.clone()).or_insert(Fused { s: 0.0, kw: None, sem: None });
            entry.s += 1.0 / (RRF + i as f64);
            entry.sem = Some(h);
        }
    }

    for f in scores.values_mut() {
        if f.kw.is_some_and(|k| (k.title_ratio - 1.0).abs() < 1e-9) {
            f.s += 0.2;
        }
    }

    let mut ranked: Vec<(String, Fused<'_>)> = scores
        .into_iter()
        .filter(|(id, _)| by_id.contains_key(id.as_str()))
        .collect();
    ranked.sort_by(|a, b| {
        b.1.s
            .total_cmp(&a.1.s)
            .then_with(|| by_id[b.0.as_str()].updated.cmp(&by_id[a.0.as_str()].updated))
    });

    if recent {
        let has_one = ranked.iter().any(|(_, f)| f.kw.is_some_and(|k| k.one));
        let has_all = ranked.iter().any(|(_, f)| f.kw.is_some_and(|k| k.all));
        if has_one {
            ranked.retain(|(_, f)| f.kw.is_some_and(|k| k.one));
        } else if has_all {
            ranked.retain(|(_, f)| f.kw.is_some_and(|k| k.all));
        } else {
            ranked.truncate(limit);
        }
        ranked.sort_by(|a, b| by_id[b.0.as_str()].updated.cmp(&by_id[a.0.as_str()].updated));
    }

    ranked.truncate(limit);
    let words = tokens(q);

    ranked
        .into_iter()
        .map(|(id, f)| {
            let d = by_id[id.as_str()];
            let kw_m = f.kw.and_then(|k| k.msg_pos.and_then(|p| d.messages.get(p)));
            let sem_m = f.sem.as_ref().and_then(|s| s.msg_pos.and_then(|p| d.messages.get(p)));

            let mut chosen: Option<&DocMsg> = None;
            let mut char_off = 0usize;
            let mut find = String::new();
            let mut from_sem = false;

            if let Some(m) = kw_m
                && (f.kw.is_some_and(|k| k.all) || sem_m.is_none())
            {
                chosen = Some(m);
                let ml = m.text.to_lowercase();
                let w = words.iter().find(|w| ml.contains(w.as_str())).map_or("", String::as_str);
                char_off = if !w.is_empty() {
                    ml.rfind(w).map_or(0, |byte_idx| ml[..byte_idx].chars().count())
                } else {
                    0
                };
                find = words
                    .iter()
                    .filter(|w| ml.contains(w.as_str()))
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(" ");
            } else if let Some(m) = sem_m {
                let part = f.sem.as_ref().map_or(0, |s| s.part);
                chosen = Some(m);
                from_sem = true;
                char_off = part * CHUNK_CHARS;
                let piece: String = m.text.chars().skip(char_off).take(CHUNK_CHARS).collect();
                find = anchor(&piece);
                if char_off > 0 {
                    char_off += 1;
                }
            }

            let Some(m) = chosen else {
                return Hit { id, msg_idx: None, you: false, snip: String::new(), find: String::new() };
            };
            let chars: Vec<char> = m.text.chars().collect();
            let start = if from_sem { char_off.min(chars.len()) } else { char_off.saturating_sub(50) };
            let end = (start + 160).min(chars.len());
            let raw_slice: String = chars[start..end].iter().collect();
            let collapsed = raw_slice.split_whitespace().collect::<Vec<_>>().join(" ");
            let mut snip = String::new();
            if start > 0 && !collapsed.is_empty() {
                snip.push('…');
            }
            snip.push_str(&collapsed);
            if end < chars.len() && !collapsed.is_empty() {
                snip.push('…');
            }
            Hit { id, msg_idx: Some(m.idx), you: m.you, snip, find }
        })
        .collect()
}

/// Plain 4+ char words from a semantic piece to locate its bubble in the rendered chat.
fn anchor(t: &str) -> String {
    let mut cleaned = String::with_capacity(t.len());
    let mut in_tick = false;
    let mut in_paren_after_bracket = false;
    let chars: Vec<char> = t.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '`' {
            in_tick = !in_tick;
            cleaned.push(' ');
            i += 1;
            continue;
        }
        if in_tick {
            i += 1;
            continue;
        }
        if in_paren_after_bracket {
            if chars[i] == ')' {
                in_paren_after_bracket = false;
            }
            i += 1;
            continue;
        }
        if i + 1 < chars.len() && chars[i] == ']' && chars[i + 1] == '(' {
            in_paren_after_bracket = true;
            cleaned.push(' ');
            i += 2;
            continue;
        }
        cleaned.push(chars[i]);
        i += 1;
    }
    let no_urls: String = cleaned
        .split_whitespace()
        .filter(|w| !w.starts_with("http://") && !w.starts_with("https://"))
        .collect::<Vec<_>>()
        .join(" ");
    tokens(&no_urls)
        .into_iter()
        .filter(|w| w.chars().count() >= 4 && !is_stop(w))
        .take(5)
        .collect::<Vec<_>>()
        .join(" ")
}

fn char_chunks(s: &str, size: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut n = 0;
    for c in s.chars() {
        cur.push(c);
        n += 1;
        if n == size {
            out.push(std::mem::take(&mut cur));
            n = 0;
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn fnv1a(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

// ---- Local BAAI/bge-small-en-v1.5 int8 encoder (OBS_BGE1) --------------------------------------

struct LayerOff {
    qkv_q: usize,
    qkv_s: usize,
    qkv_b: usize,
    attn_q: usize,
    attn_s: usize,
    attn_b: usize,
    attn_ln_w: usize,
    attn_ln_b: usize,
    inter_q: usize,
    inter_s: usize,
    inter_b: usize,
    out_q: usize,
    out_s: usize,
    out_b: usize,
    out_ln_w: usize,
    out_ln_b: usize,
}

pub struct Embedder {
    data: Vec<u8>,
    vocab: HashMap<String, usize>,
    word_q: usize,
    word_s: usize,
    pos_f: usize,
    emb_ln_w: usize,
    emb_ln_b: usize,
    layers: [LayerOff; LAYERS],
}

impl Embedder {
    pub fn from_bytes(data: Vec<u8>) -> Result<Self, String> {
        if data.len() < 16 || &data[..8] != b"OBS_BGE1" {
            return Err("bad embedding model header".into());
        }
        let vocab_count = u32::from_le_bytes(data[8..12].try_into().unwrap()) as usize;
        let vocab_bytes_len = u32::from_le_bytes(data[12..16].try_into().unwrap()) as usize;
        if vocab_count != 30522 {
            return Err("unexpected vocab count".into());
        }
        let lens_start = 16;
        let utf8_start = lens_start + vocab_count;
        let utf8_end = utf8_start.checked_add(vocab_bytes_len).ok_or("overflow")?;
        if utf8_end > data.len() {
            return Err("truncated vocab".into());
        }
        let mut vocab = HashMap::with_capacity(vocab_count);
        let mut pos = utf8_start;
        for id in 0..vocab_count {
            let l = data[lens_start + id] as usize;
            if pos + l > utf8_end {
                return Err("corrupt vocab lengths".into());
            }
            let s = std::str::from_utf8(&data[pos..pos + l]).map_err(|_| "invalid utf8 in vocab")?;
            vocab.insert(s.to_string(), id);
            pos += l;
        }
        let mut cur = (utf8_end + 3) & !3;
        let take = |cur: &mut usize, bytes: usize| -> Result<usize, String> {
            let start = *cur;
            *cur = cur.checked_add(bytes).ok_or("offset overflow")?;
            if *cur > data.len() {
                return Err("truncated model weights".into());
            }
            Ok(start)
        };

        let word_q = take(&mut cur, vocab_count * DIM)?;
        let word_s = take(&mut cur, vocab_count * 4)?;
        let pos_f = take(&mut cur, MAX_SEQ * DIM * 4)?;
        let emb_ln_w = take(&mut cur, DIM * 4)?;
        let emb_ln_b = take(&mut cur, DIM * 4)?;

        let mut layers_vec = Vec::with_capacity(LAYERS);
        for _ in 0..LAYERS {
            layers_vec.push(LayerOff {
                qkv_q: take(&mut cur, 3 * DIM * DIM)?,
                qkv_s: take(&mut cur, 3 * DIM * 4)?,
                qkv_b: take(&mut cur, 3 * DIM * 4)?,
                attn_q: take(&mut cur, DIM * DIM)?,
                attn_s: take(&mut cur, DIM * 4)?,
                attn_b: take(&mut cur, DIM * 4)?,
                attn_ln_w: take(&mut cur, DIM * 4)?,
                attn_ln_b: take(&mut cur, DIM * 4)?,
                inter_q: take(&mut cur, INTER * DIM)?,
                inter_s: take(&mut cur, INTER * 4)?,
                inter_b: take(&mut cur, INTER * 4)?,
                out_q: take(&mut cur, DIM * INTER)?,
                out_s: take(&mut cur, DIM * 4)?,
                out_b: take(&mut cur, DIM * 4)?,
                out_ln_w: take(&mut cur, DIM * 4)?,
                out_ln_b: take(&mut cur, DIM * 4)?,
            });
        }
        let layers: [LayerOff; LAYERS] = layers_vec.try_into().map_err(|_| "layers")?;
        Ok(Self { data, vocab, word_q, word_s, pos_f, emb_ln_w, emb_ln_b, layers })
    }

    fn i8s(&self, off: usize, len: usize) -> &[i8] {
        let s = &self.data[off..off + len];
        unsafe { std::slice::from_raw_parts(s.as_ptr() as *const i8, len) }
    }

    fn f32_at(&self, off: usize, idx: usize) -> f32 {
        let p = off + idx * 4;
        f32::from_le_bytes(self.data[p..p + 4].try_into().unwrap())
    }

    fn read_f32s(&self, off: usize, dst: &mut [f32]) {
        for (i, d) in dst.iter_mut().enumerate() {
            *d = self.f32_at(off, i);
        }
    }

    pub fn tokenize(&self, text: &str) -> Vec<usize> {
        let mut ids = Vec::with_capacity(64);
        ids.push(CLS_ID);
        for word in bert_pretokenize(text) {
            if ids.len() >= MAX_SEQ - 1 {
                break;
            }
            let chars: Vec<char> = word.chars().collect();
            if chars.len() > 100 {
                ids.push(UNK_ID);
                continue;
            }
            let mut start = 0;
            let mut sub_tokens = Vec::new();
            let mut bad = false;
            while start < chars.len() {
                let mut end = chars.len();
                let mut found = None;
                while start < end {
                    let piece: String = chars[start..end].iter().collect();
                    let cand = if start > 0 { format!("##{piece}") } else { piece };
                    if let Some(&id) = self.vocab.get(&cand) {
                        found = Some(id);
                        break;
                    }
                    end -= 1;
                }
                if let Some(id) = found {
                    sub_tokens.push(id);
                    start = end;
                } else {
                    bad = true;
                    break;
                }
            }
            if bad {
                ids.push(UNK_ID);
            } else {
                for id in sub_tokens {
                    if ids.len() >= MAX_SEQ - 1 {
                        break;
                    }
                    ids.push(id);
                }
            }
        }
        ids.push(SEP_ID);
        ids
    }

    pub fn embed_query(&self, q: &str) -> [f32; DIM] {
        self.embed(&format!("{QUERY_PREFIX}{q}"))
    }

    pub fn embed(&self, text: &str) -> [f32; DIM] {
        let ids = self.tokenize(text);
        let n = ids.len();
        let mut hidden = vec![0.0f32; n * DIM];

        let mut ln_w = [0.0f32; DIM];
        let mut ln_b = [0.0f32; DIM];
        self.read_f32s(self.emb_ln_w, &mut ln_w);
        self.read_f32s(self.emb_ln_b, &mut ln_b);
        let wq = self.i8s(self.word_q, 30522 * DIM);

        for (t, &id) in ids.iter().enumerate() {
            let row_q = &wq[id * DIM..(id + 1) * DIM];
            let w_scale = self.f32_at(self.word_s, id);
            let pos_off = self.pos_f + t * DIM * 4;
            let dst = &mut hidden[t * DIM..(t + 1) * DIM];
            for j in 0..DIM {
                let p = f32::from_le_bytes(self.data[pos_off + j * 4..pos_off + j * 4 + 4].try_into().unwrap());
                dst[j] = (row_q[j] as f32) * w_scale + p;
            }
            layer_norm(dst, &ln_w, &ln_b);
        }

        let mut q_all = vec![0.0f32; n * DIM];
        let mut k_all = vec![0.0f32; n * DIM];
        let mut v_all = vec![0.0f32; n * DIM];
        let mut x_q = [0i8; INTER];
        let mut qkv_b = [0.0f32; 3 * DIM];
        let mut attn_b = [0.0f32; DIM];
        let mut inter_b = [0.0f32; INTER];
        let mut out_b = [0.0f32; DIM];
        let mut attn_ln_w = [0.0f32; DIM];
        let mut attn_ln_b = [0.0f32; DIM];
        let mut out_ln_w = [0.0f32; DIM];
        let mut out_ln_b = [0.0f32; DIM];
        let mut scores = vec![0.0f32; n];
        let mut ctx = vec![0.0f32; n * DIM];
        let mut proj = [0.0f32; DIM];
        let mut inter_buf = [0.0f32; INTER];
        let attn_scale = 1.0f32 / (HEAD_DIM as f32).sqrt();

        for (li, l) in self.layers.iter().enumerate() {
            let last = li + 1 == LAYERS;
            self.read_f32s(l.qkv_b, &mut qkv_b);
            self.read_f32s(l.attn_b, &mut attn_b);
            self.read_f32s(l.attn_ln_w, &mut attn_ln_w);
            self.read_f32s(l.attn_ln_b, &mut attn_ln_b);
            self.read_f32s(l.inter_b, &mut inter_b);
            self.read_f32s(l.out_b, &mut out_b);
            self.read_f32s(l.out_ln_w, &mut out_ln_w);
            self.read_f32s(l.out_ln_b, &mut out_ln_b);

            let qkv_w = self.i8s(l.qkv_q, 3 * DIM * DIM);
            for t in 0..n {
                let x = &hidden[t * DIM..(t + 1) * DIM];
                let xs = quantize_vec(x, &mut x_q[..DIM]);
                if !last || t == 0 {
                    matvec_rows(&qkv_w[..DIM * DIM], self, l.qkv_s, &qkv_b[..DIM], &x_q[..DIM], xs, DIM, &mut q_all[t * DIM..(t + 1) * DIM]);
                }
                matvec_rows(&qkv_w[DIM * DIM..2 * DIM * DIM], self, l.qkv_s + DIM * 4, &qkv_b[DIM..2 * DIM], &x_q[..DIM], xs, DIM, &mut k_all[t * DIM..(t + 1) * DIM]);
                matvec_rows(&qkv_w[2 * DIM * DIM..], self, l.qkv_s + 2 * DIM * 4, &qkv_b[2 * DIM..], &x_q[..DIM], xs, DIM, &mut v_all[t * DIM..(t + 1) * DIM]);
            }

            let rows_to_run = if last { 1 } else { n };
            ctx[..rows_to_run * DIM].fill(0.0);
            for h in 0..HEADS {
                let h_off = h * HEAD_DIM;
                for qi in 0..rows_to_run {
                    let qh = &q_all[qi * DIM + h_off..qi * DIM + h_off + HEAD_DIM];
                    let mut max_s = f32::NEG_INFINITY;
                    for ki in 0..n {
                        let kh = &k_all[ki * DIM + h_off..ki * DIM + h_off + HEAD_DIM];
                        let mut dot = 0.0f32;
                        for d in 0..HEAD_DIM {
                            dot += qh[d] * kh[d];
                        }
                        let s = dot * attn_scale;
                        scores[ki] = s;
                        if s > max_s {
                            max_s = s;
                        }
                    }
                    let mut sum = 0.0f32;
                    for s in &mut scores[..n] {
                        *s = (*s - max_s).exp();
                        sum += *s;
                    }
                    let inv = 1.0 / sum;
                    let out_h = &mut ctx[qi * DIM + h_off..qi * DIM + h_off + HEAD_DIM];
                    for ki in 0..n {
                        let p = scores[ki] * inv;
                        let vh = &v_all[ki * DIM + h_off..ki * DIM + h_off + HEAD_DIM];
                        for d in 0..HEAD_DIM {
                            out_h[d] += p * vh[d];
                        }
                    }
                }
            }

            let attn_w = self.i8s(l.attn_q, DIM * DIM);
            let inter_w = self.i8s(l.inter_q, INTER * DIM);
            let out_w = self.i8s(l.out_q, DIM * INTER);

            for t in 0..rows_to_run {
                let cs = quantize_vec(&ctx[t * DIM..(t + 1) * DIM], &mut x_q[..DIM]);
                matvec_rows(attn_w, self, l.attn_s, &attn_b, &x_q[..DIM], cs, DIM, &mut proj);
                let ht = &mut hidden[t * DIM..(t + 1) * DIM];
                for j in 0..DIM {
                    ht[j] += proj[j];
                }
                layer_norm(ht, &attn_ln_w, &attn_ln_b);

                let hs = quantize_vec(ht, &mut x_q[..DIM]);
                matvec_rows(inter_w, self, l.inter_s, &inter_b, &x_q[..DIM], hs, DIM, &mut inter_buf);
                for v in &mut inter_buf {
                    *v = gelu(*v);
                }
                let is_ = quantize_vec(&inter_buf, &mut x_q[..INTER]);
                matvec_rows(out_w, self, l.out_s, &out_b, &x_q[..INTER], is_, INTER, &mut proj);
                for j in 0..DIM {
                    ht[j] += proj[j];
                }
                layer_norm(ht, &out_ln_w, &out_ln_b);
            }
        }

        let mut cls = [0.0f32; DIM];
        cls.copy_from_slice(&hidden[..DIM]);
        let norm = cls.iter().map(|x| x * x).sum::<f32>().sqrt().max(1e-12);
        for v in &mut cls {
            *v /= norm;
        }
        cls
    }
}

#[inline]
fn quantize_vec(x: &[f32], out: &mut [i8]) -> f32 {
    let mut mx = 0.0f32;
    for &v in x {
        let a = v.abs();
        if a > mx {
            mx = a;
        }
    }
    if mx == 0.0 {
        out.fill(0);
        return 0.0;
    }
    let inv = 127.0 / mx;
    for (dst, &v) in out.iter_mut().zip(x.iter()) {
        *dst = (v * inv).round() as i8;
    }
    mx / 127.0
}

#[inline]
#[allow(clippy::too_many_arguments)]
fn matvec_rows(
    weights: &[i8],
    emb: &Embedder,
    scales_off: usize,
    bias: &[f32],
    x_q: &[i8],
    x_scale: f32,
    cols: usize,
    out: &mut [f32],
) {
    if x_scale == 0.0 {
        out.copy_from_slice(bias);
        return;
    }
    for (r, dst) in out.iter_mut().enumerate() {
        let w_row = &weights[r * cols..(r + 1) * cols];
        let acc = dot_i8(w_row, x_q);
        let ws = emb.f32_at(scales_off, r);
        *dst = (acc as f32) * (ws * x_scale) + bias[r];
    }
}

#[inline]
fn dot_i8(a: &[i8], b: &[i8]) -> i32 {
    a.iter().zip(b.iter()).map(|(&x, &y)| (x as i32) * (y as i32)).sum()
}

#[inline]
fn layer_norm(x: &mut [f32], w: &[f32], b: &[f32]) {
    let n = x.len() as f32;
    let mean = x.iter().sum::<f32>() / n;
    let var = x.iter().map(|&v| (v - mean) * (v - mean)).sum::<f32>() / n;
    let inv = 1.0 / (var + 1e-12).sqrt();
    for i in 0..x.len() {
        x[i] = (x[i] - mean) * inv * w[i] + b[i];
    }
}

#[inline]
fn gelu(x: f32) -> f32 {
    // Exact GELU via Abramowitz & Stegun 7.1.26 erf approximation (max error 1.5e-7).
    let z = x * std::f32::consts::FRAC_1_SQRT_2;
    let sign = z.signum();
    let a = z.abs();
    let t = 1.0 / (1.0 + 0.3275911 * a);
    let poly = (((((1.0614054 * t - 1.453152) * t) + 1.4214137) * t - 0.28449674) * t + 0.2548296) * t;
    let erf = sign * (1.0 - poly * (-a * a).exp());
    0.5 * x * (1.0 + erf)
}

fn is_cjk(c: char) -> bool {
    let u = c as u32;
    (0x4E00..=0x9FFF).contains(&u)
        || (0x3400..=0x4DBF).contains(&u)
        || (0x20000..=0x2A6DF).contains(&u)
        || (0x2A700..=0x2B73F).contains(&u)
        || (0x2B740..=0x2B81F).contains(&u)
        || (0x2B820..=0x2CEAF).contains(&u)
        || (0xF900..=0xFAFF).contains(&u)
        || (0x2F800..=0x2FA1F).contains(&u)
}

fn is_bert_punct(c: char) -> bool {
    let u = c as u32;
    if (33..=47).contains(&u) || (58..=64).contains(&u) || (91..=96).contains(&u) || (123..=126).contains(&u) {
        return true;
    }
    !c.is_alphanumeric() && !c.is_whitespace() && !c.is_control()
}

fn fold_latin_accent(c: char) -> Option<&'static str> {
    Some(match c {
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' => "a",
        'ç' | 'ć' | 'č' | 'ĉ' | 'ċ' => "c",
        'ď' | 'đ' => "d",
        'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' => "e",
        'ĝ' | 'ğ' | 'ġ' | 'ģ' => "g",
        'ĥ' | 'ħ' => "h",
        'ì' | 'í' | 'î' | 'ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ı' => "i",
        'ĵ' => "j",
        'ķ' => "k",
        'ĺ' | 'ļ' | 'ľ' | 'ł' => "l",
        'ñ' | 'ń' | 'ņ' | 'ň' => "n",
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' | 'ŏ' | 'ő' => "o",
        'ŕ' | 'ŗ' | 'ř' => "r",
        'ś' | 'ŝ' | 'ş' | 'š' => "s",
        'ţ' | 'ť' | 'ŧ' => "t",
        'ù' | 'ú' | 'û' | 'ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' => "u",
        'ŵ' => "w",
        'ý' | 'ÿ' | 'ŷ' => "y",
        'ź' | 'ż' | 'ž' => "z",
        _ => return None,
    })
}

fn bert_pretokenize(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let flush = |cur: &mut String, out: &mut Vec<String>| {
        if !cur.is_empty() {
            out.push(std::mem::take(cur));
        }
    };
    for raw_c in text.chars() {
        if raw_c == '\0' || raw_c == '\u{FFFD}' {
            continue;
        }
        if raw_c == '\t' || raw_c == '\n' || raw_c == '\r' || raw_c.is_whitespace() {
            flush(&mut cur, &mut out);
            continue;
        }
        if raw_c.is_control() || ('\u{0300}'..='\u{036F}').contains(&raw_c) {
            continue;
        }
        if is_cjk(raw_c) {
            flush(&mut cur, &mut out);
            out.push(raw_c.to_string());
            continue;
        }
        if is_bert_punct(raw_c) {
            flush(&mut cur, &mut out);
            out.push(raw_c.to_string());
            continue;
        }
        for lc in raw_c.to_lowercase() {
            if ('\u{0300}'..='\u{036F}').contains(&lc) {
                continue;
            }
            if let Some(ascii) = fold_latin_accent(lc) {
                cur.push_str(ascii);
            } else {
                cur.push(lc);
            }
        }
    }
    flush(&mut cur, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyword_prefix_bm25_and_recent_mode() {
        let now = 1_700_000_000_000i64;
        let docs = vec![
            Doc {
                id: "old-exact".into(),
                title: "Monero wallet sync".into(),
                updated: now - 20 * 86_400_000,
                messages: vec![DocMsg { idx: 0, you: true, text: "My monero wallet keeps flickering on startup".into(), at: now - 20 * 86_400_000, ..Default::default() }],
                ..Default::default()
            },
            Doc {
                id: "recent-msg".into(),
                title: "Desktop bug".into(),
                updated: now - 60_000,
                messages: vec![
                    DocMsg { idx: 0, you: true, text: "Hello there".into(), at: now - 120_000, ..Default::default() },
                    DocMsg { idx: 1, you: false, text: "The flickering screen happens when wallet syncs.".into(), at: now - 60_000, ..Default::default() },
                ],
                ..Default::default()
            },
        ];
        // Word-prefix "flick" matches "flickering"; title weight puts "Monero wallet sync" first for "wallet flick".
        let hits = search("wallet flick", &docs, None, None, 10, false, now);
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].id, "old-exact");
        assert_eq!(hits[0].msg_idx, Some(0));
        assert!(hits[0].you);

        // Recent mode puts the newest session holding all words in title or one message first.
        let rec = search("wallet flick", &docs, None, None, 10, true, now);
        assert_eq!(rec[0].id, "recent-msg");
        assert_eq!(rec[0].msg_idx, Some(1));
        assert!(!rec[0].you);
        assert!(rec[0].snip.contains("flickering"));
    }

    #[test]
    fn bge_embedder_matches_transformers_js_and_semantic_finds_meaning() {
        let model_path = std::path::Path::new("/home/tony/Work/obscurify-chat-search/static/vendor/search-model/bge-small-en-v1.5-q8-r1.bin");
        if !model_path.exists() {
            return;
        }
        let bytes = std::fs::read(model_path).unwrap();
        let emb = Embedder::from_bytes(bytes).unwrap();

        assert_eq!(
            emb.tokenize("Hello, world! Café résumé naïve"),
            vec![101, 7592, 1010, 2088, 999, 7668, 13746, 15743, 102]
        );
        assert_eq!(
            emb.tokenize("中文测试 Rust 2024"),
            vec![101, 1746, 1861, 100, 100, 18399, 16798, 2549, 102]
        );

        let t0 = std::time::Instant::now();
        let qv = emb.embed_query("payment xmr wallet");
        let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
        eprintln!("query embed took {elapsed_ms:.1} ms, qv[0..8] = {:?}", &qv[..8]);

        // Reference first 8 values from @huggingface/transformers Xenova/bge-small-en-v1.5 (q8):
        // [-0.04576, -0.00927, -0.01485, 0.07188, -0.00279, -0.06547, -0.0485, -0.0214]
        let expected = [-0.04576f32, -0.00927, -0.01485, 0.07188, -0.00279, -0.06547, -0.0485, -0.0214];
        for (got, want) in qv[..8].iter().zip(expected.iter()) {
            assert!((got - want).abs() < 0.012, "got {got} vs want {want}");
        }

        // Semantic search finds a chat with zero shared words ("private cryptocurrency deposit" <-> "payment xmr wallet").
        let now = 1_700_000_000_000i64;
        let docs = vec![
            Doc {
                id: "cooking".into(),
                title: "Sourdough bread recipe".into(),
                updated: now,
                messages: vec![DocMsg { idx: 0, you: false, text: "Bake the loaf at 450F in a Dutch oven with steam for twenty minutes.".into(), at: now, ..Default::default() }],
                ..Default::default()
            },
            Doc {
                id: "crypto".into(),
                title: "Topping up with Monero".into(),
                updated: now - 3_600_000,
                messages: vec![DocMsg { idx: 0, you: false, text: "Send Monero to the subaddress to fund your private voucher balance anonymously.".into(), at: now - 3_600_000, ..Default::default() }],
                ..Default::default()
            },
        ];
        let mut store = VecStore::new();
        for item in store.missing(&docs) {
            let v = emb.embed(&item.text);
            store.put(item.id, item.seq, item.part, item.hash, &v);
        }
        let roundtrip = VecStore::from_bytes(&store.to_bytes());
        assert_eq!(roundtrip.len(), store.len());

        let hits = search("pay with crypto coin", &docs, Some(&roundtrip), Some(&emb.embed_query("pay with crypto coin")), 10, false, now);
        assert!(!hits.is_empty());
        assert_eq!(hits[0].id, "crypto");
        assert_eq!(hits[0].msg_idx, Some(0));
    }
}
