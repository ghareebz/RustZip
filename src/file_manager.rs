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
use std::io::{self, BufRead, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use crate::compression::{compress, CompressedData, CompressionError, MAX_FILE_SIZE};
use crate::decompression::{
    required_payload_bytes, validate_metadata_and_payload, ArchiveMetadata, Decoder,
    DecompressionError,
};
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
    /// Input exceeds the size limit for an original or a complete archive.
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
        match err {
            DecompressionError::PayloadSizeMismatch { actual, expected } => {
                Self::InvalidArchiveLength {
                    actual: HEADER_SIZE.saturating_add(actual),
                    expected: HEADER_SIZE.saturating_add(expected),
                }
            }
            _ => Self::Decompression(err),
        }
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

/// The disk and in-memory writers share this exact v1 header layout.
fn archive_header(data: &CompressedData) -> [u8; HEADER_SIZE] {
    let mut header = [0; HEADER_SIZE];
    header[..VERSION_OFFSET].copy_from_slice(MAGIC);
    header[VERSION_OFFSET] = FORMAT_VERSION;
    header[ORIGINAL_SIZE_OFFSET..FREQ_TABLE_OFFSET]
        .copy_from_slice(&data.original_size.to_le_bytes());
    for (i, count) in data.frequencies.iter().enumerate() {
        let offset = FREQ_TABLE_OFFSET + i * 8;
        header[offset..offset + 8].copy_from_slice(&count.to_le_bytes());
    }
    header[VALID_BITS_OFFSET..].copy_from_slice(&data.valid_bits.to_le_bytes());
    header
}

/// Serialize a compressed buffer for callers that need an in-memory archive.
pub fn serialize_archive(data: &CompressedData) -> Vec<u8> {
    let mut archive = Vec::with_capacity(HEADER_SIZE + data.payload.len());
    archive.extend_from_slice(&archive_header(data));
    archive.extend_from_slice(&data.payload);
    archive
}

fn parse_header(bytes: &[u8]) -> Result<ArchiveMetadata, FileManagerError> {
    if bytes.len() < HEADER_SIZE {
        return Err(FileManagerError::TruncatedHeader {
            actual: bytes.len(),
            expected: HEADER_SIZE,
        });
    }
    if &bytes[..VERSION_OFFSET] != MAGIC {
        return Err(FileManagerError::InvalidMagic);
    }
    let version = bytes[VERSION_OFFSET];
    if version != FORMAT_VERSION {
        return Err(FileManagerError::UnsupportedVersion(version));
    }

    let read_u64 = |offset| {
        let mut field = [0; 8];
        field.copy_from_slice(&bytes[offset..offset + 8]);
        u64::from_le_bytes(field)
    };
    Ok(ArchiveMetadata {
        original_size: read_u64(ORIGINAL_SIZE_OFFSET),
        frequencies: std::array::from_fn(|i| read_u64(FREQ_TABLE_OFFSET + 8 * i)),
        valid_bits: read_u64(VALID_BITS_OFFSET),
    })
}

/// Parse a complete in-memory archive and validate its structure.
pub fn parse_archive(bytes: &[u8]) -> Result<(ArchiveMetadata, Vec<u8>), FileManagerError> {
    let metadata = parse_header(bytes)?;
    let payload = &bytes[HEADER_SIZE..];
    validate_metadata_and_payload(&metadata, payload)?;
    Ok((metadata, payload.to_vec()))
}

fn validate_paths(input_path: &Path, output_path: &Path) -> Result<(), FileManagerError> {
    if input_path == output_path {
        return Err(FileManagerError::SameInputAndOutput);
    }

    if let (Ok(canon_in), Ok(canon_out)) =
        (fs::canonicalize(input_path), fs::canonicalize(output_path))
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

fn io_error<'a>(
    action: &'static str,
    path: &'a Path,
) -> impl FnOnce(io::Error) -> FileManagerError + 'a {
    move |source| FileManagerError::Io {
        action,
        path: path.to_path_buf(),
        source,
    }
}

fn open_reader(path: &Path) -> Result<BufReader<File>, FileManagerError> {
    File::open(path)
        .map(BufReader::new)
        .map_err(io_error("open", path))
}

fn open_bounded(path: &Path, max: u64) -> Result<(BufReader<File>, u64), FileManagerError> {
    let reader = open_reader(path)?;
    let size = reader
        .get_ref()
        .metadata()
        .map_err(io_error("read metadata for", path))?
        .len();
    if size > max {
        return Err(FileManagerError::InputTooLarge { size, max });
    }
    Ok((reader, size))
}

/// The compression engine takes a byte slice. Limit the actual read as well
/// as the initial size check, in case another process appends to the file.
fn read_original(path: &Path) -> Result<Vec<u8>, FileManagerError> {
    let (reader, size) = open_bounded(path, MAX_FILE_SIZE)?;
    let mut bytes = Vec::with_capacity(size as usize);
    reader
        .take(MAX_FILE_SIZE + 1)
        .read_to_end(&mut bytes)
        .map_err(io_error("read", path))?;
    if bytes.len() as u64 > MAX_FILE_SIZE {
        return Err(FileManagerError::InputTooLarge {
            size: bytes.len() as u64,
            max: MAX_FILE_SIZE,
        });
    }
    Ok(bytes)
}

/// Compare the restored bytes with the original when both files are available.
/// Version 1 stores frequencies but no checksum, so a reordering of symbols
/// can only be detected by checking the actual contents against the original.
pub fn verify_restored_file(original: &Path, restored: &Path) -> Result<bool, FileManagerError> {
    let mut source = open_reader(original)?;
    let mut result = open_reader(restored)?;
    loop {
        let a = source.fill_buf().map_err(io_error("read", original))?;
        let b = result.fill_buf().map_err(io_error("read", restored))?;
        // Short reads may differ between files even when the contents are equal.
        let common = a.len().min(b.len());
        if common == 0 {
            return Ok(a.is_empty() && b.is_empty());
        }
        if a[..common] != b[..common] {
            return Ok(false);
        }
        source.consume(common);
        result.consume(common);
    }
}

fn build_temp_path(output_path: &Path) -> PathBuf {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let pid = std::process::id();
    output_path.with_file_name(format!(".{pid}.{stamp}.rustzip_tmp"))
}

/// Some filesystems (e.g. FAT) cannot create hard links. On those volumes
/// copy the validated file into an exclusively created destination.
fn copy_to_new_file(temp_path: &Path, output_path: &Path) -> io::Result<()> {
    let mut source = File::open(temp_path)?;
    let mut output = File::create_new(output_path)?;
    let result = io::copy(&mut source, &mut output).and_then(|_| output.flush());
    if result.is_err() {
        drop(output);
        let _ = fs::remove_file(output_path);
    }
    result
}

/// Write to a new sibling, then publish only if the destination is still free.
/// A hard link lets the complete output appear in a single filesystem operation.
fn write_file_safely(
    output_path: &Path,
    write: impl FnOnce(&mut BufWriter<File>) -> Result<(), FileManagerError>,
) -> Result<(), FileManagerError> {
    let temp_path = build_temp_path(output_path);
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp_path)
        .map_err(io_error("create temporary file for", output_path))?;

    let mut writer = BufWriter::new(file);
    let written =
        write(&mut writer).and_then(|()| writer.flush().map_err(io_error("flush", output_path)));
    drop(writer);

    let result = written.and_then(|()| {
        let publish = match fs::hard_link(&temp_path, output_path) {
            Err(err) if err.kind() != io::ErrorKind::AlreadyExists => {
                copy_to_new_file(&temp_path, output_path)
            }
            result => result,
        };
        publish.map_err(|source| {
            if source.kind() == io::ErrorKind::AlreadyExists {
                FileManagerError::OutputAlreadyExists(output_path.to_path_buf())
            } else {
                io_error("finalize output file", output_path)(source)
            }
        })
    });
    let _ = fs::remove_file(&temp_path);
    result
}

/// Compress a file without making a second copy of the entire payload.
pub fn compress_file(
    input_path: &Path,
    output_path: &Path,
) -> Result<OperationSummary, FileManagerError> {
    validate_paths(input_path, output_path)?;
    let start = Instant::now();
    let compressed = compress(&read_original(input_path)?)?;
    write_file_safely(output_path, |writer| {
        writer
            .write_all(&archive_header(&compressed))
            .and_then(|()| writer.write_all(&compressed.payload))
            .map_err(io_error("write archive", output_path))
    })?;

    Ok(OperationSummary {
        output_path: output_path.to_path_buf(),
        stats: CompressionStats::new(
            OperationKind::Compress,
            compressed.original_size,
            (HEADER_SIZE + compressed.payload.len()) as u64,
            start.elapsed(),
        ),
    })
}

/// Validate the header first, then decode bounded chunks into a temporary file.
/// Neither the complete payload nor the restored file needs to fit in memory.
pub fn decompress_file(
    input_path: &Path,
    output_path: &Path,
) -> Result<OperationSummary, FileManagerError> {
    validate_paths(input_path, output_path)?;
    let start = Instant::now();
    // Huffman minimizes the total bit count. Fixed 8-bit codes are always
    // possible for 256 symbols, so a valid payload never exceeds the input.
    let (mut reader, archive_size) = open_bounded(input_path, HEADER_SIZE as u64 + MAX_FILE_SIZE)?;
    let mut header = Vec::with_capacity(HEADER_SIZE);
    reader
        .by_ref()
        .take(HEADER_SIZE as u64)
        .read_to_end(&mut header)
        .map_err(io_error("read archive header from", input_path))?;
    let metadata = parse_header(&header)?;
    let tree = metadata.validated_tree()?;
    let expected = HEADER_SIZE + required_payload_bytes(metadata.valid_bits)?;
    if archive_size != expected as u64 {
        return Err(FileManagerError::InvalidArchiveLength {
            actual: archive_size as usize,
            expected,
        });
    }

    write_file_safely(output_path, |writer| {
        let mut decoder = Decoder::new(&metadata, tree.as_ref());
        let mut decoded = Vec::new();
        loop {
            let chunk = reader
                .fill_buf()
                .map_err(io_error("read archive", input_path))?;
            if chunk.is_empty() {
                break;
            }
            decoded.clear();
            decoder.decode_chunk(chunk, &mut decoded)?;
            writer
                .write_all(&decoded)
                .map_err(io_error("write restored file", output_path))?;
            let consumed = chunk.len();
            reader.consume(consumed);
        }
        decoder.finish()?;
        Ok(())
    })?;

    Ok(OperationSummary {
        output_path: output_path.to_path_buf(),
        stats: CompressionStats::new(
            OperationKind::Decompress,
            metadata.original_size,
            archive_size,
            start.elapsed(),
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TestDir(PathBuf);

    impl TestDir {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!("rustzip_{name}_{}", std::process::id()));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn file_and_memory_formats_match_for_a_multichunk_single_symbol_file() {
        let dir = TestDir::new("single");
        let original = dir.0.join("بيانات.bin");
        let archive = suggest_compressed_path(&original);
        let restored = dir.0.join("restored.bin");
        let bytes = vec![0xff; 100_003];
        fs::write(&original, &bytes).unwrap();
        let written = compress_file(&original, &archive).unwrap();
        let expected = serialize_archive(&compress(&bytes).unwrap());
        assert_eq!(fs::read(&archive).unwrap(), expected);
        let read = decompress_file(&archive, &restored).unwrap();
        assert_eq!(written.stats.compressed_size, expected.len() as u64);
        assert_eq!(read.stats.compressed_size, expected.len() as u64);
        assert!(verify_restored_file(&original, &restored).unwrap());
    }

    #[test]
    fn verification_detects_reordered_bytes_different_lengths_and_missing_files() {
        let dir = TestDir::new("verification");
        let original = dir.0.join("original");
        let restored = dir.0.join("restored");
        fs::write(&original, b"AB").unwrap();
        assert!(matches!(
            verify_restored_file(&original, &restored),
            Err(FileManagerError::Io { .. })
        ));
        // Both AB and BA have the same frequency table and bit count.
        for changed in [b"BA".as_slice(), b"A", b"ABC"] {
            fs::write(&restored, changed).unwrap();
            assert!(!verify_restored_file(&original, &restored).unwrap());
        }
    }

    #[test]
    fn late_corruption_leaves_no_output_or_temporary_file() {
        let dir = TestDir::new("late_corruption");
        let archive = dir.0.join("bad.rz");
        let restored = dir.0.join("restored");
        let mut bytes = serialize_archive(&compress(&b"AB".repeat(50_000)).unwrap());
        *bytes.last_mut().unwrap() ^= 1;
        fs::write(&archive, &bytes).unwrap();
        assert!(matches!(
            decompress_file(&archive, &restored),
            Err(FileManagerError::Decompression(
                DecompressionError::DecodedFrequencyMismatch { .. }
            ))
        ));
        assert!(!restored.exists());
        assert_eq!(fs::read(&archive).unwrap(), bytes);
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 1);
    }

    #[test]
    fn refuses_a_destination_created_while_writing() {
        let dir = TestDir::new("destination_race");
        let output = dir.0.join("output");
        let result = write_file_safely(&output, |writer| {
            writer.write_all(b"new bytes").unwrap();
            fs::write(&output, b"keep me").unwrap();
            Ok(())
        });
        assert!(matches!(
            result,
            Err(FileManagerError::OutputAlreadyExists(_))
        ));
        assert_eq!(fs::read(&output).unwrap(), b"keep me");
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 1);
    }

    #[test]
    fn copy_fallback_also_refuses_to_overwrite() {
        let dir = TestDir::new("copy_fallback");
        let temp = dir.0.join("temporary");
        let output = dir.0.join("restored");
        fs::write(&temp, b"original").unwrap();
        copy_to_new_file(&temp, &output).unwrap();
        fs::write(&temp, b"changed").unwrap();
        assert_eq!(
            copy_to_new_file(&temp, &output).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(fs::read(&output).unwrap(), b"original");
    }
}
