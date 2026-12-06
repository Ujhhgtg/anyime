use std::{collections::HashMap, io};

use serde::Deserialize;

use crate::{
    binary::{invalid, u32_at},
    lightgbm::{FEATURE_COUNT, Models},
    pinyin::{TypoKind, TypoOp},
};

const PARAMETER_KEY: &[u8] = b"dj2fdf39yOEJ2FGhd03dfhF0DfS";
const FOREST_26KEY: usize = 0;

// Exact LTR_CFG constants verified via GDB on 0x1038f18 (*(impl + 0x80)).
const LTR_TAIL_PENALTY: f64 = 10.0;
const LTR_DEFAULT_SCORE: f64 = -50.0;
const LTR_KEEP_K: usize = 4;

#[derive(Clone, Debug)]
pub struct HyperParams {
    pub flags: u8,
    pub rerank_top_n: usize,
    pub rerank_max_n: usize,
    pub nnlm_ltr_26key: bool,
    pub path_scale: f64,
    pub completion_cost: f64,
    pub insert_cost: f64,
    pub delete_cost: f64,
    pub replace_cost: f64,
    pub exchange_cost: f64,
    pub group_a: f64,
    pub group_b: f64,
    pub group_eps: f64,
    // hp_base.bin ptr[8] (SentenceSearcherV3 step1 beam pruning parameters, 0xc0b23c / 0xc16210)
    pub beam_partial_floor: f64,
    pub beam_full_floor: f64,
    pub beam_top1_margin: f64,
    pub beam_rank_decay: f64,
    pub beam_multi_word_penalty: f64,
    pub beam_extra_margin: f64,
    pub beam_min_words_extra: usize,
    // hp_base.bin ptr[25] (26-key SearcherV3 parameters)
    pub english_cap: usize,
    pub typo_log_threshold: f64,
    pub prefix_per_key_cap: usize,
    pub vec_a_top_n: usize,
    pub vec_a_lm_threshold: f64,
    // hp_base.bin ptr[26] (PrefixPredictor / ap.bin parameters)
    pub ap_min_prob: f32,
    pub ap_max_len: usize,
    pub ap_tag_thresholds: Vec<u32>,
}

impl Default for HyperParams {
    fn default() -> Self {
        Self {
            flags: 0x07,
            rerank_top_n: 5,
            rerank_max_n: 8,
            nnlm_ltr_26key: false,
            path_scale: 1.0,
            completion_cost: -0.586_424_4,
            insert_cost: -2.878_31,
            delete_cost: -3.285,
            replace_cost: -3.221_29,
            exchange_cost: -2.988_51,
            group_a: 10.0,
            group_b: 40.0,
            group_eps: 1e-11,
            beam_partial_floor: -5.0,
            beam_full_floor: -7.0,
            beam_top1_margin: 1.0,
            beam_rank_decay: -0.4,
            beam_multi_word_penalty: -1.5,
            beam_extra_margin: -3.0,
            beam_min_words_extra: 3,
            english_cap: 2,
            typo_log_threshold: -3.85,
            prefix_per_key_cap: 3,
            vec_a_top_n: 10,
            vec_a_lm_threshold: -6.0,
            ap_min_prob: 0.1,
            ap_max_len: 12,
            ap_tag_thresholds: vec![0, 0, 0, 0, 0, 115, 348, 606, 0, 0, 0, 0, 0, 0, 3800],
        }
    }
}

impl HyperParams {
    pub fn parse(bytes: &[u8]) -> io::Result<Self> {
        // hp_base.bin is a single-segment Cap'n Proto message.
        let segment_count = u32_at(bytes, 0).ok_or_else(|| invalid("truncated hp_base.bin"))?;
        let segment_words =
            u32_at(bytes, 4).ok_or_else(|| invalid("truncated hp_base.bin"))? as usize;
        if segment_count != 0 || 8 + segment_words * 8 > bytes.len() {
            return Err(invalid("invalid hp_base.bin Cap'n Proto framing"));
        }
        let segment = &bytes[8..8 + segment_words * 8];
        let (root_off, root_dw, root_pw) =
            capnp_struct_ptr(segment, 0).ok_or_else(|| invalid("invalid hp_base.bin root"))?;
        let mut params = Self::default();
        if root_pw > 0
            && let Some((off, dw, _)) = capnp_struct_ptr(segment, root_off + root_dw)
            && dw >= 2
        {
            let base = off * 8;
            if let Some(scale) = f32_at(segment, base)
                && scale.is_finite()
                && scale > 0.0
            {
                params.path_scale = f64::from(scale);
            }
            if let Some(v) = f32_at(segment, base + 4)
                && v.is_finite()
            {
                params.completion_cost = f64::from(v);
            }
            if dw >= 3 {
                if let Some(v) = f32_at(segment, base + 8)
                    && v.is_finite()
                {
                    params.insert_cost = f64::from(v);
                }
                if let Some(v) = f32_at(segment, base + 12)
                    && v.is_finite()
                {
                    params.delete_cost = f64::from(v);
                }
                if let Some(v) = f32_at(segment, base + 16)
                    && v.is_finite()
                {
                    params.replace_cost = f64::from(v);
                }
                if let Some(v) = f32_at(segment, base + 20)
                    && v.is_finite()
                {
                    params.exchange_cost = f64::from(v);
                }
            }
        }
        if root_pw > 4
            && let Some((off, dw, _)) = capnp_struct_ptr(segment, root_off + root_dw + 4)
            && dw >= 2
        {
            let base = off * 8;
            if let Some(a) = f32_at(segment, base)
                && a.is_finite()
                && a > 0.0
            {
                params.group_a = f64::from(a);
            }
            if let Some(b) = f32_at(segment, base + 4)
                && b.is_finite()
                && b > 0.0
            {
                params.group_b = f64::from(b);
            }
            if let Some(eps) = f64_at(segment, base + 8)
                && eps.is_finite()
                && eps > 0.0
            {
                params.group_eps = eps;
            }
        }
        if root_pw > 8
            && let Some((off, dw, _)) = capnp_struct_ptr(segment, root_off + root_dw + 8)
            && dw >= 6
        {
            let base = off * 8;
            if let Some(v) = f32_at(segment, base)
                && v.is_finite()
            {
                params.beam_partial_floor = f64::from(v);
            }
            if let Some(v) = f32_at(segment, base + 4)
                && v.is_finite()
            {
                params.beam_full_floor = f64::from(v);
            }
            if let Some(v) = f32_at(segment, base + 8)
                && v.is_finite()
            {
                params.beam_top1_margin = f64::from(v);
            }
            if let Some(v) = f32_at(segment, base + 12)
                && v.is_finite()
            {
                params.beam_rank_decay = f64::from(v);
            }
            if let Some(v) = f32_at(segment, base + 24)
                && v.is_finite()
            {
                params.beam_multi_word_penalty = f64::from(v);
            }
            if let Some(v) = f32_at(segment, base + 36)
                && v.is_finite()
            {
                params.beam_extra_margin = f64::from(v);
            }
            if let Some(v) = u32_at(segment, base + 40)
                && v > 0
            {
                params.beam_min_words_extra = v as usize;
            }
        }
        if root_pw > 25
            && let Some((off, dw, _)) = capnp_struct_ptr(segment, root_off + root_dw + 25)
            && dw >= 16
        {
            let base = off * 8;
            if let Some(cap) = u32_at(segment, base + 0x0c)
                && cap > 0
            {
                params.english_cap = cap as usize;
            }
            if let Some(v) = f32_at(segment, base + 0x10)
                && v.is_finite()
            {
                params.typo_log_threshold = f64::from(v);
            }
            if let Some(cap) = u32_at(segment, base + 0x28)
                && cap > 0
            {
                params.prefix_per_key_cap = cap as usize;
            }
            if let Some(top_n) = u32_at(segment, base + 0x78)
                && top_n > 0
            {
                params.vec_a_top_n = top_n as usize;
            }
            if let Some(v) = f32_at(segment, base + 0x7c)
                && v.is_finite()
            {
                params.vec_a_lm_threshold = f64::from(v);
            }
        }
        if root_pw > 26
            && let Some((off, dw, pw)) = capnp_struct_ptr(segment, root_off + root_dw + 26)
            && dw >= 4
        {
            let base = off * 8;
            if let Some(prob) = f32_at(segment, base + 0x14)
                && prob.is_finite()
            {
                params.ap_min_prob = prob;
            }
            if let Some(max_len) = u32_at(segment, base + 0x18)
                && max_len > 0
            {
                params.ap_max_len = max_len as usize;
            }
            if pw > 0
                && let Some(vals) = capnp_u32_list(segment, off + dw)
                && !vals.is_empty()
            {
                params.ap_tag_thresholds = vals;
            }
        }
        if root_pw > 32
            && let Some((off, dw, _)) = capnp_struct_ptr(segment, root_off + root_dw + 32)
            && dw >= 2
        {
            let base = off * 8;
            params.flags = segment[base];
            params.nnlm_ltr_26key = (params.flags & 0x40) != 0;
            if let Some(top_n) = u32_at(segment, base + 8)
                && top_n > 0
            {
                params.rerank_top_n = (top_n as usize).min(16);
            }
            if let Some(max_n) = u32_at(segment, base + 12)
                && max_n > 0
            {
                params.rerank_max_n = (max_n as usize).min(32);
            }
        }
        Ok(params)
    }

    pub fn group_score(&self, consumed: usize, total: usize) -> f64 {
        let total = total.max(1) as f64;
        let r = ((consumed as f64) - self.group_eps) / total;
        let r = r.clamp(1e-13, 1.0 - 1e-13);
        self.group_a * r.log2() - self.group_b * (1.0 - r).log2()
    }
}

fn f64_at(data: &[u8], pos: usize) -> Option<f64> {
    Some(f64::from_le_bytes(data.get(pos..)?.first_chunk().copied()?))
}

fn capnp_struct_ptr(segment: &[u8], word_index: usize) -> Option<(usize, usize, usize)> {
    let raw = u64::from_le_bytes(segment.get(word_index * 8..)?.first_chunk().copied()?);
    if raw == 0 || (raw & 3) != 0 {
        return None;
    }
    let rel = ((raw >> 2) & 0x3fff_ffff) as i32;
    let rel = if rel >= 0x2000_0000 {
        rel - 0x4000_0000
    } else {
        rel
    };
    let target = usize::try_from(word_index as isize + 1 + rel as isize).ok()?;
    let data_words = ((raw >> 32) & 0xffff) as usize;
    let ptr_words = ((raw >> 48) & 0xffff) as usize;
    if (target + data_words + ptr_words) * 8 > segment.len() {
        return None;
    }
    Some((target, data_words, ptr_words))
}

fn capnp_u32_list(segment: &[u8], word_index: usize) -> Option<Vec<u32>> {
    let raw = u64::from_le_bytes(segment.get(word_index * 8..)?.first_chunk().copied()?);
    if (raw & 3) != 1 {
        return None;
    }
    let elem_size = (raw >> 32) & 7;
    if elem_size != 4 {
        return None;
    }
    let rel = ((raw >> 2) & 0x3fff_ffff) as i32;
    let rel = if rel >= 0x2000_0000 {
        rel - 0x4000_0000
    } else {
        rel
    };
    let target = usize::try_from(word_index as isize + 1 + rel as isize).ok()?;
    let count = ((raw >> 35) & 0x1fff_ffff) as usize;
    let byte_start = target.checked_mul(8)?;
    let byte_end = byte_start.checked_add(count.checked_mul(4)?)?;
    if byte_end > segment.len() {
        return None;
    }
    let mut vals = Vec::with_capacity(count);
    for i in 0..count {
        vals.push(u32_at(segment, byte_start + i * 4)?);
    }
    Some(vals)
}

fn f32_at(data: &[u8], pos: usize) -> Option<f32> {
    Some(f32::from_le_bytes(data.get(pos..)?.first_chunk().copied()?))
}

#[derive(Clone, Debug)]
pub struct CandidateFeatures {
    pub consumed: usize,
    pub from_lm: bool,
    pub is_english: bool,
    pub in_vec_a: bool,
    pub raw_lm_prob: f64,
    pub lm_path_score: f64,
    pub dict_log_prob: f64,
    pub abbreviations: Vec<String>,
    pub fuzzy_features: Vec<&'static str>,
    pub typos: Vec<TypoOp>,
    pub word_count: usize,
    pub syllable_count: usize,
}

impl CandidateFeatures {
    fn emit_base(&self, input_length: usize, emit: &mut impl FnMut(&str, f64)) {
        let c12 = self.consumed as f64;
        let c13 = input_length as f64;
        let ratio = c12 / c13.max(1.0);
        let dif = c12 - c13;
        let comp = self.abbreviations.len() as f64;
        let len1 = c12 + comp;
        let len2 = c13 + comp;
        let ratio2 = len1 / len2.max(1.0);

        emit("12", c12);
        emit("13", c13);
        emit("ratio", ratio);
        emit("dif", dif);
        emit("8", if self.in_vec_a { 1.0 } else { 0.0 });
        emit("len1", len1);
        emit("len2", len2);
        emit("ratio2", ratio2);
        if self.is_english {
            emit("7", 1.0);
        }

        // Verified via fm_gdb.log / fm2_gdb.log: BOTH LM paths and base-dict / English words
        // populate feat[2] (raw_lm_prob) and feat[14] (lm_path_score) in cand+0x180.
        if self.raw_lm_prob != 0.0 || self.lm_path_score != 0.0 {
            let safe_ratio = ratio.max(1e-6);
            emit("2", self.raw_lm_prob);
            emit("14", self.lm_path_score);
            emit("2_ratio", self.raw_lm_prob / safe_ratio);
            emit("14_ratio", self.lm_path_score / safe_ratio);
            emit("sum1_lm", self.raw_lm_prob);
            emit("sum2_lm", self.lm_path_score);
            emit("sum3_lm", self.raw_lm_prob);
            emit("sum4_lm", self.lm_path_score);
            emit("sum5_lm", self.lm_path_score);
        }

        if self.from_lm {
            emit("11", 65535.0);
            if self.abbreviations.len() >= 3 {
                emit("lm_fjp", 0.5);
            }
        } else {
            if self.is_english {
                emit("11", 1.0);
            }
            emit("39", self.dict_log_prob);
            if self.abbreviations.len() >= 3 {
                emit("baseDict_fjp", 0.5);
            }
        }

        if !self.abbreviations.is_empty() {
            emit("17", comp);
            emit("c", comp);
            if self.abbreviations.len() >= 2 {
                emit("C_fjp_comp", comp);
            }
            let total = self.abbreviations.len();
            for (i, initial) in self.abbreviations.iter().enumerate() {
                emit(&format!("P_c_{i}"), 1.0);
                emit(&format!("R_c_{}", total - 1 - i), 1.0);
                emit(&format!("c_{initial}_"), 1.0);
            }
        }

        if !self.typos.is_empty() {
            let tc = self.typos.len() as f64;
            emit("16", tc);
            emit("ratio3", tc / c13.max(1.0));
            emit("27", 1.0);
            emit("28", self.word_count.max(1) as f64);
            emit("3", self.syllable_count.max(1) as f64);
            for op in &self.typos {
                let rev_pos = input_length.saturating_sub(1 + op.pos);
                match op.kind {
                    TypoKind::Replace => {
                        emit("r", 1.0);
                        emit(&format!("P_r_{}", op.pos), 1.0);
                        emit(&format!("R_r_{rev_pos}"), 1.0);
                        if op.typed.is_ascii_lowercase() {
                            emit(&format!("r_{}_", op.typed as char), 1.0);
                        }
                        if op.target.is_ascii_lowercase() {
                            emit(&format!("r__{}", op.target as char), 1.0);
                        }
                    }
                    TypoKind::Insert => {
                        emit("i", 1.0);
                        emit(&format!("P_i_{}", op.pos), 1.0);
                        emit(&format!("R_i_{rev_pos}"), 1.0);
                        if op.target.is_ascii_lowercase() {
                            emit(&format!("i__{}", op.target as char), 1.0);
                        }
                    }
                    TypoKind::Delete => {
                        emit("d", 1.0);
                    }
                    TypoKind::Exchange => {
                        emit("x", 1.0);
                        if op.typed.is_ascii_lowercase() {
                            emit(&format!("x_{}_", op.typed as char), 1.0);
                        }
                    }
                }
            }
        }

        if !self.fuzzy_features.is_empty() {
            emit("20", self.fuzzy_features.len() as f64);
            emit("exact_with_fuzzy", 1.0);
            for &feat in &self.fuzzy_features {
                emit(feat, 1.0);
            }
        }
    }
}

#[derive(Clone, Debug)]
pub struct LtrCandidate {
    pub text: String,
    pub consumed: usize,
    pub s158: f64,
    pub f15c: f64,
    pub g16c: f64,
    pub cand_29c: f64,
    pub b222: bool,
    pub bit_10: bool,
    pub bit_20: bool,
    pub is_pcc: bool,
    pub features: CandidateFeatures,
}

#[derive(Deserialize)]
struct Parameters {
    version: String,
    path_rank_model: Linear,
    mix_rerank_model: Linear,
    mix_recall_model: Mlp,
}

#[derive(Deserialize)]
struct Linear {
    model_version: String,
}

#[derive(Deserialize)]
struct Mlp {
    model_version: String,
    coef: HashMap<String, Vec<f64>>,
}

impl Mlp {
    fn validate(&self) -> bool {
        let Some(output) = self.coef.get("output") else {
            return false;
        };
        let Some(hidden) = output.len().checked_sub(1) else {
            return false;
        };
        if hidden == 0 {
            return false;
        }
        self.coef
            .iter()
            .filter(|(key, _)| key.as_str() != "output")
            .all(|(_, weights)| weights.len() == hidden)
    }
}

pub struct Ranking {
    trees: Models,
    pub hyper: HyperParams,
}

impl Ranking {
    pub fn parse(md: &[u8], mdltr: &[u8], hp_base: Option<&[u8]>) -> io::Result<Self> {
        if u32_at(md, 0) != Some(1) || u32_at(md, 4) != Some(0) {
            return Err(invalid("invalid md.bin model version"));
        }
        let mut bytes =
            hex::decode(&md[8..]).map_err(|_| invalid("invalid md.bin hex encoding"))?;
        for (byte, &key) in bytes.iter_mut().zip(PARAMETER_KEY.iter().cycle()) {
            *byte = byte.wrapping_sub(key);
        }
        let params: Parameters = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
        if params.version != "model_dict_v1"
            || params.path_rank_model.model_version != "lr_v1"
            || params.mix_rerank_model.model_version != "lr_v1"
            || params.mix_recall_model.model_version != "one_layer_mlp_v1"
            || !params.mix_recall_model.validate()
        {
            return Err(invalid("unsupported md.bin ranking model"));
        }
        let hyper = match hp_base {
            Some(data) => HyperParams::parse(data)?,
            None => HyperParams::default(),
        };
        Ok(Self {
            trees: Models::parse(mdltr)?,
            hyper,
        })
    }

    // Exact WeType per-completion cost from hp_base.bin ptr[0][1] (-0.5864244).
    pub fn completion_cost(&self) -> f64 {
        -self.hyper.completion_cost
    }

    // Exact WeType typo penalty (positive cost to subtract) from hp_base.bin ptr[0][2..5].
    // Verified to 4 decimal places against fm2_gdb.log (深刻/真么/神呢/阿门/澳门/二分/这个: -3.22129).
    pub fn typo_cost(&self, op: &TypoOp) -> f64 {
        let delta = match op.kind {
            TypoKind::Insert => self.hyper.insert_cost,
            TypoKind::Delete => self.hyper.delete_cost,
            TypoKind::Replace => self.hyper.replace_cost,
            TypoKind::Exchange => self.hyper.exchange_cost,
        };
        (-delta).max(0.5)
    }

    pub fn group_score(&self, consumed: usize, total: usize) -> f64 {
        self.hyper.group_score(consumed, total)
    }

    pub fn build_feature_vectors(
        &self,
        candidates: &[CandidateFeatures],
        input_length: usize,
    ) -> Vec<[f64; FEATURE_COUNT]> {
        let mut rows: Vec<[f64; FEATURE_COUNT]> = candidates
            .iter()
            .map(|candidate| {
                let mut features = [0.0; FEATURE_COUNT];
                candidate.emit_base(input_length, &mut |name, value| {
                    if let Some(&idx) = self.trees.features.get(name) {
                        features[idx] += f64::from(value as f32);
                    }
                });
                features
            })
            .collect();

        // Exact WeType rank/delta computation (FUN_01138040 / FUN_01137c14):
        // Only full-input candidates (|ratio - 1.0| < 1e-6) with |val| > 1e-6 participate;
        // missing or partial candidates receive rank = 100.0 and delta = -100.0.
        let ratio_idx = self.trees.features.get("ratio").copied();
        for (val_key, rank_key, delta_key) in [
            ("39", "39_rank", "39_delta"),
            ("25", "25_rank", "25_delta"),
            ("2", "2_rank", "2_delta"),
        ] {
            let (Some(&val_idx), Some(&rank_idx), Some(&delta_idx)) = (
                self.trees.features.get(val_key),
                self.trees.features.get(rank_key),
                self.trees.features.get(delta_key),
            ) else {
                continue;
            };
            let mut entries: Vec<(usize, f32)> = rows
                .iter()
                .enumerate()
                .map(|(i, row)| {
                    let ratio = ratio_idx.map_or(1.0, |idx| row[idx]);
                    let raw = row[val_idx] as f32;
                    let effective = if (ratio - 1.0).abs() < 1e-6 && raw.abs() > 1e-6 {
                        raw
                    } else {
                        -100.0_f32
                    };
                    (i, effective)
                })
                .collect();
            entries.sort_by(|a, b| b.1.total_cmp(&a.1));
            let top = entries.first().map_or(-100.0_f32, |&(_, v)| v);
            for (rank, (index, effective)) in entries.into_iter().enumerate() {
                if effective <= -100.0_f32 {
                    rows[index][rank_idx] = 100.0;
                    rows[index][delta_idx] = -100.0;
                } else {
                    rows[index][rank_idx] = rank as f64;
                    rows[index][delta_idx] = f64::from(effective - top);
                }
            }
        }
        rows
    }

    pub fn predict_26key(
        &self,
        candidates: &[CandidateFeatures],
        input_length: usize,
    ) -> Vec<f64> {
        let vectors = self.build_feature_vectors(candidates, input_length);
        vectors
            .iter()
            .map(|features| self.trees.predict(FOREST_26KEY, features).unwrap_or_default())
            .collect()
    }

    // Exact WeType LtrRanker::Rank pipeline (0x1038f18 + 0x1039668 + 0x1038b24 + 0x1039bb4):
    // 1. Evaluate LightGBM Forest 0 on top `rerank_top_n` (5); ranks >= 5 get l = -50.0.
    // 2. Compute f = g + 5.0 * (1.0 - 0.1 * orig_rank) + l and sort descending by f.
    // 3. Evaluate FUN_01138b24 (uVar3) on top `k` (4).
    // 4. Update s158 via FUN_01139bb4:
    //    - If uVar3: every candidate gets s158 = orig_s + cand_29c - 10.0 and bit_20 = true.
    //    - Else: rank < 4 gets s158 = f; rank >= 4 gets s158 = orig_s - 10.0.
    pub fn rank_vector(&self, items: &mut [LtrCandidate], input_length: usize) {
        if items.is_empty() {
            return;
        }
        let top_n = items.len().min(self.hyper.rerank_top_n);
        let head_features: Vec<CandidateFeatures> = items[..top_n]
            .iter()
            .map(|item| item.features.clone())
            .collect();
        let ltr_scores = self.predict_26key(&head_features, input_length);

        for (rank, item) in items.iter_mut().enumerate() {
            let l = ltr_scores.get(rank).copied().unwrap_or(LTR_DEFAULT_SCORE);
            let prior = 5.0 * (1.0 - 0.1 * rank as f64);
            item.f15c = item.g16c + prior + l;
        }
        items.sort_by(|a, b| b.f15c.total_cmp(&a.f15c));

        // FUN_01138b24: check top-k (4) candidates with |f15c| >= 1e-6.
        let mut checked = 0usize;
        let mut u_var3 = true;
        for item in items.iter() {
            if item.f15c.abs() < 1e-6 {
                continue;
            }
            if checked >= LTR_KEEP_K {
                break;
            }
            let pass = if input_length != 1
                && !item.features.is_english
                && item.b222
                && item.text.len() >= 4
            {
                true
            } else {
                item.bit_10
            };
            if !pass {
                u_var3 = false;
                break;
            }
            checked += 1;
        }

        // FUN_01139bb4: write back s158 and bit_20.
        if u_var3 {
            for item in items.iter_mut() {
                if item.f15c.abs() < 1e-6 {
                    continue;
                }
                item.s158 = item.s158 + item.cand_29c - LTR_TAIL_PENALTY;
                item.bit_20 = true;
            }
        } else {
            let mut rank = 0usize;
            for item in items.iter_mut() {
                if item.f15c.abs() < 1e-6 {
                    continue;
                }
                if rank < LTR_KEEP_K {
                    item.s158 = item.f15c;
                } else {
                    item.s158 -= LTR_TAIL_PENALTY;
                }
                rank += 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capnp_hp_base_rejects_corrupt_header() {
        assert!(HyperParams::parse(&[]).is_err());
        assert!(HyperParams::parse(&[1, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]).is_err());
    }

    #[test]
    fn capnp_hp_base_parses_struct_pointers() {
        let total_words = 38_usize;
        let mut bytes = vec![0_u8; 8 + total_words * 8];
        bytes[4..8].copy_from_slice(&(total_words as u32).to_le_bytes());
        let put_ptr = |buf: &mut [u8], word: usize, rel: i32, dw: u16, pw: u16| {
            let raw = (((rel as u32 & 0x3fff_ffff) as u64) << 2)
                | (u64::from(dw) << 32)
                | (u64::from(pw) << 48);
            buf[8 + word * 8..16 + word * 8].copy_from_slice(&raw.to_le_bytes());
        };
        put_ptr(&mut bytes, 0, 0, 0, 33);
        put_ptr(&mut bytes, 1, 32, 2, 0);
        put_ptr(&mut bytes, 33, 2, 2, 0);
        bytes[8 + 34 * 8..8 + 34 * 8 + 4].copy_from_slice(&1.5_f32.to_le_bytes());
        bytes[8 + 34 * 8 + 4..8 + 34 * 8 + 8].copy_from_slice(&(-0.5_f32).to_le_bytes());
        bytes[8 + 36 * 8] = 0x47;
        bytes[8 + 36 * 8 + 8..8 + 36 * 8 + 12].copy_from_slice(&6_u32.to_le_bytes());
        bytes[8 + 36 * 8 + 12..8 + 36 * 8 + 16].copy_from_slice(&10_u32.to_le_bytes());

        let parsed = HyperParams::parse(&bytes).unwrap();
        assert_eq!(parsed.flags, 0x47);
        assert!(parsed.nnlm_ltr_26key);
        assert_eq!(parsed.rerank_top_n, 6);
        assert_eq!(parsed.rerank_max_n, 10);
        assert!((parsed.path_scale - 1.5).abs() < 1e-6);
        assert!((parsed.completion_cost - (-0.5)).abs() < 1e-6);
    }

    #[test]
    fn candidate_features_match_wetype_layout() {
        let mut emitted = HashMap::new();
        let lm = CandidateFeatures {
            consumed: 3,
            from_lm: true,
            is_english: false,
            in_vec_a: true,
            raw_lm_prob: -4.2803,
            lm_path_score: -6.0511,
            dict_log_prob: 0.0,
            abbreviations: vec!["w".into(), "s".into(), "m".into()],
            fuzzy_features: vec![],
            typos: vec![],
            word_count: 1,
            syllable_count: 3,
        };
        lm.emit_base(3, &mut |k, v| {
            *emitted.entry(k.to_owned()).or_insert(0.0) += v;
        });
        assert_eq!(emitted.get("12"), Some(&3.0));
        assert_eq!(emitted.get("13"), Some(&3.0));
        assert_eq!(emitted.get("ratio"), Some(&1.0));
        assert_eq!(emitted.get("dif"), Some(&0.0));
        assert_eq!(emitted.get("17"), Some(&3.0));
        assert_eq!(emitted.get("len1"), Some(&6.0));
        assert_eq!(emitted.get("len2"), Some(&6.0));
        assert_eq!(emitted.get("11"), Some(&65535.0));
        assert_eq!(emitted.get("C_fjp_comp"), Some(&3.0));
        assert_eq!(emitted.get("lm_fjp"), Some(&0.5));
        assert_eq!(emitted.get("c_w_"), Some(&1.0));
        assert_eq!(emitted.get("P_c_2"), Some(&1.0));
        assert_eq!(emitted.get("R_c_2"), Some(&1.0));
        assert_eq!(emitted.get("39"), None);

        let mut partial = HashMap::new();
        let prefix = CandidateFeatures {
            consumed: 7,
            from_lm: false,
            is_english: false,
            in_vec_a: true,
            raw_lm_prob: -2.4,
            lm_path_score: -2.4,
            dict_log_prob: -0.89376,
            abbreviations: vec![],
            fuzzy_features: vec!["f_z_zh"],
            typos: vec![],
            word_count: 1,
            syllable_count: 2,
        };
        prefix.emit_base(20, &mut |k, v| {
            *partial.entry(k.to_owned()).or_insert(0.0) += v;
        });
        assert_eq!(partial.get("dif"), Some(&-13.0));
        assert!((partial["ratio"] - 0.35).abs() < 1e-9);
        assert_eq!(partial.get("2"), Some(&-2.4));
        assert_eq!(partial.get("39"), Some(&-0.89376));
        assert_eq!(partial.get("exact_with_fuzzy"), Some(&1.0));
        assert_eq!(partial.get("f_z_zh"), Some(&1.0));
    }
}
