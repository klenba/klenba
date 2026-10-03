//! Content-defined chunking (FastCDC with normalized chunking) and chunk IDs.
//!
//! Boundaries come from a gear hash over the file's bytes, with a gear table derived
//! from the namespace dedup key, so the pattern of chunk sizes cannot fingerprint a
//! known file. Chunk IDs are keyed BLAKE3 hashes of the plaintext under the same key.

use crate::envelope::{self, Context};
use crate::keys::NamespaceKeys;
use crate::{ChunkId, Error, labels};

pub const MIN_CHUNK: usize = 512 * 1024;
pub const AVG_CHUNK: usize = 2 * 1024 * 1024;
pub const MAX_CHUNK: usize = 8 * 1024 * 1024;

/// log2 of the average chunk size.
const AVG_BITS: u32 = AVG_CHUNK.trailing_zeros();
/// Normalization level: cutting is harder before the average size and easier after it.
pub const NORMALIZATION: u32 = 2;
/// Top bits of the gear hash tested before the average size (a cut is less likely).
const MASK_SMALL: u64 = top_bits(AVG_BITS + NORMALIZATION);
/// Top bits of the gear hash tested after the average size (a cut is more likely).
const MASK_LARGE: u64 = top_bits(AVG_BITS - NORMALIZATION);

const fn top_bits(n: u32) -> u64 {
    !(u64::MAX >> n)
}

/// One chunk of a file: its plaintext and its ID.
#[derive(Clone, PartialEq, Eq)]
pub struct Chunk {
    pub id: ChunkId,
    pub data: Vec<u8>,
}

impl std::fmt::Debug for Chunk {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Chunk")
            .field("id", &self.id)
            .field("len", &self.data.len())
            .finish()
    }
}

/// The ID of a chunk with this plaintext, in this namespace.
pub fn chunk_id(keys: &NamespaceKeys, plaintext: &[u8]) -> ChunkId {
    ChunkId::from_bytes(*blake3::keyed_hash(keys.dedup.expose(), plaintext).as_bytes())
}

/// Encrypts a chunk with the namespace content key, bound to its chunk ID.
pub fn encrypt_chunk(keys: &NamespaceKeys, chunk: &Chunk) -> Vec<u8> {
    let context = Context::Chunk { chunk_id: chunk.id };
    envelope::seal(&keys.content, keys.key_id, &context, &chunk.data)
}

/// Decrypts a chunk and checks that its plaintext really has the requested ID.
pub fn decrypt_chunk(keys: &NamespaceKeys, id: ChunkId, envelope: &[u8]) -> Result<Vec<u8>, Error> {
    let context = Context::Chunk { chunk_id: id };
    let mut plaintext = envelope::open(&keys.content, keys.key_id, &context, envelope)?;
    if chunk_id(keys, &plaintext) != id {
        return Err(Error::Integrity);
    }
    Ok(std::mem::take(&mut *plaintext))
}

/// Splits a stream into chunks while holding at most one maximum-size chunk in memory.
///
/// Feed the file with [`Chunker::update`] in pieces of any size, then call
/// [`Chunker::finish`]. Chunks are handed to the callback as soon as they are complete.
pub struct Chunker {
    gear: Box<[u64; 256]>,
    dedup: blake3::Hasher,
    buffer: Vec<u8>,
    /// How far into `buffer` the gear hash has been computed.
    scanned: usize,
    hash: u64,
    /// The most the buffer has held: how far its memory has had file contents in it.
    high: usize,
}

/// The gear table is derived from the dedup key, and the buffer holds file contents:
/// both are erased when the chunker goes, with the keyed hasher.
impl Drop for Chunker {
    fn drop(&mut self) {
        use zeroize::Zeroize;
        self.gear.zeroize();
        // Only as far as file contents ever reached: the buffer has room for 8 MiB, and
        // wiping all of it for every small file would cost more than chunking it.
        self.buffer.clear();
        self.buffer.resize(self.high, 0);
        self.buffer.as_mut_slice().zeroize();
        self.dedup.zeroize();
        self.hash = 0;
    }
}

impl Chunker {
    pub fn new(keys: &NamespaceKeys) -> Chunker {
        Chunker {
            gear: gear_table(keys),
            dedup: blake3::Hasher::new_keyed(keys.dedup.expose()),
            buffer: Vec::with_capacity(MAX_CHUNK),
            scanned: 0,
            high: 0,
            hash: 0,
        }
    }

    /// Feeds the next part of the file.
    pub fn update(&mut self, mut data: &[u8], mut on_chunk: impl FnMut(Chunk)) {
        while !data.is_empty() {
            let take = (MAX_CHUNK - self.buffer.len()).min(data.len());
            self.buffer.extend_from_slice(&data[..take]);
            self.high = self.high.max(self.buffer.len());
            data = &data[take..];
            while let Some(cut) = self.find_cut(false) {
                on_chunk(self.emit(cut));
            }
        }
    }

    /// Ends the file, emitting whatever remains as the last chunk.
    pub fn finish(mut self, mut on_chunk: impl FnMut(Chunk)) {
        while let Some(cut) = self.find_cut(true) {
            on_chunk(self.emit(cut));
        }
    }

    /// Bytes currently held, waiting for a boundary.
    pub fn buffered(&self) -> usize {
        self.buffer.len()
    }

    fn find_cut(&mut self, at_end: bool) -> Option<usize> {
        let len = self.buffer.len();
        let limit = len.min(MAX_CHUNK);
        // The first MIN_CHUNK bytes of a chunk are never hashed: no cut can land there.
        let mut i = self.scanned.max(MIN_CHUNK);
        while i < limit {
            self.hash = (self.hash << 1).wrapping_add(self.gear[usize::from(self.buffer[i])]);
            let mask = if i < AVG_CHUNK {
                MASK_SMALL
            } else {
                MASK_LARGE
            };
            i += 1;
            if self.hash & mask == 0 {
                return Some(i);
            }
        }
        self.scanned = i;
        if len >= MAX_CHUNK {
            Some(MAX_CHUNK)
        } else if at_end && len > 0 {
            Some(len)
        } else {
            None
        }
    }

    fn emit(&mut self, cut: usize) -> Chunk {
        let data: Vec<u8> = self.buffer.drain(..cut).collect();
        self.scanned = 0;
        self.hash = 0;
        self.dedup.reset();
        self.dedup.update(&data);
        let id = ChunkId::from_bytes(*self.dedup.finalize().as_bytes());
        Chunk { id, data }
    }
}

/// Chunks a whole in-memory file.
pub fn chunk_all(keys: &NamespaceKeys, data: &[u8]) -> Vec<Chunk> {
    let mut chunks = Vec::new();
    let mut chunker = Chunker::new(keys);
    chunker.update(data, |c| chunks.push(c));
    chunker.finish(|c| chunks.push(c));
    chunks
}

/// 256 64-bit gear values: the BLAKE3 `derive_key` XOF output for the dedup key,
/// read as little-endian integers.
pub(crate) fn gear_table(keys: &NamespaceKeys) -> Box<[u64; 256]> {
    let mut bytes = zeroize::Zeroizing::new([0u8; 256 * 8]);
    blake3::Hasher::new_derive_key(labels::CHUNKER_GEAR)
        .update(keys.dedup.expose())
        .finalize_xof()
        .fill(&mut *bytes);
    let mut table = Box::new([0u64; 256]);
    for (entry, word) in table.iter_mut().zip(bytes.as_chunks::<8>().0) {
        *entry = u64::from_le_bytes(*word);
    }
    table
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::NamespaceId;
    use crate::keys::NamespaceKey;
    use crate::keys::namespace::tests::test_keys;

    /// Deterministic pseudo-random bytes (xorshift), so failures are reproducible.
    pub(crate) fn pseudo_random(len: usize, seed: u64) -> Vec<u8> {
        let mut state = seed | 1;
        let mut out = Vec::with_capacity(len + 8);
        while out.len() < len {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            out.extend_from_slice(&state.to_le_bytes());
        }
        out.truncate(len);
        out
    }

    const MIB: usize = 1024 * 1024;

    #[test]
    fn sizes_stay_within_bounds_and_nothing_is_lost() {
        let keys = test_keys();
        let data = pseudo_random(64 * MIB, 1);
        let chunks = chunk_all(&keys, &data);
        assert!(chunks.len() > 8, "{} chunks", chunks.len());
        let (last, rest) = chunks.split_last().unwrap();
        for c in rest {
            assert!(
                (MIN_CHUNK..=MAX_CHUNK).contains(&c.data.len()),
                "{}",
                c.data.len()
            );
        }
        assert!(last.data.len() <= MAX_CHUNK);
        let joined: Vec<u8> = chunks.iter().flat_map(|c| c.data.iter().copied()).collect();
        assert!(joined == data);
        let average = data.len() / chunks.len();
        assert!((MIB..4 * MIB).contains(&average), "average {average}");
    }

    #[test]
    fn repetitive_data_is_cut_at_the_maximum() {
        let keys = test_keys();
        let data = vec![0u8; 20 * MIB];
        let sizes: Vec<usize> = chunk_all(&keys, &data)
            .iter()
            .map(|c| c.data.len())
            .collect();
        assert!(sizes.iter().all(|&s| s <= MAX_CHUNK));
        assert_eq!(sizes.iter().sum::<usize>(), data.len());
    }

    #[test]
    fn small_and_empty_files() {
        let keys = test_keys();
        let small = pseudo_random(100_000, 2);
        let chunks = chunk_all(&keys, &small);
        assert_eq!(chunks.len(), 1);
        assert!(chunks[0].data == small);
        assert!(chunk_all(&keys, &[]).is_empty());
    }

    #[test]
    fn deterministic_whatever_the_feeding_pattern() {
        let key = NamespaceKey::generate(NamespaceId::random());
        let (a, b) = (key.subkeys(), key.subkeys());
        let data = pseudo_random(24 * MIB, 3);
        let whole: Vec<ChunkId> = chunk_all(&a, &data).iter().map(|c| c.id).collect();
        let mut pieces = Vec::new();
        let mut chunker = Chunker::new(&b);
        for piece in data.chunks(12_345) {
            chunker.update(piece, |c| pieces.push(c.id));
        }
        chunker.finish(|c| pieces.push(c.id));
        assert_eq!(whole, pieces);
    }

    #[test]
    fn boundaries_depend_on_the_key() {
        let data = pseudo_random(64 * MIB, 4);
        let sizes = |keys: &NamespaceKeys| -> Vec<usize> {
            chunk_all(keys, &data)
                .iter()
                .map(|c| c.data.len())
                .collect()
        };
        assert_ne!(sizes(&test_keys()), sizes(&test_keys()));
    }

    #[test]
    fn an_insertion_only_changes_nearby_chunks() {
        let keys = test_keys();
        let original = pseudo_random(64 * MIB, 5);
        let mut edited = original.clone();
        edited.insert(1000, 0x42);
        let before: Vec<ChunkId> = chunk_all(&keys, &original).iter().map(|c| c.id).collect();
        let after: Vec<ChunkId> = chunk_all(&keys, &edited).iter().map(|c| c.id).collect();
        // The chunk holding the edit changes, and at most the next one, before the cuts
        // fall where they did; every chunk after that is the same.
        let changed = before.iter().take_while(|id| !after.contains(id)).count();
        assert!(changed <= 2, "{changed} of {} chunks changed", before.len());
        let rest = &before[changed..];
        assert_eq!(after[after.len() - rest.len()..], *rest);
    }

    #[test]
    fn chunk_ids_are_keyed() {
        let (a, b) = (test_keys(), test_keys());
        let data = b"the same bytes";
        assert_eq!(chunk_id(&a, data), chunk_id(&a, data));
        assert_ne!(chunk_id(&a, data), chunk_id(&b, data));
        assert_ne!(chunk_id(&a, data).as_bytes(), blake3::hash(data).as_bytes());
        use sha2::Digest;
        assert_ne!(
            chunk_id(&a, data).as_bytes()[..],
            sha2::Sha256::digest(data)[..]
        );
        let chunks = chunk_all(&a, data);
        assert_eq!(chunks[0].id, chunk_id(&a, data));
    }

    #[test]
    fn encrypted_chunks_round_trip_and_are_verified() {
        let keys = test_keys();
        let chunk = chunk_all(&keys, b"hello chunk").remove(0);
        let sealed = encrypt_chunk(&keys, &chunk);
        assert_eq!(
            envelope::parse_header(&sealed).unwrap().key_id,
            keys.key_id()
        );
        assert_eq!(decrypt_chunk(&keys, chunk.id, &sealed).unwrap(), chunk.data);

        // A chunk that decrypts under the requested ID but whose content hashes to
        // something else (only possible for someone holding the content key).
        let wrong_id = chunk_id(&keys, b"other content");
        let forged = envelope::seal(
            &keys.content,
            keys.key_id,
            &Context::Chunk { chunk_id: wrong_id },
            b"hello chunk",
        );
        assert_eq!(
            decrypt_chunk(&keys, wrong_id, &forged),
            Err(Error::Integrity)
        );
    }

    #[test]
    fn memory_stays_bounded() {
        let keys = test_keys();
        let mut chunker = Chunker::new(&keys);
        let mut peak = 0;
        let mut total = 0;
        for i in 0..48 {
            let piece = pseudo_random(MIB, 100 + i);
            chunker.update(&piece, |c| total += c.data.len());
            peak = peak.max(chunker.buffered());
            assert!(chunker.buffer.capacity() <= MAX_CHUNK);
        }
        chunker.finish(|c| total += c.data.len());
        assert!(peak <= MAX_CHUNK);
        assert_eq!(total, 48 * MIB);

        // One huge update is consumed incrementally too.
        let mut chunker = Chunker::new(&keys);
        chunker.update(&vec![1u8; 30 * MIB], |_| {});
        assert!(chunker.buffered() < MAX_CHUNK);
        assert!(chunker.buffer.capacity() <= MAX_CHUNK);
    }

    #[test]
    fn masks_match_the_documented_bit_counts() {
        assert_eq!(MASK_SMALL.count_ones(), 23);
        assert_eq!(MASK_LARGE.count_ones(), 19);
        assert_eq!(MASK_SMALL.leading_ones(), 23);
    }
}
