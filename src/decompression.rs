//! Member 2: Huffman decompression engine.
//!
//! Reconstructs the deterministic Huffman tree using the shared
//! `compression::build_huffman_tree` helper and decodes MSB-first packed bits
//! while strictly validating metadata, padding bits, symbol counts, and
//! frequency totals.

use std::error::Error;
use std::fmt;

use crate::compression::{build_huffman_tree, CompressionError, NodeKind, MAX_FILE_SIZE};

/// Validated metadata extracted from a `.rz` archive header.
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
    DecodedFrequencyMismatch { byte: u8, actual: u64, expected: u64 },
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

impl Error for DecompressionError {}

impl From<CompressionError> for DecompressionError {
    fn from(err: CompressionError) -> Self {
        Self::TreeError(err)
    }
}

/// Computes the exact number of payload bytes required to hold `valid_bits`.
pub fn required_payload_bytes(valid_bits: u64) -> Result<usize, DecompressionError> {
    if valid_bits == 0 {
        return Ok(0);
    }
    let byte_count = valid_bits
        .checked_sub(1)
        .map(|v| (v / 8) + 1)
        .ok_or(DecompressionError::ArithmeticOverflow("calculating payload bytes"))?;
    usize::try_from(byte_count)
        .map_err(|_| DecompressionError::ArithmeticOverflow("converting payload byte count"))
}

/// Validates archive metadata and payload length/padding rules before decoding.
pub fn validate_metadata_and_payload(
    metadata: &ArchiveMetadata,
    payload: &[u8],
) -> Result<(), DecompressionError> {
    if metadata.original_size > MAX_FILE_SIZE {
        return Err(DecompressionError::OutputTooLarge {
            size: metadata.original_size,
            max: MAX_FILE_SIZE,
        });
    }

    let mut freq_sum: u64 = 0;
    let mut unique_symbols: usize = 0;
    for &count in &metadata.frequencies {
        if count > 0 {
            unique_symbols += 1;
            freq_sum = freq_sum
                .checked_add(count)
                .ok_or(DecompressionError::ArithmeticOverflow("summing frequencies"))?;
        }
    }

    if freq_sum != metadata.original_size {
        return Err(DecompressionError::FrequencySumMismatch {
            sum: freq_sum,
            expected: metadata.original_size,
        });
    }

    if metadata.original_size == 0 {
        if metadata.valid_bits != 0 {
            return Err(DecompressionError::InvalidBitCount(
                "empty archive must have 0 valid bits.".to_string(),
            ));
        }
        if !payload.is_empty() {
            return Err(DecompressionError::PayloadSizeMismatch {
                actual: payload.len(),
                expected: 0,
            });
        }
        return Ok(());
    }

    if unique_symbols == 1 {
        if metadata.valid_bits != metadata.original_size {
            return Err(DecompressionError::InvalidBitCount(
                "single-symbol archive must have valid_bits equal to original_size.".to_string(),
            ));
        }
    } else {
        if metadata.valid_bits < metadata.original_size {
            return Err(DecompressionError::InvalidBitCount(
                "valid_bits cannot be smaller than original_size.".to_string(),
            ));
        }
        // A Huffman tree over 256 symbols has maximum code depth 255.
        let max_possible_bits = metadata
            .original_size
            .checked_mul(255)
            .ok_or(DecompressionError::ArithmeticOverflow("checking max bit count"))?;
        if metadata.valid_bits > max_possible_bits {
            return Err(DecompressionError::InvalidBitCount(
                "valid_bits exceeds maximum possible Huffman encoding length.".to_string(),
            ));
        }
    }

    let expected_payload_len = required_payload_bytes(metadata.valid_bits)?;
    if payload.len() != expected_payload_len {
        return Err(DecompressionError::PayloadSizeMismatch {
            actual: payload.len(),
            expected: expected_payload_len,
        });
    }

    // Verify that all unused trailing padding bits in the final byte are zero.
    let remainder = metadata.valid_bits % 8;
    if remainder != 0 {
        if let Some(&last_byte) = payload.last() {
            let padding_bits = 8 - remainder;
            let mask = (1u8 << padding_bits) - 1;
            if (last_byte & mask) != 0 {
                return Err(DecompressionError::NonZeroPaddingBits);
            }
        }
    }

    Ok(())
}

/// Decompresses a validated `.rz` payload back into the original raw bytes.
pub fn decompress(
    metadata: &ArchiveMetadata,
    payload: &[u8],
) -> Result<Vec<u8>, DecompressionError> {
    validate_metadata_and_payload(metadata, payload)?;

    if metadata.original_size == 0 {
        return Ok(Vec::new());
    }

    let root = build_huffman_tree(&metadata.frequencies)?.ok_or_else(|| {
        DecompressionError::InvalidBitCount("non-empty archive produced empty tree.".to_string())
    })?;

    let expected_len = usize::try_from(metadata.original_size)
        .map_err(|_| DecompressionError::ArithmeticOverflow("converting output size"))?;
    let mut output = Vec::with_capacity(expected_len);

    match &root.kind {
        NodeKind::Leaf(symbol) => {
            // Single-symbol convention: every valid encoded bit must be zero.
            if payload.iter().any(|&b| b != 0) {
                return Err(DecompressionError::MalformedSingleSymbolPayload);
            }
            output.resize(expected_len, *symbol);
            return Ok(output);
        }
        NodeKind::Internal { .. } => {
            let mut decoded_frequencies = [0u64; 256];
            let mut current = &root;
            let mut bits_read: u64 = 0;

            for &byte in payload {
                for bit_pos in (0..8).rev() {
                    if bits_read == metadata.valid_bits {
                        break;
                    }
                    let bit = ((byte >> bit_pos) & 1) == 1;
                    bits_read += 1;

                    current = match &current.kind {
                        NodeKind::Internal { left, right } => {
                            if bit {
                                right.as_ref()
                            } else {
                                left.as_ref()
                            }
                        }
                        NodeKind::Leaf(_) => {
                            return Err(DecompressionError::IncompleteHuffmanCode);
                        }
                    };

                    if let NodeKind::Leaf(symbol) = &current.kind {
                        if output.len() == expected_len {
                            return Err(DecompressionError::TrailingEncodedBits);
                        }
                        output.push(*symbol);
                        let idx = usize::from(*symbol);
                        decoded_frequencies[idx] = decoded_frequencies[idx]
                            .checked_add(1)
                            .ok_or(DecompressionError::ArithmeticOverflow(
                                "counting decoded symbols",
                            ))?;
                        current = &root;
                    }
                }
            }

            if !std::ptr::eq(current, &root) {
                return Err(DecompressionError::IncompleteHuffmanCode);
            }

            let actual_size = u64::try_from(output.len())
                .map_err(|_| DecompressionError::ArithmeticOverflow("converting decoded size"))?;
            if actual_size != metadata.original_size {
                return Err(DecompressionError::OutputSizeMismatch {
                    actual: actual_size,
                    expected: metadata.original_size,
                });
            }

            for (idx, (&actual, &expected)) in decoded_frequencies
                .iter()
                .zip(metadata.frequencies.iter())
                .enumerate()
            {
                if actual != expected {
                    let byte = u8::try_from(idx).map_err(|_| {
                        DecompressionError::ArithmeticOverflow("converting symbol index")
                    })?;
                    return Err(DecompressionError::DecodedFrequencyMismatch {
                        byte,
                        actual,
                        expected,
                    });
                }
            }
        }
    }

    Ok(output)
}
