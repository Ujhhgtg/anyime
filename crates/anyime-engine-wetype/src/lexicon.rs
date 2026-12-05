use std::io;

use crate::{
    binary::{Reader, StreamVByte, invalid},
    hash_table::HashTable,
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

pub fn read_syllables(data: &[u8]) -> io::Result<Vec<String>> {
    fn parse(data: &[u8]) -> Option<Vec<String>> {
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
        let mut syllables = Vec::new();
        let mut visited = 0;
        trie.visit(|node, path| {
            let Some(entry) = info.get((node - 1) * 9..node * 9) else {
                return;
            };
            visited += 1;
            if entry[..4] != [0xff; 4] && path.iter().all(u8::is_ascii_lowercase) {
                syllables.push(String::from_utf8(path.to_vec()).unwrap());
            }
        });
        (visited == info.len() / 9).then_some(syllables)
    }
    parse(data).ok_or_else(|| invalid("invalid prism_v2 syllable table"))
}
