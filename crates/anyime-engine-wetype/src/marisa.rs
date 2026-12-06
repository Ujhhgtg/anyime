use std::io;

use crate::binary::{invalid, u32_at, u64_at};

const MARISA_MAGIC: &[u8; 16] = b"We love Marisa.\0";
const WETYPE_MAGIC: &[u8; 16] = b"Ime trie header\0";

struct BitVector {
    units: Vec<u64>,
    size: usize,
    num_1s: usize,
    prefix_ones: Vec<u32>,
}

impl BitVector {
    fn parse(data: &[u8], pos: &mut usize) -> io::Result<Self> {
        let raw_units = read_vec(data, pos)?;
        let (chunks, remainder) = raw_units.as_chunks::<8>();
        if !remainder.is_empty() {
            return Err(invalid("unaligned MARISA BitVector units"));
        }
        let units: Vec<u64> = chunks.iter().map(|&c| u64::from_le_bytes(c)).collect();
        let size = read_u32(data, pos)? as usize;
        let num_1s = read_u32(data, pos)? as usize;
        // Skip precomputed ranks, select0s, select1s (we use a compact word-level prefix sum).
        let _ranks = read_vec(data, pos)?;
        let _sel0 = read_vec(data, pos)?;
        let _sel1 = read_vec(data, pos)?;

        let mut prefix_ones = Vec::with_capacity(units.len() + 1);
        prefix_ones.push(0);
        let mut acc = 0u32;
        for &word in &units {
            acc = acc.saturating_add(word.count_ones());
            prefix_ones.push(acc);
        }
        Ok(Self {
            units,
            size,
            num_1s,
            prefix_ones,
        })
    }

    #[inline]
    fn get(&self, i: usize) -> bool {
        let word = self.units.get(i >> 6).copied().unwrap_or(0);
        ((word >> (i & 63)) & 1) != 0
    }

    #[inline]
    fn rank1(&self, i: usize) -> usize {
        let w = i >> 6;
        let b = i & 63;
        let mut r = self.prefix_ones.get(w).copied().unwrap_or(0) as usize;
        if b != 0
            && let Some(&word) = self.units.get(w)
        {
            r += (word & ((1u64 << b) - 1)).count_ones() as usize;
        }
        r
    }

    fn select0(&self, k: usize) -> Option<usize> {
        let mut lo = 0usize;
        let mut hi = self.units.len();
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let zeros = (mid + 1) * 64 - self.prefix_ones[mid + 1] as usize;
            if zeros <= k {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        let &word = self.units.get(lo)?;
        let mut rem = k.checked_sub(lo * 64 - self.prefix_ones[lo] as usize)?;
        let mut inv = !word;
        while inv != 0 {
            let bit = inv.trailing_zeros() as usize;
            if rem == 0 {
                let pos = lo * 64 + bit;
                return (pos < self.size).then_some(pos);
            }
            inv &= inv - 1;
            rem -= 1;
        }
        None
    }

    fn select1(&self, k: usize) -> Option<usize> {
        let mut lo = 0usize;
        let mut hi = self.units.len();
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            if (self.prefix_ones[mid + 1] as usize) <= k {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        let &word = self.units.get(lo)?;
        let mut rem = k.checked_sub(self.prefix_ones[lo] as usize)?;
        let mut val = word;
        while val != 0 {
            let bit = val.trailing_zeros() as usize;
            if rem == 0 {
                let pos = lo * 64 + bit;
                return (pos < self.size).then_some(pos);
            }
            val &= val - 1;
            rem -= 1;
        }
        None
    }
}

struct FlatVector {
    units: Vec<u64>,
    value_size: usize,
    mask: u32,
}

impl FlatVector {
    fn parse(data: &[u8], pos: &mut usize) -> io::Result<Self> {
        let raw_units = read_vec(data, pos)?;
        let (chunks, remainder) = raw_units.as_chunks::<8>();
        if !remainder.is_empty() {
            return Err(invalid("unaligned MARISA FlatVector units"));
        }
        let units: Vec<u64> = chunks.iter().map(|&c| u64::from_le_bytes(c)).collect();
        let value_size = read_u32(data, pos)? as usize;
        let mask = read_u32(data, pos)?;
        let _size = read_u64(data, pos)?;
        Ok(Self {
            units,
            value_size,
            mask,
        })
    }

    #[inline]
    fn get(&self, index: usize) -> usize {
        if self.value_size == 0 {
            return 0;
        }
        let bit_pos = index * self.value_size;
        let w = bit_pos >> 6;
        let b = bit_pos & 63;
        let mut val = self.units.get(w).copied().unwrap_or(0) >> b;
        if b + self.value_size > 64 {
            val |= self.units.get(w + 1).copied().unwrap_or(0) << (64 - b);
        }
        (val as u32 & self.mask) as usize
    }
}

pub struct LoudsTrie {
    louds: BitVector,
    terminal_flags: BitVector,
    link_flags: BitVector,
    bases: Vec<u8>,
    extras: FlatVector,
    tail_buf: Vec<u8>,
    next_trie: Option<Box<LoudsTrie>>,
}

impl LoudsTrie {
    pub fn parse(data: &[u8]) -> io::Result<Self> {
        let magic = data
            .get(..16)
            .ok_or_else(|| invalid("truncated MARISA header"))?;
        if magic != MARISA_MAGIC && magic != WETYPE_MAGIC {
            return Err(invalid("invalid MARISA trie magic"));
        }
        let mut pos = 16;
        let trie = Self::parse_level(data, &mut pos)?;
        if pos != data.len() {
            return Err(invalid("trailing bytes in MARISA trie"));
        }
        Ok(trie)
    }

    fn parse_level(data: &[u8], pos: &mut usize) -> io::Result<Self> {
        let louds = BitVector::parse(data, pos)?;
        let terminal_flags = BitVector::parse(data, pos)?;
        let link_flags = BitVector::parse(data, pos)?;
        let bases = read_vec(data, pos)?.to_vec();
        let extras = FlatVector::parse(data, pos)?;
        let tail_buf = read_vec(data, pos)?.to_vec();
        let _tail_end_flags = BitVector::parse(data, pos)?;
        let next_trie = if tail_buf.is_empty() && link_flags.num_1s != 0 {
            Some(Box::new(Self::parse_level(data, pos)?))
        } else {
            None
        };
        let _cache = read_vec(data, pos)?;
        let _num_l1_nodes = read_u32(data, pos)?;
        let _config_flags = read_u32(data, pos)?;
        Ok(Self {
            louds,
            terminal_flags,
            link_flags,
            bases,
            extras,
            tail_buf,
            next_trie,
        })
    }

    #[inline]
    pub fn num_keys(&self) -> usize {
        self.terminal_flags.num_1s
    }

    #[inline]
    fn get_link(&self, node_id: usize) -> usize {
        let link_id = self.link_flags.rank1(node_id);
        usize::from(self.bases[node_id]) | (self.extras.get(link_id) << 8)
    }

    fn append_edge_label(&self, node_id: usize, out: &mut Vec<u8>) {
        if self.link_flags.get(node_id) {
            let link = self.get_link(node_id);
            if let Some(next) = &self.next_trie {
                next.restore_tail(link, out);
            } else if let Some(rest) = self.tail_buf.get(link..) {
                let len = rest.iter().position(|&b| b == 0).unwrap_or(rest.len());
                out.extend_from_slice(&rest[..len]);
            }
        } else if let Some(&b) = self.bases.get(node_id) {
            out.push(b);
        }
    }

    fn restore_tail(&self, mut node_id: usize, out: &mut Vec<u8>) {
        while node_id != 0 {
            self.append_edge_label(node_id, out);
            let Some(louds_pos) = self.louds.select1(node_id) else {
                break;
            };
            node_id = louds_pos.saturating_sub(node_id + 1);
        }
    }

    fn children_range(&self, node_id: usize) -> Option<(usize, usize)> {
        let mut pos = self.louds.select0(node_id)? + 1;
        let first_child = pos.checked_sub(node_id + 1)?;
        let mut count = 0usize;
        while pos < self.louds.size && self.louds.get(pos) {
            pos += 1;
            count += 1;
        }
        Some((first_child, first_child + count))
    }

    pub fn predictive_search(&self, prefix: &[u8]) -> Vec<(Vec<u8>, usize)> {
        let mut node_id = 0usize;
        let mut matched = Vec::with_capacity(prefix.len() + 16);
        let mut label_buf = Vec::with_capacity(32);
        let mut idx = 0usize;

        while idx < prefix.len() {
            let Some((start, end)) = self.children_range(node_id) else {
                return Vec::new();
            };
            let rem = &prefix[idx..];
            let mut found = None;
            for cid in start..end {
                label_buf.clear();
                self.append_edge_label(cid, &mut label_buf);
                if rem.starts_with(&label_buf) {
                    matched.extend_from_slice(&label_buf);
                    idx += label_buf.len();
                    found = Some(cid);
                    break;
                } else if label_buf.starts_with(rem) {
                    matched.extend_from_slice(&label_buf);
                    idx = prefix.len();
                    found = Some(cid);
                    break;
                }
            }
            let Some(next_node) = found else {
                return Vec::new();
            };
            node_id = next_node;
        }

        let mut results = Vec::new();
        let mut stack: Vec<(usize, Vec<u8>)> = vec![(node_id, matched)];
        while let Some((nid, text)) = stack.pop() {
            if self.terminal_flags.get(nid) {
                let key_id = self.terminal_flags.rank1(nid);
                results.push((text.clone(), key_id));
            }
            if let Some((start, end)) = self.children_range(nid) {
                for cid in (start..end).rev() {
                    let mut child_text = text.clone();
                    self.append_edge_label(cid, &mut child_text);
                    stack.push((cid, child_text));
                }
            }
        }
        results
    }
}

fn read_u32(data: &[u8], pos: &mut usize) -> io::Result<u32> {
    let v = u32_at(data, *pos).ok_or_else(|| invalid("truncated MARISA u32"))?;
    *pos += 4;
    Ok(v)
}

fn read_u64(data: &[u8], pos: &mut usize) -> io::Result<u64> {
    let v = u64_at(data, *pos).ok_or_else(|| invalid("truncated MARISA u64"))?;
    *pos += 8;
    Ok(v)
}

fn read_vec<'a>(data: &'a [u8], pos: &mut usize) -> io::Result<&'a [u8]> {
    let total_bytes = read_u64(data, pos)? as usize;
    let end = pos
        .checked_add(total_bytes)
        .ok_or_else(|| invalid("MARISA vector overflow"))?;
    let slice = data
        .get(*pos..end)
        .ok_or_else(|| invalid("truncated MARISA vector"))?;
    let pad = (8 - (total_bytes % 8)) % 8;
    *pos = end
        .checked_add(pad)
        .ok_or_else(|| invalid("MARISA vector pad overflow"))?;
    Ok(slice)
}
