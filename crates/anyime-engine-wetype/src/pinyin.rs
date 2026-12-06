use std::collections::{BTreeMap, BTreeSet, HashMap};

use anyime_core::FuzzyRule;

use crate::lexicon::Prism;

// Exact 26-key QWERTY neighbor table extracted from libwxhld.so (file offset 0x23b4868).
const QWERTY_NEIGHBORS: [&str; 26] = [
    "qsw",   // a
    "hnv",   // b
    "fvx",   // c
    "efrsx", // d
    "drsw",  // e
    "cdgrt", // f
    "fhtvy", // g
    "bgjuy", // h
    "jkou",  // i
    "hiknu", // j
    "ijlmo", // k
    "kop",   // l
    "kn",    // m
    "bjm",   // n
    "iklp",  // o
    "lo",    // p
    "aw",    // q
    "deft",  // r
    "adewz", // s
    "fgry",  // t
    "hijy",  // u
    "bcg",   // v
    "aeqs",  // w
    "cdz",   // x
    "ghtu",  // y
    "sx",    // z
];

// Exact ExchangeTypoAugmenter bitmask table extracted from libwxhld.so (file offset 0x5396b0).
// Indexed by second char (b - 'a'), bit (a - 'a') indicates whether (a, b) can be swapped.
const EXCHANGE_MASK: [u64; 26] = [
    0x3cfffff, 0x0104111, 0x0104191, 0x0104111, 0x3cfffff, 0x0104111, 0x3dffeff, 0x0106111,
    0x3dffeff, 0x0100100, 0x0104011, 0x0304111, 0x0104111, 0x3ffffff, 0x3dffeff, 0x0104111,
    0x0100100, 0x3dfffff, 0x0104191, 0x0104111, 0x3cfffff, 0x3cffeff, 0x0104011, 0x0100100,
    0x0104111, 0x0104191,
];

// Exact InsertAtMiddleTypoAugmenter bitmask table extracted from libwxhld.so (file offset 0x539780).
// Indexed by preceding char (prev - 'a'), bit (next - 'a') indicates whether a letter may be
// inserted between `prev` and `next`.
const INSERT_MASK: [u64; 26] = [
    0x0000040, 0x0006110, 0x0106111, 0x0106111, 0x0000040, 0x0102100, 0x0106101, 0x0106141,
    0x0006040, 0x0106011, 0x0106101, 0x0106111, 0x0106110, 0x0106110, 0x0000040, 0x0106110,
    0x0106011, 0x0106101, 0x0106111, 0x0106110, 0x0002100, 0x0000000, 0x0002100, 0x0106011,
    0x0106010, 0x0106111,
];

pub fn qwerty_neighbors(ch: u8) -> &'static [u8] {
    if ch.is_ascii_lowercase() {
        QWERTY_NEIGHBORS[(ch - b'a') as usize].as_bytes()
    } else {
        b""
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TypoKind {
    Replace,
    Insert,
    Delete,
    Exchange,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TypoOp {
    pub kind: TypoKind,
    pub pos: usize,
    pub typed: u8,
    pub target: u8,
}

pub struct Syllables {
    spellings: BTreeSet<String>,
    by_initial: BTreeMap<String, Vec<String>>,
    prism_completions: HashMap<String, Vec<String>>,
    spelling_to_id: HashMap<String, u16>,
}

#[derive(Clone, Debug)]
pub struct Syllable<'a> {
    pub spelling: &'a str,
    pub consumed: usize,
    pub penalty: f64,
    pub abbreviated: bool,
    pub fuzzy_feature: Option<&'static str>,
    pub typo: Option<TypoOp>,
}

impl Syllables {
    pub fn from_prism(prism: Prism) -> Self {
        let spellings: BTreeSet<_> = prism.spellings.into_iter().collect();
        let mut by_initial: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for spelling in &spellings {
            let length = if ["zh", "ch", "sh"]
                .iter()
                .any(|initial| spelling.starts_with(initial))
            {
                2
            } else {
                1
            };
            for end in 1..=length.min(spelling.len()) {
                by_initial
                    .entry(spelling[..end].to_owned())
                    .or_default()
                    .push(spelling.clone());
            }
        }
        Self {
            spellings,
            by_initial,
            prism_completions: prism.completions,
            spelling_to_id: prism.spelling_to_id,
        }
    }

    pub fn syllable_id(&self, spelling: &str) -> Option<u16> {
        self.spelling_to_id.get(spelling).copied()
    }

    pub fn is_valid_syllable(&self, s: &str) -> bool {
        self.spellings.contains(s)
    }

    pub fn prism_completions(&self, prefix: &str) -> &[String] {
        self.prism_completions
            .get(prefix)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn matches<'a>(
        &'a self,
        input: &'a str,
        offset: usize,
        fuzzy: &[FuzzyRule],
        abbreviated: bool,
        allow_typos: bool,
    ) -> Vec<Syllable<'a>> {
        let section = input[offset..].split('\'').next().unwrap_or_default();
        let mut matched = Vec::new();
        let mut seen_exact: BTreeSet<(&str, usize)> = BTreeSet::new();

        for consumed in (1..=section.len().min(6)).rev() {
            let typed = &section[..consumed];
            // Normalize yv/jv/qv/xv -> yu/ju/qu/xu and lve/nve -> lue/nue (YvLike / LveAndNve).
            let normalized = match typed {
                "jv" => Some("ju"),
                "qv" => Some("qu"),
                "xv" => Some("xu"),
                "yv" => Some("yu"),
                "lve" => Some("lue"),
                "nve" => Some("nue"),
                _ => None,
            };
            let canonical = normalized.unwrap_or(typed);

            let mut alternatives: BTreeMap<&str, (f64, Option<&'static str>)> = BTreeMap::new();
            alternatives.insert(canonical, (0.0, None));
            for &rule in fuzzy {
                let new: Vec<_> = alternatives
                    .iter()
                    .filter_map(|(&value, &(penalty, existing))| {
                        let (replaced, feature) = replace(value, rule)?;
                        Some((
                            self.spellings.get(&replaced)?.as_str(),
                            (penalty + 0.4, existing.or(feature)),
                        ))
                    })
                    .collect();
                for (value, entry) in new {
                    alternatives.entry(value).or_insert(entry);
                }
            }
            for (spelling, (penalty, fuzzy_feature)) in alternatives {
                if let Some(stored) = self.spellings.get(spelling)
                    && seen_exact.insert((stored.as_str(), consumed))
                {
                    matched.push(Syllable {
                        spelling: stored.as_str(),
                        consumed,
                        penalty,
                        abbreviated: false,
                        fuzzy_feature,
                        typo: None,
                    });
                }
            }
            if abbreviated && let Some(spellings) = self.by_initial.get(typed) {
                matched.extend(
                    spellings
                        .iter()
                        .filter(|s| s.as_str() != typed)
                        .map(|spelling| Syllable {
                            spelling,
                            consumed,
                            penalty: 0.586_424_4,
                            abbreviated: true,
                            fuzzy_feature: None,
                            typo: None,
                        }),
                );
            }
        }

        if allow_typos {
            let mut seen_typo: BTreeSet<(&str, usize)> = BTreeSet::new();
            let mut push_typo = |spelling_str: &str, consumed: usize, op: TypoOp| {
                if let Some(stored) = self.spellings.get(spelling_str)
                    && !seen_exact.contains(&(stored.as_str(), consumed))
                    && seen_typo.insert((stored.as_str(), consumed))
                {
                    matched.push(Syllable {
                        spelling: stored.as_str(),
                        consumed,
                        penalty: 1.5,
                        abbreviated: false,
                        fuzzy_feature: None,
                        typo: Some(op),
                    });
                }
            };

            let section_bytes = section.as_bytes();
            let max_len = section_bytes.len().min(6);
            // 1. Replace (KeyboardNeighbourAugmenter @ 0xfea06c): replace 1 key with a QWERTY
            // neighbor (including 1-char syllables such as w->a in wmen->阿门).
            for consumed in (1..=max_len).rev() {
                let typed = &section_bytes[..consumed];
                let mut buf = [0u8; 6];
                buf[..consumed].copy_from_slice(typed);
                for i in 0..consumed {
                    let orig = typed[i];
                    for &nbr in qwerty_neighbors(orig) {
                        buf[i] = nbr;
                        if let Ok(cand) = std::str::from_utf8(&buf[..consumed]) {
                            push_typo(
                                cand,
                                consumed,
                                TypoOp {
                                    kind: TypoKind::Replace,
                                    pos: offset + i,
                                    typed: orig,
                                    target: nbr,
                                },
                            );
                        }
                    }
                    buf[i] = orig;
                }
            }

            // 2. InsertAtMiddleTypoAugmenter (@ 0xfe9d54): insert 1 missing letter strictly
            // between two adjacent characters whenever INSERT_MASK[prev] has bit `next` set.
            for consumed in (2..=section_bytes.len().min(5)).rev() {
                let typed = &section_bytes[..consumed];
                let mut buf = [0u8; 6];
                for pos_in_syl in 1..consumed {
                    let prev = typed[pos_in_syl - 1];
                    let next = typed[pos_in_syl];
                    if !prev.is_ascii_lowercase() || !next.is_ascii_lowercase() {
                        continue;
                    }
                    if (INSERT_MASK[(prev - b'a') as usize] >> (next - b'a')) & 1 == 0 {
                        continue;
                    }
                    buf[..pos_in_syl].copy_from_slice(&typed[..pos_in_syl]);
                    buf[pos_in_syl + 1..=consumed].copy_from_slice(&typed[pos_in_syl..consumed]);
                    for ins in b'a'..=b'z' {
                        buf[pos_in_syl] = ins;
                        if let Ok(cand) = std::str::from_utf8(&buf[..=consumed]) {
                            push_typo(
                                cand,
                                consumed,
                                TypoOp {
                                    kind: TypoKind::Insert,
                                    pos: offset + pos_in_syl,
                                    typed: 0,
                                    target: ins,
                                },
                            );
                        }
                    }
                }
            }

            // 3. ExchangeTypoAugmenter (@ 0xfe9988): swap adjacent (a, b) when EXCHANGE_MASK[b]
            // has bit `a` set.
            for consumed in (2..=max_len).rev() {
                let typed = &section_bytes[..consumed];
                let mut buf = [0u8; 6];
                buf[..consumed].copy_from_slice(typed);
                for i in 0..consumed - 1 {
                    let a = typed[i];
                    let b = typed[i + 1];
                    if a == b || !a.is_ascii_lowercase() || !b.is_ascii_lowercase() {
                        continue;
                    }
                    if (EXCHANGE_MASK[(b - b'a') as usize] >> (a - b'a')) & 1 == 0 {
                        continue;
                    }
                    buf.swap(i, i + 1);
                    if let Ok(cand) = std::str::from_utf8(&buf[..consumed]) {
                        push_typo(
                            cand,
                            consumed,
                            TypoOp {
                                kind: TypoKind::Exchange,
                                pos: offset + i,
                                typed: a,
                                target: b,
                            },
                        );
                    }
                    buf.swap(i, i + 1);
                }
            }

            // 4. SkipTypoAugmenter (@ 0xfe964c): skip a repeated adjacent character (typed[i] == typed[i-1]).
            for consumed in (2..=section_bytes.len().min(7)).rev() {
                let typed = &section_bytes[..consumed];
                let mut buf = [0u8; 6];
                for i in 1..consumed {
                    if typed[i] != typed[i - 1] {
                        continue;
                    }
                    buf[..i].copy_from_slice(&typed[..i]);
                    buf[i..consumed - 1].copy_from_slice(&typed[i + 1..consumed]);
                    if let Ok(cand) = std::str::from_utf8(&buf[..consumed - 1]) {
                        push_typo(
                            cand,
                            consumed,
                            TypoOp {
                                kind: TypoKind::Delete,
                                pos: offset + i,
                                typed: typed[i],
                                target: 0,
                            },
                        );
                    }
                }
            }
        }

        matched.sort_by(|a, b| {
            a.typo
                .is_some()
                .cmp(&b.typo.is_some())
                .then(a.abbreviated.cmp(&b.abbreviated))
                .then_with(|| a.penalty.total_cmp(&b.penalty))
                .then(b.consumed.cmp(&a.consumed))
        });
        matched
    }
}

fn replace(typed: &str, rule: FuzzyRule) -> Option<(String, Option<&'static str>)> {
    use FuzzyRule::*;
    let (first, second, position, fwd_feat, rev_feat) = match rule {
        ZZh => ("z", "zh", 0, Some("f_z_zh"), Some("f_zh_z")),
        CCh => ("c", "ch", 0, Some("f_c_ch"), Some("f_ch_c")),
        SSh => ("s", "sh", 0, Some("f_s_sh"), Some("f_sh_s")),
        NL => ("n", "l", 0, Some("f_n_l"), Some("f_l_n")),
        RL => ("r", "l", 0, Some("f_r_l"), None),
        HF => ("h", "f", 0, Some("f_h_f"), None),
        GK => ("g", "k", 0, Some("f_g_k"), Some("f_k_g")),
        AnAng => ("an", "ang", 1, Some("f_xn_xng"), Some("f_xng_xn")),
        EnEng => ("en", "eng", 1, Some("f_xn_xng"), Some("f_xng_xn")),
        InIng => ("in", "ing", 1, Some("f_xn_xng"), Some("f_xng_xn")),
        IanIang => ("ian", "iang", 1, Some("f_xn_xng"), Some("f_xng_xn")),
        UanUang => ("uan", "uang", 1, Some("f_xn_xng"), Some("f_xng_xn")),
        OnOng => ("on", "ong", 1, Some("f_xn_xng"), Some("f_xng_xn")),
        HuiFei => ("hui", "fei", 2, Some("f_h_f"), None),
        HuangWang => ("huang", "wang", 2, None, None),
        UnOng => ("un", "ong", 1, Some("f_xn_xng"), Some("f_xng_xn")),
        UnIong => ("un", "iong", 1, Some("f_xn_xng"), Some("f_xng_xn")),
        AnAi => ("an", "ai", 1, Some("f_an_ai"), Some("f_ai_an")),
        EngOng => ("eng", "ong", 1, None, None),
    };
    for (from, to, feat) in [(second, first, rev_feat), (first, second, fwd_feat)] {
        match position {
            0 if let Some(rest) = typed.strip_prefix(from) => {
                return Some((format!("{to}{rest}"), feat));
            }
            1 if let Some(rest) = typed.strip_suffix(from) => {
                return Some((format!("{rest}{to}"), feat));
            }
            2 if typed == from => return Some((to.to_owned(), feat)),
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{FuzzyRule::*, replace};

    #[test]
    fn fuzzy_rules_work_in_both_directions() {
        for (rule, first, second) in [
            (ZZh, "zong", "zhong"),
            (CCh, "can", "chan"),
            (SSh, "san", "shan"),
            (NL, "ni", "li"),
            (RL, "ran", "lan"),
            (HF, "hu", "fu"),
            (GK, "ge", "ke"),
            (AnAng, "ban", "bang"),
            (EnEng, "fen", "feng"),
            (InIng, "jin", "jing"),
            (IanIang, "lian", "liang"),
            (UanUang, "duan", "duang"),
            (OnOng, "don", "dong"),
            (HuiFei, "hui", "fei"),
            (HuangWang, "huang", "wang"),
            (UnOng, "dun", "dong"),
            (UnIong, "jun", "jiong"),
            (AnAi, "ban", "bai"),
            (EngOng, "deng", "dong"),
        ] {
            assert_eq!(replace(first, rule).map(|(s, _)| s).as_deref(), Some(second));
            assert_eq!(replace(second, rule).map(|(s, _)| s).as_deref(), Some(first));
        }
    }
}
