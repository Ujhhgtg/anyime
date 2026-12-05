use std::collections::{BTreeMap, BTreeSet};

use anyime_core::FuzzyRule;

pub struct Syllables {
    spellings: BTreeSet<String>,
    by_initial: BTreeMap<String, Vec<String>>,
}

#[derive(Clone, Debug)]
pub struct Syllable<'a> {
    pub spelling: &'a str,
    pub consumed: usize,
    pub penalty: f64,
    pub abbreviated: bool,
    pub fuzzy_feature: Option<&'static str>,
}

impl Syllables {
    pub fn new(spellings: Vec<String>) -> Self {
        let spellings: BTreeSet<_> = spellings.into_iter().collect();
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
        }
    }

    pub fn matches<'a>(
        &'a self,
        input: &'a str,
        fuzzy: &[FuzzyRule],
        abbreviated: bool,
    ) -> Vec<Syllable<'a>> {
        let section = input.split('\'').next().unwrap_or_default();
        let mut matched = Vec::new();
        for consumed in (1..=section.len().min(6)).rev() {
            let typed = &section[..consumed];
            let mut alternatives: BTreeMap<&str, (f64, Option<&'static str>)> = BTreeMap::new();
            alternatives.insert(typed, (0.0, None));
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
                if self.spellings.contains(spelling) {
                    matched.push(Syllable {
                        spelling,
                        consumed,
                        penalty,
                        abbreviated: false,
                        fuzzy_feature,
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
                            penalty: 1.15,
                            abbreviated: true,
                            fuzzy_feature: None,
                        }),
                );
            }
        }
        matched.sort_by(|a, b| {
            a.penalty
                .total_cmp(&b.penalty)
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
