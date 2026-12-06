use std::{collections::HashMap, io};

use half::f16;

use crate::{
    binary::{Reader, StreamVByte, invalid, u16_at, u32_at},
    hash_table::HashTable,
    marisa::LoudsTrie,
    trie::Trie,
};

pub struct Lexicon {
    pub trie: Trie,
    bytes: Vec<u8>,
    offset: usize,
    flags: u8,
    pub total_frequency: u64,
}

#[derive(Debug)]
pub struct Word {
    pub text: String,
    pub frequency: u32,
}

impl Lexicon {
    pub fn parse(bytes: Vec<u8>) -> io::Result<Self> {
        let mut footer = Reader::new(bytes.get(bytes.len().saturating_sub(53)..).unwrap_or(&[]));
        let offset = footer.u32().ok_or_else(|| invalid("missing bwcn footer"))? as usize;
        let metadata = footer
            .take(17)
            .ok_or_else(|| invalid("missing bwcn metadata"))?;
        if footer.u32() != Some(3) || footer.u32() != Some(1) {
            return Err(invalid("unsupported bwcn dictionary version"));
        }
        let (trie, rest) = bytes
            .get(..offset)
            .and_then(|data| {
                let mut reader = Reader::new(data);
                Some((Trie::parse(&mut reader)?, reader.rest()))
            })
            .ok_or_else(|| invalid("invalid bwcn trie"))?;
        let mut reader = Reader::new(rest);
        let auxiliary = reader
            .u32()
            .ok_or_else(|| invalid("missing bwcn trie flags"))?;
        if auxiliary & 1 != 0 {
            reader
                .aligned_block()
                .ok_or_else(|| invalid("invalid bwcn auxiliary block"))?;
            reader
                .aligned_block()
                .ok_or_else(|| invalid("invalid bwcn auxiliary block"))?;
        }
        if auxiliary & 2 != 0 {
            reader
                .aligned_block()
                .ok_or_else(|| invalid("invalid bwcn auxiliary block"))?;
        }
        if auxiliary & !3 != 0 || !reader.rest().is_empty() {
            return Err(invalid("invalid bwcn trie length"));
        }
        HashTable::parse(&bytes[offset..bytes.len() - 53])?;
        let flags = metadata[0];
        let total_frequency = u64::from_le_bytes(metadata[1..9].try_into().unwrap());
        if flags & !0x1f != 0 || total_frequency == 0 {
            return Err(invalid("invalid bwcn record metadata"));
        }
        Ok(Self {
            trie,
            bytes,
            offset,
            flags,
            total_frequency,
        })
    }

    pub fn words(&self, key: &[u8], limit: usize) -> Option<Vec<Word>> {
        let table = HashTable::parse(&self.bytes[self.offset..self.bytes.len() - 53]).ok()?;
        let mut stream = StreamVByte::new(table.get(key)?);
        let count = stream.next()?;
        (0..count.min(limit as u32))
            .map(|_| self.read_word(&mut stream))
            .collect()
    }

    fn read_word(&self, stream: &mut StreamVByte<'_>) -> Option<Word> {
        let length = stream.next()?;
        let text = (0..length)
            .map(|_| char::from_u32(stream.next()?))
            .collect::<Option<String>>()?;
        let frequency = stream.next()?;
        if self.flags & 8 != 0 {
            stream.next()?;
        }
        if self.flags & 1 != 0 {
            let count = stream.next()?;
            stream.skip(count)?;
        }
        // Metadata strings use packed integers. The ordinary base dictionary has no such fields.
        if self.flags & 2 != 0 {
            let count = stream.next()?;
            for _ in 0..count {
                stream.next()?;
                let bytes = stream.next()?;
                stream.packed_bytes(bytes)?;
            }
        } else if self.flags & 4 != 0 {
            let mode = stream.next()?;
            let bytes = stream.next()?;
            stream.packed_bytes(bytes)?;
            let count = match mode {
                0 => stream.next()?,
                1 => 1,
                _ => 0,
            };
            for _ in 0..count {
                stream.next()?;
                let bytes = stream.next()?;
                stream.packed_bytes(bytes)?;
            }
        }
        if self.flags & 16 != 0 && stream.next()? != 0 {
            stream.next()?;
        }
        Some(Word { text, frequency })
    }
}

pub struct Prism {
    pub spellings: Vec<String>,
    pub spelling_to_id: HashMap<String, u16>,
    pub completions: HashMap<String, Vec<String>>,
}

pub fn read_prism(data: &[u8]) -> io::Result<Prism> {
    fn parse(data: &[u8]) -> Option<Prism> {
        let mut reader = Reader::new(data);
        if reader.u32()? != 0 {
            return None;
        }
        let size = reader.u32()? as usize;
        let info_size = reader.u32()? as usize;
        let mut trie_reader = Reader::new(reader.take(size)?);
        let trie = Trie::parse(&mut trie_reader)?;
        if trie_reader.u32()? != 0 || !trie_reader.rest().is_empty() {
            return None;
        }
        let info = reader.take(info_size)?;
        if !reader.rest().is_empty() || info.len() % 9 != 0 {
            return None;
        }
        let mut id_to_spelling_map: Vec<(u32, String)> = Vec::new();
        let mut node_entries: Vec<(String, u32, u32, u8)> = Vec::new();
        let mut visited = 0;
        trie.visit(|node, path| {
            let Some(entry) = info.get((node - 1) * 9..node * 9) else {
                return;
            };
            visited += 1;
            if !path.iter().all(u8::is_ascii_lowercase) {
                return;
            }
            let spelling = String::from_utf8(path.to_vec()).unwrap();
            let self_id = u32::from_le_bytes(entry[0..4].try_into().unwrap());
            let comp_start = u32::from_le_bytes(entry[4..8].try_into().unwrap());
            let comp_count = entry[8];
            if self_id != u32::MAX {
                id_to_spelling_map.push((self_id, spelling.clone()));
            }
            node_entries.push((spelling, self_id, comp_start, comp_count));
        });
        if visited != info.len() / 9 {
            return None;
        }
        let max_id = id_to_spelling_map
            .iter()
            .map(|(id, _)| *id as usize)
            .max()
            .unwrap_or(0);
        let mut id_to_spelling = vec![String::new(); max_id + 1];
        let mut spelling_to_id = HashMap::with_capacity(id_to_spelling_map.len());
        let mut spellings = Vec::with_capacity(id_to_spelling_map.len());
        for (id, spelling) in id_to_spelling_map {
            if let Ok(id16) = u16::try_from(id) {
                spelling_to_id.insert(spelling.clone(), id16);
            }
            spellings.push(spelling.clone());
            id_to_spelling[id as usize] = spelling;
        }
        let mut completions = HashMap::new();
        for (prefix, _, comp_start, comp_count) in node_entries {
            if comp_count == 0 {
                continue;
            }
            let start = comp_start as usize;
            let end = start.saturating_add(usize::from(comp_count));
            let list: Vec<String> = (start..end.min(id_to_spelling.len()))
                .filter_map(|id| {
                    let s = &id_to_spelling[id];
                    (!s.is_empty() && s != &prefix).then(|| s.clone())
                })
                .collect();
            if !list.is_empty() {
                completions.insert(prefix, list);
            }
        }
        Some(Prism {
            spellings,
            spelling_to_id,
            completions,
        })
    }
    parse(data).ok_or_else(|| invalid("invalid prism_v2 syllable table"))
}

// bccn.bin: BaseCharCn reverse pronunciation table for U+4E00..=U+9FA5 (20,902 CJK chars).
pub struct Bccn {
    bytes: Vec<u8>,
    off_table: usize,
    char_count: usize,
}

impl Bccn {
    pub fn parse(bytes: Vec<u8>) -> io::Result<Self> {
        if bytes.len() < 40 {
            return Err(invalid("truncated bccn.bin"));
        }
        let total_syl_bytes = u32_at(&bytes, 0).ok_or_else(|| invalid("invalid bccn header"))? as usize;
        let mid_off = 8 + total_syl_bytes;
        let char_count = u32_at(&bytes, mid_off + 2).unwrap_or(20902) as usize;
        // Offset table of (char_count + 1) u32s immediately precedes the 32-byte footer.
        let off_table = bytes
            .len()
            .checked_sub(32 + (char_count + 1) * 4)
            .ok_or_else(|| invalid("invalid bccn offset table"))?;
        if off_table < mid_off || u32_at(&bytes, off_table) != Some(0) {
            return Err(invalid("invalid bccn offset table alignment"));
        }
        Ok(Self {
            bytes,
            off_table,
            char_count,
        })
    }

    pub fn primary_syllable_id(&self, ch: char) -> Option<u16> {
        let cp = ch as u32;
        if !(0x4e00..=0x9fa5).contains(&cp) {
            return None;
        }
        let idx = (cp - 0x4e00) as usize;
        if idx >= self.char_count {
            return None;
        }
        let start = u32_at(&self.bytes, self.off_table + idx * 4)? as usize;
        let end = u32_at(&self.bytes, self.off_table + (idx + 1) * 4)? as usize;
        if end < start + 2 {
            return None;
        }
        u16_at(&self.bytes, 8 + start)
    }

    pub fn is_secondary_pronunciation(&self, ch: char, syllable_id: u16) -> bool {
        let Some(primary) = self.primary_syllable_id(ch) else {
            return false;
        };
        primary != syllable_id
    }
}

// bwcnen.bin: Mixed Chinese/English dictionary (e.g. yyds, YY, xswl, XS, Dao, women).
pub struct EnglishDict {
    bytes: Vec<u8>,
    ht_offset: usize,
    pub total_frequency: u64,
}

impl EnglishDict {
    pub fn parse(bytes: Vec<u8>) -> io::Result<Self> {
        if bytes.len() < 56 {
            return Err(invalid("truncated bwcnen.bin"));
        }
        let footer = &bytes[bytes.len() - 52..];
        let ht_offset = u32_at(footer, 0).ok_or_else(|| invalid("missing bwcnen offset"))? as usize;
        let total_frequency = u64::from_le_bytes(footer[8..16].try_into().unwrap());
        HashTable::parse(bytes.get(ht_offset..bytes.len() - 52).unwrap_or(&[]))?;
        Ok(Self {
            bytes,
            ht_offset,
            total_frequency: total_frequency.max(1),
        })
    }

    pub fn words(&self, key: &str) -> Vec<Word> {
        let Ok(table) = HashTable::parse(&self.bytes[self.ht_offset..self.bytes.len() - 52]) else {
            return Vec::new();
        };
        let Some(raw) = table.get(key.as_bytes()) else {
            return Vec::new();
        };
        let Some(count) = u16_at(raw, 0) else {
            return Vec::new();
        };
        let mut pos = 2;
        let mut out = Vec::new();
        for _ in 0..count {
            let Some(&n_meta) = raw.get(pos) else { break };
            pos += 1 + usize::from(n_meta) * 3;
            let Some(&tlen) = raw.get(pos) else { break };
            pos += 1;
            let end = pos + usize::from(tlen);
            let Some(slice) = raw.get(pos..end) else { break };
            pos = end;
            let Some(freq) = u32_at(raw, pos) else { break };
            pos += 5; // u32 freq + u8 tail
            if let Ok(text) = std::str::from_utf8(slice) {
                out.push(Word {
                    text: text.to_owned(),
                    frequency: freq,
                });
            }
        }
        out
    }
}

// wkvc2e.bin: EmojiC2EKVDict mapping UTF-8 Chinese words -> Emoji / Kaomoji / Symbols.
#[derive(Clone, Debug)]
pub struct EmojiEntry {
    pub text: String,
    pub flags: u16,
}

pub struct EmojiDict(Vec<u8>);

impl EmojiDict {
    pub fn parse(bytes: Vec<u8>) -> io::Result<Self> {
        HashTable::parse(&bytes)?;
        Ok(Self(bytes))
    }

    pub fn lookup(&self, word: &str) -> Vec<EmojiEntry> {
        let Ok(table) = HashTable::parse(&self.0) else {
            return Vec::new();
        };
        let Some(raw) = table.get(word.as_bytes()) else {
            return Vec::new();
        };
        let mut stream = StreamVByte::new(raw);
        let Some(count) = stream.next() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for _ in 0..count {
            let Some(tlen) = stream.next() else { break };
            let mut text = String::new();
            let mut ok = true;
            for _ in 0..tlen {
                let Some(cp) = stream.next().and_then(char::from_u32) else {
                    ok = false;
                    break;
                };
                text.push(cp);
            }
            if !ok {
                break;
            }
            let Some(alen) = stream.next() else { break };
            if stream.skip(alen).is_none() {
                break;
            }
            let Some(flags) = stream.next() else { break };
            if stream.skip(2).is_none() {
                break;
            }
            let flags = flags as u16;
            if (flags & 0x58) != 0 {
                // Skip WeChat animated sticker / time-gated pack records (4 u32s per extra entry).
                let Some(extra) = stream.next() else { break };
                if stream.skip(extra.saturating_mul(4)).is_none() {
                    break;
                }
                continue;
            }
            // Skip WeChat internal bracketed expressions like "[菜刀]", "[叹气]", "[睡]" (bit 0).
            if (flags & 1) != 0 || text.is_empty() {
                continue;
            }
            out.push(EmojiEntry { text, flags });
        }
        out
    }
}

// ap.bin: PrefixPredictor (MARISA LoudsTrie + IEEE-754 f16 probabilities + u8 tags).
// Verified against 0x1dd3f44, 0xe31984, and ap_cfg_gdb.log.
pub struct PrefixPredictor {
    trie: LoudsTrie,
    probs: Vec<u16>,
    tags: Vec<u8>,
}

impl PrefixPredictor {
    pub fn parse(bytes: &[u8]) -> io::Result<Self> {
        if bytes.len() < 48 {
            return Err(invalid("truncated ap.bin"));
        }
        let ver = u32_at(bytes, 0).ok_or_else(|| invalid("missing ap.bin version"))?;
        if ver != 1 {
            return Err(invalid("unsupported ap.bin version"));
        }
        let s1 = u32_at(bytes, 4).ok_or_else(|| invalid("missing ap.bin section 1 size"))? as usize;
        let s1_end = 8usize
            .checked_add(s1)
            .ok_or_else(|| invalid("ap.bin section 1 overflow"))?;
        let trie_bytes = bytes
            .get(8..s1_end)
            .ok_or_else(|| invalid("truncated ap.bin MARISA section"))?;
        let trie = LoudsTrie::parse(trie_bytes)?;
        let num_keys = trie.num_keys();

        let s2 = u32_at(bytes, s1_end).ok_or_else(|| invalid("missing ap.bin section 2 size"))?
            as usize;
        let s2_start = s1_end + 4;
        let s2_end = s2_start
            .checked_add(s2)
            .ok_or_else(|| invalid("ap.bin section 2 overflow"))?;
        if s2 < num_keys * 2 || s2_end > bytes.len() {
            return Err(invalid("truncated ap.bin probabilities section"));
        }
        let probs: Vec<u16> = bytes[s2_start..s2_start + num_keys * 2]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&c| u16::from_le_bytes(c))
            .collect();

        let s3 = u32_at(bytes, s2_end).ok_or_else(|| invalid("missing ap.bin section 3 size"))?
            as usize;
        let s3_start = s2_end + 4;
        let s3_end = s3_start
            .checked_add(s3)
            .ok_or_else(|| invalid("ap.bin section 3 overflow"))?;
        if s3 < num_keys || s3_end > bytes.len() {
            return Err(invalid("truncated ap.bin tags section"));
        }
        let tags = bytes[s3_start..s3_start + num_keys].to_vec();

        Ok(Self { trie, probs, tags })
    }

    // Exact 0x1dd3f44 (search_filter=2) + 0xe31984 (max_suf=6 -> 9B, flags.b11=0, tag_thresh).
    pub fn predict(&self, prefix: &str, tag_thresholds: &[u32]) -> Option<String> {
        let prefix_bytes = prefix.as_bytes();
        if prefix_bytes.len() < 4 {
            return None;
        }
        let hits = self.trie.predictive_search(prefix_bytes);
        if hits.is_empty() {
            return None;
        }
        let mut candidates: Vec<(f32, u8, Vec<u8>)> = Vec::new();
        for (key, kid) in hits {
            if key.len() <= prefix_bytes.len() {
                continue;
            }
            let suffix = &key[prefix_bytes.len()..];
            if suffix.contains(&0x7f) {
                continue;
            }
            let prob = self
                .probs
                .get(kid)
                .map_or(0.0, |&bits| f16::from_bits(bits).to_f32());
            let tag = self.tags.get(kid).copied().unwrap_or(0);
            if tag == 2 && prefix_bytes.len() <= 8 {
                continue;
            }
            candidates.push((prob, tag, key));
        }
        candidates.sort_by(|a, b| b.0.total_cmp(&a.0));

        // 0xe31984 lines 470-487: full key.len() <= prefix.len() + 3 (i.e. suffix <= 3 bytes);
        // stop at first tag < 2 or prob*10000 < tag_thresh[tag].
        for (prob, tag, key) in candidates {
            let suf_len = key.len() - prefix_bytes.len();
            if suf_len > 3 {
                continue;
            }
            if tag < 2 {
                break;
            }
            if let Some(&thresh) = tag_thresholds.get(usize::from(tag))
                && ((prob * 10_000.0) as u32) < thresh
            {
                break;
            }
            if let Ok(text) = String::from_utf8(key) {
                return Some(text);
            }
        }
        None
    }
}

// pcc.bin: ChineseStaticDictV2 (dict_type = 4) mispronounced word correction dictionary
// (e.g. fanyi -> 皈依 [guī yī]). Verified against 0x1e816b4, 0x1e7ec28, and all 5691 records.
pub struct PccDict {
    bytes: Vec<u8>,
    flags: u8,
    pub total_frequency: u64,
    level0_offset: usize,
    level0_count: usize,
    level1_offset: usize,
    level_counts: Vec<usize>,
    data_offset: usize,
}

impl PccDict {
    pub fn parse(bytes: Vec<u8>) -> io::Result<Self> {
        if bytes.len() < 0x26 + 32 {
            return Err(invalid("truncated pcc.bin"));
        }
        let footer = &bytes[bytes.len() - 32..];
        if u32_at(footer, 0) != Some(4) || u32_at(footer, 4) != Some(1) {
            return Err(invalid("unsupported pcc.bin dictionary version"));
        }
        let flags = bytes[4];
        let total_frequency = u64::from(u32_at(&bytes, 0x09).unwrap_or(0)).max(1);
        let level0_count = u32_at(&bytes, 0x0d).ok_or_else(|| invalid("missing pcc l0_cnt"))? as usize;
        let data_offset = u32_at(&bytes, 0x19).ok_or_else(|| invalid("missing pcc data_off"))? as usize;
        let level0_offset = u32_at(&bytes, 0x1d).ok_or_else(|| invalid("missing pcc l0_off"))? as usize;
        let num_levels = usize::from(bytes[0x21]);
        let mut level_counts = Vec::with_capacity(num_levels);
        for i in 0..num_levels {
            let cnt = u32_at(&bytes, 0x26 + i * 4)
                .ok_or_else(|| invalid("truncated pcc level counts"))? as usize;
            level_counts.push(cnt);
        }
        let level1_offset = level0_offset
            .checked_add(level0_count.checked_mul(16).ok_or_else(|| invalid("pcc l0 overflow"))?)
            .ok_or_else(|| invalid("pcc l1 overflow"))?;
        let total_l1: usize = level_counts.iter().sum();
        let l1_end = level1_offset
            .checked_add(total_l1.checked_mul(18).ok_or_else(|| invalid("pcc l1 size overflow"))?)
            .ok_or_else(|| invalid("pcc l1 end overflow"))?;
        if l1_end > data_offset || data_offset > bytes.len() - 32 {
            return Err(invalid("invalid pcc.bin section offsets"));
        }
        Ok(Self {
            bytes,
            flags,
            total_frequency,
            level0_offset,
            level0_count,
            level1_offset,
            level_counts,
            data_offset,
        })
    }

    pub fn lookup(&self, syllable_ids: &[u16]) -> Vec<Word> {
        if syllable_ids.len() < 2 || syllable_ids.len() > self.level_counts.len() + 1 {
            return Vec::new();
        }
        let first = usize::from(syllable_ids[0]);
        if first >= self.level0_count {
            return Vec::new();
        }
        let l0 = self.level0_offset + first * 16;
        let mut child_start = match u32_at(&self.bytes, l0 + 8) {
            Some(v) if v != u32::MAX => v as usize,
            _ => return Vec::new(),
        };
        let mut child_count = u32_at(&self.bytes, l0 + 12).unwrap_or(0) as usize;
        let mut level_base = 0usize;
        let mut payload_off = 0usize;
        let mut payload_len = 0usize;

        for (depth, &target_id) in syllable_ids[1..].iter().enumerate() {
            if child_count == 0 {
                return Vec::new();
            }
            let base = self.level1_offset + (level_base + child_start) * 18;
            // Binary search 18-byte entries by u16 syl_id (exact 0x1e7ec28 logic).
            let mut lo = 0usize;
            let mut hi = child_count;
            while lo < hi {
                let mid = lo + (hi - lo) / 2;
                let id = u16_at(&self.bytes, base + mid * 18).unwrap_or(u16::MAX);
                if id < target_id {
                    lo = mid + 1;
                } else {
                    hi = mid;
                }
            }
            if lo >= child_count {
                return Vec::new();
            }
            let entry = base + lo * 18;
            if u16_at(&self.bytes, entry) != Some(target_id) {
                return Vec::new();
            }
            payload_off = u32_at(&self.bytes, entry + 2).unwrap_or(0) as usize;
            payload_len = u32_at(&self.bytes, entry + 6).unwrap_or(0) as usize;
            let next_start = u32_at(&self.bytes, entry + 10).unwrap_or(u32::MAX);
            let next_count = u32_at(&self.bytes, entry + 14).unwrap_or(0) as usize;
            if depth + 1 < syllable_ids.len() - 1 {
                if next_start == u32::MAX {
                    return Vec::new();
                }
                level_base += self.level_counts[depth];
                child_start = next_start as usize;
                child_count = next_count;
            }
        }

        if payload_len == 0 {
            return Vec::new();
        }
        let Some(slice) = self
            .bytes
            .get(self.data_offset + payload_off..self.data_offset + payload_off + payload_len)
        else {
            return Vec::new();
        };
        decode_static_words(slice, self.flags)
    }
}

fn decode_static_words(slice: &[u8], flags: u8) -> Vec<Word> {
    let mut stream = StreamVByte::new(slice);
    let Some(count) = stream.next() else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let Some(length) = stream.next() else { break };
        let Some(text) = (0..length)
            .map(|_| stream.next().and_then(char::from_u32))
            .collect::<Option<String>>()
        else {
            break;
        };
        let Some(frequency) = stream.next() else { break };
        if flags & 8 != 0 && stream.next().is_none() {
            break;
        }
        if flags & 1 != 0 {
            let Some(c) = stream.next() else { break };
            if stream.skip(c).is_none() {
                break;
            }
        }
        if flags & 2 != 0 {
            let Some(c) = stream.next() else { break };
            for _ in 0..c {
                if stream.next().is_none() {
                    return out;
                }
                let Some(b) = stream.next() else { return out };
                if stream.packed_bytes(b).is_none() {
                    return out;
                }
            }
        } else if flags & 4 != 0 {
            let Some(mode) = stream.next() else { break };
            let Some(b) = stream.next() else { break };
            if stream.packed_bytes(b).is_none() {
                break;
            }
            let c = match mode {
                0 => match stream.next() {
                    Some(v) => v,
                    None => break,
                },
                1 => 1,
                _ => 0,
            };
            for _ in 0..c {
                if stream.next().is_none() {
                    return out;
                }
                let Some(nb) = stream.next() else { return out };
                if stream.packed_bytes(nb).is_none() {
                    return out;
                }
            }
        }
        if flags & 16 != 0
            && let Some(v) = stream.next()
            && v != 0
            && stream.next().is_none()
        {
            break;
        }
        out.push(Word { text, frequency });
    }
    out
}
