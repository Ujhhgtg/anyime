use std::io;

pub fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

pub fn u16_at(data: &[u8], pos: usize) -> Option<u16> {
    Some(u16::from_le_bytes(data.get(pos..)?.first_chunk().copied()?))
}

pub fn u32_at(data: &[u8], pos: usize) -> Option<u32> {
    Some(u32::from_le_bytes(data.get(pos..)?.first_chunk().copied()?))
}

pub fn u64_at(data: &[u8], pos: usize) -> Option<u64> {
    Some(u64::from_le_bytes(data.get(pos..)?.first_chunk().copied()?))
}

pub struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self(data)
    }

    pub fn take(&mut self, len: usize) -> Option<&'a [u8]> {
        let (taken, rest) = self.0.split_at_checked(len)?;
        self.0 = rest;
        Some(taken)
    }

    pub fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }

    pub fn aligned_block(&mut self) -> Option<&'a [u8]> {
        let len = usize::try_from(u64::from_le_bytes(self.take(8)?.try_into().ok()?)).ok()?;
        let block = self.take(len)?;
        self.take(len.wrapping_neg() & 7)?;
        Some(block)
    }

    pub fn rest(&self) -> &'a [u8] {
        self.0
    }
}

// WeType interleaves each control byte with the four little-endian integers it describes.
pub struct StreamVByte<'a> {
    reader: Reader<'a>,
    control: u8,
    remaining: u8,
}

impl<'a> StreamVByte<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Self {
            reader: Reader::new(bytes),
            control: 0,
            remaining: 0,
        }
    }

    pub fn next(&mut self) -> Option<u32> {
        if self.remaining == 0 {
            self.control = *self.reader.take(1)?.first()?;
            self.remaining = 4;
        }
        let len = usize::from(self.control & 3) + 1;
        let mut bytes = [0; 4];
        bytes[..len].copy_from_slice(self.reader.take(len)?);
        self.control >>= 2;
        self.remaining -= 1;
        Some(u32::from_le_bytes(bytes))
    }

    pub fn skip(&mut self, count: u32) -> Option<()> {
        for _ in 0..count {
            self.next()?;
        }
        Some(())
    }

    pub fn packed_bytes(&mut self, count: u32) -> Option<()> {
        self.skip(count.div_ceil(4))
    }
}
