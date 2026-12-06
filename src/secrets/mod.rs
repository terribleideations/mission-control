//! Secret scan with the gitleaks default rules (vendored in `gitleaks.toml`, MIT, see
//! `LICENSE.gitleaks`).
//!
//! What is implemented, per rule: keyword prefilter (case-insensitive), the regex, `secretGroup`
//! (default: first non-empty capture group, else the whole match), the `entropy` threshold
//! (generic rules with an entropy threshold also need a digit, as in gitleaks), rule allowlists
//! (`regexes` against `secret`, `match` or `line`, `stopwords`, `condition`) and the global
//! allowlist.
//!
//! What is not: rules scoped to file paths (`path = ...`) never apply, because a write is not a
//! file; for the same reason allowlist `paths` and `commits` never match. Rules whose regex the
//! Rust engine cannot compile are skipped; [`stats`] reports them and a test pins the count.
//!
//! Regexes run on bytes with Unicode classes off, like Go's RE2 (`\w`, `\s`, `\d` are ASCII).
//! The file is parsed once; each rule's regex is compiled the first time its keywords appear.
//!
//! A hit never carries the secret: callers get the rule id and where it was found, nothing else.

use std::sync::OnceLock;

use regex::bytes::{Regex, RegexBuilder};
use serde::Deserialize;
use serde_json::Value;

const RULES_TOML: &str = include_str!("gitleaks.toml");

#[derive(Deserialize)]
struct FileRaw {
    allowlist: Option<AllowRaw>,
    #[serde(default)]
    rules: Vec<RuleRaw>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RuleRaw {
    id: String,
    regex: Option<String>,
    path: Option<String>,
    secret_group: Option<usize>,
    entropy: Option<f64>,
    #[serde(default)]
    keywords: Vec<String>,
    #[serde(default)]
    allowlists: Vec<AllowRaw>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AllowRaw {
    condition: Option<String>,
    regex_target: Option<String>,
    #[serde(default)]
    regexes: Vec<String>,
    #[serde(default)]
    stopwords: Vec<String>,
    #[serde(default)]
    paths: Vec<String>,
    #[serde(default)]
    commits: Vec<String>,
}

#[derive(Clone, Copy)]
enum Target {
    Secret,
    Match,
    Line,
}

struct Allowlist {
    and: bool,
    target: Target,
    regexes: Vec<Regex>,
    /// Lowercase.
    stopwords: Vec<String>,
    /// Has `paths` or `commits`, which never match here.
    scoped: bool,
}

impl Allowlist {
    fn build(raw: &AllowRaw, bad_regexes: &mut usize) -> Allowlist {
        let regexes = raw
            .regexes
            .iter()
            .filter_map(|r| {
                let built = compile(r);
                if built.is_none() {
                    *bad_regexes += 1;
                }
                built
            })
            .collect();
        Allowlist {
            and: raw
                .condition
                .as_deref()
                .is_some_and(|c| c.eq_ignore_ascii_case("and")),
            target: match raw.regex_target.as_deref() {
                Some("match") => Target::Match,
                Some("line") => Target::Line,
                _ => Target::Secret,
            },
            regexes,
            stopwords: raw
                .stopwords
                .iter()
                .map(|s| s.to_ascii_lowercase())
                .collect(),
            scoped: !raw.paths.is_empty() || !raw.commits.is_empty(),
        }
    }

    fn allows(&self, secret: &[u8], whole: &[u8], line: &[u8]) -> bool {
        let target = match self.target {
            Target::Secret => secret,
            Target::Match => whole,
            Target::Line => line,
        };
        let regex_hit = self.regexes.iter().any(|r| r.is_match(target));
        let stop_hit = !self.stopwords.is_empty() && {
            let low = secret.to_ascii_lowercase();
            self.stopwords.iter().any(|w| contains(&low, w.as_bytes()))
        };
        if self.and {
            // Every criterion present must hold; a path or commit criterion never does.
            !self.scoped
                && (!self.regexes.is_empty() || !self.stopwords.is_empty())
                && (self.regexes.is_empty() || regex_hit)
                && (self.stopwords.is_empty() || stop_hit)
        } else {
            regex_hit || stop_hit
        }
    }
}

struct Compiled {
    regex: Regex,
    allowlists: Vec<Allowlist>,
}

struct Rule {
    id: String,
    source: String,
    /// Lowercase.
    keywords: Vec<String>,
    secret_group: usize,
    entropy: Option<f64>,
    compiled: OnceLock<Option<Compiled>>,
    allow_raw: Vec<AllowRaw>,
}

impl Rule {
    fn compiled(&self) -> Option<&Compiled> {
        self.compiled
            .get_or_init(|| {
                let regex = compile(&self.source)?;
                let mut bad = 0;
                let allowlists = self
                    .allow_raw
                    .iter()
                    .map(|a| Allowlist::build(a, &mut bad))
                    .collect();
                Some(Compiled { regex, allowlists })
            })
            .as_ref()
    }
}

struct Ruleset {
    rules: Vec<Rule>,
    global: Vec<Allowlist>,
    path_scoped: Vec<String>,
}

fn compile(src: &str) -> Option<Regex> {
    RegexBuilder::new(src)
        .unicode(false)
        .size_limit(64 << 20)
        .dfa_size_limit(64 << 20)
        .build()
        .ok()
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    needle.is_empty() || hay.windows(needle.len()).any(|w| w == needle)
}

fn ruleset() -> &'static Ruleset {
    static SET: OnceLock<Ruleset> = OnceLock::new();
    SET.get_or_init(|| {
        let raw: FileRaw = toml::from_str(RULES_TOML).expect("vendored gitleaks.toml parses");
        let mut bad = 0;
        let global = raw
            .allowlist
            .iter()
            .map(|a| Allowlist::build(a, &mut bad))
            .collect();
        let mut rules = Vec::new();
        let mut path_scoped = Vec::new();
        for r in raw.rules {
            match (r.regex, r.path) {
                (Some(source), None) => rules.push(Rule {
                    id: r.id,
                    source,
                    keywords: r.keywords.iter().map(|k| k.to_ascii_lowercase()).collect(),
                    secret_group: r.secret_group.unwrap_or(0),
                    entropy: r.entropy.filter(|e| *e > 0.0),
                    compiled: OnceLock::new(),
                    allow_raw: r.allowlists,
                }),
                _ => path_scoped.push(r.id),
            }
        }
        Ruleset {
            rules,
            global,
            path_scoped,
        }
    })
}

/// Shannon entropy in bits per character, as gitleaks computes it.
fn entropy(s: &[u8]) -> f64 {
    let text = String::from_utf8_lossy(s);
    let n = text.chars().count();
    if n == 0 {
        return 0.0;
    }
    let mut counts = std::collections::HashMap::new();
    for c in text.chars() {
        *counts.entry(c).or_insert(0usize) += 1;
    }
    counts
        .values()
        .map(|&c| {
            let p = c as f64 / n as f64;
            -p * p.log2()
        })
        .sum()
}

fn line_around(text: &[u8], start: usize, end: usize) -> &[u8] {
    let s = text[..start]
        .iter()
        .rposition(|b| *b == b'\n')
        .map_or(0, |i| i + 1);
    let e = text[end..]
        .iter()
        .position(|b| *b == b'\n')
        .map_or(text.len(), |i| end + i);
    &text[s..e]
}

/// The id of the first rule that finds a secret in `text`, if any.
///
/// Also scans every decoding of `text` a URL could hide a secret behind: each round of
/// percent-decoding (up to three, for double and triple encoding), each both with `+` kept
/// and with `+` read as a space (as in a query string). Every intermediate form is scanned,
/// not only the last, so a base64 secret whose `+` was sent as `%2B` is still seen with its
/// `+`.
pub fn scan_str(text: &str) -> Option<&'static str> {
    decodings(text).iter().find_map(|t| scan_one(t))
}

/// `text`, then each distinct form reachable by up to three rounds of percent-decoding, with
/// and without `+` as a space.
fn decodings(text: &str) -> Vec<String> {
    let mut all = vec![text.to_string()];
    if !text.contains(['%', '+']) {
        return all;
    }
    let mut frontier = vec![text.to_string()];
    for _ in 0..3 {
        let mut next = Vec::new();
        for t in &frontier {
            for plus_is_space in [false, true] {
                let d = percent_decode(t, plus_is_space);
                if !all.contains(&d) {
                    all.push(d.clone());
                    next.push(d);
                }
            }
        }
        if next.is_empty() {
            break;
        }
        frontier = next;
    }
    all
}

fn percent_decode(text: &str, plus_is_space: bool) -> String {
    let b = text.as_bytes();
    let hex = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'%' if i + 2 < b.len() => match (hex(b[i + 1]), hex(b[i + 2])) {
                (Some(h), Some(l)) => {
                    out.push(h * 16 + l);
                    i += 3;
                    continue;
                }
                _ => out.push(b'%'),
            },
            b'+' if plus_is_space => out.push(b' '),
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn scan_one(text: &str) -> Option<&'static str> {
    let set = ruleset();
    let bytes = text.as_bytes();
    let lower = bytes.to_ascii_lowercase();
    for rule in &set.rules {
        if !rule.keywords.is_empty()
            && !rule.keywords.iter().any(|k| contains(&lower, k.as_bytes()))
        {
            continue;
        }
        let Some(c) = rule.compiled() else { continue };
        for caps in c.regex.captures_iter(bytes) {
            let whole = caps.get(0).expect("group 0");
            let secret = if rule.secret_group > 0 {
                match caps.get(rule.secret_group) {
                    Some(m) => m.as_bytes(),
                    None => continue,
                }
            } else {
                (1..caps.len())
                    .filter_map(|i| caps.get(i))
                    .map(|m| m.as_bytes())
                    .find(|s| !s.is_empty())
                    .unwrap_or(whole.as_bytes())
            };
            if let Some(min) = rule.entropy {
                if entropy(secret) <= min {
                    continue;
                }
                if rule.id.starts_with("generic") && !secret.iter().any(u8::is_ascii_digit) {
                    continue;
                }
            }
            let line = line_around(bytes, whole.start(), whole.end());
            if set
                .global
                .iter()
                .chain(c.allowlists.iter())
                .any(|a| a.allows(secret, whole.as_bytes(), line))
            {
                continue;
            }
            return Some(rule.id.as_str());
        }
    }
    None
}

/// A secret found in a JSON value: where, and by which rule. Never the value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    /// JSON path, e.g. `why`, `source.ticket`, `options[1].label`. A secret in an object key is
    /// reported at the containing object's path (`(body)` at the top), so the key itself is
    /// not repeated.
    pub field: String,
    pub rule: &'static str,
}

/// Scans every string in `v`, object keys included, depth first in document order.
pub fn scan_json(v: &Value) -> Option<Hit> {
    /// `frozen`: below a key that is not one of the schema's field names. The path stays at
    /// the containing object from there on, so it never carries the sender's own key text.
    fn walk(v: &Value, path: &str, frozen: bool) -> Option<Hit> {
        let here = || {
            if path.is_empty() {
                "(body)".to_string()
            } else {
                path.to_string()
            }
        };
        match v {
            Value::String(s) => scan_str(s).map(|rule| Hit {
                field: here(),
                rule,
            }),
            Value::Array(items) => items.iter().enumerate().find_map(|(i, x)| {
                if frozen {
                    walk(x, path, true)
                } else {
                    walk(x, &format!("{path}[{i}]"), false)
                }
            }),
            Value::Object(map) => map.iter().find_map(|(k, x)| {
                if let Some(rule) = scan_str(k) {
                    return Some(Hit {
                        field: here(),
                        rule,
                    });
                }
                if frozen || !crate::validate::is_field_name(k) {
                    walk(x, path, true)
                } else if path.is_empty() {
                    walk(x, k, false)
                } else {
                    walk(x, &format!("{path}.{k}"), false)
                }
            }),
            _ => None,
        }
    }
    walk(v, "", false)
}

/// What the vendored rule file yielded.
#[derive(Debug)]
pub struct Stats {
    /// Rules in the file.
    pub total: usize,
    /// Rules that scan content.
    pub active: usize,
    /// Rules limited to file paths (or with no regex): never apply to a write.
    pub path_scoped: Vec<String>,
    /// Rules whose regex the Rust engine rejects.
    pub uncompilable: Vec<String>,
}

/// Compiles every rule (slow the first time) and reports what is in use.
pub fn stats() -> Stats {
    let set = ruleset();
    let uncompilable: Vec<String> = set
        .rules
        .iter()
        .filter(|r| r.compiled().is_none())
        .map(|r| r.id.clone())
        .collect();
    Stats {
        total: set.rules.len() + set.path_scoped.len(),
        active: set.rules.len() - uncompilable.len(),
        path_scoped: set.path_scoped.clone(),
        uncompilable,
    }
}
