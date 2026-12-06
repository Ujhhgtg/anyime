use std::io;

use half::f16;

use crate::{
    binary::{Reader, u16_at},
    hash_table::HashTable,
};

pub struct LanguageModel(Vec<u8>);

impl LanguageModel {
    pub fn parse(bytes: Vec<u8>) -> io::Result<Self> {
        HashTable::parse(&bytes)?;
        Ok(Self(bytes))
    }

    pub fn unigram(&self, word: &str) -> Option<(f64, f64)> {
        let mut key = word.as_bytes().to_vec();
        key.reverse();
        let row = HashTable::parse(&self.0).ok()?.get(&key)?;
        (row.len() == 4).then_some((read_half(row, 0)?, read_half(row, 2)?))
    }

    pub fn bigram(&self, previous: &str, word: &str) -> Option<f64> {
        let mut key = Vec::with_capacity(previous.len() + 1 + word.len());
        key.extend_from_slice(previous.as_bytes());
        key.push(0);
        key.extend_from_slice(word.as_bytes());
        let row = HashTable::parse(&self.0).ok()?.get(&key)?;
        (row.len() == 2).then_some(read_half(row, 0)?)
    }

    pub fn transition(&self, previous: &str, word: &str, fallback_unigram: f64) -> f64 {
        self.bigram(previous, word).unwrap_or_else(|| {
            let backoff = self.unigram(previous).map_or(0.0, |(_, b)| b);
            let prob = self
                .unigram(word)
                .map_or(fallback_unigram, |(p, _)| p);
            backoff + prob
        })
    }

    // Native WeType BOS scoring uses bigram("<s>", w) when present, else backoff("<s>") + unigram(w).
    pub fn bos_transition(&self, word: &str, fallback_unigram: f64) -> f64 {
        if let Some(bos) = self.bigram("<s>", word) {
            return bos;
        }
        let backoff = self.unigram("<s>").map_or(-0.009_941_1, |(_, b)| b);
        let uni = self.unigram(word).map_or(fallback_unigram, |(p, _)| p);
        backoff + uni
    }
}

fn read_half(row: &[u8], offset: usize) -> Option<f64> {
    let value = f16::from_bits(u16_at(row, offset)?).to_f64();
    value.is_finite().then_some(value)
}

pub struct Traditional(Vec<u8>);

impl Traditional {
    pub fn parse(bytes: Vec<u8>) -> io::Result<Self> {
        HashTable::parse(bytes.get(4..).unwrap_or_default())?;
        Ok(Self(bytes))
    }

    pub fn convert(&self, mut text: &str) -> String {
        let table = HashTable::parse(&self.0[4..]).unwrap();
        let mut output = String::new();
        while !text.is_empty() {
            let mut boundaries: Vec<_> = text
                .char_indices()
                .skip(1)
                .take(8)
                .map(|(i, _)| i)
                .collect();
            if boundaries.len() < 8 {
                boundaries.push(text.len());
            }
            if let Some((end, converted)) = boundaries.into_iter().rev().find_map(|end| {
                let row = table.get(&text.as_bytes()[..end])?;
                let mut reader = Reader::new(row);
                let count = reader.take(1)?[0];
                for _ in 0..count {
                    let [_flag, len] = *reader.take(2)?.first_chunk()?;
                    let raw = reader.take(usize::from(len))?;
                    if let Ok(word) =
                        String::from_utf8(raw.iter().map(|byte| byte.wrapping_sub(1)).collect())
                    {
                        return Some((end, word));
                    }
                }
                None
            }) {
                output.push_str(&converted);
                text = &text[end..];
            } else {
                let first = text.chars().next().unwrap();
                output.push(first);
                text = &text[first.len_utf8()..];
            }
        }
        output
    }
}
