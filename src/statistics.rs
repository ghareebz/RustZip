//! Member 3: Compression statistics and formatting helpers.
//!
//! All metrics are computed using the complete `.rz` archive size
//! (including the 2069-byte header). Durations measured by `file_manager`
//! include file I/O (reading input, algorithm execution, and writing output).

use std::time::Duration;

/// Identifies which operation generated a [`CompressionStats`] record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OperationKind {
    Compress,
    Decompress,
}

impl OperationKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Compress => "Compression",
            Self::Decompress => "Decompression",
        }
    }
}

/// Statistics captured for a compression or decompression operation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CompressionStats {
    pub operation: OperationKind,
    /// Uncompressed file size in bytes.
    pub original_size: u64,
    /// Complete `.rz` archive size in bytes (header + payload).
    pub compressed_size: u64,
    /// Wall-clock duration including file I/O.
    pub duration: Duration,
}

impl CompressionStats {
    /// Creates a new statistics record.
    pub fn new(
        operation: OperationKind,
        original_size: u64,
        compressed_size: u64,
        duration: Duration,
    ) -> Self {
        Self {
            operation,
            original_size,
            compressed_size,
            duration,
        }
    }

    /// Computes `original_size / compressed_size` using floating-point division.
    ///
    /// Returns `None` for empty original files or zero-sized archives.
    pub fn compression_ratio(&self) -> Option<f64> {
        if self.original_size == 0 || self.compressed_size == 0 {
            return None;
        }
        Some(self.original_size as f64 / self.compressed_size as f64)
    }

    /// Computes `((original_size - compressed_size) / original_size) * 100.0`.
    ///
    /// Negative values indicate that the `.rz` archive is larger than the original file
    /// (common for small files because of the 2069-byte header).
    /// Returns `None` when `original_size == 0`.
    pub fn space_savings_percent(&self) -> Option<f64> {
        if self.original_size == 0 {
            return None;
        }
        let original = self.original_size as f64;
        let compressed = self.compressed_size as f64;
        Some(((original - compressed) / original) * 100.0)
    }

    /// Formats the compression ratio as e.g. `"2.00:1"` or `"N/A"`.
    pub fn format_ratio(&self) -> String {
        match self.compression_ratio() {
            Some(ratio) => format!("{ratio:.2}:1"),
            None => "N/A".to_string(),
        }
    }

    /// Formats space savings percentage as e.g. `"50.00%"`, `"-125.50%"`, or `"N/A"`.
    pub fn format_savings(&self) -> String {
        match self.space_savings_percent() {
            Some(pct) => format!("{pct:.2}%"),
            None => "N/A".to_string(),
        }
    }
}

/// Formats a byte count cleanly with exact byte value.
pub fn format_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;

    if bytes < 1024 {
        format!("{bytes} bytes")
    } else if bytes < 1024 * 1024 {
        format!("{bytes} bytes ({:.2} KiB)", bytes as f64 / KIB)
    } else {
        format!("{bytes} bytes ({:.2} MiB)", bytes as f64 / MIB)
    }
}

/// Formats an operation duration into a readable string.
pub fn format_duration(duration: Duration) -> String {
    let millis = duration.as_secs_f64() * 1000.0;
    if millis < 1.0 {
        format!("{:.3} ms", millis)
    } else if millis < 1000.0 {
        format!("{:.2} ms", millis)
    } else {
        format!("{:.3} s", duration.as_secs_f64())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ratio_and_savings_positive() {
        let stats = CompressionStats::new(
            OperationKind::Compress,
            1000,
            500,
            Duration::from_millis(12),
        );
        assert_eq!(stats.format_ratio(), "2.00:1");
        assert_eq!(stats.format_savings(), "50.00%");
    }

    #[test]
    fn negative_space_savings_for_small_files() {
        let stats = CompressionStats::new(
            OperationKind::Compress,
            100,
            2100,
            Duration::from_millis(5),
        );
        assert_eq!(stats.format_savings(), "-2000.00%");
        assert_eq!(stats.format_ratio(), "0.05:1");
    }

    #[test]
    fn empty_original_file_is_na() {
        let stats = CompressionStats::new(
            OperationKind::Compress,
            0,
            2069,
            Duration::from_millis(1),
        );
        assert!(stats.compression_ratio().is_none());
        assert!(stats.space_savings_percent().is_none());
        assert_eq!(stats.format_ratio(), "N/A");
        assert_eq!(stats.format_savings(), "N/A");
    }
}
