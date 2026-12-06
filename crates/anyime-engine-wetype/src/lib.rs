mod binary;
mod hash_table;
mod language;
mod lexicon;
pub mod lightgbm;
mod marisa;
mod pinyin;
mod ranking;
mod trie;

use std::{
    collections::{HashMap, HashSet},
    fs, io,
    path::Path,
};

use anyime_core::{Candidate, ImeEngine, SearchOptions};
use language::{LanguageModel, Traditional};
use lexicon::{
    Bccn, EmojiDict, EnglishDict, Lexicon, PccDict, PrefixPredictor, Word, read_prism,
};
use pinyin::{Syllable, Syllables, TypoOp};
use ranking::{CandidateFeatures, HyperParams, LtrCandidate, Ranking};
use trie::Cursor;

pub struct WeType {
    lexicon: Lexicon,
    syllables: Syllables,
    language: LanguageModel,
    traditional: Traditional,
    ranking: Option<Ranking>,
    bccn: Option<Bccn>,
    english: Option<EnglishDict>,
    emoji: Option<EmojiDict>,
    prefix_predictor: Option<PrefixPredictor>,
    pcc: Option<PccDict>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct LocalDateTime {
    month: u32,
    day: u32,
    hour: u32,
    minute: u32,
    weekday: u32, // 0 = Sunday .. 6 = Saturday
}

#[cfg(unix)]
fn local_date_time() -> Option<LocalDateTime> {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_secs() as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let ptr = unsafe { libc::localtime_r(&secs, &mut tm) };
    if ptr.is_null() {
        return None;
    }
    Some(LocalDateTime {
        month: (tm.tm_mon + 1) as u32,
        day: tm.tm_mday as u32,
        hour: tm.tm_hour as u32,
        minute: tm.tm_min as u32,
        weekday: tm.tm_wday as u32,
    })
}

#[cfg(not(unix))]
fn local_date_time() -> Option<LocalDateTime> {
    None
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
        let read_optional = |name| match read(name) {
            Ok(data) => Ok(Some(data)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        };

        let hp_base = read_optional("hp_base.bin")?;
        let ranking = match (read_optional("md.bin")?, read_optional("mdltr.bin")?) {
            (Some(md), Some(ltr)) => Some(Ranking::parse(&md, &ltr, hp_base.as_deref())?),
            _ => None,
        };
        let bccn = read_optional("bccn.bin")?.map(Bccn::parse).transpose()?;
        let english = read_optional("bwcnen.bin")?
            .map(EnglishDict::parse)
            .transpose()?;
        let emoji = read_optional("wkvc2e.bin")?
            .map(EmojiDict::parse)
            .transpose()?;
        let prefix_predictor = read_optional("ap.bin")?
            .map(|data| PrefixPredictor::parse(&data))
            .transpose()?;
        let pcc = read_optional("pcc.bin")?.map(PccDict::parse).transpose()?;

        let prism = read_prism(&read("prism_v2.bin")?)?;
        Ok(Self {
            ranking,
            lexicon: Lexicon::parse(read("bwcn.bin")?)?,
            syllables: Syllables::from_prism(prism),
            language: LanguageModel::parse(read("lmcn.bin")?)?,
            traditional: Traditional::parse(read("stt.bin")?)?,
            bccn,
            english,
            emoji,
            prefix_predictor,
            pcc,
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

    fn hyper(&self) -> HyperParams {
        self.ranking
            .as_ref()
            .map(|r| r.hyper.clone())
            .unwrap_or_default()
    }

    fn dict_log_prob(&self, word: &Word) -> f64 {
        (f64::from(word.frequency.max(1)) / self.lexicon.total_frequency as f64).log10()
    }

    fn polyphone_penalty(&self, word: &str, syllable_count: usize, single_syl_id: Option<u16>) -> f64 {
        if syllable_count != 1 {
            return 0.0;
        }
        let (Some(bccn), Some(syl_id)) = (&self.bccn, single_syl_id) else {
            return 0.0;
        };
        let mut chars = word.chars();
        let (Some(ch), None) = (chars.next(), chars.next()) else {
            return 0.0;
        };
        if bccn.is_secondary_pronunciation(ch, syl_id) {
            2.66
        } else {
            0.0
        }
    }

    fn completion_cost(&self) -> f64 {
        self.ranking
            .as_ref()
            .map_or(0.586_424_4, Ranking::completion_cost)
    }

    fn typo_cost(&self, op: &TypoOp) -> f64 {
        self.ranking
            .as_ref()
            .map_or(3.0, |ranking| ranking.typo_cost(op))
    }

    fn group_score(&self, consumed: usize, total: usize) -> f64 {
        self.ranking
            .as_ref()
            .map_or(0.0, |ranking| ranking.group_score(consumed, total))
    }

    fn find_words(
        &self,
        input: &str,
        syllables: &[Vec<Syllable<'_>>],
        start: usize,
        limit: usize,
        max_typos: usize,
        prefix_per_key_cap: usize,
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
            typos: Vec::new(),
            syllable_count: 0,
            boundaries: Vec::new(),
            first_syl_id: None,
        }];
        while let Some(prefix) = prefixes.pop() {
            for syllable in syllables[prefix.offset].iter().rev() {
                if syllable.typo.is_some() && prefix.typos.len() >= max_typos {
                    continue;
                }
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
                let cost = if let Some(op) = syllable.typo {
                    self.typo_cost(&op)
                } else if syllable.abbreviated {
                    self.completion_cost()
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
                let mut typos = prefix.typos.clone();
                if let Some(op) = syllable.typo {
                    typos.push(op);
                }
                let syllable_count = prefix.syllable_count + 1;
                let first_syl_id = prefix
                    .first_syl_id
                    .or_else(|| self.syllables.syllable_id(syllable.spelling));
                let mut boundaries = prefix.boundaries.clone();
                boundaries.push(end);

                if trie.terminal(cursor) {
                    let word_limit = if start == 0 && end < input.len() && syllable_count >= 2 {
                        // hp_base ptr[25]+0x28 = 3: multi-syllable exact prefix per-key cap.
                        prefix_per_key_cap
                    } else if !typos.is_empty() || (!abbreviations.is_empty() && syllable_count >= 2)
                    {
                        limit.min(8)
                    } else {
                        limit
                    };
                    if let Some(words) = self.lexicon.words(&key, word_limit) {
                        matches.extend(words.into_iter().map(|word| Match {
                            word,
                            end,
                            penalty,
                            abbreviations: abbreviations.clone(),
                            fuzzy_features: fuzzy_features.clone(),
                            typos: typos.clone(),
                            syllable_count,
                            boundaries: boundaries.clone(),
                            single_syl_id: if syllable_count == 1 {
                                first_syl_id
                            } else {
                                None
                            },
                        }));
                    }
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
                        typos,
                        syllable_count,
                        boundaries,
                        first_syl_id,
                    });
                }
            }
        }
        matches
    }

    fn recall_pass(
        &self,
        input: &str,
        options: &SearchOptions,
        abbreviated: bool,
        allow_typos: bool,
        prefix_per_key_cap: usize,
    ) -> RecallOutput {
        let mut syllables: Vec<_> = (0..input.len())
            .map(|offset| {
                let abbr_here = if abbreviated
                    && matches!(input, "zh" | "ch" | "sh")
                    && offset > 0
                {
                    false
                } else {
                    abbreviated
                };
                self.syllables
                    .matches(input, offset, &options.fuzzy, abbr_here, allow_typos)
            })
            .collect();

        // Single-letter valid syllable (e.g. "a"): include prism completions (ai/an/ang/ao).
        if !abbreviated
            && input.len() == 1
            && self.syllables.is_valid_syllable(input)
            && !self.syllables.prism_completions(input).is_empty()
        {
            for comp in self.syllables.prism_completions(input) {
                syllables[0].push(Syllable {
                    spelling: comp.as_str(),
                    consumed: input.len(),
                    penalty: self.completion_cost(),
                    abbreviated: true,
                    fuzzy_feature: None,
                    typo: None,
                });
            }
        }
        syllables.push(Vec::new());

        let max_typos = usize::from(allow_typos);
        let mut paths = vec![Vec::<PathScore>::new(); syllables.len()];
        let mut dict_words = Vec::new();
        let mut lm_sentences = Vec::new();
        let word_limit = options.limit.max(20);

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
            let matches = self.find_words(
                input,
                &syllables,
                offset,
                word_limit,
                max_typos,
                prefix_per_key_cap,
            );
            for Match {
                word,
                end,
                penalty,
                abbreviations,
                fuzzy_features,
                typos,
                syllable_count,
                boundaries,
                single_syl_id,
            } in matches
            {
                let dict_log_prob = self.dict_log_prob(&word);
                let poly_pen = self.polyphone_penalty(&word.text, syllable_count, single_syl_id);
                if offset == 0 {
                    let bos_prob = self.language.bos_transition(&word.text, dict_log_prob);
                    let lm_path_score = bos_prob - penalty - poly_pen;
                    dict_words.push(RecalledWord {
                        text: word.text.clone(),
                        consumed: end,
                        dict_log_prob,
                        bos_prob,
                        lm_path_score,
                        penalty,
                        poly_pen,
                        abbreviations: abbreviations.clone(),
                        fuzzy_features: fuzzy_features.clone(),
                        typos: typos.clone(),
                        syllable_count,
                        boundaries: boundaries.clone(),
                    });
                    paths[end].push(PathScore {
                        text: word.text.clone(),
                        last_word: word.text,
                        score: lm_path_score,
                        raw_lm_prob: bos_prob,
                        abbreviations,
                        fuzzy_features,
                        typos,
                        word_count: 1,
                        syllable_count,
                        boundaries,
                    });
                } else {
                    for path in &prior {
                        if path.typos.len() + typos.len() > max_typos {
                            continue;
                        }
                        let transition = self.language.transition(
                            &path.last_word,
                            &word.text,
                            dict_log_prob,
                        );
                        let raw_lm_prob = path.raw_lm_prob + transition;
                        let lm_path_score = path.score + transition - penalty - poly_pen;
                        let text = format!("{}{}", path.text, word.text);
                        let mut merged_abbr = path.abbreviations.clone();
                        merged_abbr.extend(abbreviations.iter().cloned());
                        let mut merged_fuzzy = path.fuzzy_features.clone();
                        merged_fuzzy.extend(fuzzy_features.iter().copied());
                        let mut merged_typos = path.typos.clone();
                        merged_typos.extend(typos.iter().copied());
                        let mut merged_bounds = path.boundaries.clone();
                        merged_bounds.extend(boundaries.iter().copied());
                        let word_count = path.word_count + 1;
                        let total_syls = path.syllable_count + syllable_count;
                        if end == input.len() {
                            lm_sentences.push(RecalledSentence {
                                text: text.clone(),
                                consumed: end,
                                raw_lm_prob,
                                lm_path_score,
                                abbreviations: merged_abbr.clone(),
                                fuzzy_features: merged_fuzzy.clone(),
                                typos: merged_typos.clone(),
                                word_count,
                                syllable_count: total_syls,
                                boundaries: merged_bounds.clone(),
                            });
                        }
                        paths[end].push(PathScore {
                            text,
                            last_word: word.text.clone(),
                            score: lm_path_score,
                            raw_lm_prob,
                            abbreviations: merged_abbr,
                            fuzzy_features: merged_fuzzy,
                            typos: merged_typos,
                            word_count,
                            syllable_count: total_syls,
                            boundaries: merged_bounds,
                        });
                    }
                }
            }
        }

        // Collect valid syllable boundaries from the highest-scoring full-coverage path
        // (falling back to the longest partial path if none reaches input.len()).
        let mut valid_boundaries = HashSet::new();
        let best_full_bounds = dict_words
            .iter()
            .filter(|w| w.consumed == input.len() && w.typos.is_empty())
            .map(|w| (w.lm_path_score, &w.boundaries))
            .chain(
                lm_sentences
                    .iter()
                    .filter(|s| s.typos.is_empty())
                    .map(|s| (s.lm_path_score, &s.boundaries)),
            )
            .max_by(|a, b| a.0.total_cmp(&b.0))
            .or_else(|| {
                dict_words
                    .iter()
                    .filter(|w| w.consumed == input.len())
                    .map(|w| (w.lm_path_score, &w.boundaries))
                    .chain(lm_sentences.iter().map(|s| (s.lm_path_score, &s.boundaries)))
                    .max_by(|a, b| a.0.total_cmp(&b.0))
            })
            .map(|(_, b)| b.clone());
        if let Some(bounds) = best_full_bounds {
            for b in bounds {
                if b < input.len() {
                    valid_boundaries.insert(b);
                }
            }
        } else if let Some(best) = paths
            .iter()
            .enumerate()
            .rev()
            .find(|(idx, list)| *idx < input.len() && !list.is_empty())
            .and_then(|(_, list)| list.iter().max_by(|a, b| a.score.total_cmp(&b.score)))
        {
            for &b in &best.boundaries {
                if b < input.len() {
                    valid_boundaries.insert(b);
                }
            }
        }

        RecallOutput {
            dict_words,
            lm_sentences,
            valid_boundaries,
        }
    }

    fn recall_english(&self, input: &str, valid_boundaries: &HashSet<usize>) -> Vec<LtrCandidate> {
        let Some(english) = &self.english else {
            return Vec::new();
        };
        let mut out = Vec::new();
        let total = input.len();
        // Query full input and exact prefix lengths (on valid syllable boundaries or length 2..=5).
        let mut lens = vec![total];
        for len in (2..total).rev() {
            if valid_boundaries.contains(&len) || len <= 5 {
                lens.push(len);
            }
        }
        for len in lens {
            let key = &input[..len];
            let words = english.words(key);
            let Some(top) = words.first() else {
                continue;
            };
            // Only recall prefix/full entries whose spelling matches the input slice case-insensitively.
            if !top.text.eq_ignore_ascii_case(key) {
                continue;
            }
            let bwcn_log =
                (f64::from(top.frequency.max(1)) / english.total_frequency as f64).log10();
            let bos = self.language.bos_transition(&top.text, -10.0);
            let g = self.group_score(len, total);
            // Verified via fm2_gdb.log & trace2_gdb.log (hp_base ptr[0]+0x20 = -0.752).
            let en_score = bos - 0.751;
            out.push(LtrCandidate {
                text: top.text.clone(),
                consumed: len,
                s158: g + en_score,
                f15c: 0.0,
                g16c: g,
                cand_29c: 0.0,
                b222: true,
                bit_10: false,
                bit_20: false,
                is_pcc: false,
                features: CandidateFeatures {
                    consumed: len,
                    from_lm: false,
                    is_english: true,
                    in_vec_a: true,
                    raw_lm_prob: bos,
                    lm_path_score: bos,
                    dict_log_prob: bwcn_log,
                    abbreviations: Vec::new(),
                    fuzzy_features: Vec::new(),
                    typos: Vec::new(),
                    word_count: 1,
                    syllable_count: 1,
                },
            });
        }
        out
    }

    // Recall exact full-coverage mispronounced words from pcc.bin (dict_type = 4, t = 16).
    // Verified via trace_gdb.log #17 (fanyi -> 皈依): s = g + log10(freq / 4.2e9) - 1.5.
    fn recall_pcc(&self, input: &str, options: &SearchOptions) -> Vec<LtrCandidate> {
        let Some(pcc) = &self.pcc else {
            return Vec::new();
        };
        let input_len = input.len();
        let mut exact_syls: Vec<Vec<(usize, u16)>> = vec![Vec::new(); input_len];
        for (offset, slot) in exact_syls.iter_mut().enumerate() {
            if input.as_bytes()[offset] == b'\'' {
                continue;
            }
            for syl in self
                .syllables
                .matches(input, offset, &options.fuzzy, false, false)
            {
                if syl.typo.is_none()
                    && !syl.abbreviated
                    && let Some(id) = self.syllables.syllable_id(syl.spelling)
                {
                    let mut end = offset + syl.consumed;
                    if input.as_bytes().get(end) == Some(&b'\'') {
                        end += 1;
                    }
                    slot.push((end, id));
                }
            }
        }
        let mut seqs: Vec<Vec<u16>> = Vec::new();
        let mut stack: Vec<(usize, Vec<u16>)> = vec![(0, Vec::new())];
        while let Some((off, ids)) = stack.pop() {
            if off == input_len {
                if ids.len() >= 2 {
                    seqs.push(ids);
                }
                continue;
            }
            if ids.len() >= 6 {
                continue;
            }
            for &(end, id) in &exact_syls[off] {
                let mut next = ids.clone();
                next.push(id);
                stack.push((end, next));
            }
        }
        let g = self.group_score(input_len, input_len);
        let mut out = Vec::new();
        for ids in seqs {
            let syl_count = ids.len();
            for word in pcc.lookup(&ids) {
                let log_p = (f64::from(word.frequency.max(1)) / pcc.total_frequency as f64).log10();
                let s = g + log_p - 1.5;
                out.push(LtrCandidate {
                    text: word.text,
                    consumed: input_len,
                    s158: s,
                    f15c: 0.0,
                    g16c: g,
                    cand_29c: 0.0,
                    b222: false,
                    bit_10: false,
                    bit_20: false,
                    is_pcc: true,
                    features: CandidateFeatures {
                        consumed: input_len,
                        from_lm: false,
                        is_english: false,
                        in_vec_a: true,
                        raw_lm_prob: log_p,
                        lm_path_score: log_p - 1.5,
                        dict_log_prob: log_p,
                        abbreviations: Vec::new(),
                        fuzzy_features: Vec::new(),
                        typos: Vec::new(),
                        word_count: 1,
                        syllable_count: syl_count,
                    },
                });
            }
        }
        out
    }

    // Exact MixRankerPostProcessorV2 (FUN_010883d4, verified via decomp_f883d4.c + mix_gdb.log + mix2_gdb.log).
    fn apply_mix_postprocessor(&self, merged: &mut [LtrCandidate], input_len: usize) {
        if merged.is_empty() || input_len == 1 {
            return;
        }
        let top_chars = merged[0].text.chars().count();
        let mut protect_count: usize = if top_chars < 2 { 2 } else { 0 };
        let mut saw_unprotected = false;
        let mut prev_text = merged[0].text.clone();

        let mut slots: Vec<usize> = Vec::new();
        let mut items: Vec<(usize, f64)> = Vec::new();

        for (i, cand) in merged.iter_mut().enumerate() {
            if i > 0 {
                if cand.text == prev_text && protect_count > 0 && !saw_unprotected {
                    protect_count += 1;
                }
                prev_text = cand.text.clone();
            }
            if i < protect_count || cand.bit_20 {
                continue;
            }
            // FUN_010980ec: returns true iff feat[0x11] (completion) != 0 || feat[0x10] (typo) != 0.
            if !cand.features.abbreviations.is_empty() || !cand.features.typos.is_empty() {
                continue;
            }
            // Line 357 of decomp_f883d4.c: sVar6 != 0 && sVar6 != 0xf skips English and pcc (t=16).
            if cand.features.is_english || cand.is_pcc {
                continue;
            }
            saw_unprotected = true;
            if cand.b222 {
                // Restore s158 = g + feat[39] (bwcn_log without polyphone penalty).
                cand.s158 = cand.g16c + cand.features.dict_log_prob;
            } else {
                cand.s158 += cand.cand_29c;
            }
            slots.push(i);
            items.push((i, cand.s158));
        }

        if slots.len() <= 1 {
            return;
        }
        items.sort_by(|a, b| b.1.total_cmp(&a.1));
        let moved: Vec<LtrCandidate> = items.iter().map(|&(idx, _)| merged[idx].clone()).collect();
        for (slot, cand) in slots.into_iter().zip(moved) {
            merged[slot] = cand;
        }
    }

    // Exact Post-MixRank filter chain (0xbe87cc dedup, 0xbe8d3c english cap, 0xbe91a0 typo cap, 0xbe8eac).
    fn apply_post_filters(
        &self,
        merged: Vec<LtrCandidate>,
        input_len: usize,
        english_cap: usize,
    ) -> Vec<LtrCandidate> {
        // 1. 0xbe87cc: dedup (case-insensitive for English, exact for Chinese).
        let mut seen_cn: HashSet<String> = HashSet::new();
        let mut seen_en: HashSet<String> = HashSet::new();
        let mut deduped = Vec::with_capacity(merged.len());
        for cand in merged {
            if cand.features.is_english {
                if seen_en.insert(cand.text.to_ascii_lowercase()) {
                    deduped.push(cand);
                }
            } else if seen_cn.insert(cand.text.clone()) {
                deduped.push(cand);
            }
        }

        // 2. 0xbe8d3c + 0xb94b3c: cap feat[7] == 1 (English) at hp_base ptr[25]+0x0c (2).
        let mut en_count = 0usize;
        let mut en_filtered = Vec::with_capacity(deduped.len());
        for cand in deduped {
            if cand.features.is_english {
                if en_count >= english_cap {
                    continue;
                }
                en_count += 1;
            }
            en_filtered.push(cand);
        }

        // 3. 0xbe91a0: buffer full-length t==0 candidates; if a non-t==0 candidate (e.g. pcc t=16)
        // or partial candidate is encountered (line 208), flush buffer and switch to pass-through
        // (bVar5 = true). Within the buffered prefix, if at least 1 non-typo full candidate exists,
        // cap full-length typo candidates at 2 (iVar12 < 2).
        let mut typo_capped = Vec::with_capacity(en_filtered.len());
        let mut buf: Vec<LtrCandidate> = Vec::new();
        let mut buf_has_non_typo = false;
        let mut bypass = false;
        for cand in en_filtered {
            if !bypass && cand.consumed == input_len && !cand.is_pcc && !cand.features.is_english {
                if cand.features.typos.is_empty() {
                    buf_has_non_typo = true;
                }
                buf.push(cand);
            } else {
                if !buf.is_empty() {
                    let mut kept_typos = 0usize;
                    for item in buf.drain(..) {
                        if buf_has_non_typo && !item.features.typos.is_empty() {
                            if kept_typos >= 2 {
                                continue;
                            }
                            kept_typos += 1;
                        }
                        typo_capped.push(item);
                    }
                }
                bypass = true;
                typo_capped.push(cand);
            }
        }
        if !buf.is_empty() {
            let mut kept_typos = 0usize;
            for item in buf {
                if buf_has_non_typo && !item.features.typos.is_empty() {
                    if kept_typos >= 2 {
                        continue;
                    }
                    kept_typos += 1;
                }
                typo_capped.push(item);
            }
        }

        // 4. 0xbe8eac: fine full-length typo filter (skips non-t==0 such as English and pcc):
        //    iVar7 = non-typo full count, iVar8 = seen full count, iVar6 = typo count.
        //    Keep typo only when (iVar7 < 4 && iVar8 < 6) || iVar6 < 2.
        let mut non_typo_full = 0usize;
        let mut seen_full = 0usize;
        let mut seen_typo = 0usize;
        let mut out = Vec::with_capacity(typo_capped.len());
        for cand in typo_capped {
            if cand.consumed == input_len && !cand.features.is_english && !cand.is_pcc {
                let is_typo = !cand.features.typos.is_empty();
                if !is_typo {
                    non_typo_full += 1;
                    seen_full += 1;
                    out.push(cand);
                } else {
                    let allow = (non_typo_full < 4 && seen_full < 6) || seen_typo < 2;
                    seen_full += 1;
                    seen_typo += 1;
                    if allow {
                        out.push(cand);
                    }
                }
            } else {
                out.push(cand);
            }
        }
        out
    }

    fn inject_prefix_predictions(
        &self,
        results: Vec<Candidate>,
        input_len: usize,
        tag_thresholds: &[u32],
        limit: usize,
    ) -> Vec<Candidate> {
        let Some(predictor) = &self.prefix_predictor else {
            return results;
        };
        let mut out = Vec::with_capacity(limit + 2);
        let mut seen: HashSet<String> = results.iter().map(|c| c.text.clone()).collect();
        let mut inserted = 0usize;
        for cand in results {
            let text = cand.text.clone();
            let consumed = cand.consumed;
            out.push(cand);
            if out.len() >= limit {
                break;
            }
            if inserted == 0
                && consumed == input_len
                && text.len() >= 6
                && !text.is_ascii()
                && let Some(pred) = predictor.predict(&text, tag_thresholds)
                && seen.insert(pred.clone())
            {
                out.push(Candidate {
                    text: pred,
                    consumed,
                });
                inserted += 1;
            }
        }
        out.truncate(limit);
        out
    }

    fn inject_emoji(&self, results: Vec<Candidate>, limit: usize) -> Vec<Candidate> {
        let Some(emoji_dict) = &self.emoji else {
            return results;
        };
        let mut out = Vec::with_capacity(limit + 2);
        let mut seen = HashSet::new();
        let mut secondary: Option<(String, usize)> = None;
        for cand in results {
            if out.len() >= limit {
                break;
            }
            let text = cand.text.clone();
            let consumed = cand.consumed;
            if seen.insert(text.clone()) {
                out.push(cand);
            }
            if out.len() >= limit {
                break;
            }
            let entries = emoji_dict.lookup(&text);
            if let Some(primary) = entries.first() {
                if seen.insert(primary.text.clone()) {
                    out.push(Candidate {
                        text: primary.text.clone(),
                        consumed,
                    });
                }
                if secondary.is_none()
                    && let Some(second) = entries.get(1)
                    && (second.flags & 0x22) != 0
                {
                    secondary = Some((second.text.clone(), consumed));
                }
            }
        }
        if let Some((sec_text, sec_consumed)) = secondary
            && limit >= 10
            && out.len() >= 9
            && !seen.contains(&sec_text)
        {
            let slot9_is_cjk_or_ascii = out.get(9).is_none_or(|c| {
                c.text
                    .chars()
                    .all(|ch| ch.is_ascii() || ('\u{4e00}'..='\u{9fff}').contains(&ch))
            });
            if slot9_is_cjk_or_ascii {
                out.insert(
                    9,
                    Candidate {
                        text: sec_text,
                        consumed: sec_consumed,
                    },
                );
                out.truncate(limit);
            }
        }
        out
    }

    fn inject_current_info(
        &self,
        results: Vec<Candidate>,
        input_len: usize,
        traditional: bool,
        limit: usize,
    ) -> Vec<Candidate> {
        let now = local_date_time();
        inject_current_info_at(
            results,
            input_len,
            limit,
            now,
            |s| {
                if traditional {
                    self.traditional.convert(s)
                } else {
                    s.to_owned()
                }
            },
        )
    }
}

// CurrentInfoV3: inserts current local time/date/weekday at slot 1 right after top-0
// full-coverage candidate (and before emoji, matching native ['时间', 'HH:MM', '⌛️', ...]).
fn inject_current_info_at(
    mut results: Vec<Candidate>,
    input_len: usize,
    limit: usize,
    now: Option<LocalDateTime>,
    format_cjk: impl Fn(&str) -> String,
) -> Vec<Candidate> {
    const WEEKDAYS: [&str; 7] = ["天", "一", "二", "三", "四", "五", "六"];
    let (Some(now), Some(top)) = (now, results.first()) else {
        return results;
    };
    if limit < 2 || top.consumed != input_len {
        return results;
    }
    let dynamic = match top.text.as_str() {
        "时间" | "時間" => format!("{:02}:{:02}", now.hour, now.minute),
        "日期" => format!("{}月{}日", now.month, now.day),
        "星期" => {
            let day = WEEKDAYS.get(now.weekday as usize).copied().unwrap_or("天");
            format_cjk(&format!("星期{day}"))
        }
        "礼拜" | "禮拜" => {
            let day = WEEKDAYS.get(now.weekday as usize).copied().unwrap_or("天");
            format_cjk(&format!("礼拜{day}"))
        }
        _ => return results,
    };
    if !results.iter().any(|c| c.text == dynamic) {
        let consumed = top.consumed;
        results.insert(
            1,
            Candidate {
                text: dynamic,
                consumed,
            },
        );
        results.truncate(limit);
    }
    results
}

fn dedup_vector(items: Vec<LtrCandidate>) -> Vec<LtrCandidate> {
    let mut best_by_key: HashMap<(String, usize), LtrCandidate> = HashMap::new();
    for cand in items {
        let key = (cand.text.clone(), cand.consumed);
        match best_by_key.get_mut(&key) {
            None => {
                best_by_key.insert(key, cand);
            }
            Some(existing) => {
                if !cand.features.from_lm && existing.features.from_lm {
                    let best_s = existing.s158.max(cand.s158);
                    *existing = cand;
                    existing.s158 = best_s;
                } else if cand.features.from_lm == existing.features.from_lm
                    && cand.s158 > existing.s158
                {
                    *existing = cand;
                } else if cand.s158 > existing.s158 {
                    existing.s158 = cand.s158;
                }
            }
        }
    }
    let mut out: Vec<LtrCandidate> = best_by_key.into_values().collect();
    out.sort_by(|a, b| {
        b.s158
            .total_cmp(&a.s158)
            .then_with(|| b.consumed.cmp(&a.consumed))
            .then_with(|| a.text.cmp(&b.text))
    });
    out
}

struct RecallOutput {
    dict_words: Vec<RecalledWord>,
    lm_sentences: Vec<RecalledSentence>,
    valid_boundaries: HashSet<usize>,
}

struct RecalledWord {
    text: String,
    consumed: usize,
    dict_log_prob: f64,
    bos_prob: f64,
    lm_path_score: f64,
    penalty: f64,
    poly_pen: f64,
    abbreviations: Vec<String>,
    fuzzy_features: Vec<&'static str>,
    typos: Vec<TypoOp>,
    syllable_count: usize,
    boundaries: Vec<usize>,
}

struct RecalledSentence {
    text: String,
    consumed: usize,
    raw_lm_prob: f64,
    lm_path_score: f64,
    abbreviations: Vec<String>,
    fuzzy_features: Vec<&'static str>,
    typos: Vec<TypoOp>,
    word_count: usize,
    syllable_count: usize,
    boundaries: Vec<usize>,
}

struct Match {
    word: Word,
    end: usize,
    penalty: f64,
    abbreviations: Vec<String>,
    fuzzy_features: Vec<&'static str>,
    typos: Vec<TypoOp>,
    syllable_count: usize,
    boundaries: Vec<usize>,
    single_syl_id: Option<u16>,
}

struct Prefix {
    cursor: Cursor,
    offset: usize,
    key: Vec<u8>,
    penalty: f64,
    abbreviations: Vec<String>,
    fuzzy_features: Vec<&'static str>,
    typos: Vec<TypoOp>,
    syllable_count: usize,
    boundaries: Vec<usize>,
    first_syl_id: Option<u16>,
}

#[derive(Clone)]
struct PathScore {
    text: String,
    last_word: String,
    score: f64,
    raw_lm_prob: f64,
    abbreviations: Vec<String>,
    fuzzy_features: Vec<&'static str>,
    typos: Vec<TypoOp>,
    word_count: usize,
    syllable_count: usize,
    boundaries: Vec<usize>,
}

impl ImeEngine for WeType {
    fn search(&self, input: &str, options: &SearchOptions) -> Vec<Candidate> {
        if input.is_empty()
            || input.len() > 64
            || !input.bytes().all(|b| b.is_ascii_lowercase() || b == b'\'')
        {
            return Vec::new();
        }
        let hyper = self.hyper();
        let input_len = input.len();
        let is_single_valid = self.syllables.is_valid_syllable(input);
        let is_digraph_initial = matches!(input, "zh" | "ch" | "sh");
        let is_single_exact_or_initial = is_single_valid || is_digraph_initial;

        // Stage 1: Recall exact + typo pass; if no exact full-coverage match exists, also
        // recall abbreviated (+ 1-typo for len <= 9) matching native KeyboardNeighbour + jianpin.
        let allow_typos = !is_single_exact_or_initial && (2..=9).contains(&input_len);
        let mut recalled = self.recall_pass(
            input,
            options,
            false,
            allow_typos,
            hyper.prefix_per_key_cap,
        );
        let has_exact_full = recalled
            .dict_words
            .iter()
            .any(|w| w.consumed == input_len && w.typos.is_empty())
            || recalled
                .lm_sentences
                .iter()
                .any(|s| s.consumed == input_len && s.typos.is_empty());

        if !has_exact_full {
            let abbr_typos = (2..=9).contains(&input_len) && !is_digraph_initial;
            let abbr = self.recall_pass(
                input,
                options,
                true,
                abbr_typos,
                hyper.prefix_per_key_cap,
            );
            recalled.dict_words.extend(abbr.dict_words);
            recalled.lm_sentences.extend(abbr.lm_sentences);
            if recalled.valid_boundaries.is_empty() {
                recalled.valid_boundaries = abbr.valid_boundaries;
            }
        }

        // Stage 2: Split recalled items into VecA (full-length words/LM/typos/EN + multi-syl
        // exact prefixes) and VecB (single-syllable words & single-char prefixes).
        let mut vec_a_raw: Vec<LtrCandidate> = Vec::new();
        let mut vec_b_raw: Vec<LtrCandidate> = Vec::new();

        let has_exact_first_syl = recalled.dict_words.iter().any(|w| {
            w.syllable_count == 1
                && w.abbreviations.is_empty()
                && w.typos.is_empty()
                && w.consumed < input_len
        });

        for w in recalled.dict_words {
            let g = self.group_score(w.consumed, input_len);
            let is_exact_dict = w.abbreviations.is_empty()
                && w.typos.is_empty()
                && w.fuzzy_features.is_empty();
            if w.consumed == input_len {
                // Full-coverage dict word -> VecA (and single-syllable also populates VecB).
                let s158 = g + w.lm_path_score;
                let cand_29c = w.dict_log_prob - (w.bos_prob - w.poly_pen);
                vec_a_raw.push(LtrCandidate {
                    text: w.text.clone(),
                    consumed: w.consumed,
                    s158,
                    f15c: 0.0,
                    g16c: g,
                    cand_29c,
                    b222: is_exact_dict,
                    bit_10: false,
                    bit_20: false,
                    is_pcc: false,
                    features: CandidateFeatures {
                        consumed: w.consumed,
                        from_lm: false,
                        is_english: false,
                        in_vec_a: true,
                        raw_lm_prob: w.bos_prob,
                        lm_path_score: w.lm_path_score,
                        dict_log_prob: w.dict_log_prob,
                        abbreviations: w.abbreviations.clone(),
                        fuzzy_features: w.fuzzy_features.clone(),
                        typos: w.typos.clone(),
                        word_count: 1,
                        syllable_count: w.syllable_count,
                    },
                });
                if w.syllable_count == 1 && w.typos.is_empty() {
                    // Single-letter or single-syllable queries populate VecB with bwcn_log scores.
                    let include_in_b = if is_single_valid {
                        w.abbreviations.is_empty()
                    } else {
                        is_digraph_initial || input_len == 1
                    };
                    if include_in_b {
                        let b_bit10 = input_len == 1 && !is_single_valid;
                        let b_s158 = g + w.dict_log_prob - w.penalty - w.poly_pen;
                        vec_b_raw.push(LtrCandidate {
                            text: w.text,
                            consumed: w.consumed,
                            s158: b_s158,
                            f15c: 0.0,
                            g16c: g,
                            cand_29c: if w.poly_pen > 0.0 { w.poly_pen } else { 0.0 },
                            b222: is_exact_dict,
                            bit_10: b_bit10,
                            bit_20: false,
                            is_pcc: false,
                            features: CandidateFeatures {
                                consumed: w.consumed,
                                from_lm: false,
                                is_english: false,
                                in_vec_a: true,
                                raw_lm_prob: w.bos_prob,
                                lm_path_score: w.lm_path_score,
                                dict_log_prob: w.dict_log_prob,
                                abbreviations: w.abbreviations,
                                fuzzy_features: w.fuzzy_features,
                                typos: w.typos,
                                word_count: 1,
                                syllable_count: 1,
                            },
                        });
                    }
                }
            } else if w.typos.is_empty() {
                if w.syllable_count >= 2 && w.abbreviations.is_empty() {
                    // Multi-syllable exact prefix -> VecA (on valid syllable boundary).
                    let is_valid_boundary = recalled.valid_boundaries.is_empty()
                        || recalled.valid_boundaries.contains(&w.consumed);
                    let next_can_start_syl = input
                        .as_bytes()
                        .get(w.consumed)
                        .is_some_and(|&b| !matches!(b, b'i' | b'u' | b'v'));
                    let is_penultimate = w.consumed + 1 == input_len && next_can_start_syl;
                    if is_valid_boundary || is_penultimate {
                        let s158 = g + w.dict_log_prob;
                        vec_a_raw.push(LtrCandidate {
                            text: w.text,
                            consumed: w.consumed,
                            s158,
                            f15c: 0.0,
                            g16c: g,
                            cand_29c: 0.0,
                            b222: is_exact_dict,
                            bit_10: false,
                            bit_20: false,
                            is_pcc: false,
                            features: CandidateFeatures {
                                consumed: w.consumed,
                                from_lm: false,
                                is_english: false,
                                in_vec_a: true,
                                raw_lm_prob: w.bos_prob,
                                lm_path_score: w.lm_path_score,
                                dict_log_prob: w.dict_log_prob,
                                abbreviations: w.abbreviations,
                                fuzzy_features: w.fuzzy_features,
                                typos: w.typos,
                                word_count: 1,
                                syllable_count: w.syllable_count,
                            },
                        });
                    }
                } else if w.syllable_count == 1 {
                    // Single-syllable prefix -> VecB.
                    if has_exact_first_syl {
                        if w.abbreviations.is_empty() {
                            let s158 = g + w.dict_log_prob - w.poly_pen;
                            vec_b_raw.push(LtrCandidate {
                                text: w.text,
                                consumed: w.consumed,
                                s158,
                                f15c: 0.0,
                                g16c: g,
                                cand_29c: if w.poly_pen > 0.0 { w.poly_pen } else { 0.0 },
                                b222: is_exact_dict,
                                bit_10: false,
                                bit_20: false,
                                is_pcc: false,
                                features: CandidateFeatures {
                                    consumed: w.consumed,
                                    from_lm: false,
                                    is_english: false,
                                    in_vec_a: true,
                                    raw_lm_prob: w.bos_prob,
                                    lm_path_score: w.lm_path_score,
                                    dict_log_prob: w.dict_log_prob,
                                    abbreviations: w.abbreviations,
                                    fuzzy_features: w.fuzzy_features,
                                    typos: w.typos,
                                    word_count: 1,
                                    syllable_count: 1,
                                },
                            });
                        }
                    } else if w.consumed == 1
                        || (w.consumed == 2
                            && matches!(&input[..2.min(input_len)], "zh" | "ch" | "sh"))
                    {
                        // Abbreviated first-initial single chars (VecB[5] with bit_10 = true, feat[8] = 0).
                        let s158 = g + w.dict_log_prob - w.penalty;
                        vec_b_raw.push(LtrCandidate {
                            text: w.text,
                            consumed: w.consumed,
                            s158,
                            f15c: 0.0,
                            g16c: g,
                            cand_29c: 0.0,
                            b222: false,
                            bit_10: true,
                            bit_20: false,
                            is_pcc: false,
                            features: CandidateFeatures {
                                consumed: w.consumed,
                                from_lm: false,
                                is_english: false,
                                in_vec_a: false,
                                raw_lm_prob: w.dict_log_prob,
                                lm_path_score: w.dict_log_prob - w.penalty,
                                dict_log_prob: w.dict_log_prob,
                                abbreviations: w.abbreviations,
                                fuzzy_features: w.fuzzy_features,
                                typos: w.typos,
                                word_count: 1,
                                syllable_count: 1,
                            },
                        });
                    }
                }
            }
        }

        // SentenceSearcherV3 step1 beam pruning (0xc0b23c + 0xc16210, hp_base.bin ptr[8])
        // for multi-word LM sentences: cutoff = min(best_non_typo - 1.0, -7.0),
        // rank_decay = -0.4 * rank, multi_word_penalty = -1.5 * multi_word_emitted.
        if !recalled.lm_sentences.is_empty() {
            // Dedup multi-word LM sentences by text, keeping highest lm_path_score.
            let mut best_lm: HashMap<String, RecalledSentence> = HashMap::new();
            for s in recalled.lm_sentences {
                match best_lm.get_mut(&s.text) {
                    None => {
                        best_lm.insert(s.text.clone(), s);
                    }
                    Some(existing) if s.lm_path_score > existing.lm_path_score => {
                        *existing = s;
                    }
                    _ => {}
                }
            }
            let mut lm_list: Vec<RecalledSentence> = best_lm.into_values().collect();
            lm_list.sort_by(|a, b| b.lm_path_score.total_cmp(&a.lm_path_score));

            let best_dict = vec_a_raw
                .iter()
                .filter(|c| c.consumed == input_len && c.features.typos.is_empty() && !c.features.from_lm)
                .max_by(|a, b| a.features.lm_path_score.total_cmp(&b.features.lm_path_score));
            let best_lm_non_typo = lm_list
                .iter()
                .filter(|s| s.typos.is_empty())
                .max_by(|a, b| a.lm_path_score.total_cmp(&b.lm_path_score));

            let (best_score, best_syls, best_is_single_exact) = match (best_dict, best_lm_non_typo) {
                (Some(d), Some(l)) if d.features.lm_path_score >= l.lm_path_score => (
                    d.features.lm_path_score,
                    d.features.syllable_count,
                    d.b222,
                ),
                (_, Some(l)) => (l.lm_path_score, l.syllable_count, false),
                (Some(d), None) => (
                    d.features.lm_path_score,
                    d.features.syllable_count,
                    d.b222,
                ),
                (None, None) => {
                    let top = lm_list.first().map_or(-10.0, |s| s.lm_path_score);
                    let syls = lm_list.first().map_or(1, |s| s.syllable_count);
                    (top, syls, false)
                }
            };

            let cutoff = (best_score - hyper.beam_top1_margin).min(hyper.beam_full_floor);
            let extra_margin = if best_syls >= hyper.beam_min_words_extra {
                (hyper.beam_extra_margin + (hyper.beam_full_floor - cutoff)).min(0.0)
            } else {
                0.0
            };

            // Count how many full-length single-word dict items rank ahead of each LM sentence.
            let full_dict_scores: Vec<f64> = vec_a_raw
                .iter()
                .filter(|c| c.consumed == input_len && !c.features.from_lm)
                .map(|c| c.features.lm_path_score)
                .collect();

            let mut multi_word_emitted = 0usize;
            for (lm_idx, s) in lm_list.into_iter().enumerate() {
                let higher_dict = full_dict_scores
                    .iter()
                    .filter(|&&ds| ds > s.lm_path_score)
                    .count();
                let rank = lm_idx + higher_dict;
                let r_decay = hyper.beam_rank_decay * rank as f64;
                let hard_floor = cutoff + extra_margin;
                if s.lm_path_score + r_decay < hard_floor {
                    continue;
                }
                if s.typos.is_empty() {
                    // 0xc168f0: fcmp d4, 1e-5; b.le skip — only fires when positive.
                    let mw_pen = hyper.beam_multi_word_penalty * multi_word_emitted as f64;
                    if mw_pen > 1e-5 && s.lm_path_score + mw_pen + r_decay < cutoff {
                        continue;
                    }
                    if s.lm_path_score + r_decay < cutoff
                        && (multi_word_emitted > 0 || best_is_single_exact)
                    {
                        continue;
                    }
                }
                multi_word_emitted += 1;
                let g = self.group_score(s.consumed, input_len);
                vec_a_raw.push(LtrCandidate {
                    text: s.text,
                    consumed: s.consumed,
                    s158: g + s.lm_path_score,
                    f15c: 0.0,
                    g16c: g,
                    cand_29c: 0.0,
                    b222: false,
                    bit_10: false,
                    bit_20: false,
                    is_pcc: false,
                    features: CandidateFeatures {
                        consumed: s.consumed,
                        from_lm: true,
                        is_english: false,
                        in_vec_a: true,
                        raw_lm_prob: s.raw_lm_prob,
                        lm_path_score: s.lm_path_score,
                        dict_log_prob: 0.0,
                        abbreviations: s.abbreviations,
                        fuzzy_features: s.fuzzy_features,
                        typos: s.typos,
                        word_count: s.word_count,
                        syllable_count: s.syllable_count,
                    },
                });
            }
        }

        // English (bwcnen.bin) and mispronounced word corrections (pcc.bin) enter VecA before LTR.
        if !options.traditional && input_len >= 2 {
            vec_a_raw.extend(self.recall_english(input, &recalled.valid_boundaries));
            vec_a_raw.extend(self.recall_pcc(input, options));
        }

        let mut vec_a = dedup_vector(vec_a_raw);
        let mut vec_b = dedup_vector(vec_b_raw);
        if input_len == 1 {
            vec_a.truncate(8);
            vec_b.truncate(17);
        } else if !has_exact_first_syl && !is_single_exact_or_initial {
            vec_b.truncate(5);
        }

        // Stage 3: Independent LightGBM LTR on VecA and VecB (0x1038f18 + 0x1038b24 + 0x1039bb4).
        if let Some(ranking) = &self.ranking {
            ranking.rank_vector(&mut vec_a, input_len);
            ranking.rank_vector(&mut vec_b, input_len);
        }

        // Stage 4: FUN_00cdbc00 + FUN_00cccbc4 VecA filtering and merge with VecB by s158 desc.
        let mut merged = Vec::with_capacity(vec_a.len() + vec_b.len());
        let mut saw_partial = false;
        for (rank, cand) in vec_a.into_iter().enumerate() {
            if self.ranking.is_some() && cand.f15c.abs() < 1e-6 {
                continue;
            }
            if cand.consumed < input_len {
                saw_partial = true;
            }
            if rank >= hyper.vec_a_top_n
                && saw_partial
                && (!cand.features.typos.is_empty()
                    || cand.features.raw_lm_prob < hyper.vec_a_lm_threshold)
            {
                continue;
            }
            merged.push(cand);
        }
        for cand in vec_b {
            if self.ranking.is_some() && cand.f15c.abs() < 1e-6 {
                continue;
            }
            merged.push(cand);
        }
        merged.sort_by(|a, b| b.s158.total_cmp(&a.s158));

        // Stage 5: MixRankerPostProcessorV2 (FUN_010883d4 in-place slot restoration).
        self.apply_mix_postprocessor(&mut merged, input_len);

        // Stage 6: Post-MixRank filter chain (0xbe87cc, 0xbe8d3c, 0xbe91a0, 0xbe8eac).
        let filtered = self.apply_post_filters(merged, input_len, hyper.english_cap);

        let mut out: Vec<Candidate> = filtered
            .into_iter()
            .take(options.limit)
            .map(|c| {
                let text = if options.traditional {
                    self.traditional.convert(&c.text)
                } else {
                    c.text
                };
                Candidate {
                    text,
                    consumed: c.consumed,
                }
            })
            .collect();

        if !options.traditional {
            out = self.inject_prefix_predictions(
                out,
                input_len,
                &hyper.ap_tag_thresholds,
                options.limit,
            );
            out = self.inject_emoji(out, options.limit);
        }
        out = self.inject_current_info(out, input_len, options.traditional, options.limit);
        out.truncate(options.limit);
        out
    }
}

pub mod cloud;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::marisa::LoudsTrie;

    fn sample_now() -> LocalDateTime {
        LocalDateTime {
            month: 12,
            day: 6,
            hour: 9,
            minute: 5,
            weekday: 0,
        }
    }

    #[test]
    fn current_info_inserts_time_before_emoji() {
        let input = vec![
            Candidate {
                text: "时间".into(),
                consumed: 7,
            },
            Candidate {
                text: "⌛️".into(),
                consumed: 7,
            },
            Candidate {
                text: "事件".into(),
                consumed: 7,
            },
        ];
        let out = inject_current_info_at(input, 7, 10, Some(sample_now()), str::to_owned);
        let texts: Vec<&str> = out.iter().map(|c| c.text.as_str()).collect();
        assert_eq!(texts, vec!["时间", "09:05", "⌛️", "事件"]);
        assert_eq!(out[1].consumed, 7);
    }

    #[test]
    fn current_info_supports_date_and_weekdays_only_at_slot0() {
        let now = LocalDateTime {
            month: 12,
            day: 6,
            hour: 11,
            minute: 48,
            weekday: 0,
        };
        let date = inject_current_info_at(
            vec![Candidate {
                text: "日期".into(),
                consumed: 4,
            }],
            4,
            5,
            Some(now),
            str::to_owned,
        );
        assert_eq!(date[1].text, "12月6日");

        let wk = inject_current_info_at(
            vec![Candidate {
                text: "星期".into(),
                consumed: 6,
            }],
            6,
            5,
            Some(now),
            str::to_owned,
        );
        assert_eq!(wk[1].text, "星期天");

        let lb_trad = inject_current_info_at(
            vec![Candidate {
                text: "禮拜".into(),
                consumed: 5,
            }],
            5,
            5,
            Some(LocalDateTime { weekday: 3, ..now }),
            |s| s.replace("礼拜", "禮拜"),
        );
        assert_eq!(lb_trad[1].text, "禮拜三");

        // Must NOT trigger when keyword is not at slot 0.
        let non_top = inject_current_info_at(
            vec![
                Candidate {
                    text: "心情".into(),
                    consumed: 2,
                },
                Candidate {
                    text: "星期".into(),
                    consumed: 2,
                },
            ],
            2,
            5,
            Some(now),
            str::to_owned,
        );
        assert_eq!(non_top.len(), 2);
    }

    #[test]
    fn parsers_reject_truncated_inputs_cleanly() {
        assert!(LoudsTrie::parse(b"short").is_err());
        assert!(PrefixPredictor::parse(b"short").is_err());
        assert!(PccDict::parse(b"short".to_vec()).is_err());
        assert!(HyperParams::parse(b"short").is_err());
    }

    #[test]
    fn local_date_time_returns_valid_ranges() {
        let now = local_date_time().expect("unix localtime_r should succeed");
        assert!((1..=12).contains(&now.month));
        assert!((1..=31).contains(&now.day));
        assert!(now.hour < 24);
        assert!(now.minute < 60);
        assert!(now.weekday < 7);
    }
}
