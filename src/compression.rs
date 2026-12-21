//! Member 1: Huffman compression engine.
//!
//! Responsibilities:
//! - Count byte frequencies using `HashMap<u8, u64>`.
//! - Convert counts into a fixed `[u64; 256]` table for `.rz` serialization.
//! - Build a deterministic Huffman tree using a min-heap (`BinaryHeap` + `Reverse`).
//! - Recursively generate variable-length prefix-free codes (`Vec<bool>`).
//! - Encode input bytes and pack bits MSB-first into a `Vec<u8>` payload.

use std::cmp::Reverse;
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
    /// Checked arithmetic overflow while counting bytes or building the tree.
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
/// Field order matters for derived ordering. Active subtrees have disjoint
/// leaves, so (frequency, min_byte) always breaks ties in the heap. Comparing
/// kind last keeps ordering consistent with equality across separate trees.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct HuffmanNode {
    pub(crate) frequency: u64,
    pub(crate) min_byte: u8,
    pub(crate) kind: NodeKind,
}

/// Variant indicating whether a tree node is a leaf symbol or an internal branch.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum NodeKind {
    Leaf(u8),
    Internal {
        left: Box<HuffmanNode>,
        right: Box<HuffmanNode>,
    },
}

/// Counts occurrences of every byte in `input` using a `HashMap<u8, u64>`.
pub fn count_frequencies(input: &[u8]) -> Result<HashMap<u8, u64>, CompressionError> {
    let mut map: HashMap<u8, u64> = HashMap::with_capacity(input.len().min(256));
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

    while let Some(Reverse(left)) = heap.pop() {
        // The final node is the root. Otherwise merge the two lightest trees.
        let Some(Reverse(right)) = heap.pop() else {
            return Ok(Some(left));
        };

        let combined_frequency = left.frequency.checked_add(right.frequency).ok_or(
            CompressionError::ArithmeticOverflow("combining node frequencies"),
        )?;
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

    Ok(None)
}

/// Index directly by byte during encoding. Absent bytes have an empty code.
type CodeTable = [Vec<bool>; 256];

/// Generates prefix-free binary codes for every leaf symbol in `root`.
///
/// Left edge = `false` (0), right edge = `true` (1).
/// Single-symbol trees assign the single symbol the 1-bit code `[false]` (0).
fn generate_codes(root: &HuffmanNode) -> CodeTable {
    let mut codes = std::array::from_fn(|_| Vec::new());
    collect_codes(root, &mut Vec::new(), &mut codes);
    codes
}

fn collect_codes(node: &HuffmanNode, path: &mut Vec<bool>, codes: &mut CodeTable) {
    match &node.kind {
        NodeKind::Leaf(byte) => {
            codes[usize::from(*byte)] = if path.is_empty() {
                vec![false]
            } else {
                path.clone()
            };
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
fn pack_bits(
    input: &[u8],
    frequencies: &[u64; 256],
    codes: &CodeTable,
) -> Result<(Vec<u8>, u64), CompressionError> {
    // Each occurrence contributes the length of its code. Compute the exact
    // allocation once, before walking the input, even for non-byte-aligned data.
    let mut valid_bits = 0u64;
    for (index, &count) in frequencies.iter().enumerate() {
        if count == 0 {
            continue;
        }
        let length = codes[index].len() as u64;
        if length == 0 {
            return Err(CompressionError::MissingCode(index as u8));
        }
        // At most MAX_FILE_SIZE input bytes and 255 bits per code.
        valid_bits += count * length;
    }
    let mut payload = Vec::with_capacity(valid_bits.div_ceil(8) as usize);
    let mut current_byte: u8 = 0;
    let mut bits_in_current: u8 = 0;

    for &byte in input {
        for &bit in &codes[usize::from(byte)] {
            current_byte |= u8::from(bit) << (7 - bits_in_current);
            bits_in_current += 1;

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

    let frequencies = frequency_map_to_table(&count_frequencies(input)?);
    let (payload, valid_bits) = match build_huffman_tree(&frequencies)? {
        None => (Vec::new(), 0),
        // A single symbol always uses one zero bit. Skip the second input scan.
        Some(root) if matches!(root.kind, NodeKind::Leaf(_)) => {
            (vec![0; input.len().div_ceil(8)], original_size)
        }
        Some(root) => pack_bits(input, &frequencies, &generate_codes(&root))?,
    };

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
        // A=00, B=01, C=10, D=11. This also fixes the ordering of tied branches.
        assert_eq!(compressed.payload, [0b0001_1011]);
    }

    #[test]
    fn tree_ordering_agrees_with_equality_across_different_trees() {
        // Both roots have frequency 2 and minimum byte 'A', but only one is a leaf.
        let root = |input: &[u8]| {
            let table = frequency_map_to_table(&count_frequencies(input).unwrap());
            build_huffman_tree(&table).unwrap().unwrap()
        };
        let leaf = root(b"AA");
        let branch = root(b"AB");
        assert_ne!(leaf, branch);
        assert_ne!(leaf.cmp(&branch), std::cmp::Ordering::Equal);
        assert_eq!(branch.cmp(&branch.clone()), std::cmp::Ordering::Equal);
    }

    #[test]
    fn tree_rejects_overflow_when_merging_frequencies() {
        let mut table = [0; 256];
        table[0] = u64::MAX;
        table[255] = 1;
        assert!(matches!(
            build_huffman_tree(&table),
            Err(CompressionError::ArithmeticOverflow(_))
        ));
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
        assert_eq!(compressed.payload, data);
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
        // The last symbol starts in one byte and finishes in the next.
        assert_eq!(compressed.payload, [0x1f, 0x00]);
    }

    #[test]
    fn packs_codes_longer_than_one_byte_without_losing_bits() {
        // Fibonacci frequencies produce a skewed tree with 11-bit codes.
        let counts = [1, 1, 2, 3, 5, 8, 13, 21, 34, 55, 89, 144];
        let mut input = Vec::new();
        for (byte, count) in counts.into_iter().enumerate() {
            input.extend(std::iter::repeat_n(byte as u8, count));
        }
        let compressed = compress(&input).unwrap();
        let root = build_huffman_tree(&compressed.frequencies)
            .unwrap()
            .unwrap();
        let codes = generate_codes(&root);
        assert_eq!(codes[0].len(), 11);
        let expected: Vec<bool> = input
            .iter()
            .flat_map(|&byte| codes[usize::from(byte)].iter().copied())
            .collect();
        assert_eq!(
            unpack_msb_bits(&compressed.payload, compressed.valid_bits),
            expected
        );
    }

    #[test]
    fn prefix_free_huffman_codes() {
        let data = b"this is an example for huffman encoding prefix free verification";
        let map = count_frequencies(data).unwrap();
        let table = frequency_map_to_table(&map);
        let tree = build_huffman_tree(&table).unwrap().unwrap();
        let codes = generate_codes(&tree);

        let all_codes: Vec<_> = codes.iter().filter(|code| !code.is_empty()).collect();
        assert_eq!(all_codes.len(), map.len());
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
