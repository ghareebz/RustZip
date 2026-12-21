//! Member 2: Huffman decompression engine.
//!
//! Reconstructs the deterministic Huffman tree using the shared
//! `compression::build_huffman_tree` helper and decodes MSB-first packed bits
//! while strictly validating metadata, padding bits, symbol counts, and
//! frequency totals.

use std::error::Error;
use std::fmt;

use crate::compression::{
    build_huffman_tree, CompressionError, HuffmanNode, NodeKind, MAX_FILE_SIZE,
};

/// Fields stored in a `.rz` header. Validate them before trusting sizes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchiveMetadata {
    pub original_size: u64,
    pub frequencies: [u64; 256],
    pub valid_bits: u64,
}

/// Errors produced while validating or decoding a compressed payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecompressionError {
    /// Declared uncompressed size exceeds [`MAX_FILE_SIZE`].
    OutputTooLarge { size: u64, max: u64 },
    /// Checked arithmetic overflow while validating archive fields.
    ArithmeticOverflow(&'static str),
    /// Sum of frequency table entries does not match declared `original_size`.
    FrequencySumMismatch { sum: u64, expected: u64 },
    /// Valid bit count is impossible for the declared metadata.
    InvalidBitCount(String),
    /// Payload length does not match the exact number of bytes required for `valid_bits`.
    PayloadSizeMismatch { actual: usize, expected: usize },
    /// Unused padding bits in the final payload byte are not zero.
    NonZeroPaddingBits,
    /// Single-symbol archive contains a nonzero bit in the valid payload region.
    MalformedSingleSymbolPayload,
    /// Bitstream ended mid-symbol before reaching a leaf node.
    IncompleteHuffmanCode,
    /// Decoded output stopped with unconsumed valid bits remaining.
    TrailingEncodedBits,
    /// Decoded byte count does not match declared `original_size`.
    OutputSizeMismatch { actual: u64, expected: u64 },
    /// Decoded byte frequency distribution does not match header frequencies.
    DecodedFrequencyMismatch {
        byte: u8,
        actual: u64,
        expected: u64,
    },
    /// Error from shared Huffman tree construction.
    TreeError(CompressionError),
}

impl fmt::Display for DecompressionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::OutputTooLarge { size, max } => write!(
                f,
                "Declared output size ({size} bytes) exceeds the maximum supported limit ({max} bytes)."
            ),
            Self::ArithmeticOverflow(context) => {
                write!(f, "Integer overflow while {context}.")
            }
            Self::FrequencySumMismatch { sum, expected } => write!(
                f,
                "Inconsistent frequency table: sum is {sum}, expected {expected}."
            ),
            Self::InvalidBitCount(msg) => write!(f, "Invalid encoded-bit count: {msg}"),
            Self::PayloadSizeMismatch { actual, expected } => write!(
                f,
                "Payload size mismatch: got {actual} bytes, expected {expected} bytes."
            ),
            Self::NonZeroPaddingBits => {
                write!(f, "Corrupted archive: unused padding bits must be zero.")
            }
            Self::MalformedSingleSymbolPayload => {
                write!(
                    f,
                    "Corrupted single-symbol payload: all valid encoded bits must be zero."
                )
            }
            Self::IncompleteHuffmanCode => {
                write!(f, "Corrupted payload: incomplete Huffman code at end of stream.")
            }
            Self::TrailingEncodedBits => {
                write!(f, "Corrupted payload: unexpected extra encoded bits remain.")
            }
            Self::OutputSizeMismatch { actual, expected } => write!(
                f,
                "Decoded size mismatch: produced {actual} bytes, expected {expected} bytes."
            ),
            Self::DecodedFrequencyMismatch {
                byte,
                actual,
                expected,
            } => write!(
                f,
                "Decoded frequency mismatch for byte 0x{byte:02X}: got {actual}, expected {expected}."
            ),
            Self::TreeError(err) => write!(f, "Failed to reconstruct Huffman tree: {err}"),
        }
    }
}

impl Error for DecompressionError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::TreeError(err) => Some(err),
            _ => None,
        }
    }
}

impl From<CompressionError> for DecompressionError {
    fn from(err: CompressionError) -> Self {
        Self::TreeError(err)
    }
}

/// Computes ceil(valid_bits / 8) without overflowing for u64::MAX.
pub fn required_payload_bytes(valid_bits: u64) -> Result<usize, DecompressionError> {
    usize::try_from(valid_bits.div_ceil(8))
        .map_err(|_| DecompressionError::ArithmeticOverflow("converting payload byte count"))
}

// Each occurrence of a byte contributes its leaf depth in bits. The encoder
// uses one zero bit per byte when the root itself is the only leaf.
// After the size check, even MAX_FILE_SIZE * 255 (maximum depth) fits in u64.
fn encoded_bits(node: &HuffmanNode, depth: u64) -> u64 {
    match &node.kind {
        NodeKind::Leaf(_) => node.frequency * depth.max(1),
        NodeKind::Internal { left, right } => {
            encoded_bits(left, depth + 1) + encoded_bits(right, depth + 1)
        }
    }
}

impl ArchiveMetadata {
    /// Check the header before reading the payload. Reuse the same tree for decoding.
    pub(crate) fn validated_tree(&self) -> Result<Option<HuffmanNode>, DecompressionError> {
        if self.original_size > MAX_FILE_SIZE {
            return Err(DecompressionError::OutputTooLarge {
                size: self.original_size,
                max: MAX_FILE_SIZE,
            });
        }

        let sum = self.frequencies.iter().try_fold(0u64, |sum, &count| {
            sum.checked_add(count)
                .ok_or(DecompressionError::ArithmeticOverflow(
                    "summing frequencies",
                ))
        })?;
        if sum != self.original_size {
            return Err(DecompressionError::FrequencySumMismatch {
                sum,
                expected: self.original_size,
            });
        }

        let root = build_huffman_tree(&self.frequencies)?;
        let expected = root.as_ref().map_or(0, |node| encoded_bits(node, 0));
        if self.valid_bits != expected {
            return Err(DecompressionError::InvalidBitCount(format!(
                "the Huffman tree requires {expected} bits, found {}.",
                self.valid_bits
            )));
        }
        Ok(root)
    }

    fn check_length(&self, actual: usize) -> Result<(), DecompressionError> {
        let expected = required_payload_bytes(self.valid_bits)?;
        if actual != expected {
            return Err(DecompressionError::PayloadSizeMismatch { actual, expected });
        }
        Ok(())
    }
}

fn check_padding(byte: u8, valid_bits: u64) -> Result<(), DecompressionError> {
    let remainder = valid_bits % 8;
    if remainder != 0 && byte & ((1 << (8 - remainder)) - 1) != 0 {
        return Err(DecompressionError::NonZeroPaddingBits);
    }
    Ok(())
}

/// Check the archive structure without decoding all of its symbols.
pub fn validate_metadata_and_payload(
    metadata: &ArchiveMetadata,
    payload: &[u8],
) -> Result<(), DecompressionError> {
    metadata.validated_tree()?;
    metadata.check_length(payload.len())?;
    if let Some(&last) = payload.last() {
        check_padding(last, metadata.valid_bits)?;
    }
    Ok(())
}

/// A code can span two reads. Keep the unfinished branch between chunks,
/// while allowing the caller to flush the decoded bytes after each read.
pub(crate) struct Decoder<'a> {
    metadata: &'a ArchiveMetadata,
    root: Option<&'a HuffmanNode>,
    branch: Option<&'a HuffmanNode>,
    bytes_read: usize,
    decoded_size: u64,
    counts: [u64; 256],
}

impl<'a> Decoder<'a> {
    pub(crate) fn new(metadata: &'a ArchiveMetadata, root: Option<&'a HuffmanNode>) -> Self {
        Self {
            metadata,
            root,
            branch: None,
            bytes_read: 0,
            decoded_size: 0,
            counts: [0; 256],
        }
    }

    /// Append the symbols decoded from this chunk to the caller's buffer.
    pub(crate) fn decode_chunk(
        &mut self,
        payload: &[u8],
        output: &mut Vec<u8>,
    ) -> Result<(), DecompressionError> {
        let expected = required_payload_bytes(self.metadata.valid_bits)?;
        let end = self.bytes_read + payload.len();
        if end > expected {
            return Err(DecompressionError::PayloadSizeMismatch {
                actual: end,
                expected,
            });
        }
        if end == expected {
            if let Some(&last) = payload.last() {
                check_padding(last, self.metadata.valid_bits)?;
            }
        }

        let Some(root) = self.root else {
            return Ok(()); // Empty archive, so the length check only allows an empty chunk.
        };
        let bits_left = self
            .metadata
            .valid_bits
            .saturating_sub(self.bytes_read as u64 * 8);
        self.bytes_read = end;

        if let NodeKind::Leaf(symbol) = root.kind {
            if payload.iter().any(|&byte| byte != 0) {
                return Err(DecompressionError::MalformedSingleSymbolPayload);
            }
            let count = bits_left.min(payload.len() as u64 * 8);
            output.resize(output.len() + count as usize, symbol);
            self.decoded_size += count;
            self.counts[usize::from(symbol)] += count;
            return Ok(());
        }

        // Read MSB first. A zero takes the left edge, a one takes the right.
        let mut remaining = bits_left;
        for &byte in payload {
            let used = remaining.min(8);
            remaining -= used;
            for shift in (8 - used..8).rev() {
                if self.decoded_size == self.metadata.original_size {
                    return Err(DecompressionError::TrailingEncodedBits);
                }
                let node = self.branch.unwrap_or(root);
                let NodeKind::Internal { left, right } = &node.kind else {
                    return Err(DecompressionError::IncompleteHuffmanCode);
                };
                let next = if byte & (1 << shift) == 0 {
                    left
                } else {
                    right
                };
                match next.kind {
                    NodeKind::Internal { .. } => self.branch = Some(next),
                    NodeKind::Leaf(symbol) => {
                        output.push(symbol);
                        self.counts[usize::from(symbol)] += 1;
                        self.decoded_size += 1;
                        self.branch = None;
                    }
                }
            }
        }
        Ok(())
    }

    /// Only publish the output once the entire stream passes these checks.
    pub(crate) fn finish(self) -> Result<(), DecompressionError> {
        self.metadata.check_length(self.bytes_read)?;
        if self.branch.is_some() {
            return Err(DecompressionError::IncompleteHuffmanCode);
        }
        if self.decoded_size != self.metadata.original_size {
            return Err(DecompressionError::OutputSizeMismatch {
                actual: self.decoded_size,
                expected: self.metadata.original_size,
            });
        }
        for (byte, (&actual, &expected)) in self
            .counts
            .iter()
            .zip(&self.metadata.frequencies)
            .enumerate()
        {
            if actual != expected {
                return Err(DecompressionError::DecodedFrequencyMismatch {
                    byte: byte as u8,
                    actual,
                    expected,
                });
            }
        }
        Ok(())
    }
}

/// Decode an in-memory payload using the same rules as file decompression.
pub fn decompress(
    metadata: &ArchiveMetadata,
    payload: &[u8],
) -> Result<Vec<u8>, DecompressionError> {
    let tree = metadata.validated_tree()?;
    metadata.check_length(payload.len())?;
    let mut decoder = Decoder::new(metadata, tree.as_ref());
    let mut output = Vec::with_capacity(metadata.original_size as usize);
    decoder.decode_chunk(payload, &mut output)?;
    decoder.finish()?;
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Independent of the encoder: a = 0, c = 10, b = 11.
    // "aaabbc" uses 00011111 0, then seven padding bits.
    fn example() -> ArchiveMetadata {
        let mut frequencies = [0; 256];
        frequencies[b'a' as usize] = 3;
        frequencies[b'b' as usize] = 2;
        frequencies[b'c' as usize] = 1;
        ArchiveMetadata {
            original_size: 6,
            frequencies,
            valid_bits: 9,
        }
    }

    #[test]
    fn decodes_a_code_split_across_two_reads() {
        let metadata = example();
        let tree = metadata.validated_tree().unwrap();
        let mut decoder = Decoder::new(&metadata, tree.as_ref());
        let mut buffer = Vec::new();
        decoder.decode_chunk(&[0x1f], &mut buffer).unwrap();
        assert_eq!(buffer, b"aaabb");
        buffer.clear();
        decoder.decode_chunk(&[0], &mut buffer).unwrap();
        assert_eq!(buffer, b"c");
        decoder.finish().unwrap();
    }

    #[test]
    fn rejects_impossible_bit_count_even_with_the_right_byte_length() {
        let mut metadata = example();
        metadata.valid_bits = 10;
        assert!(matches!(
            validate_metadata_and_payload(&metadata, &[0x1f, 0]),
            Err(DecompressionError::InvalidBitCount(_))
        ));
    }

    #[test]
    fn rejects_overflowing_frequencies_and_oversized_output_before_decoding() {
        let mut metadata = example();
        metadata.frequencies[0] = u64::MAX;
        assert!(matches!(
            decompress(&metadata, &[]),
            Err(DecompressionError::ArithmeticOverflow(_))
        ));
        metadata.original_size = MAX_FILE_SIZE + 1;
        assert!(matches!(
            decompress(&metadata, &[]),
            Err(DecompressionError::OutputTooLarge { .. })
        ));
    }

    #[test]
    fn detects_incomplete_codes_and_extra_bits() {
        assert_eq!(
            decompress(&example(), &[0xff, 0x80]),
            Err(DecompressionError::IncompleteHuffmanCode)
        );
        assert_eq!(
            decompress(&example(), &[0, 0]),
            Err(DecompressionError::TrailingEncodedBits)
        );
    }

    #[test]
    fn checks_decoded_size_and_frequencies_independently() {
        assert_eq!(
            decompress(&example(), &[0xff, 0]),
            Err(DecompressionError::OutputSizeMismatch {
                actual: 5,
                expected: 6
            })
        );
        assert_eq!(
            decompress(&example(), &[0x1f, 0x80]),
            Err(DecompressionError::DecodedFrequencyMismatch {
                byte: b'b',
                actual: 3,
                expected: 2
            })
        );
    }

    #[test]
    fn rejects_short_or_extra_chunks_even_after_a_valid_header() {
        let metadata = example();
        let tree = metadata.validated_tree().unwrap();
        let mut decoder = Decoder::new(&metadata, tree.as_ref());
        let mut buffer = Vec::new();
        decoder.decode_chunk(&[0x1f], &mut buffer).unwrap();
        assert_eq!(
            decoder.finish(),
            Err(DecompressionError::PayloadSizeMismatch {
                actual: 1,
                expected: 2
            })
        );

        let mut decoder = Decoder::new(&metadata, tree.as_ref());
        decoder.decode_chunk(&[0x1f, 0], &mut buffer).unwrap();
        assert_eq!(
            decoder.decode_chunk(&[0], &mut buffer),
            Err(DecompressionError::PayloadSizeMismatch {
                actual: 3,
                expected: 2
            })
        );
    }
}
