//! Comprehensive integration tests for RustZip.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use rustzip::compression::compress;
use rustzip::decompression::{decompress, DecompressionError};
use rustzip::file_manager::{
    compress_file, decompress_file, parse_archive, serialize_archive, FileManagerError,
    FORMAT_VERSION, HEADER_SIZE, MAGIC,
};

static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempTestDir {
    path: PathBuf,
}

impl TempTestDir {
    fn new(prefix: &str) -> Self {
        let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let path = std::env::temp_dir().join(format!("rustzip_test_{prefix}_{pid}_{id}"));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self { path }
    }

    fn file(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }
}

impl Drop for TempTestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn seeded_bytes(len: usize, mut state: u64) -> Vec<u8> {
    let mut out = Vec::with_capacity(len);
    for _ in 0..len {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        out.push((state & 0xFF) as u8);
    }
    out
}

fn assert_round_trip(name: &str, original: &[u8]) {
    let dir = TempTestDir::new(name);
    let input_path = dir.file("input.bin");
    let archive_path = dir.file("archive.rz");
    let output_path = dir.file("restored.bin");

    fs::write(&input_path, original).unwrap();
    let comp_summary = compress_file(&input_path, &archive_path).unwrap();
    assert_eq!(comp_summary.stats.original_size, original.len() as u64);

    let decomp_summary = decompress_file(&archive_path, &output_path).unwrap();
    assert_eq!(decomp_summary.stats.original_size, original.len() as u64);

    let restored = fs::read(&output_path).unwrap();
    assert_eq!(restored, original, "round-trip mismatch for test '{name}'");

    let source_after = fs::read(&input_path).unwrap();
    assert_eq!(source_after, original, "source modified for test '{name}'");
}

#[test]
fn test_01_empty_file() {
    assert_round_trip("empty", &[]);
}

#[test]
fn test_02_single_byte() {
    assert_round_trip("single_byte", &[42u8]);
}

#[test]
fn test_03_one_repeated_byte() {
    assert_round_trip("repeated_byte", &vec![b'Z'; 500]);
}

#[test]
fn test_04_short_text() {
    assert_round_trip("short_text", b"Hello, RustZip!");
}

#[test]
fn test_05_long_text() {
    let text = "Huffman coding assigns shorter codes to more frequent symbols.\n".repeat(400);
    assert_round_trip("long_text", text.as_bytes());
}

#[test]
fn test_06_utf8_text() {
    let text = "RustZip supports UTF-8: café, naïve, 日本語, العربية, 🚀📦".repeat(20);
    assert_round_trip("utf8_text", text.as_bytes());
}

#[test]
fn test_07_non_utf8_binary_data() {
    let data = vec![
        0x80, 0xFE, 0xFF, 0xC3, 0x28, 0xA0, 0xA1, 0xE2, 0x82, 0x28, 0x00, 0x1B,
    ];
    assert_round_trip("non_utf8", &data);
}

#[test]
fn test_08_all_256_byte_values() {
    let data: Vec<u8> = (0u8..=255).collect();
    assert_round_trip("all_256", &data);
}

#[test]
fn test_09_random_binary_fixed_seed() {
    let data = seeded_bytes(8192, 0x9E37_79B9_7F4A_7C15);
    assert_round_trip("random_seeded", &data);
}

#[test]
fn test_10_repeated_patterns() {
    let pattern = b"ABCD1234abcd____";
    let data: Vec<u8> = pattern.iter().copied().cycle().take(4096).collect();
    assert_round_trip("repeated_patterns", &data);
}

#[test]
fn test_11_zero_bytes() {
    assert_round_trip("zero_bytes", &vec![0x00u8; 1024]);
}

#[test]
fn test_12_ff_bytes() {
    assert_round_trip("ff_bytes", &vec![0xFFu8; 1024]);
}

#[test]
fn test_13_equal_frequency_symbols() {
    let data = b"ABCDEFGHABCDEFGHABCDEFGHABCDEFGH";
    assert_round_trip("equal_freq", data);
}

#[test]
fn test_14_small_file_below_header_size() {
    let data = b"tiny";
    let compressed = compress(data).unwrap();
    let archive = serialize_archive(&compressed);
    assert!(archive.len() < HEADER_SIZE);
    assert!(archive.len() > data.len());
    assert_round_trip("below_header", data);
}

#[test]
fn test_15_larger_file() {
    let mut data = Vec::with_capacity(120_000);
    for i in 0..120_000usize {
        data.push(((i % 13) * 17) as u8);
    }
    assert_round_trip("larger_file", &data);
}

#[test]
fn test_16_invalid_magic_header() {
    let compressed = compress(b"valid content").unwrap();
    let mut archive = serialize_archive(&compressed);
    archive[0..4].copy_from_slice(b"NOPE");
    assert!(matches!(
        parse_archive(&archive),
        Err(FileManagerError::InvalidMagic)
    ));
}

#[test]
fn test_17_unsupported_version() {
    let compressed = compress(b"valid content").unwrap();
    let mut archive = serialize_archive(&compressed);
    archive[4] = FORMAT_VERSION + 1;
    assert!(matches!(
        parse_archive(&archive),
        Err(FileManagerError::UnsupportedVersion(3))
    ));
}

#[test]
fn test_18_truncated_header() {
    let short = vec![b'R', b'Z', b'I', b'P', 1, 0, 0, 0];
    assert!(matches!(
        parse_archive(&short),
        Err(FileManagerError::TruncatedHeader { .. })
    ));
}

#[test]
fn test_19_truncated_payload() {
    let compressed = compress(b"hello world hello world hello world").unwrap();
    let mut archive = serialize_archive(&compressed);
    archive.pop();
    assert!(matches!(
        parse_archive(&archive),
        Err(FileManagerError::InvalidArchiveLength { .. })
    ));
}

#[test]
fn test_20_extra_payload_bytes() {
    let compressed = compress(b"hello world hello world").unwrap();
    let mut archive = serialize_archive(&compressed);
    archive.push(0x00);
    assert!(matches!(
        parse_archive(&archive),
        Err(FileManagerError::InvalidArchiveLength { .. })
    ));
}

#[test]
fn test_21_invalid_frequency_sum() {
    let compressed = compress(b"hello").unwrap();
    let mut archive = serialize_archive(&compressed);
    archive[24] = 5;
    assert!(matches!(
        parse_archive(&archive),
        Err(FileManagerError::Decompression(
            DecompressionError::FrequencySumMismatch { .. }
        ))
    ));
}

#[test]
fn test_22_incorrect_valid_bit_count() {
    let compressed = compress(b"hello world").unwrap();
    let mut archive = serialize_archive(&compressed);
    archive[13..21].copy_from_slice(&1u64.to_le_bytes());
    assert!(matches!(
        parse_archive(&archive),
        Err(FileManagerError::Decompression(
            DecompressionError::InvalidBitCount(_)
        ))
    ));
}

#[test]
fn test_23_nonzero_padding_bits() {
    let compressed = compress(b"AB").unwrap();
    assert_eq!(compressed.valid_bits, 2);
    let mut archive = serialize_archive(&compressed);
    *archive.last_mut().unwrap() |= 0x01;
    assert!(matches!(
        parse_archive(&archive),
        Err(FileManagerError::Decompression(
            DecompressionError::NonZeroPaddingBits
        ))
    ));
}

#[test]
fn test_24_malformed_single_symbol_payload() {
    let compressed = compress(b"AAAAAAAA").unwrap();
    let archive = serialize_archive(&compressed);
    let (metadata, mut payload) = parse_archive(&archive).unwrap();
    payload[0] = 0b1000_0000;
    assert!(matches!(
        decompress(&metadata, &payload),
        Err(DecompressionError::MalformedSingleSymbolPayload)
    ));
}

#[test]
fn test_25_existing_output_file_rejected() {
    let dir = TempTestDir::new("existing_output");
    let input_path = dir.file("input.txt");
    let output_path = dir.file("output.rz");
    fs::write(&input_path, b"source").unwrap();
    fs::write(&output_path, b"existing").unwrap();

    let result = compress_file(&input_path, &output_path);
    assert!(matches!(
        result,
        Err(FileManagerError::OutputAlreadyExists(_))
    ));
    assert_eq!(fs::read(&output_path).unwrap(), b"existing");
}

#[test]
fn test_26_missing_input_file_rejected() {
    let dir = TempTestDir::new("missing_input");
    let input_path = dir.file("does_not_exist.txt");
    let output_path = dir.file("output.rz");

    let result = compress_file(&input_path, &output_path);
    assert!(matches!(result, Err(FileManagerError::Io { .. })));
    assert!(!output_path.exists());
}

#[test]
fn test_27_same_input_and_output_path_rejected() {
    let dir = TempTestDir::new("same_path");
    let input_path = dir.file("file.txt");
    fs::write(&input_path, b"do not touch").unwrap();

    let result = compress_file(&input_path, &input_path);
    assert!(matches!(result, Err(FileManagerError::SameInputAndOutput)));
    assert_eq!(fs::read(&input_path).unwrap(), b"do not touch");
}

#[test]
fn test_28_repeated_compression_is_identical() {
    let data = seeded_bytes(2048, 12345);
    let first = serialize_archive(&compress(&data).unwrap());
    let second = serialize_archive(&compress(&data).unwrap());
    assert_eq!(first, second);
}

#[test]
fn test_29_header_format_offsets_match_spec() {
    let data = b"aaabbc";
    let compressed = compress(data).unwrap();
    let archive = serialize_archive(&compressed);

    assert_eq!(&archive[0..4], MAGIC);
    assert_eq!(archive[4], FORMAT_VERSION);
    let orig_size = u64::from_le_bytes(archive[5..13].try_into().unwrap());
    assert_eq!(orig_size, 6);

    assert_eq!(&archive[21..29], &[3, 0, b'a', 3, b'b', 2, b'c', 1]);
    let valid_bits = u64::from_le_bytes(archive[13..21].try_into().unwrap());
    assert_eq!(valid_bits, compressed.valid_bits);
    assert_eq!(&archive[29..], compressed.payload.as_slice());
}

#[test]
fn test_30_source_file_preserved_on_error() {
    let dir = TempTestDir::new("source_preserved");
    let bad_archive = dir.file("corrupt.rz");
    let output_path = dir.file("restored.bin");
    let garbage = b"not a valid rustzip archive";
    fs::write(&bad_archive, garbage).unwrap();

    let result = decompress_file(&bad_archive, &output_path);
    assert!(result.is_err());
    assert!(!output_path.exists());
    assert_eq!(fs::read(&bad_archive).unwrap(), garbage);
}

#[test]
fn legacy_archive_and_compact_header_validation() {
    let data = compress(b"hello").unwrap();
    let mut old = b"RZIP".to_vec();
    old.push(1);
    old.extend(data.original_size.to_le_bytes());
    for count in data.frequencies {
        old.extend(count.to_le_bytes());
    }
    old.extend(data.valid_bits.to_le_bytes());
    assert_eq!(old.len(), HEADER_SIZE);
    old.extend_from_slice(&data.payload);
    let (meta, payload) = parse_archive(&old).unwrap();
    assert_eq!(
        rustzip::decompression::decompress(&meta, &payload).unwrap(),
        b"hello"
    );
    let mut bytes = serialize_archive(&data);
    for len in 0..31 {
        assert!(parse_archive(&bytes[..len]).is_err());
    }
    bytes[25] = bytes[23];
    assert!(matches!(
        parse_archive(&bytes),
        Err(FileManagerError::InvalidTable)
    ));
    bytes[21..23].copy_from_slice(&257u16.to_le_bytes());
    assert!(parse_archive(&bytes).is_err());
}
#[test]
fn compact_count_width_boundaries() {
    for size in [255, 256, 65535, 65536] {
        let data = vec![42; size];
        assert_round_trip("width", &data);
    }
}
