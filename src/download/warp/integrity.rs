//! The ordered receipt is a local integrity proof, not the publisher's checksum.
use super::{BLOCK, EXTENT, WINDOW};
use ring::digest::{Context, SHA256};
use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom},
};

pub(super) type Hash = [u8; 32];

pub(super) fn digest(ctx: Context) -> Hash {
    ctx.finish().as_ref().try_into().expect("SHA-256")
}

fn hash(fields: &[&[u8]]) -> Hash {
    let mut ctx = Context::new(&SHA256);
    for field in fields {
        ctx.update(field);
    }
    digest(ctx)
}

struct Chain {
    value: Hash,
    index: u64,
    total: u64,
}

impl Chain {
    fn new(total: u64) -> Self {
        Self {
            value: hash(&[
                b"Ethoria/Warp/receipt/v1",
                &total.to_le_bytes(),
                &EXTENT.to_le_bytes(),
            ]),
            index: 0,
            total,
        }
    }

    fn append(&mut self, proof: Hash) {
        let len = (self.total - self.index * EXTENT).min(EXTENT);
        self.value = hash(&[
            b"Ethoria/Warp/extent/v1",
            &self.value,
            &self.index.to_le_bytes(),
            &len.to_le_bytes(),
            &proof,
        ]);
        self.index += 1;
    }
}

pub(super) struct Receipt {
    chain: Chain,
    // Modulo addressing is unique inside one bounded planning window.
    ahead: [Option<Hash>; WINDOW],
}

impl Receipt {
    pub(super) fn new(total: u64) -> Self {
        Self {
            chain: Chain::new(total),
            ahead: [None; WINDOW],
        }
    }

    pub(super) fn accepts(&self, index: u64) -> bool {
        (self.chain.index..self.chain.index + WINDOW as u64).contains(&index)
            && index < self.chain.total.div_ceil(EXTENT)
            && self.ahead[(index % WINDOW as u64) as usize].is_none()
    }

    /// Only called after the validated writer, sync and simulated journal barriers.
    pub(super) fn record(&mut self, index: u64, proof: Hash) {
        assert!(self.accepts(index));
        self.ahead[(index % WINDOW as u64) as usize] = Some(proof);
        while let Some(next) = self.ahead[(self.chain.index % WINDOW as u64) as usize].take() {
            self.chain.append(next);
        }
    }

    pub(super) fn complete(&self) -> bool {
        self.chain.index == self.chain.total.div_ceil(EXTENT)
            && self.ahead.iter().all(Option::is_none)
    }

    /// One independent read pass checks both the compact ordered proof and
    /// the ordinary file digest. Never substitute the chain for SHA-256(file).
    pub(super) fn verify(
        &self,
        mut file: &File,
        scratch: &mut [u8],
        expected: Option<Hash>,
    ) -> io::Result<Hash> {
        let total = self.chain.total;
        if !self.complete() || file.metadata()?.len() != total || scratch.len() != BLOCK {
            return Err(io::Error::from(io::ErrorKind::InvalidData));
        }
        file.seek(SeekFrom::Start(0))?;
        let mut chain = Chain::new(total);
        let mut whole = Context::new(&SHA256);
        let mut remaining = total;
        while remaining != 0 {
            let mut extent = Context::new(&SHA256);
            let mut left = remaining.min(EXTENT);
            while left != 0 {
                let n = left.min(BLOCK as u64) as usize;
                file.read_exact(&mut scratch[..n])?;
                extent.update(&scratch[..n]);
                whole.update(&scratch[..n]);
                left -= n as u64;
                remaining -= n as u64;
            }
            chain.append(digest(extent));
        }
        let actual = digest(whole);
        if file.metadata()?.len() != total
            || chain.value != self.chain.value
            || expected.is_some_and(|h| h != actual)
        {
            return Err(io::Error::from(io::ErrorKind::InvalidData));
        }
        Ok(actual)
    }
}
