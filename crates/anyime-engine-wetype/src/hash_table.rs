use std::{io, ops::Range};

use crate::binary::{invalid, u16_at, u32_at};

#[derive(Clone, Copy)]
pub struct HashTable<'a> {
    data: &'a [u8],
    buckets: usize,
}

impl<'a> HashTable<'a> {
    pub fn parse(data: &'a [u8]) -> io::Result<Self> {
        if u32_at(data, 0) != Some(0x8000_0001) {
            return Err(invalid("unsupported WeType hash table version"));
        }
        let buckets = u32_at(data, 4).unwrap_or_default() as usize;
        if buckets == 0 || buckets > (data.len() - 8) / 4 {
            return Err(invalid("invalid WeType hash bucket count"));
        }
        Ok(Self { data, buckets })
    }

    fn bucket(&self, key: &[u8]) -> Option<(usize, usize)> {
        let number = cityhasher::hash::<u32>(key) as usize % self.buckets;
        let offset = u32_at(self.data, 8 + 4 * number)? as usize;
        let count = u32_at(self.data, offset)? as usize;
        let start = offset.checked_add(4)?;
        (count <= (self.data.len() - start) / 6).then_some((start, count))
    }

    pub fn get(&self, key: &[u8]) -> Option<&'a [u8]> {
        let (start, count) = self.bucket(key)?;
        let target = cityhasher::hash_with_seed::<u64>(key, 0x1d_bba5) as u32;
        let mut range = 0..count;
        while !range.is_empty() {
            let mid = range.start + range.len() / 2;
            match u32_at(self.data, start + 4 * mid)?.cmp(&target) {
                std::cmp::Ordering::Less => range.start = mid + 1,
                std::cmp::Ordering::Greater => range.end = mid,
                std::cmp::Ordering::Equal => {
                    return self.data.get(self.payload(start, count, mid)?);
                }
            }
        }
        None
    }

    fn payload(&self, start: usize, count: usize, index: usize) -> Option<Range<usize>> {
        let offsets = start + 4 * count;
        let base = offsets + 2 * count;
        let lo = if index == 0 {
            0
        } else {
            u16_at(self.data, offsets + 2 * (index - 1))?
        };
        let hi = u16_at(self.data, offsets + 2 * index)?;
        Some(base.checked_add(usize::from(lo))?..base.checked_add(usize::from(hi))?)
    }
}

#[cfg(test)]
mod tests {
    // Values from the APK's ARM64 routines, including changes of hash algorithm by key length.
    #[test]
    fn cityhash_matches_wetype() {
        for (length, hash32, hash64) in [
            (0, 0xdc56d17a, 0x14c9e6d6b0f8aadf),
            (12, 0xde42ef1c, 0x94e2485b21980e5c),
            (13, 0x8add7404, 0xd05866402164d0a3),
            (24, 0x60cf6aa4, 0xedebffc4634550fc),
            (25, 0x2e6ddf78, 0x35ad9388e2b4609a),
            (32, 0x68943315, 0xc1b7be55fa4b89d0),
            (33, 0xe14e6d9e, 0xabedf3989c1072dd),
            (64, 0x53d2a4c3, 0x6d0977025b69debb),
            (65, 0x7a49977d, 0x6473fe04985199c6),
        ] {
            let key: Vec<u8> = (0..length).collect();
            assert_eq!(cityhasher::hash::<u32>(&key), hash32, "length {length}");
            assert_eq!(
                cityhasher::hash_with_seed::<u64>(&key, 0x1d_bba5),
                hash64,
                "length {length}"
            );
        }
    }
}
