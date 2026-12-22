# RustZip

RustZip is a Rust desktop app that compresses a single file into a `.rz` archive and restores its original bytes. It uses a Huffman encoder and decoder written from scratch with the Rust standard library. The desktop interface uses `eframe` / `egui` and native file dialogs from `rfd`.

[Run the app](#run-the-app) · [Member 3 handoff](#member-3-handoff) · [Run the checks](#run-the-checks) · [Archive format](#archive-format)

## Run the app

Install [stable Rust and Cargo](https://rustup.rs/) and use a desktop session. On Windows with the MSVC toolchain, install the Visual Studio **Desktop development with C++** workload and a Windows SDK if the linker is missing.

```sh
git clone https://github.com/ghareebz/RustZip.git
cd RustZip
cargo run --locked
```

If you already have a checkout, run the last command from the project root. Use `cargo run --release --locked` for timing measurements. The first build downloads and compiles the dependencies listed in [Cargo.lock](Cargo.lock).

### Try a round trip

1. In **Compress File**, click **Select File** and open [sample_files/sample.txt](sample_files/sample.txt).
2. Click **Choose Output Path**, save as `target/sample.txt.rz`, then click **Compress**.
3. In **Decompress Archive**, click **Select .rz File** and open that archive.
4. Choose `target/sample.restored.txt` as the output, then click **Decompress**.
5. Check **Status** and **Statistics**. Compare the files from the project root using one of the commands below.

| Platform | Binary comparison | Expected result |
| --- | --- | --- |
| Windows PowerShell | `fc.exe /b sample_files\sample.txt target\sample.restored.txt` | No differences |
| Linux or macOS | `cmp sample_files/sample.txt target/sample.restored.txt` | No output and exit code 0 |

Use fresh output names on every run. RustZip refuses to overwrite an existing file. If the archive is next to the original, removing the `.rz` extension can suggest a path that is already taken.

## Member 3 handoff

**The GUI is already connected to both engines.** Start with the round trip above, then check the desktop behavior on the machine you will use for the demo. The automated tests cover the engines, file operations and statistics. The native dialogs and window behavior need a desktop check.

| Owner | Entry points | Responsibility |
| --- | --- | --- |
| Member 1 | [compression.rs](src/compression.rs) | Count bytes, build the shared Huffman tree, generate codes and pack bits. |
| Member 2 | [file_manager.rs](src/file_manager.rs) and [decompression.rs](src/decompression.rs) | Read and write archives, validate metadata, decode in chunks and compare restored files. |
| Member 3 | [main.rs](src/main.rs), [gui.rs](src/gui.rs) and [statistics.rs](src/statistics.rs) | Handle file selection, background work, status messages, statistics and the end-to-end demo. |

### Desktop checklist

- [ ] Cancel an open or save dialog. Confirm that the current selection stays intact.
- [ ] Compress and restore both the sample and a binary file. Compare each restored file with its original.
- [ ] Start a larger job. Check that the window repaints, the operation buttons stay disabled while busy and the controls return when the job finishes.
- [ ] Try an existing output name and a truncated archive. Check that **Status** shows the error, the existing file is unchanged and no partial restored file remains.
- [ ] Check the [statistics examples](#statistics-examples), including an empty file and an archive larger than its input.
- [ ] Capture a successful round trip and an error case for the team report. Keep personal paths out of shared screenshots.

### Where to make changes

In [gui.rs](src/gui.rs), `start_compression` and `start_decompression` move the selected paths into background threads. Each worker sends a result through an `mpsc` channel and requests a repaint. `poll_worker` updates the GUI on the UI thread. Keep file I/O off that thread.

| Function in `file_manager` | What the caller receives |
| --- | --- |
| `suggest_compressed_path(input)` | Appends `.rz` to the original filename. |
| `suggest_decompressed_path(archive)` | Removes a trailing `.rz` or appends `.restored`. |
| `compress_file(input, output)` and `decompress_file(input, output)` | `Result<OperationSummary, FileManagerError>`. On success, use `summary.output_path` and `summary.stats`. On failure, display the error. |
| `verify_restored_file(original, restored)` | `Ok(true)` for a byte-for-byte match, `Ok(false)` for different contents, or an I/O error. Both paths must be available. |

After decompressing, use **Verify against original** to select the source file for a byte-by-byte comparison. If compression increases the size, choose **Cancel** to discard the result or **Save anyway** to write it. The application excludes decision time from the elapsed time.

### Statistics examples

The file manager times reading, processing and writing. The GUI displays the last successful operation. Use the complete archive size, including the header, for both calculations.

- Compression ratio = original bytes / archive bytes.
- Space savings = (original bytes − archive bytes) / original bytes × 100%.

| Input | Archive size | Ratio | Space savings |
| --- | --- | --- | --- |
| Empty file | 23 bytes | N/A | N/A |
| 8,192 copies of the same byte | 1,050 bytes | 7.80:1 | 87.18% |

A tiny file or a file with nearly uniform byte frequencies can grow when the header exceeds the savings. Negative savings are expected in that case.

## Run the checks

From the repository root, run the same checks before sharing changes. Install missing tools with `rustup component add rustfmt clippy`.

```sh
cargo fmt --all -- --check
cargo check --locked
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
cargo build --release --locked
```

The current suite has **69 tests** across the following groups.

| Test group | Count | Coverage |
| --- | ---: | --- |
| [Compression](src/compression.rs) | 18 | Ties, prefix-free codes, packing across byte boundaries and frequency overflow |
| [Decompression](src/decompression.rs) | 6 | Split codes, impossible bit counts, truncated streams and decoded frequencies |
| [File management](src/file_manager.rs) | 5 | Streamed restoration, byte comparisons, output conflicts and cleanup after corruption |
| [Statistics](src/statistics.rs) | 3 | Positive savings, negative savings and empty input |
| [GUI](src/gui.rs) | 5 | File selection, tabs, confirmation and verification |
| [Integration](tests/integration_tests.rs) | 32 | File round trips, arbitrary binary data, archive layout and invalid inputs |

Use `cargo test --locked --lib` for unit tests or `cargo test --locked --test integration_tests` for the end-to-end file tests.

## How Huffman coding works

### Member 1 · Compression

1. `count_frequencies` counts raw bytes in a `HashMap<u8, u64>`. The encoder copies the counts into a 256-entry array indexed by byte value.
2. `build_huffman_tree` inserts a leaf for each nonzero count into a `BinaryHeap<Reverse<HuffmanNode>>`. Each merge takes the two smallest nodes, assigns the first to the left edge and the second to the right, then adds their frequencies.
3. `collect_codes` recursively follows left edges as zero and right edges as one. It pushes and pops bits on a borrowed path and copies the path at each leaf. The resulting table supports codes longer than a machine word.
4. `pack_bits` sums frequency × code length to reserve the payload, then looks up each byte's code directly. It fills each output byte from its most significant bit and leaves unused low bits at zero.

**Why ties are reproducible.** Active subtrees have disjoint sets of bytes. Ordering by frequency and then by the smallest byte in each subtree gives each active node a unique priority. Both engines use the same tree builder, so the frequency table is sufficient to reconstruct the tree.

**Why decoding is unambiguous.** Only leaves represent bytes. No code can be the prefix of another code, so a decoder can emit a byte as soon as it reaches a leaf.

**Rust ownership.** Each branch owns two children through `Box<HuffmanNode>`, which gives the recursive type a fixed size. Code generation borrows the tree and reuses a mutable path. For `k` distinct byte values the tree has at most `2k − 1` nodes, and the heap merges take `O(k log k)` time. There are at most 256 distinct byte values.

### Member 2 · Decompression and file I/O

1. `decompress_file` reads the version-specific header. `validated_tree` checks the size limit and frequency sum, rebuilds the tree and calculates the exact bit count required by its leaf depths.
2. The file manager checks the archive length. `Decoder::decode_chunk` follows one tree edge per bit, emits a byte at each leaf and resumes from the root. If a code spans two reads, the decoder keeps its place in the tree.
3. `Decoder::finish` checks that the last code is complete, the output size matches and every decoded frequency agrees with the header. The decoder also rejects nonzero padding.
4. The file manager writes to a temporary sibling and publishes the result only after validation. It uses a hard link when available and an exclusively created destination for the copy fallback.

Compression holds the input and packed payload in memory. File decompression uses buffered reads and writes. For in-memory use, [lib.rs](src/lib.rs) exposes `compression::compress`, `file_manager::serialize_archive`, `file_manager::parse_archive` and `decompression::decompress`.

### Worked example

For `aaabbc`, the frequencies are `a = 3`, `b = 2` and `c = 1`. Merging `c` and `b` produces a subtree of weight 3. The tie goes to `a` because its byte value is smaller than `b`.

| Byte | Code | Occurrences | Encoded bits |
| --- | --- | ---: | ---: |
| `a` | `0` | 3 | 3 |
| `b` | `11` | 2 | 4 |
| `c` | `10` | 1 | 2 |

The nine valid bits are `0 0 0 11 11 10`. The payload is `00011111 00000000` in binary or `1F 00` in hexadecimal. The final `c` spans two bytes. The decoder reads the first bit of the second byte and ignores its seven padding bits.

## Archive format

RustZip stores one file per archive. All multi-byte integers use little-endian byte order. The end of each range is exclusive.

### Version 2 (new archives)

Bytes 0?12 match the legacy layout below except that byte 4 is 2. Bytes 13?20 store the valid bit count (u64). Bytes 21?22 store the number of distinct symbols (u16, at most 256). Each entry contains one symbol byte followed by a nonzero little-endian count. Counts use 1 byte for original sizes through 255, 2 through 65,535, and 4 through 100 MiB. The packed payload follows the last entry. The header occupies 23 to 1,303 bytes. Older builds cannot read v2.

### Version 1 (read only)

| Byte range | Field | Representation |
| --- | --- | --- |
| `0..4` | Magic | ASCII `RZIP` |
| `4..5` | Version | `1` |
| `5..13` | Original size | `u64` in bytes |
| `13..2061` | Byte frequencies | 256 × `u64`, ordered by byte value |
| `2061..2069` | Valid bits | `u64`, excluding padding |
| `2069..` | Payload | Exactly `ceil(valid_bits / 8)` bytes, MSB first |

- **Size limit.** The original or restored file may contain up to 100 MiB (104,857,600 bytes). The reader allows up to 2,069 extra bytes for legacy headers.
- **Empty input.** All counts are zero and the archive contains only the header.
- **One distinct byte.** Each occurrence has the one-bit code `0`.
- **Integrity.** Neither format stores a checksum. Reordered bytes can have the same size and frequency table. Compare with the original when an exact match must be confirmed.
- **File metadata.** The archive omits filenames and permissions. The user chooses a new destination when restoring.
