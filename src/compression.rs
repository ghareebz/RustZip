//! Member 1: Huffman compression engine.
//!
//! Responsibilities:
//! - Count byte frequencies using `HashMap<u8, u64>`.
//! - Convert counts into a fixed `[u64; 256]` table for `.rz` serialization.
//! - Build a deterministic Huffman tree using a min-heap (`BinaryHeap` + `Reverse`).
//! - Recursively generate variable-length prefix-free codes (`Vec<bool>`).
//! - Encode input bytes and pack bits MSB-first into a `Vec<u8>` payload.

use std::cmp::{Ordering, Reverse};
use std::collections::{BinaryHeap, HashMap};
use std::error::Error;
use std::fmt;

/// Maximum input file size supported by this educational application (100 MiB).
pub const MAX_FILE_SIZE: u64 = 100 * 1024 * 1024;

/// Errors produced during Huffman compression or tree construction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompressionError {
    /// Input exceeds [`MAX_FILE_SIZE`].
    InputTooLarge { size: u64, max: u64 },
    /// Checked arithmetic overflow while summing frequencies or bit counts.
    ArithmeticOverflow(&'static str),
    /// Internal invariant failure (for example, missing code for an input byte).
    MissingCode(u8),
}

impl fmt::Display for CompressionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InputTooLarge { size, max } => {
                write!(
                    f,
                    "Input size ({size} bytes) exceeds the maximum supported limit ({max} bytes)."
                )
            }
            Self::ArithmeticOverflow(context) => {
                write!(f, "Integer overflow while {context}.")
            }
            Self::MissingCode(byte) => {
                write!(f, "Missing Huffman code for byte value 0x{byte:02X}.")
            }
        }
    }
}

impl Error for CompressionError {}

/// Output produced by [`compress`], containing both metadata and packed bits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompressedData {
    /// Fixed 256-entry frequency table indexed by byte value (0..=255).
    pub frequencies: [u64; 256],
    /// Uncompressed input size in bytes.
    pub original_size: u64,
    /// Number of valid encoded bits stored MSB-first in `payload`.
    pub valid_bits: u64,
    /// Packed Huffman-encoded bytes (unused trailing bits are zero).
    pub payload: Vec<u8>,
}

/// Internal Huffman node shared with `decompression` via `pub(crate)`.
///
/// Nodes are ordered deterministically by `(frequency, min_byte)` so that the
/// encoder and decoder always construct identical trees from the same table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HuffmanNode {
    pub(crate) frequency: u64,
    pub(crate) min_byte: u8,
    pub(crate) kind: NodeKind,
}

/// Variant indicating whether a tree node is a leaf symbol or an internal branch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum NodeKind {
    Leaf(u8),
    Internal {
        left: Box<HuffmanNode>,
        right: Box<HuffmanNode>,
    },
}

impl Ord for HuffmanNode {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.frequency, self.min_byte).cmp(&(other.frequency, other.min_byte))
    }
}

impl PartialOrd for HuffmanNode {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Counts occurrences of every byte in `input` using a `HashMap<u8, u64>`.
pub fn count_frequencies(input: &[u8]) -> Result<HashMap<u8, u64>, CompressionError> {
    let mut map: HashMap<u8, u64> = HashMap::new();
    for &byte in input {
        let entry = map.entry(byte).or_insert(0);
        *entry = entry
            .checked_add(1)
            .ok_or(CompressionError::ArithmeticOverflow("counting bytes"))?;
    }
    Ok(map)
}

/// Converts a `HashMap<u8, u64>` frequency map into a fixed 256-entry array.
pub fn frequency_map_to_table(map: &HashMap<u8, u64>) -> [u64; 256] {
    let mut table = [0u64; 256];
    for (&byte, &count) in map {
        table[usize::from(byte)] = count;
    }
    table
}

/// Builds a deterministic Huffman tree from a 256-entry frequency table.
///
/// Returns `Ok(None)` when all frequencies are zero (empty input).
/// Reused by `decompression.rs` to guarantee encoder/decoder tree parity.
pub(crate) fn build_huffman_tree(
    frequencies: &[u64; 256],
) -> Result<Option<HuffmanNode>, CompressionError> {
    let mut heap: BinaryHeap<Reverse<HuffmanNode>> = BinaryHeap::new();

    for (byte_index, &frequency) in frequencies.iter().enumerate() {
        if frequency > 0 {
            let byte = u8::try_from(byte_index)
                .map_err(|_| CompressionError::ArithmeticOverflow("converting byte index"))?;
            heap.push(Reverse(HuffmanNode {
                frequency,
                min_byte: byte,
                kind: NodeKind::Leaf(byte),
            }));
        }
    }

    if heap.is_empty() {
        return Ok(None);
    }

    while heap.len() > 1 {
        let Some(Reverse(left)) = heap.pop() else {
            break;
        };
        let Some(Reverse(right)) = heap.pop() else {
            return Ok(Some(left));
        };

        let combined_frequency = left
            .frequency
            .checked_add(right.frequency)
            .ok_or(CompressionError::ArithmeticOverflow("combining node frequencies"))?;
        let combined_min = left.min_byte.min(right.min_byte);

        heap.push(Reverse(HuffmanNode {
            frequency: combined_frequency,
            min_byte: combined_min,
            kind: NodeKind::Internal {
                left: Box::new(left),
                right: Box::new(right),
            },
        }));
    }

    Ok(heap.pop().map(|Reverse(node)| node))
}

/// Generates prefix-free binary codes for every leaf symbol in `root`.
///
/// Left edge = `false` (0), right edge = `true` (1).
/// Single-symbol trees assign the single symbol the 1-bit code `[false]` (0).
pub(crate) fn generate_codes(root: &HuffmanNode) -> HashMap<u8, Vec<bool>> {
    let mut codes = HashMap::new();
    match &root.kind {
        NodeKind::Leaf(byte) => {
            // Single-symbol convention: encode the sole symbol as bit 0.
            codes.insert(*byte, vec![false]);
        }
        NodeKind::Internal { .. } => {
            let mut current_path = Vec::new();
            collect_codes(root, &mut current_path, &mut codes);
        }
    }
    codes
}

fn collect_codes(node: &HuffmanNode, path: &mut Vec<bool>, codes: &mut HashMap<u8, Vec<bool>>) {
    match &node.kind {
        NodeKind::Leaf(byte) => {
            codes.insert(*byte, path.clone());
        }
        NodeKind::Internal { left, right } => {
            path.push(false);
            collect_codes(left, path, codes);
            path.pop();

            path.push(true);
            collect_codes(right, path, codes);
            path.pop();
        }
    }
}

/// Encodes `input` bytes using MSB-first bit packing according to `codes`.
///
/// Returns `(packed_payload, valid_bit_count)`.
fn pack_bits(input: &[u8], codes: &HashMap<u8, Vec<bool>>) -> Result<(Vec<u8>, u64), CompressionError> {
    let mut payload: Vec<u8> = Vec::new();
    let mut current_byte: u8 = 0;
    let mut bits_in_current: u8 = 0;
    let mut valid_bits: u64 = 0;

    for &byte in input {
        let code = codes
            .get(&byte)
            .ok_or(CompressionError::MissingCode(byte))?;
        for &bit in code {
            if bit {
                let shift = 7 - bits_in_current;
                current_byte |= 1u8 << shift;
            }
            bits_in_current += 1;
            valid_bits = valid_bits
                .checked_add(1)
                .ok_or(CompressionError::ArithmeticOverflow("counting encoded bits"))?;

            if bits_in_current == 8 {
                payload.push(current_byte);
                current_byte = 0;
                bits_in_current = 0;
            }
        }
    }

    // Trailing unused bits in the final byte are already zero.
    if bits_in_current > 0 {
        payload.push(current_byte);
    }

    Ok((payload, valid_bits))
}

/// Compresses arbitrary binary data using deterministic Huffman coding.
pub fn compress(input: &[u8]) -> Result<CompressedData, CompressionError> {
    let original_size = u64::try_from(input.len())
        .map_err(|_| CompressionError::ArithmeticOverflow("converting input length"))?;

    if original_size > MAX_FILE_SIZE {
        return Err(CompressionError::InputTooLarge {
            size: original_size,
            max: MAX_FILE_SIZE,
        });
    }

    if input.is_empty() {
        return Ok(CompressedData {
            frequencies: [0u64; 256],
            original_size: 0,
            valid_bits: 0,
            payload: Vec::new(),
        });
    }

    let freq_map = count_frequencies(input)?;
    let frequencies = frequency_map_to_table(&freq_map);
    let tree = build_huffman_tree(&frequencies)?;

    let Some(root) = tree else {
        return Ok(CompressedData {
            frequencies,
            original_size,
            valid_bits: 0,
            payload: Vec::new(),
        });
    };

    let codes = generate_codes(&root);
    let (payload, valid_bits) = pack_bits(input, &codes)?;

    Ok(CompressedData {
        frequencies,
        original_size,
        valid_bits,
        payload,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn unpack_msb_bits(payload: &[u8], valid_bits: u64) -> Vec<bool> {
        let mut bits = Vec::with_capacity(valid_bits as usize);
        for i in 0..valid_bits {
            let byte_index = (i / 8) as usize;
            let bit_offset = 7 - (i % 8);
            bits.push(((payload[byte_index] >> bit_offset) & 1) == 1);
        }
        bits
    }

    #[test]
    fn empty_input() {
        let compressed = compress(&[]).unwrap();
        assert_eq!(compressed.original_size, 0);
        assert_eq!(compressed.valid_bits, 0);
        assert!(compressed.payload.is_empty());
        assert!(compressed.frequencies.iter().all(|&c| c == 0));
    }

    #[test]
    fn single_byte_input() {
        let compressed = compress(b"A").unwrap();
        assert_eq!(compressed.original_size, 1);
        assert_eq!(compressed.valid_bits, 1);
        assert_eq!(compressed.payload, vec![0b0000_0000]);
        assert_eq!(compressed.frequencies[usize::from(b'A')], 1);
    }

    #[test]
    fn repeated_identical_bytes() {
        let data = vec![0x5Au8; 10];
        let compressed = compress(&data).unwrap();
        assert_eq!(compressed.original_size, 10);
        assert_eq!(compressed.valid_bits, 10);
        assert_eq!(compressed.payload, vec![0x00, 0x00]);
        assert_eq!(compressed.frequencies[0x5A], 10);
    }

    #[test]
    fn two_symbols_equal_frequency() {
        let data = b"ABAB";
        let compressed = compress(data).unwrap();
        assert_eq!(compressed.original_size, 4);
        assert_eq!(compressed.valid_bits, 4);
        // Tie-break: 'A' (65) < 'B' (66), so A=0, B=1 -> 0101_0000
        assert_eq!(compressed.payload, vec![0b0101_0000]);
    }

    #[test]
    fn multiple_symbols_equal_frequency() {
        let data = b"ABCD";
        let compressed = compress(data).unwrap();
        assert_eq!(compressed.original_size, 4);
        assert_eq!(compressed.valid_bits, 8);
        assert_eq!(compressed.payload.len(), 1);
    }

    #[test]
    fn ordinary_english_text() {
        let data = b"hello world from huffman coding in rust";
        let compressed = compress(data).unwrap();
        assert_eq!(compressed.original_size, data.len() as u64);
        assert!(compressed.valid_bits > 0);
        assert!(compressed.payload.len() < data.len());
    }

    #[test]
    fn arbitrary_binary_bytes() {
        let data: Vec<u8> = vec![0x00, 0xFF, 0x80, 0x7F, 0x00, 0x01, 0xFE, 0xFF, 0x00];
        let compressed = compress(&data).unwrap();
        assert_eq!(compressed.original_size, 9);
        assert_eq!(compressed.frequencies[0x00], 3);
        assert_eq!(compressed.frequencies[0xFF], 2);
    }

    #[test]
    fn all_256_byte_values() {
        let data: Vec<u8> = (0u8..=255).collect();
        let compressed = compress(&data).unwrap();
        assert_eq!(compressed.original_size, 256);
        assert!(compressed.frequencies.iter().all(|&c| c == 1));
        assert_eq!(compressed.valid_bits, 256 * 8);
        assert_eq!(compressed.payload.len(), 256);
    }

    #[test]
    fn deterministic_repeated_compression() {
        let data = b"determinism check: the quick brown fox jumps over the lazy dog";
        let first = compress(data).unwrap();
        let second = compress(data).unwrap();
        assert_eq!(first, second);
    }

    #[test]
    fn correct_bit_packing_and_zero_padding() {
        let data = b"AB";
        let compressed = compress(data).unwrap();
        // A=0, B=1 -> 01 followed by six zero padding bits
        assert_eq!(compressed.valid_bits, 2);
        assert_eq!(compressed.payload, vec![0b0100_0000]);
        let bits = unpack_msb_bits(&compressed.payload, compressed.valid_bits);
        assert_eq!(bits, vec![false, true]);
    }

    #[test]
    fn correct_frequency_calculation() {
        let data = b"banana";
        let map = count_frequencies(data).unwrap();
        let table = frequency_map_to_table(&map);
        assert_eq!(table[usize::from(b'b')], 1);
        assert_eq!(table[usize::from(b'a')], 3);
        assert_eq!(table[usize::from(b'n')], 2);
        let sum: u64 = table.iter().sum();
        assert_eq!(sum, data.len() as u64);
    }

    #[test]
    fn correct_valid_bit_count() {
        let data = b"aaabbc";
        let compressed = compress(data).unwrap();
        // Frequencies: c=1, b=2, a=3. Tree: a=0 (1 bit), c=10 (2 bits), b=11 (2 bits).
        // Total bits = 3*1 + 2*2 + 1*2 = 9 bits.
        assert_eq!(compressed.valid_bits, 9);
        assert_eq!(compressed.payload.len(), 2);
    }

    #[test]
    fn prefix_free_huffman_codes() {
        let data = b"this is an example for huffman encoding prefix free verification";
        let map = count_frequencies(data).unwrap();
        let table = frequency_map_to_table(&map);
        let tree = build_huffman_tree(&table).unwrap().unwrap();
        let codes = generate_codes(&tree);

        let all_codes: Vec<&Vec<bool>> = codes.values().collect();
        let unique_count: HashSet<&Vec<bool>> = all_codes.iter().copied().collect();
        assert_eq!(all_codes.len(), unique_count.len());

        for (i, a) in all_codes.iter().enumerate() {
            for (j, b) in all_codes.iter().enumerate() {
                if i != j {
                    assert!(!b.starts_with(a), "Code {a:?} is a prefix of {b:?}");
                }
            }
        }
    }

    #[test]
    fn very_small_file() {
        let data = [0u8, 255u8];
        let compressed = compress(&data).unwrap();
        assert_eq!(compressed.original_size, 2);
        assert_eq!(compressed.valid_bits, 2);
        assert_eq!(compressed.payload, vec![0b0100_0000]);
    }

    #[test]
    fn large_repeated_data() {
        let data = vec![b'x'; 50_000];
        let compressed = compress(&data).unwrap();
        assert_eq!(compressed.original_size, 50_000);
        assert_eq!(compressed.valid_bits, 50_000);
        assert_eq!(compressed.payload.len(), 6_250);
        assert!(compressed.payload.iter().all(|&b| b == 0));
    }
}
