mod binary;
mod hash_table;
mod language;
mod lexicon;
pub mod lightgbm;
mod pinyin;
mod ranking;
mod trie;

use std::{collections::HashSet, fs, io, path::Path};

use anyime_core::{Candidate, ImeEngine, SearchOptions};
use language::{LanguageModel, Traditional};
use lexicon::{Lexicon, Word, read_syllables};
use pinyin::{Syllable, Syllables};
use ranking::{CandidateFeatures, Ranking, RecallFeatures};
use trie::Cursor;

pub struct WeType {
    lexicon: Lexicon,
    syllables: Syllables,
    language: LanguageModel,
    traditional: Traditional,
    ranking: Option<Ranking>,
}

impl WeType {
    pub fn load(directory: impl AsRef<Path>) -> io::Result<Self> {
        let directory = directory.as_ref();
        let read = |name| {
            let path = directory.join(name);
            fs::read(&path).map_err(|error| {
                io::Error::new(error.kind(), format!("{}: {error}", path.display()))
            })
        };
        let hp_base = match read("hp_base.bin") {
            Ok(data) => Some(data),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        let ranking = match (read("md.bin"), read("mdltr.bin")) {
            (Ok(md), Ok(ltr)) => Some(Ranking::parse(&md, &ltr, hp_base.as_deref())?),
            (Err(error), _) | (_, Err(error)) if error.kind() != io::ErrorKind::NotFound => {
                return Err(error);
            }
            _ => None,
        };
        Ok(Self {
            ranking,
            lexicon: Lexicon::parse(read("bwcn.bin")?)?,
            syllables: Syllables::new(read_syllables(&read("prism_v2.bin")?)?),
            language: LanguageModel::parse(read("lmcn.bin")?)?,
            traditional: Traditional::parse(read("stt.bin")?)?,
        })
    }

    pub fn to_traditional(&self, text: &str) -> String {
        self.traditional.convert(text)
    }

    pub fn verify_lexicon(&self) -> (usize, usize, usize) {
        let mut keys = 0;
        let mut unreadable = 0;
        let mut words = 0;
        self.lexicon.trie.visit(|_, key| {
            keys += 1;
            if let Some(entries) = self.lexicon.words(key, u32::MAX as usize) {
                words += entries.len();
            } else {
                unreadable += 1;
            }
        });
        (keys, unreadable, words)
    }

    fn dict_log_prob(&self, word: &Word) -> f64 {
        (f64::from(word.frequency.max(1)) / self.lexicon.total_frequency as f64).log10()
    }

    fn find_words(
        &self,
        input: &str,
        syllables: &[Vec<Syllable<'_>>],
        start: usize,
        limit: usize,
    ) -> Vec<Match> {
        let trie = &self.lexicon.trie;
        let mut matches = Vec::new();
        let mut prefixes = vec![Prefix {
            cursor: trie.root(),
            offset: start,
            key: Vec::new(),
            penalty: 0.0,
            abbreviations: Vec::new(),
            fuzzy_features: Vec::new(),
        }];
        while let Some(prefix) = prefixes.pop() {
            for syllable in syllables[prefix.offset].iter().rev() {
                let Some(cursor) = trie.advance(prefix.cursor, syllable.spelling.as_bytes()) else {
                    continue;
                };
                let mut key = prefix.key.clone();
                key.extend_from_slice(syllable.spelling.as_bytes());
                let mut end = prefix.offset + syllable.consumed;
                if input.as_bytes().get(end) == Some(&b'\'') {
                    end += 1;
                }
                let typed = &input[prefix.offset..prefix.offset + syllable.consumed];
                let cost = if syllable.abbreviated {
                    self.ranking.as_ref().map_or(syllable.penalty, |ranking| {
                        ranking.completion_penalty(typed)
                    })
                } else {
                    syllable.penalty
                };
                let penalty = prefix.penalty + cost;
                let mut abbreviations = prefix.abbreviations.clone();
                if syllable.abbreviated {
                    let initial = if typed.len() == 2 { typed } else { &typed[..1] };
                    abbreviations.push(initial.to_owned());
                }
                let mut fuzzy_features = prefix.fuzzy_features.clone();
                if let Some(feat) = syllable.fuzzy_feature {
                    fuzzy_features.push(feat);
                }
                if trie.terminal(cursor)
                    && let Some(words) = self.lexicon.words(&key, limit)
                {
                    matches.extend(words.into_iter().map(|word| Match {
                        word,
                        end,
                        penalty,
                        abbreviations: abbreviations.clone(),
                        fuzzy_features: fuzzy_features.clone(),
                    }));
                }
                if end + 1 < syllables.len()
                    && let Some(cursor) = trie.advance(cursor, b",")
                {
                    key.push(b',');
                    prefixes.push(Prefix {
                        cursor,
                        offset: end,
                        key,
                        penalty,
                        abbreviations,
                        fuzzy_features,
                    });
                }
            }
        }
        matches
    }

    fn search_with_abbreviation(
        &self,
        input: &str,
        options: &SearchOptions,
        abbreviated: bool,
    ) -> Vec<Scored> {
        let mut syllables: Vec<_> = (0..input.len())
            .map(|offset| {
                self.syllables
                    .matches(&input[offset..], &options.fuzzy, abbreviated)
            })
            .collect();
        syllables.push(Vec::new());
        let mut paths = vec![Vec::<PathScore>::new(); syllables.len()];
        let mut candidates = Vec::new();
        for offset in 0..input.len() {
            if input.as_bytes()[offset] == b'\'' {
                let paths_here = std::mem::take(&mut paths[offset]);
                paths[offset + 1].extend(paths_here);
                continue;
            }
            if offset != 0 && paths[offset].is_empty() {
                continue;
            }
            paths[offset].sort_by(|a, b| b.score.total_cmp(&a.score));
            paths[offset].truncate(12);
            let prior = std::mem::take(&mut paths[offset]);
            let matches = self.find_words(input, &syllables, offset, options.limit.max(12));
            for Match {
                word,
                end,
                penalty,
                abbreviations,
                fuzzy_features,
            } in matches
            {
                let dict_log_prob = self.dict_log_prob(&word);
                if offset == 0 {
                    // Single-word bwcn.bin candidate: feature 39 is dict_log_prob, while path
                    // continuation uses WeType's BOS-rooted lmcn.bin transition from "<s>".
                    let bos_prob = self.language.transition("<s>", &word.text, dict_log_prob);
                    let dict_features = CandidateFeatures {
                        consumed: end,
                        from_lm: false,
                        raw_lm_prob: 0.0,
                        lm_path_score: 0.0,
                        dict_log_prob,
                        abbreviations: abbreviations.clone(),
                        fuzzy_features: fuzzy_features.clone(),
                    };
                    let mix_adj = self
                        .ranking
                        .as_ref()
                        .map_or(0.0, |r| r.mix_rerank_adjustment(&dict_features));
                    let dict_score = dict_log_prob - penalty + mix_adj * 0.1;
                    candidates.push(Scored {
                        text: word.text.clone(),
                        end,
                        score: dict_score,
                        features: dict_features,
                    });
                    let path_score = bos_prob - penalty;
                    paths[end].push(PathScore {
                        text: word.text.clone(),
                        last_word: word.text,
                        score: path_score,
                        raw_lm_prob: bos_prob,
                        abbreviations,
                        fuzzy_features,
                    });
                } else {
                    for path in &prior {
                        let transition = self.language.transition(
                            &path.last_word,
                            &word.text,
                            dict_log_prob,
                        );
                        let raw_lm_prob = path.raw_lm_prob + transition;
                        let lm_path_score = path.score + transition - penalty;
                        let text = format!("{}{}", path.text, word.text);
                        let mut merged_abbr = path.abbreviations.clone();
                        merged_abbr.extend(abbreviations.iter().cloned());
                        let mut merged_fuzzy = path.fuzzy_features.clone();
                        merged_fuzzy.extend(fuzzy_features.iter().copied());
                        if end == input.len() {
                            let features = CandidateFeatures {
                                consumed: end,
                                from_lm: true,
                                raw_lm_prob,
                                lm_path_score,
                                dict_log_prob: 0.0,
                                abbreviations: merged_abbr.clone(),
                                fuzzy_features: merged_fuzzy.clone(),
                            };
                            candidates.push(Scored {
                                text: text.clone(),
                                end,
                                score: lm_path_score,
                                features,
                            });
                        }
                        paths[end].push(PathScore {
                            text,
                            last_word: word.text.clone(),
                            score: lm_path_score,
                            raw_lm_prob,
                            abbreviations: merged_abbr,
                            fuzzy_features: merged_fuzzy,
                        });
                    }
                }
            }
        }
        candidates
    }
}

struct Match {
    word: Word,
    end: usize,
    penalty: f64,
    abbreviations: Vec<String>,
    fuzzy_features: Vec<&'static str>,
}

struct Prefix {
    cursor: Cursor,
    offset: usize,
    key: Vec<u8>,
    penalty: f64,
    abbreviations: Vec<String>,
    fuzzy_features: Vec<&'static str>,
}

struct Scored {
    text: String,
    end: usize,
    score: f64,
    features: CandidateFeatures,
}

#[derive(Clone)]
struct PathScore {
    text: String,
    last_word: String,
    score: f64,
    raw_lm_prob: f64,
    abbreviations: Vec<String>,
    fuzzy_features: Vec<&'static str>,
}

impl ImeEngine for WeType {
    fn search(&self, input: &str, options: &SearchOptions) -> Vec<Candidate> {
        if input.is_empty()
            || input.len() > 64
            || !input.bytes().all(|b| b.is_ascii_lowercase() || b == b'\'')
        {
            return Vec::new();
        }
        let mut raw = self.search_with_abbreviation(input, options, false);
        if !raw.iter().any(|candidate| candidate.end == input.len()) {
            raw.extend(self.search_with_abbreviation(input, options, true));
        }

        // Deduplicate by (text, end), preferring single-word dictionary entries and higher base score.
        raw.sort_by(|a, b| {
            b.end
                .cmp(&a.end)
                .then(a.features.from_lm.cmp(&b.features.from_lm))
                .then_with(|| b.score.total_cmp(&a.score))
                .then_with(|| a.text.cmp(&b.text))
        });
        let mut unique = HashSet::new();
        raw.retain(|candidate| unique.insert((candidate.text.clone(), candidate.end)));

        let mut full_dict = Vec::new();
        let mut full_lm = Vec::new();
        let mut prefix_dict = Vec::new();
        for candidate in raw {
            if candidate.end == input.len() {
                if candidate.features.from_lm {
                    full_lm.push(candidate);
                } else {
                    full_dict.push(candidate);
                }
            } else if !candidate.features.from_lm {
                prefix_dict.push(candidate);
            }
        }

        full_dict.sort_by(|a, b| b.score.total_cmp(&a.score).then_with(|| a.text.cmp(&b.text)));
        full_lm.sort_by(|a, b| b.score.total_cmp(&a.score).then_with(|| a.text.cmp(&b.text)));
        prefix_dict.sort_by(|a, b| {
            b.end
                .cmp(&a.end)
                .then_with(|| b.score.total_cmp(&a.score))
                .then_with(|| a.text.cmp(&b.text))
        });

        // Mix full-input dictionary words, recalled LM sentences (gated by md.bin's one-layer MLP),
        // and bwcn.bin prefix candidates so long inputs expose prefix words rather than noisy LM tails.
        let mut full = Vec::new();
        full.extend(full_dict);
        let lm_cap = if full.is_empty() { 2 } else { 1 };
        if let Some(best_lm) = full_lm.first() {
            let best_lm_prob = best_lm.features.raw_lm_prob;
            let best_lm_score = best_lm.score;
            let best_comp = best_lm.features.abbreviations.len() as f64;
            for (rank, candidate) in full_lm.into_iter().enumerate() {
                if rank >= lm_cap {
                    break;
                }
                let keep = if rank == 0 && full.is_empty() {
                    true
                } else if let Some(ranking) = &self.ranking {
                    let recall = ranking.recall_score(&RecallFeatures {
                        best_cand_typo: 0.0,
                        best_cand_completion: best_comp,
                        best_cand_lm: best_lm_prob,
                        cand_typo: 0.0,
                        cand_completion: candidate.features.abbreviations.len() as f64,
                        cand_lm: candidate.features.raw_lm_prob,
                        rank: rank as f64,
                        typo_rank: 0.0,
                    });
                    if full.is_empty() {
                        // Keep a second LM sentence only when it is close to the top sentence and recalled.
                        recall > 0.0 && candidate.score >= best_lm_score - 1.0
                    } else {
                        // Keep an LM sentence alongside full-input dictionary words only when recalled
                        // and competitive with the top dictionary word.
                        let top_dict = full[0].features.dict_log_prob;
                        recall > 0.0 && candidate.features.raw_lm_prob >= top_dict - 2.0
                    }
                } else {
                    rank == 0 && full.is_empty()
                };
                if keep {
                    full.push(candidate);
                }
            }
        }

        let mut results = Vec::with_capacity(full.len() + prefix_dict.len());
        results.extend(full);
        results.extend(prefix_dict);

        if let Some(ranking) = &self.ranking {
            let rerank_top_n = ranking.hyper.rerank_top_n;
            // Rerank the top full-input group with LightGBM Forest 0 (26-key), matching WeType's
            // 0x1039000 pipeline while preserving full-input precedence over prefix fallbacks.
            let full_count = results
                .iter()
                .take_while(|candidate| candidate.end == input.len())
                .count();
            let top_n = full_count.min(rerank_top_n);
            if top_n >= 2 {
                let features: Vec<_> = results[..top_n]
                    .iter()
                    .map(|candidate| candidate.features.clone())
                    .collect();
                let scores = ranking.rerank_scores(&features, input.len());
                for (candidate, score) in results[..top_n].iter_mut().zip(scores) {
                    candidate.score = score;
                }
                results[..top_n].sort_by(|a, b| b.score.total_cmp(&a.score));
            }
        }

        let mut seen = HashSet::new();
        results
            .into_iter()
            .filter_map(|candidate| {
                let text = if options.traditional {
                    self.traditional.convert(&candidate.text)
                } else {
                    candidate.text
                };
                seen.insert((text.clone(), candidate.end))
                    .then_some(Candidate {
                        text,
                        consumed: candidate.end,
                    })
            })
            .take(options.limit)
            .collect()
    }
}

pub mod cloud;
