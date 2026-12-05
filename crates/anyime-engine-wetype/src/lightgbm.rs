use std::{collections::HashMap, io};

use crate::binary::{Reader, invalid};

pub const FEATURE_COUNT: usize = 179;

pub struct Models {
    forests: Vec<Forest>,
    pub features: HashMap<String, usize>,
}

impl Models {
    pub fn parse(data: &[u8]) -> io::Result<Self> {
        fn parse(data: &[u8]) -> Option<Models> {
            let mut reader = Reader::new(data);
            let count = reader.u32()? as usize;
            if count != 3 {
                return None;
            }
            let lengths: Vec<_> = (0..=count)
                .map(|_| reader.u32()?.checked_mul(8))
                .collect::<Option<_>>()?;
            reader.take(4)?;
            let features = feature_order(reader.take(lengths[0] as usize)?)?;
            let mut forests = Vec::with_capacity(4);
            for size in &lengths[1..] {
                let mut section = Reader::new(reader.take(*size as usize)?);
                while section.rest().iter().any(|&byte| byte != 0) {
                    while section.rest().starts_with(&[0]) {
                        section.take(1)?;
                    }
                    forests.push(Forest::parse(&mut section)?);
                }
            }
            (reader.rest().is_empty() && forests.len() >= 2).then_some(Models { forests, features })
        }
        parse(data).ok_or_else(|| invalid("invalid mdltr.bin LightGBM models"))
    }

    pub fn predict(&self, index: usize, features: &[f64; FEATURE_COUNT]) -> Option<f64> {
        self.forests
            .get(index)?
            .trees
            .iter()
            .map(|tree| tree.predict(features))
            .sum()
    }

    pub fn tree_counts(&self) -> Vec<usize> {
        self.forests
            .iter()
            .map(|forest| forest.trees.len())
            .collect()
    }
}

// The model metadata stores its feature-name map as seven-bit ASCII preceded by
// an eight-digit decoded length. The full-pinyin and alternate-keyboard maps agree.
fn feature_order(metadata: &[u8]) -> Option<HashMap<String, usize>> {
    for (start, prefix) in metadata.windows(8).enumerate() {
        if !prefix.iter().all(u8::is_ascii_digit) {
            continue;
        }
        let count: usize = std::str::from_utf8(prefix).ok()?.parse().ok()?;
        if !(FEATURE_COUNT * 4..=8192).contains(&count) {
            continue;
        }
        let Some(source) = metadata.get(start + 8..start + 8 + (count * 7).div_ceil(8)) else {
            continue;
        };
        let mut bits = 0_u16;
        let mut length = 0;
        let mut bytes = Vec::with_capacity(count);
        for &byte in source {
            bits = (bits << 8) | u16::from(byte);
            length += 8;
            while length >= 7 && bytes.len() < count {
                length -= 7;
                bytes.push(((bits >> length) & 0x7f) as u8);
            }
        }
        if let Ok(features) = serde_json::from_slice::<HashMap<String, usize>>(&bytes) {
            let indexes: std::collections::HashSet<_> = features.values().copied().collect();
            if indexes.len() == FEATURE_COUNT && indexes.iter().all(|&index| index < FEATURE_COUNT)
            {
                return Some(features);
            }
        }
    }
    None
}

struct Forest {
    trees: Vec<Tree>,
}

impl Forest {
    fn parse(reader: &mut Reader<'_>) -> Option<Self> {
        if reader.u32()? != 1 {
            return None;
        }
        reader.take(4)?;
        for tag in 0x29..=0x2c {
            reader.tag(tag)?;
            let value = reader.u32()?;
            if (tag == 0x2a && value != 1) || (tag == 0x2c && value as usize + 1 != FEATURE_COUNT) {
                return None;
            }
        }
        reader.tag(0x2d)?;
        if reader.block(1)? != b"lambdarank" {
            return None;
        }
        reader.tag(0x37)?;
        reader.take(1)?;
        reader.tag(0x2e)?;
        reader.tokens(FEATURE_COUNT)?;
        reader.tag(0x38)?;
        if reader.u32()? != 0 {
            return None;
        }
        reader.tag(0x2f)?;
        reader.tokens(FEATURE_COUNT)?;
        reader.tag(0x31)?;
        let count = reader.u32()?;
        if count == 0 || count > 1024 {
            return None;
        }
        let trees = (0..count)
            .map(|_| Tree::parse(reader))
            .collect::<Option<_>>()?;
        reader.tag(0x39)?;
        reader.block(1)?;
        reader.tag(0x3c)?;
        reader.block(1)?;
        Some(Self { trees })
    }
}

struct Tree {
    nodes: Vec<Node>,
    leaves: Vec<f64>,
    categories: Vec<Vec<u32>>,
}

struct Node {
    feature: usize,
    threshold: f64,
    flags: u8,
    left: i32,
    right: i32,
}

impl Tree {
    fn parse(reader: &mut Reader<'_>) -> Option<Self> {
        reader.tag(0x16)?;
        let leaves = reader.u32()? as usize;
        let categories = reader.u32()? as usize;
        let splits = leaves.checked_sub(1)?;
        if leaves > 1024 || categories > splits {
            return None;
        }
        let features = reader.words(splits)?;
        reader.block(4)?; // split gains
        let thresholds = reader.doubles(splits)?;
        let flags = reader.block(1)?;
        if flags.len() != splits {
            return None;
        }
        let left = reader.words(splits)?;
        let right = reader.words(splits)?;
        let outputs = reader.doubles(leaves)?;
        for width in [8, 4, 8, 8, 4] {
            reader.block(width)?;
        }
        let boundaries = reader.block(4)?;
        let mut category_rows = Vec::with_capacity(categories);
        if categories != 0 {
            let bounds: Vec<usize> = words(boundaries).map(|word| word as usize).collect();
            if bounds.len() != categories + 1 || bounds[0] != 0 {
                return None;
            }
            if !bounds.windows(2).all(|pair| pair[0] <= pair[1]) {
                return None;
            }
            let expected = *bounds.last()?;
            if expected > 65536 {
                return None;
            }
            // The run lengths span the entire concatenated categorical bitset.
            let mut bits = Vec::with_capacity(expected);
            while bits.len() < expected {
                let count = reader.u32()? as usize;
                let word = reader.u32()?;
                if count == 0 || count > expected - bits.len() {
                    return None;
                }
                bits.resize(bits.len() + count, word);
            }
            category_rows.extend(
                bounds
                    .windows(2)
                    .map(|pair| bits[pair[0]..pair[1]].to_vec()),
            );
        } else if !boundaries.is_empty() {
            return None;
        }
        reader.tag(0)?; // all three packaged forests use constant leaves
        reader.tag(0x17)?;
        reader.take(8)?; // stored shrinkage, already applied to leaf outputs
        let nodes = (0..splits)
            .map(|i| {
                let feature = features[i] as usize;
                let threshold = thresholds[i];
                let left = left[i] as i32;
                let right = right[i] as i32;
                let valid_child = |child: i32| {
                    if child < 0 {
                        (!child as usize) < leaves
                    } else {
                        (child as usize) < splits
                    }
                };
                if feature >= FEATURE_COUNT
                    || !valid_child(left)
                    || !valid_child(right)
                    || (flags[i] & 1 != 0 && !(0.0..categories as f64).contains(&threshold))
                {
                    return None;
                }
                Some(Node {
                    feature,
                    threshold,
                    flags: flags[i],
                    left,
                    right,
                })
            })
            .collect::<Option<_>>()?;
        Some(Self {
            nodes,
            leaves: outputs,
            categories: category_rows,
        })
    }

    fn predict(&self, features: &[f64; FEATURE_COUNT]) -> Option<f64> {
        if self.nodes.is_empty() {
            return self.leaves.first().copied();
        }
        let mut next = 0;
        for _ in 0..self.nodes.len() {
            if next < 0 {
                break;
            }
            let node = self.nodes.get(next as usize)?;
            let mut value = features[node.feature];
            let left = if node.flags & 1 != 0 {
                let category = value as i32;
                if value.is_nan() || category < 0 {
                    false
                } else {
                    let category = category as usize;
                    self.categories[node.threshold as usize]
                        .get(category / 32)
                        .is_some_and(|word| word & (1 << (category % 32)) != 0)
                }
            } else {
                let missing = (node.flags >> 2) & 3;
                if missing != 2 && value.is_nan() {
                    value = 0.0;
                }
                if (missing == 2 && value.is_nan())
                    || (missing == 1 && value.abs() <= f64::from(1e-35_f32))
                {
                    node.flags & 2 != 0
                } else {
                    value <= node.threshold
                }
            };
            next = if left { node.left } else { node.right };
        }
        self.leaves.get(!next as usize).copied()
    }
}

impl<'a> Reader<'a> {
    fn tag(&mut self, expected: u8) -> Option<()> {
        (self.take(1)?[0] == expected).then_some(())
    }

    fn block(&mut self, width: usize) -> Option<&'a [u8]> {
        let count = self.u32()? as usize;
        self.take(count.checked_mul(width)?)
    }

    fn words(&mut self, count: usize) -> Option<Vec<u32>> {
        let block = self.block(4)?;
        (block.len() == count * 4).then(|| words(block).collect())
    }

    fn doubles(&mut self, count: usize) -> Option<Vec<f64>> {
        let block = self.block(8)?;
        (block.len() == count * 8).then(|| {
            block
                .as_chunks::<8>()
                .0
                .iter()
                .copied()
                .map(f64::from_le_bytes)
                .collect()
        })
    }

    fn tokens(&mut self, count: usize) -> Option<()> {
        if self.u32()? as usize != count {
            return None;
        }
        for _ in 0..count {
            let end = self.rest().iter().position(|&byte| byte == b' ')?;
            self.take(end + 1)?;
        }
        Some(())
    }
}

fn words(bytes: &[u8]) -> impl Iterator<Item = u32> + '_ {
    bytes
        .as_chunks::<4>()
        .0
        .iter()
        .copied()
        .map(u32::from_le_bytes)
}
