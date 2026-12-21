# RustZip

RustZip is a lossless desktop file compression and decompression application written in safe Rust (`#![forbid(unsafe_code)]`) using **Huffman coding implemented from scratch**. It was developed as a three-student university Computer Science project with clear module ownership, a validated custom binary archive format (`.rz`), an `egui`/`eframe` desktop GUI, and comprehensive automated tests.

## 1. Project Overview

RustZip compresses arbitrary binary files (not just UTF-8 text) into `.rz` archives and restores them bit-for-bit:

```text
decompress(compress(original)) == original
```

No external compression crates (`flate2`, `zip`, `zstd`, `brotli`, or Huffman libraries) are used.

## 2. Project Objectives

- Implement Huffman coding cleanly from scratch using only the Rust standard library.
- Guarantee deterministic, lossless compression and decompression for any valid byte sequence.
- Design and strictly validate a custom binary archive format (`.rz` Version 1).
- Provide a responsive native desktop GUI with background worker threads.
- Keep module responsibilities cleanly separated for independent presentation and testing.

## 3. Technologies Used

- **Rust** (Edition 2021, `#![forbid(unsafe_code)]`)
- **Cargo** (build system and test runner)
- **Rust Standard Library** (`HashMap`, `BinaryHeap`, `Reverse`, `Box`, `BufReader`, `BufWriter`, `Instant`, `Duration`, `mpsc`, `thread`)
- **`eframe = "0.29.1"`** (includes `egui` for the desktop GUI)
- **`rfd = "0.15"`** (native open/save file dialogs)

## 4. Project Folder Structure

```text
RustZip/
|-- Cargo.toml
|-- src/
|   |-- lib.rs             # Exposes modules for the GUI binary and integration tests
|   |-- main.rs            # Application entry point launching eframe
|   |-- compression.rs     # Member 1: Huffman compression engine & shared tree builder
|   |-- decompression.rs   # Member 2: Validated Huffman decompression engine
|   |-- file_manager.rs    # Member 2: File I/O and .rz archive serialization/parsing
|   |-- gui.rs             # Member 3: egui desktop interface and background threading
|   |-- statistics.rs      # Member 3: Compression ratio, savings, and formatting
|-- tests/
|   |-- integration_tests.rs
|-- sample_files/
|   |-- sample.txt
|-- README.md
```

## 5. Team Responsibility Breakdown

| Member | Primary Files | Responsibilities |
| --- | --- | --- |
| **Member 1** | `src/compression.rs` | Frequency counting (`HashMap`), deterministic `HuffmanNode` & `BinaryHeap` min-heap, tree construction, recursive code generation (`Vec<bool>`), MSB-first bit packing, compression unit tests |
| **Member 2** | `src/decompression.rs`, `src/file_manager.rs` | Buffered file I/O, `.rz` v1 header serialization/parsing, full metadata & padding validation, tree reconstruction reuse, bitstream decoding, safe temporary-file writes, error handling |
| **Member 3** | `src/gui.rs`, `src/statistics.rs`, `src/main.rs` | `egui`/`eframe` GUI layout, `rfd` file dialogs, background worker threads (`mpsc`), `Instant`/`Duration` timing, ratio & space savings calculations, full module integration |

## 6. Huffman Algorithm Explanation

Huffman coding is a greedy, optimal prefix-free encoding algorithm. Bytes that appear frequently in the input receive shorter binary codes, while rarer bytes receive longer binary codes.

**Why Huffman Coding Is Lossless:**
Every distinct input byte maps to a unique leaf in a binary tree. Because no leaf can be an ancestor of another leaf, no code word is a prefix of any other code word (*prefix-free property*). The decoder reads one bit at a time from the root, steps left on `0` and right on `1`, and emits the exact original byte every time it reaches a leaf. Combined with storing the exact frequency table and valid-bit count in the header, zero information is discarded.

## 7. Compression Workflow

1. User selects an input file and output `.rz` path in the GUI.
2. `file_manager::compress_file` validates paths (rejects identical paths and existing destinations).
3. `file_manager` reads the input file bytes (bounded by `MAX_FILE_SIZE = 100 MiB`).
4. `compression::compress` counts byte frequencies using `HashMap<u8, u64>` and converts them to `[u64; 256]`.
5. `compression::build_huffman_tree` builds a deterministic Huffman tree via `BinaryHeap<Reverse<HuffmanNode>>`.
6. `compression::generate_codes` traverses the tree recursively to assign variable-length `Vec<bool>` codes.
7. `pack_bits` writes the encoded bits MSB-first into a `Vec<u8>` payload and zero-pads the final byte.
8. `file_manager::serialize_archive` writes the 2069-byte `.rz` v1 header followed by the payload.
9. `file_manager` writes the archive safely via a temporary sibling file and renames it into place.
10. `statistics::CompressionStats` records original size, full archive size, ratio, savings, and elapsed time (including file I/O).
11. The GUI displays the outcome and statistics.

## 8. Decompression Workflow

1. User selects a `.rz` archive and output destination path in the GUI.
2. `file_manager::decompress_file` validates paths and reads the archive bytes.
3. `file_manager::parse_archive` checks the `"RZIP"` magic bytes, version `1`, 2069-byte header length, frequency sum, valid-bit bounds, exact payload byte length (no truncation or trailing bytes), and zeroed padding bits.
4. `decompression::decompress` calls `compression::build_huffman_tree` to reconstruct the exact same tree.
5. `decompression::decompress` decodes bits MSB-first, stopping at exactly `valid_bits`.
6. It verifies there are no incomplete codes, no extra bits, exact decoded size, and exact per-byte frequency parity.
7. `file_manager` writes the restored bytes safely to the chosen output path without overwriting existing files.
8. `statistics::CompressionStats` reports sizes and execution time (including file I/O).
9. The GUI displays the result.

## 9. Exact `.rz` File Format (Version 1)

All multi-byte integers are serialized explicitly as **little-endian**.

| Byte Range | Size | Field | Description |
| --- | --- | --- | --- |
| `0..4` | 4 bytes | Magic | ASCII `"RZIP"` |
| `4` | 1 byte | Version | Format version (`1`) |
| `5..13` | 8 bytes | Original Size | Uncompressed file size (`u64` LE) |
| `13..2061` | 2048 bytes | Frequency Table | 256 entries × `u64` LE; entry `i` is the count of byte value `i` |
| `2061..2069` | 8 bytes | Valid Bits | Exact number of valid encoded bits in payload (`u64` LE) |
| `2069..` | `ceil(valid_bits / 8)` | Payload | Huffman-encoded bits packed MSB-first; unused trailing bits are `0` |

Total header size: **2069 bytes**.

**Important Rules:**
- First encoded bit occupies bit 7 of payload byte `0`, next occupies bit 6, and so on.
- Sum of all 256 frequency entries must equal `original_size`.
- Original filenames are **not** stored in the archive; the user chooses the output name during decompression (the GUI suggests stripping `.rz` when present).
- Maximum supported input/output size: **100 MiB** (`MAX_FILE_SIZE = 104_857_600` bytes).

## 10. Deterministic Tree Construction

To ensure encoder and decoder always build identical trees from the frequency table:

- Each `HuffmanNode` carries `(frequency, min_byte)`, where `min_byte` is the smallest byte value anywhere in its subtree.
- Because active subtrees partition the present bytes, their `min_byte` values are strictly distinct.
- `BinaryHeap<Reverse<HuffmanNode>>` acts as a min-heap ordered by `(frequency, min_byte)`.
- Each merge pops the smallest node as `LEFT` (`0`), pops the next-smallest node as `RIGHT` (`1`), sums their frequencies with checked arithmetic, sets `min_byte = min(left.min_byte, right.min_byte)`, and pushes the parent back.
- Both `compression.rs` and `decompression.rs` call the **single shared** `pub(crate) fn build_huffman_tree` in `compression.rs`.

## 11. Installation Requirements

- **Rust toolchain** (stable, with `cargo`, `rustfmt`, and `clippy`): install via [rustup.rs](https://rustup.rs/).
- **Windows / macOS / Linux** desktop environment for running the `eframe` GUI.

## 12. Cargo Build Instructions

```bash
cd RustZip
cargo build
```

For an optimized build:

```bash
cargo build --release
```

## 13. Cargo Run Instructions

```bash
cargo run
```

## 14. Testing Instructions

```bash
cargo fmt --all -- --check
cargo check
cargo test
cargo clippy --all-targets -- -D warnings
```

`cargo test` runs both the 15 unit tests inside `src/compression.rs`, the 3 unit tests inside `src/statistics.rs`, and the 30 integration tests in `tests/integration_tests.rs`.

## 15. GUI Usage Instructions

1. Launch the app with `cargo run`.
2. **To compress:** click **Select File**, optionally click **Choose Output Path** (defaults to `<name>.rz`), then click **Compress**.
3. **To decompress:** click **Select .rz File**, optionally click **Choose Output Path** (defaults to stripping `.rz`), then click **Decompress**.
4. Review sizes, compression ratio, space savings, and execution time in the **Statistics** panel.
5. Check the **Status** panel for success confirmations or detailed error messages.

## 16. Compression Ratio Explanation

RustZip always calculates statistics using the **complete `.rz` archive size** (header + payload):

- `compression_ratio = original_size / compressed_size` (formatted as `X.XX:1`)
- `space_savings = ((original_size - compressed_size) / original_size) * 100`
- For an **empty original file** (`original_size == 0`), both ratio and savings are displayed as `N/A` to avoid division by zero.
- **Why small files become larger:** the `.rz` header always occupies **2069 bytes** (mostly the 256-entry `u64` frequency table). If a file is smaller than 2069 bytes—or has near-uniform random bytes—the total `.rz` archive will exceed the original file size, producing a **negative space savings percentage** and a ratio below `1.00:1`.

## 17. Known Limitations

- Files larger than 100 MiB (`MAX_FILE_SIZE`) are rejected to keep memory usage safe for an educational project.
- The fixed 2069-byte header adds noticeable overhead on small files.
- Original filenames and filesystem permissions are not stored inside `.rz` archives.
- Files are loaded into memory as `Vec<u8>` during processing rather than streamed.
- Existing output files are never overwritten; the user must select a new output path.
- Actual compilation, test execution, and GUI runtime verification require installing Rust (`rustc`/`cargo`) locally when not available in the build environment.

## 18. Academic Discussion Notes

- Safe Rust prevents memory corruption, buffer overflows, and data races without garbage collection.
- Explicit little-endian serialization keeps `.rz` archives portable across CPU architectures.
- Checked arithmetic (`checked_add`, `checked_mul`, `u8::try_from`, `usize::try_from`) eliminates integer overflow vulnerabilities when parsing untrusted archive headers.
- Separating business logic (`compression`, `decompression`, `file_manager`, `statistics`) from `gui` ensures the core algorithms are independently testable.

---

## MEMBER 1: COMPRESSION ENGINE EXPLANATION

This section equips Member 1 to explain `src/compression.rs` independently during an oral university examination.

1. **What Huffman Coding is:** A greedy lossless compression algorithm (David A. Huffman, 1952) that builds an optimal prefix-free binary tree from symbol frequencies, assigning shorter bit codes to frequent symbols and longer bit codes to rare symbols.
2. **Why Huffman Coding is lossless:** Every distinct byte sits exclusively at a tree leaf. No leaf code is a prefix of another leaf code, so decoding is 100% unambiguous with zero data loss.
3. **How byte frequencies are calculated:** `count_frequencies` iterates over every raw byte `&[u8]` (supporting arbitrary binary files, not just text) and increments its entry in a `HashMap<u8, u64>` using `checked_add`. It then copies the counts into a fixed `[u64; 256]` array indexed by byte value `0..=255`.
4. **Why `HashMap` is used:** It demonstrates idiomatic dynamic key-value counting over the observed symbols before converting into the fixed-size 256-entry table required for `.rz` header serialization.
5. **How `BinaryHeap` works:** Rust's `std::collections::BinaryHeap` is a binary max-heap supporting O(log n) push and O(log n) pop of the largest element.
6. **Why a min-heap is required:** Huffman's greedy rule always merges the **two lowest-frequency** subtrees first. Wrapping `HuffmanNode` in `std::cmp::Reverse` flips Rust's max-heap into a min-heap so `heap.pop()` always returns the smallest node.
7. **How Huffman nodes are represented:** `HuffmanNode` holds `frequency: u64`, `min_byte: u8`, and `kind: NodeKind`. `NodeKind` is an enum with two variants: `Leaf(u8)` for an actual byte value, and `Internal { left: Box<HuffmanNode>, right: Box<HuffmanNode> }` for a merged branch.
8. **How the Huffman tree is constructed:** Push one `Leaf` per byte with frequency > 0 into the min-heap. While more than one node remains, pop the two smallest nodes (`left` then `right`), combine their frequencies with `checked_add`, compute `min_byte = left.min_byte.min(right.min_byte)`, and push the new `Internal` parent back. The last remaining node is the root.
9. **How recursive traversal generates codes:** `collect_codes` walks the tree depth-first with a mutable `path: &mut Vec<bool>`. Going left pushes `false` (`0`), recurses, and pops; going right pushes `true` (`1`), recurses, and pops. At a `Leaf(byte)`, it clones `path` into `codes`. Using `Vec<bool>` avoids the 64-bit limit—a skewed tree over 256 symbols can produce codes up to 255 bits long.
10. **Why frequent bytes receive shorter codes:** Merging the lowest-frequency nodes earliest pushes them deeper into the tree (more edges from the root = longer codes). High-frequency bytes stay closer to the root (fewer edges = shorter codes).
11. **How encoded bits are packed into bytes:** `pack_bits` accumulates actual binary bits inside a `u8` using MSB-first order: bit 0 goes to position `7`, bit 1 to position `6`, down to position `0`. Whenever 8 bits fill `current_byte`, it is pushed into `payload: Vec<u8>`. Any remaining partial byte is pushed with its unused lower bits already zero. No ASCII `'0'`/`'1'` strings are ever written.
12. **How ownership and borrowing are used:** `compress` borrows the input slice `&[u8]` without copying it. `build_huffman_tree` borrows `&[u64; 256]`. `generate_codes` borrows `&HuffmanNode`, while `collect_codes` passes a single mutable buffer `&mut Vec<bool>` down the recursion to avoid allocating a new vector at every step.
13. **Why `Box` is used for tree children:** A recursive enum/struct in Rust would otherwise have infinite compile-time size. `Box<HuffmanNode>` stores child nodes on the heap behind a fixed-size smart pointer, giving `NodeKind` a known size and automatic deterministic deallocation when the root is dropped.
14. **How the single-symbol case works:** If the file contains only one unique byte (e.g., `"AAAA"`), the tree is a single `Leaf`. It receives the 1-bit code `0` (`vec![false]`). For `N` repetitions, `valid_bits = N` and the payload holds `N` zero bits padded to a byte boundary.
15. **How the empty-file case works:** If `input.is_empty()`, all frequencies are `0`, `original_size = 0`, `valid_bits = 0`, and `payload` is empty. `build_huffman_tree` returns `Ok(None)`. The archive still writes a valid 2069-byte header.
16. **How deterministic tie-breaking works:** Comparing `(frequency, min_byte)` gives every active subtree a strictly unique sort key, because active subtrees never share a leaf byte. Thus equal-frequency ties are broken identically on every run and platform.
17. **How the compression module communicates with other modules:** `compression.rs` exposes `compress(&[u8]) -> Result<CompressedData, CompressionError>` to `file_manager.rs`, and exposes `pub(crate) fn build_huffman_tree` to `decompression.rs` so tree construction is shared from one source of truth.
18. **Time complexity:** Let `n` be input length in bytes and `k <= 256` be the number of unique symbols. Counting frequencies is **O(n)**; building the tree performs at most `k - 1` merges on a heap of size at most `k`, which is **O(k log k)** (effectively constant since `k <= 256`); generating codes is **O(k)**; encoding and bit packing is **O(n + total_output_bits)**. Overall time complexity is **O(n + k log k)** (linear in input size for typical files, worst-case **O(n · k)** if every symbol had a maximally skewed code).
19. **Space complexity:** The frequency table is fixed **O(256) = O(1)**. The tree has at most `2k - 1 <= 511` nodes (**O(k)**). The code table stores at most `k` entries (**O(k²)** worst case for path lengths). The packed payload buffer is **O(total_output_bits / 8)**.
20. **Tests that verify the compression engine:** The 15 unit tests in `src/compression.rs` verify empty input, single byte, repeated identical bytes, two-symbol and multi-symbol equal-frequency tie-breaking, English text, arbitrary binary bytes, all 256 byte values, determinism across repeated runs, MSB-first bit packing and zero padding, frequency counts, exact valid-bit counts, prefix-free code property, very small files, and large repeated data.

### Worked Huffman Example: `"aaabbc"`

1. **Frequencies:** `c` (99) = 1, `b` (98) = 2, `a` (97) = 3.
2. **Initial min-heap (sorted by `(freq, min_byte)`):**
   - `(1, 99): Leaf('c')`
   - `(2, 98): Leaf('b')`
   - `(3, 97): Leaf('a')`
3. **Merge 1:** Pop `(1, 99)` as `LEFT` and `(2, 98)` as `RIGHT`.
   - New parent: `(3, 98): Internal { left: 'c', right: 'b' }`.
   - Push back. Heap now contains `(3, 97): Leaf('a')` and `(3, 98): Internal('c','b')`.
4. **Merge 2:** Because `97 < 98`, pop `(3, 97): Leaf('a')` as `LEFT` and `(3, 98): Internal('c','b')` as `RIGHT`.
   - Root: `(6, 97)`.
5. **Assigned codes (`LEFT = 0`, `RIGHT = 1`):**
   - `'a'` → `0` (1 bit)
   - `'c'` → `10` (2 bits)
   - `'b'` → `11` (2 bits)
6. **Encoded `"aaabbc"`:** `0 0 0 11 11 10` = `000111110` (**9 valid bits**).
7. **MSB-first packed bytes (zero-padded):** `00011111` (`0x1F`), `00000000` (`0x00`).
8. **Total payload:** 2 bytes (16 bits: 9 valid bits + 7 zero padding bits).
