use std::{collections::HashMap, io};

use serde::Deserialize;

use crate::{
    binary::{invalid, u32_at},
    lightgbm::{FEATURE_COUNT, Models},
};

const PARAMETER_KEY: &[u8] = b"dj2fdf39yOEJ2FGhd03dfhF0DfS";
const FOREST_26KEY: usize = 0;

#[derive(Clone, Debug)]
pub struct HyperParams {
    pub flags: u8,
    pub rerank_top_n: usize,
    pub rerank_max_n: usize,
    pub nnlm_ltr_26key: bool,
    pub path_scale: f64,
    pub user_sjp_weight: f64,
}

impl Default for HyperParams {
    fn default() -> Self {
        Self {
            flags: 0x07,
            rerank_top_n: 5,
            rerank_max_n: 8,
            nnlm_ltr_26key: false,
            path_scale: 1.0,
            user_sjp_weight: -0.586_424_4,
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
            if let Some(sjp) = f32_at(segment, base + 4)
                && sjp.is_finite()
            {
                params.user_sjp_weight = f64::from(sjp);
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

fn f32_at(data: &[u8], pos: usize) -> Option<f32> {
    Some(f32::from_le_bytes(data.get(pos..)?.first_chunk().copied()?))
}

#[derive(Clone, Debug)]
pub struct CandidateFeatures {
    pub consumed: usize,
    pub from_lm: bool,
    pub raw_lm_prob: f64,
    pub lm_path_score: f64,
    pub dict_log_prob: f64,
    pub abbreviations: Vec<String>,
    pub fuzzy_features: Vec<&'static str>,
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
        emit("8", 1.0);
        emit("len1", len1);
        emit("len2", len2);
        emit("ratio2", ratio2);

        if self.from_lm {
            let safe_ratio = ratio.max(1e-6);
            emit("2", self.raw_lm_prob);
            emit("14", self.lm_path_score);
            emit("2_ratio", self.raw_lm_prob / safe_ratio);
            emit("14_ratio", self.lm_path_score / safe_ratio);
            emit("11", 65535.0);
            emit("sum1_lm", self.raw_lm_prob);
            emit("sum2_lm", self.lm_path_score);
            emit("sum3_lm", self.raw_lm_prob);
            emit("sum4_lm", self.lm_path_score);
            emit("sum5_lm", self.lm_path_score);
            if self.abbreviations.len() >= 3 {
                emit("lm_fjp", 0.5);
            }
        } else {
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

        if !self.fuzzy_features.is_empty() {
            emit("exact_with_fuzzy", 1.0);
            for &feat in &self.fuzzy_features {
                emit(feat, 1.0);
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct RecallFeatures {
    pub best_cand_typo: f64,
    pub best_cand_completion: f64,
    pub best_cand_lm: f64,
    pub cand_typo: f64,
    pub cand_completion: f64,
    pub cand_lm: f64,
    pub rank: f64,
    pub typo_rank: f64,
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
    coef: HashMap<String, f64>,
}

impl Linear {
    fn coefficient(&self, name: &str) -> f64 {
        self.coef.get(name).copied().unwrap_or_default()
    }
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

    // Matches WeType's one_layer_mlp_v1 (FUN_00b84a94): ReLU(bias + W*x) . output[..H] + output[H].
    fn predict(&self, inputs: &[(&str, f64)]) -> f64 {
        let output = &self.coef["output"];
        let hidden_len = output.len() - 1;
        let mut hidden = self
            .coef
            .get("bias")
            .cloned()
            .unwrap_or_else(|| vec![0.0; hidden_len]);
        for &(name, value) in inputs {
            if value == 0.0 {
                continue;
            }
            if let Some(weights) = self.coef.get(name) {
                for (h, &w) in hidden.iter_mut().zip(weights) {
                    *h += value * w;
                }
            }
        }
        let mut score = output[hidden_len];
        for (h, &w) in hidden.into_iter().zip(output) {
            score += h.max(0.0) * w;
        }
        score
    }
}

pub struct Ranking {
    params: Parameters,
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
            params,
            trees: Models::parse(mdltr)?,
            hyper,
        })
    }

    pub fn completion_penalty(&self, typed: &str) -> f64 {
        let initial = if typed.len() == 2 { typed } else { &typed[..1] };
        let weight = self
            .params
            .path_rank_model
            .coefficient(&format!("c_{initial}_"))
            + self.params.path_rank_model.coefficient("P_c_0");
        // path_rank_model weights are negative for most initials (e.g. c_w_ = -0.63, c_s_ = -0.82);
        // keep a positive cost so exact full pinyin always beats abbreviation on identical prefixes.
        (-weight + 0.2).max(0.25)
    }

    pub fn mix_rerank_adjustment(&self, candidate: &CandidateFeatures) -> f64 {
        let linear = &self.params.mix_rerank_model;
        let full_pinyin = candidate.abbreviations.is_empty();
        let exact = full_pinyin && candidate.fuzzy_features.is_empty();
        let mut score = 0.0;
        if candidate.abbreviations.len() >= 2 {
            score += linear.coefficient("C_fjp_comp") * candidate.abbreviations.len() as f64;
        }
        if !candidate.from_lm && exact {
            score += linear.coefficient("baseDict_exact");
        }
        if !candidate.from_lm && !full_pinyin {
            score += linear.coefficient("baseDict_fjp");
        }
        if candidate.from_lm {
            score += linear.coefficient("path_from_lm");
            if !full_pinyin {
                score += linear.coefficient("lm_fjp");
            }
        }
        score
    }

    pub fn recall_score(&self, input: &RecallFeatures) -> f64 {
        self.params.mix_recall_model.predict(&[
            ("best_cand_typo", input.best_cand_typo),
            ("best_cand_completion", input.best_cand_completion),
            ("best_cand_lm", input.best_cand_lm),
            ("cand_typo", input.cand_typo),
            ("cand_completion", input.cand_completion),
            ("cand_lm", input.cand_lm),
            ("rank", input.rank),
            ("typo_rank", input.typo_rank),
        ])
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

    // Matches WeType's 0x1039000 post-LightGBM combination:
    // position prior (-0.1 * rank + 1.0) + LightGBM Forest 0 score.
    pub fn rerank_scores(
        &self,
        candidates: &[CandidateFeatures],
        input_length: usize,
    ) -> Vec<f64> {
        let ltr_scores = self.predict_26key(candidates, input_length);
        ltr_scores
            .into_iter()
            .enumerate()
            .map(|(rank, ltr)| ltr + (1.0 - 0.1 * rank as f64))
            .collect()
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
        // Minimal valid single-segment Cap'n Proto message:
        // word 0: root struct at +0 (word 1), 0 data words, 33 ptr words (words 1..34)
        // word 1 (ptr[0]): struct at word 34 (rel = 34 - 2 = 32), 2 data words (words 34..36)
        // word 33 (ptr[32]): struct at word 36 (rel = 36 - 34 = 2), 2 data words (words 36..38)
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
        // ptr[0] data at word 34: path_scale = 1.5, user_sjp = -0.5
        bytes[8 + 34 * 8..8 + 34 * 8 + 4].copy_from_slice(&1.5_f32.to_le_bytes());
        bytes[8 + 34 * 8 + 4..8 + 34 * 8 + 8].copy_from_slice(&(-0.5_f32).to_le_bytes());
        // ptr[32] data at word 36: flags = 0x47, top_n = 6, max_n = 10
        bytes[8 + 36 * 8] = 0x47;
        bytes[8 + 36 * 8 + 8..8 + 36 * 8 + 12].copy_from_slice(&6_u32.to_le_bytes());
        bytes[8 + 36 * 8 + 12..8 + 36 * 8 + 16].copy_from_slice(&10_u32.to_le_bytes());

        let parsed = HyperParams::parse(&bytes).unwrap();
        assert_eq!(parsed.flags, 0x47);
        assert!(parsed.nnlm_ltr_26key);
        assert_eq!(parsed.rerank_top_n, 6);
        assert_eq!(parsed.rerank_max_n, 10);
        assert!((parsed.path_scale - 1.5).abs() < 1e-6);
        assert!((parsed.user_sjp_weight - (-0.5)).abs() < 1e-6);
    }

    #[test]
    fn candidate_features_match_wetype_layout() {
        let mut emitted = HashMap::new();
        let lm = CandidateFeatures {
            consumed: 3,
            from_lm: true,
            raw_lm_prob: -4.2803,
            lm_path_score: -6.0511,
            dict_log_prob: 0.0,
            abbreviations: vec!["w".into(), "s".into(), "m".into()],
            fuzzy_features: vec![],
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
            raw_lm_prob: 0.0,
            lm_path_score: 0.0,
            dict_log_prob: -0.89376,
            abbreviations: vec![],
            fuzzy_features: vec!["f_z_zh"],
        };
        prefix.emit_base(20, &mut |k, v| {
            *partial.entry(k.to_owned()).or_insert(0.0) += v;
        });
        assert_eq!(partial.get("dif"), Some(&-13.0));
        assert!((partial["ratio"] - 0.35).abs() < 1e-9);
        assert_eq!(partial.get("exact_with_fuzzy"), Some(&1.0));
        assert_eq!(partial.get("f_z_zh"), Some(&1.0));
    }

    #[test]
    fn mlp_evaluates_relu_and_output_bias() {
        let mut coef = HashMap::new();
        coef.insert("bias".into(), vec![1.0, -2.0]);
        coef.insert("rank".into(), vec![0.5, 1.0]);
        coef.insert("output".into(), vec![2.0, 3.0, 0.25]);
        let mlp = Mlp {
            model_version: "one_layer_mlp_v1".into(),
            coef,
        };
        assert!(mlp.validate());
        // rank = 1.0 -> hidden = [max(0, 1.5), max(0, -1.0)] = [1.5, 0.0]
        // score = 1.5 * 2.0 + 0.0 * 3.0 + 0.25 = 3.25
        assert!((mlp.predict(&[("rank", 1.0)]) - 3.25).abs() < 1e-9);
    }
}
