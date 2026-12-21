//! Member 2: File I/O and `.rz` archive serialization/parsing.
//!
//! Archive format (Version 1, 2069-byte header, little-endian):
//! - Bytes    0..4    : ASCII magic identifier `"RZIP"`
//! - Byte     4       : Format version (`1`)
//! - Bytes    5..13   : Original uncompressed size (`u64`, LE)
//! - Bytes   13..2061 : Frequency table (256 × `u64`, LE)
//! - Bytes 2061..2069 : Valid encoded bit count (`u64`, LE)
//! - Bytes 2069..     : Huffman-encoded binary payload (MSB-first, zero-padded)

use std::error::Error;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use crate::compression::{compress, CompressedData, CompressionError, MAX_FILE_SIZE};
use crate::decompression::{decompress, validate_metadata_and_payload, ArchiveMetadata, DecompressionError};
use crate::statistics::{CompressionStats, OperationKind};

/// 4-byte ASCII magic signature identifying a RustZip archive.
pub const MAGIC: &[u8; 4] = b"RZIP";

/// Supported `.rz` archive format version.
pub const FORMAT_VERSION: u8 = 1;

/// Fixed byte length of the Version 1 archive header (`4 + 1 + 8 + 2048 + 8`).
pub const HEADER_SIZE: usize = 2069;

/// Byte offsets inside the `.rz` Version 1 header.
const VERSION_OFFSET: usize = 4;
const ORIGINAL_SIZE_OFFSET: usize = 5;
const FREQ_TABLE_OFFSET: usize = 13;
const VALID_BITS_OFFSET: usize = 2061;

/// Errors returned by file I/O and archive serialization/validation operations.
#[derive(Debug)]
pub enum FileManagerError {
    /// Source and destination resolve to the same path.
    SameInputAndOutput,
    /// Destination file already exists (RustZip never overwrites silently).
    OutputAlreadyExists(PathBuf),
    /// Archive does not start with the `"RZIP"` magic bytes.
    InvalidMagic,
    /// Archive format version is not supported.
    UnsupportedVersion(u8),
    /// Archive is shorter than the 2069-byte header.
    TruncatedHeader { actual: usize, expected: usize },
    /// Archive payload is shorter or longer than declared by `valid_bits`.
    InvalidArchiveLength { actual: usize, expected: usize },
    /// Input file exceeds [`MAX_FILE_SIZE`].
    InputTooLarge { size: u64, max: u64 },
    /// Compression engine error.
    Compression(CompressionError),
    /// Decompression engine error.
    Decompression(DecompressionError),
    /// Filesystem I/O error with descriptive context.
    Io {
        action: &'static str,
        path: PathBuf,
        source: std::io::Error,
    },
}

impl fmt::Display for FileManagerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SameInputAndOutput => {
                write!(f, "Input and output paths must be different.")
            }
            Self::OutputAlreadyExists(path) => {
                write!(
                    f,
                    "Output file already exists and will not be overwritten: {}",
                    path.display()
                )
            }
            Self::InvalidMagic => {
                write!(f, "Invalid archive: missing 'RZIP' magic header.")
            }
            Self::UnsupportedVersion(version) => {
                write!(
                    f,
                    "Unsupported archive version {version}. Only version {FORMAT_VERSION} is supported."
                )
            }
            Self::TruncatedHeader { actual, expected } => {
                write!(
                    f,
                    "Truncated archive header: found {actual} bytes, expected {expected} bytes."
                )
            }
            Self::InvalidArchiveLength { actual, expected } => {
                write!(
                    f,
                    "Invalid archive size: found {actual} bytes, expected {expected} bytes."
                )
            }
            Self::InputTooLarge { size, max } => {
                write!(
                    f,
                    "File size ({size} bytes) exceeds the maximum supported limit ({max} bytes)."
                )
            }
            Self::Compression(err) => write!(f, "Compression error: {err}"),
            Self::Decompression(err) => write!(f, "Decompression error: {err}"),
            Self::Io {
                action,
                path,
                source,
            } => write!(f, "Failed to {action} '{}': {source}", path.display()),
        }
    }
}

impl Error for FileManagerError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Compression(err) => Some(err),
            Self::Decompression(err) => Some(err),
            Self::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}

impl From<CompressionError> for FileManagerError {
    fn from(err: CompressionError) -> Self {
        Self::Compression(err)
    }
}

impl From<DecompressionError> for FileManagerError {
    fn from(err: DecompressionError) -> Self {
        Self::Decompression(err)
    }
}

/// Summary returned after completing a file compression or decompression.
#[derive(Debug, Clone)]
pub struct OperationSummary {
    pub output_path: PathBuf,
    pub stats: CompressionStats,
}

/// Suggests a default compressed path by appending `.rz` (e.g., `doc.txt` -> `doc.txt.rz`).
pub fn suggest_compressed_path(input_path: &Path) -> PathBuf {
    let mut name = input_path
        .file_name()
        .map(|s| s.to_os_string())
        .unwrap_or_default();
    name.push(".rz");
    match input_path.parent() {
        Some(parent) => parent.join(name),
        None => PathBuf::from(name),
    }
}

/// Suggests a default restored path by stripping a trailing `.rz` extension when present.
pub fn suggest_decompressed_path(input_path: &Path) -> PathBuf {
    if let Some(ext) = input_path.extension() {
        if ext.eq_ignore_ascii_case("rz") {
            let without_ext = input_path.with_extension("");
            if without_ext.file_name().is_some() {
                return without_ext;
            }
        }
    }
    let mut name = input_path
        .file_name()
        .map(|s| s.to_os_string())
        .unwrap_or_default();
    name.push(".restored");
    match input_path.parent() {
        Some(parent) => parent.join(name),
        None => PathBuf::from(name),
    }
}

/// Explicitly serializes a [`CompressedData`] value into the exact `.rz` v1 byte format.
pub fn serialize_archive(data: &CompressedData) -> Vec<u8> {
    let total_size = HEADER_SIZE.saturating_add(data.payload.len());
    let mut buffer = Vec::with_capacity(total_size);

    // Bytes 0..4: magic identifier
    buffer.extend_from_slice(MAGIC);
    // Byte 4: version
    buffer.push(FORMAT_VERSION);
    // Bytes 5..13: original uncompressed file size (u64 LE)
    buffer.extend_from_slice(&data.original_size.to_le_bytes());
    // Bytes 13..2061: 256-entry frequency table (each u64 LE)
    for &freq in &data.frequencies {
        buffer.extend_from_slice(&freq.to_le_bytes());
    }
    // Bytes 2061..2069: number of valid encoded bits (u64 LE)
    buffer.extend_from_slice(&data.valid_bits.to_le_bytes());
    // Bytes 2069..: packed Huffman payload
    buffer.extend_from_slice(&data.payload);

    buffer
}

/// Parses and validates a `.rz` Version 1 archive byte slice.
pub fn parse_archive(bytes: &[u8]) -> Result<(ArchiveMetadata, Vec<u8>), FileManagerError> {
    if bytes.len() < HEADER_SIZE {
        return Err(FileManagerError::TruncatedHeader {
            actual: bytes.len(),
            expected: HEADER_SIZE,
        });
    }

    if &bytes[0..4] != MAGIC {
        return Err(FileManagerError::InvalidMagic);
    }

    let version = bytes[VERSION_OFFSET];
    if version != FORMAT_VERSION {
        return Err(FileManagerError::UnsupportedVersion(version));
    }

    let mut original_size_bytes = [0u8; 8];
    original_size_bytes.copy_from_slice(&bytes[ORIGINAL_SIZE_OFFSET..FREQ_TABLE_OFFSET]);
    let original_size = u64::from_le_bytes(original_size_bytes);

    let mut frequencies = [0u64; 256];
    for (i, slot) in frequencies.iter_mut().enumerate() {
        let start = FREQ_TABLE_OFFSET + i * 8;
        let end = start + 8;
        let mut entry = [0u8; 8];
        entry.copy_from_slice(&bytes[start..end]);
        *slot = u64::from_le_bytes(entry);
    }

    let mut valid_bits_bytes = [0u8; 8];
    valid_bits_bytes.copy_from_slice(&bytes[VALID_BITS_OFFSET..HEADER_SIZE]);
    let valid_bits = u64::from_le_bytes(valid_bits_bytes);

    let metadata = ArchiveMetadata {
        original_size,
        frequencies,
        valid_bits,
    };
    let payload = &bytes[HEADER_SIZE..];

    if let Err(err) = validate_metadata_and_payload(&metadata, payload) {
        if let DecompressionError::PayloadSizeMismatch { expected, .. } = err {
            let expected_total = HEADER_SIZE.saturating_add(expected);
            return Err(FileManagerError::InvalidArchiveLength {
                actual: bytes.len(),
                expected: expected_total,
            });
        }
        return Err(FileManagerError::Decompression(err));
    }

    Ok((metadata, payload.to_vec()))
}

fn validate_paths(input_path: &Path, output_path: &Path) -> Result<(), FileManagerError> {
    if input_path == output_path {
        return Err(FileManagerError::SameInputAndOutput);
    }

    if let (Ok(canon_in), Ok(canon_out)) = (fs::canonicalize(input_path), fs::canonicalize(output_path))
    {
        if canon_in == canon_out {
            return Err(FileManagerError::SameInputAndOutput);
        }
    }

    if output_path.exists() {
        return Err(FileManagerError::OutputAlreadyExists(
            output_path.to_path_buf(),
        ));
    }

    Ok(())
}

fn read_file_bounded(path: &Path, max_allowed: u64) -> Result<Vec<u8>, FileManagerError> {
    let meta = fs::metadata(path).map_err(|source| FileManagerError::Io {
        action: "read metadata for",
        path: path.to_path_buf(),
        source,
    })?;

    if meta.len() > max_allowed {
        return Err(FileManagerError::InputTooLarge {
            size: meta.len(),
            max: max_allowed,
        });
    }

    let file = File::open(path).map_err(|source| FileManagerError::Io {
        action: "open",
        path: path.to_path_buf(),
        source,
    })?;
    let mut reader = BufReader::new(file);
    let mut buffer = Vec::new();
    let capacity = usize::try_from(meta.len()).unwrap_or(0);
    let _ = buffer.try_reserve(capacity);

    reader
        .read_to_end(&mut buffer)
        .map_err(|source| FileManagerError::Io {
            action: "read",
            path: path.to_path_buf(),
            source,
        })?;
    Ok(buffer)
}

fn build_temp_path(output_path: &Path) -> PathBuf {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let pid = std::process::id();
    let base_name = output_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("output");
    let temp_name = format!(".{base_name}.{pid}.{stamp}.rustzip_tmp");
    match output_path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(temp_name),
        _ => PathBuf::from(temp_name),
    }
}

/// Writes `data` safely via a temporary sibling file and finalizes to `output_path`
/// without silently overwriting an existing file.
fn write_file_safely(output_path: &Path, data: &[u8]) -> Result<(), FileManagerError> {
    if output_path.exists() {
        return Err(FileManagerError::OutputAlreadyExists(
            output_path.to_path_buf(),
        ));
    }

    let temp_path = build_temp_path(output_path);
    let temp_file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp_path)
        .map_err(|source| FileManagerError::Io {
            action: "create temporary file for",
            path: output_path.to_path_buf(),
            source,
        })?;

    let write_result = (|| -> Result<(), FileManagerError> {
        let mut writer = BufWriter::new(temp_file);
        writer
            .write_all(data)
            .map_err(|source| FileManagerError::Io {
                action: "write temporary file for",
                path: output_path.to_path_buf(),
                source,
            })?;
        writer.flush().map_err(|source| FileManagerError::Io {
            action: "flush temporary file for",
            path: output_path.to_path_buf(),
            source,
        })?;
        Ok(())
    })();

    if let Err(err) = write_result {
        let _ = fs::remove_file(&temp_path);
        return Err(err);
    }

    if output_path.exists() {
        let _ = fs::remove_file(&temp_path);
        return Err(FileManagerError::OutputAlreadyExists(
            output_path.to_path_buf(),
        ));
    }

    if let Err(source) = fs::rename(&temp_path, output_path) {
        let _ = fs::remove_file(&temp_path);
        return Err(FileManagerError::Io {
            action: "finalize output file",
            path: output_path.to_path_buf(),
            source,
        });
    }

    Ok(())
}

/// Compresses `input_path` into a new `.rz` archive at `output_path`.
///
/// Timing includes reading the input file, Huffman compression, serialization,
/// and writing the archive to disk.
pub fn compress_file(
    input_path: &Path,
    output_path: &Path,
) -> Result<OperationSummary, FileManagerError> {
    validate_paths(input_path, output_path)?;

    let start = Instant::now();
    let original_bytes = read_file_bounded(input_path, MAX_FILE_SIZE)?;
    let compressed = compress(&original_bytes)?;
    let archive_bytes = serialize_archive(&compressed);
    write_file_safely(output_path, &archive_bytes)?;
    let duration = start.elapsed();

    let original_size = compressed.original_size;
    let compressed_size = u64::try_from(archive_bytes.len())
        .map_err(|_| CompressionError::ArithmeticOverflow("converting archive length"))?;

    Ok(OperationSummary {
        output_path: output_path.to_path_buf(),
        stats: CompressionStats::new(
            OperationKind::Compress,
            original_size,
            compressed_size,
            duration,
        ),
    })
}

/// Reads, validates, and decompresses a `.rz` archive at `input_path` into `output_path`.
///
/// Timing includes reading the archive, header validation, Huffman decoding,
/// and writing the restored file to disk.
pub fn decompress_file(
    input_path: &Path,
    output_path: &Path,
) -> Result<OperationSummary, FileManagerError> {
    validate_paths(input_path, output_path)?;

    let start = Instant::now();
    // Upper bound on a valid archive: header + worst-case 255 bits/byte (~32x MAX_FILE_SIZE).
    let max_archive_size = (HEADER_SIZE as u64).saturating_add(MAX_FILE_SIZE.saturating_mul(32));
    let archive_bytes = read_file_bounded(input_path, max_archive_size)?;
    let (metadata, payload) = parse_archive(&archive_bytes)?;
    let restored_bytes = decompress(&metadata, &payload)?;
    write_file_safely(output_path, &restored_bytes)?;
    let duration = start.elapsed();

    let compressed_size = u64::try_from(archive_bytes.len())
        .map_err(|_| CompressionError::ArithmeticOverflow("converting archive length"))?;

    Ok(OperationSummary {
        output_path: output_path.to_path_buf(),
        stats: CompressionStats::new(
            OperationKind::Decompress,
            metadata.original_size,
            compressed_size,
            duration,
        ),
    })
}
