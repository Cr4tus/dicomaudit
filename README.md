# dicomaudit

`dicomaudit` checks a DICOM image dataset for leakage between its train, validation and test splits. It is a command-line tool written in Rust.

Status: v0.1, early. Not published to crates.io. Not a medical device.

## The problem

If images of the same patient end up in more than one split, a model is evaluated on patients it has already seen. The reported accuracy is then too high, and a model can look safe when it is not. Leakage often hides in the DICOM headers: two different slices or studies of one patient share no pixels, so a pixel-level duplicate finder cannot link them. Only the `PatientID`, `StudyInstanceUID` and similar tags connect them.

`dicomaudit` reads those headers and also compares pixels, and reports every link it finds between splits.

[`labelint`](https://crates.io/crates/labelint) is a separate linter for general computer-vision datasets that finds pixel-level duplicates across splits. In a test with `labelint` 0.18.0, a folder of `.dcm` files was not loaded ("no images in class folders"), and it cannot link images by `PatientID`. The two tools are complementary; `dicomaudit` does not lint labels.

## Install

```sh
cargo install --path .
```

## Usage

```sh
dicomaudit check <ROOT> [--splits train,val,test] [--split-map FILE] [--format text|json]
                        [--hash-threshold N] [--no-pixels] [--orientation-tolerant] [--fail-on error|warning|never]
                        [--show-ids]
```

The expected layout is `ROOT/<split>/**/*.dcm`. The split is the first directory under `ROOT`; class subfolders are allowed and ignored. Files placed directly in `ROOT` are ignored.

| Option | Meaning |
|---|---|
| `--splits a,b` | Only audit these split directories. Each must exist. Cannot be combined with `--split-map`. |
| `--split-map FILE` | JSON object `{"relative/path.dcm": "train", ...}`. Paths are relative to `ROOT`. Use it when the dataset is not laid out by folder. Every listed file must exist; entries are used whatever their extension. |
| `--format` | `text` (default) or `json`. See [docs/output-schema.md](docs/output-schema.md). |
| `--hash-threshold N` | Maximum Hamming distance between 64-bit perceptual hashes, 0 to 32. Default 4. |
| `--no-pixels` | Skip pixel decoding and the near-duplicate check. Header checks only; much faster. |
| `--orientation-tolerant` | Also find copies that are rotated by 90, 180 or 270 degrees or mirrored (7 transforms). Off by default: it adds scan time and, on synthetic data, many more matches. See "How pixel matching works". |
| `--fail-on` | Lowest severity that makes the exit code 1: `error` (default), `warning` or `never`. |
| `--show-ids` | Print raw `PatientID` values instead of hash prefixes. |

### Example

The dataset below was generated with `DICOMAUDIT_GEN_DIR=<dir> cargo test --test generate demo -- --ignored`. It contains planted leaks: an exact pixel copy, a resized and blurred copy, one patient with images in two splits, one study in two splits, and a broken file.

```text
$ dicomaudit check demo
Scanned 10 files in 3 splits (test: 2, train: 4, val: 4)

unreadable-file (1)
  [warning] not valid DICOM or truncated: Could not read from file <file>: failed to fill whole buffer
    val/broken.dcm

patient-overlap (1)
  [error] patient appears in 2 splits: train, val
    key: 55579b55
    train/anna_ct1.dcm
    train/img02.dcm
    val/anna_ct2.dcm

study-overlap (1)
  [error] study appears in 2 splits: test, train
    key: 1.2.3.4
    test/s2.dcm
    train/s1.dcm

pixel-near-duplicate (2)
  [error] 2 images with near-identical pixels across splits: test, train
    test/img02_resized_blurred.dcm
    train/img02.dcm
  [error] 2 images with near-identical pixels across splits: train, val
    train/img01.dcm
    val/img01_copy.dcm

Summary: 4 errors, 1 warning, 0 info in 0.01s
```

### Exit codes

| Code | Meaning |
|---|---|
| 0 | No finding at or above the `--fail-on` severity. |
| 1 | At least one finding at or above the `--fail-on` severity. |
| 2 | Usage error or I/O error (missing root, unknown split, bad split map, unwritable stdout). |

## Rules

Every finding has a stable rule id, a severity, a message and the files involved. Paths are relative to `ROOT`.

| Rule | Severity | What it checks |
|---|---|---|
| `patient-overlap` | error | The same `PatientID` (0010,0020) occurs in two or more splits. Values are trimmed and case-folded. When `IssuerOfPatientID` (0010,0021) is present it is part of the key. |
| `missing-patient-id` | warning | Files with no `PatientID` (or only whitespace). They cannot be checked for patient overlap and are never silently skipped. |
| `study-overlap` | error | The same `StudyInstanceUID` in two or more splits. |
| `series-overlap` | error | The same `SeriesInstanceUID` in two or more splits. |
| `frame-of-reference-overlap` | error | The same `FrameOfReferenceUID` in two or more splits. |
| `sop-instance-duplicate` | error / warning | The same `SOPInstanceUID` in more than one file: error across splits, warning within one split. |
| `pixel-near-duplicate` | error / info | Images whose perceptual hashes are within `--hash-threshold` and that pass a pixel-level confirmation: error across splits, info within one split. |
| `undecodable-pixels` | warning | Pixel data could not be decoded or hashed, with the reason. This includes files with no Pixel Data and images with no contrast. |
| `unreadable-file` | warning | The file is not valid DICOM or is truncated, with the parse error. |
| `insufficient-splits` | warning | Fewer than two splits were found (or no files at all), so a leakage audit cannot say anything. |

A missing `StudyInstanceUID`, `SeriesInstanceUID` or `FrameOfReferenceUID` never links two files.

Only files with the extension `.dcm` (any case) are read in folder mode. DICOM files without that extension but with the `DICM` preamble are out of scope for v0.1. Symbolic links are not followed.

### How pixel matching works

1. The middle frame is decoded (frame index `(n - 1) / 2` of `n` frames). Multi-channel images are averaged to one channel.
2. Samples are windowed to their 1st to 99th percentile and scaled to 0..1, which makes the result independent of the stored bit depth (8, 12 or 16 bit) and of a linear intensity change. Images with no contrast are reported as `undecodable-pixels`.
3. A 64-bit difference hash (dHash, 9x8 box-filtered grid) and a 16x16 thumbnail are stored per image.
4. Candidate pairs are found with a multi-index Hamming search (the 64 bits are split into `threshold + 1` chunks and only hashes sharing a chunk are compared), not an all-pairs scan. A quadratic version exists only as a test oracle.
5. A candidate is reported only if its thumbnails differ by at most 0.05 on average (0..1 scale).
6. With `--orientation-tolerant`, each image also gets the dHashes of its 7 rotated and mirrored versions (computed from the transformed pixels). These are used as queries against the normal index, so the index does not grow. A match is confirmed by comparing the thumbnail of one image, transformed the same way, with the other, and the finding message names the transform (for example `(one image rotated by 90 degrees)`). Cross-split matches stay direct pairs. This costs 7 extra resize passes per image and 56 bytes of memory per image.
7. Each confirmed pair that spans two splits is reported as its own error finding, so unrelated images are never chained into one large group. Matches inside a single split are grouped into clusters and reported as info.

Distances (out of 64 bits) measured on synthetic data, which led to an earlier default of 8: on 800 synthetic copies (resized to 40 to 160 pixels, with up to 3 blur passes), the largest hash distance was 8 and the 95th percentile was 3. The confirmation limit of 0.05 sits between the largest copy difference (0.043) and the smallest difference among unrelated pairs with a matching hash (0.050). These numbers come from synthetic images only. A test on real CT scans (below) showed that 8 produces many false matches on real data, so the default is now 4.

Decoding relies on `dicom-pixeldata` with its default decoders. Tests cover uncompressed Implicit VR Little Endian, Explicit VR Little Endian and Explicit VR Big Endian files. Compressed transfer syntaxes are not covered by tests in this repository.

## PHI hygiene

Patient identifiers are not printed by default. The `key` of a `patient-overlap` finding is the first 8 hex characters of the SHA-256 of the normalised identifier (no salt), so the same patient has the same key in every run. A short unsalted hash of a guessable identifier can still be guessed, so treat the output as sensitive anyway. `--show-ids` prints the normalised value instead.

File paths and DICOM UIDs are printed as they are. Absolute paths are not included in reports.

## Limits

- This is not a medical device and not a de-identification tool.
- Header checks are only as good as the headers. Patients re-enrolled under a new ID, anonymised datasets with regenerated UIDs, or missing tags cannot be linked.
- A clean report is not proof that there is no leakage.
- A file with an `IssuerOfPatientID` and a file of the same patient without one get different keys.
- Perceptual matching can produce false positives (visually similar but distinct images) and false negatives (cropped copies, and rotated or mirrored copies unless `--orientation-tolerant` is given).
- Observed on synthetic data: 20,000 generated images made of random smooth blobs, all with different patients, produced 30 spurious pixel clusters (20 across splits, 10 within a split).
- Observed on real CT data: 280 slices from 14 patients of the LIDC-IDRI collection (The Cancer Imaging Archive, CC BY 3.0; 20 central slices per patient, split by patient into 8 train, 3 val and 3 test patients, so no real leakage). The header checks reported nothing, as they should. The pixel check at the default threshold of 8 reported 5 cross-split clusters containing 175 of the 280 files, all false positives: clusters grow by chaining, and similar-looking slices of different patients link them. At `--hash-threshold 4` it reported 2 clusters with 25 files. That run used the old transitive clustering. Since then cross-split matches are reported as direct pairs and the default is 4; this has not been re-measured on the real data. Treat `pixel-near-duplicate` findings on CT data as leads to inspect, not proof.
- On the same real data, copies planted with new IDs (10 each) were found at thresholds 4 to 16 for exact copies, resized and blurred copies, noise and brightness changes. Copies cropped to 90% and copies rotated by 90 degrees were not found (0 of 10 each; at thresholds 8 to 16 one rotated copy was found). Those rotation runs predate `--orientation-tolerant`, which has been tested on synthetic data only, not on real scans.
- On the synthetic 20,000-file set described above, `--orientation-tolerant` raised the number of spurious findings from 13 to 165 (123 errors, 42 info). The synthetic images are simple blobs, so many look alike under some rotation; real scans were not measured. Review these findings as leads.
- Header checks on real data: two patients whose slices were split across train and val were reported as `patient-overlap`, `study-overlap`, `series-overlap` and `frame-of-reference-overlap`, and nothing else was reported with `--no-pixels`.
- Files are read-only: the tool never modifies, moves or deletes anything in the dataset.

## Performance

Measured on one machine (10 cores, macOS, release build, warm file cache) with 20,000 generated 64x64 16-bit files (234 MB):

| Run | Time |
|---|---|
| `--no-pixels`, 1 thread | 0.86 s |
| `--no-pixels`, 10 threads | 0.22 s |
| default, 1 thread | 7.96 s |
| default, 10 threads | 4.88 s |

The same files with `--orientation-tolerant` took about 5.6 to 6.5 s with 10 threads (the two runs differed by more than the effect) and 10.1 s with 1 thread. Results are identical for any thread count. Real scans are larger than these files, so expect decoding to dominate.

## Development

```sh
cargo fmt --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --all-features
```

Test fixtures are generated at test time; no DICOM files are committed.

## License

MIT. See [LICENSE](LICENSE).
