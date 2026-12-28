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
dicomaudit check <ROOT> [--splits train,val,test] [--split-map FILE] [--format text|json|sarif]
                        [--hash-threshold N] [--no-pixels] [--orientation-tolerant] [--fail-on error|warning|never]
                        [--show-ids]
```

The expected layout is `ROOT/<split>/**/*.dcm`. The split is the first directory under `ROOT`; class subfolders are allowed and ignored. Files placed directly in `ROOT` are ignored.

| Option | Meaning |
|---|---|
| `--splits a,b` | Only audit these split directories. Each must exist. Cannot be combined with `--split-map`. |
| `--split-map FILE` | JSON object `{"relative/path.dcm": "train", ...}`. Paths are relative to `ROOT`. Use it when the dataset is not laid out by folder. Every listed file must exist; entries are used whatever their extension. |
| `--format` | `text` (default), `json` or `sarif` (SARIF 2.1.0). See [docs/output-schema.md](docs/output-schema.md) and [SARIF output](#sarif-output). |
| `--hash-threshold N` | Maximum Hamming distance between 64-bit perceptual hashes, 0 to 32. Default 2. |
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

### Dataset summary

`dicomaudit stats <ROOT>` counts files, patients, studies, series, instances, frames and modalities per split, with no pass/fail logic. It takes `--splits` and `--split-map` like `check`, and `--format text|json|markdown`. Pixel data is not decoded. Patient counts are numbers only; identifiers are never printed. Unreadable files are counted in their own column. Files without a `PatientID` are counted in `No PatientID` and not as patients. The `Total` row counts distinct values over the whole dataset, so a patient present in two splits counts once there. The JSON shape is in [docs/output-schema.md](docs/output-schema.md).

```text
$ dicomaudit stats demo --format markdown
| Split | Files | Unreadable | Patients | No PatientID | Studies | Series | Instances | Frames | Modalities |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| test | 2 | 0 | 2 | 0 | 2 | 2 | 2 | 2 | unknown 2 |
| train | 4 | 0 | 3 | 0 | 4 | 4 | 4 | 4 | unknown 4 |
| val | 4 | 1 | 3 | 0 | 3 | 3 | 3 | 3 | unknown 3 |
| Total | 10 | 1 | 7 | 0 | 8 | 9 | 9 | 9 | unknown 9 |
```

The demo files carry no `Modality` tag, so they show as `unknown`. Exit code is 0, or 2 for usage and I/O errors.

### Exit codes

| Code | Meaning |
|---|---|
| 0 | No finding at or above the `--fail-on` severity. |
| 1 | At least one finding at or above the `--fail-on` severity. |
| 2 | Usage error or I/O error (missing root, unknown split, bad split map, unwritable stdout). |

## Creating a split

`dicomaudit split` reads the headers under `ROOT` (any layout, every `*.dcm` file) and writes a split map that `check --split-map` accepts. Files are grouped so that no group is spread over two splits, then whole groups are assigned to splits to match the ratios by file count.

```sh
dicomaudit split <ROOT> [--ratios 0.7,0.15,0.15] [--names train,val,test] [--seed N]
                        [--group-by patient|study] [--output FILE]
dicomaudit check <ROOT> --split-map map.json
```

Files are grouped by union-find over `PatientID` (with the issuer, as in `check`), `StudyInstanceUID`, `SeriesInstanceUID`, `FrameOfReferenceUID` and `SOPInstanceUID`, so files linked through any of these end up in the same split. With `--group-by study` the patient is not used, so one patient can appear in several splits and `check` will report `patient-overlap`. The output is deterministic: the same files, options and `--seed` give byte-identical JSON; the seed only breaks ties between groups of equal size.

Progress and warnings go to stderr, the map to stdout (or `--output`). Unreadable files are skipped and counted. Files without the grouping key (`PatientID`, or `StudyInstanceUID` with `--group-by study`) are each their own group and are counted in a warning. If one group is more than twice the target size of the split it lands in, a warning names the group by a hash prefix and its file count; the output is still written. Exit code is 0 on success and 2 for usage or I/O errors.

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
| `burned-in-annotation` | warning | `BurnedInAnnotation` (0028,0301) is `YES`: the pixels may contain text with patient data. One finding lists all such files. |
| `mixed-modality` | warning | One `SeriesInstanceUID` whose files carry more than one `Modality`. Files without `Modality` are ignored. |
| `inconsistent-series-geometry` | warning | Within one series, files differ from the most common value in `Rows`/`Columns`, `PixelSpacing` or `ImageOrientationPatient` (tolerance 0.001 per component). Only the outlier files are listed. Multi-frame files keep spacing and orientation in functional groups, which are not read, so those attributes are skipped when absent from the main dataset. |
| `duplicate-instance-number` | info | Two files with different SOP Instance UIDs share an `InstanceNumber` within one series. |
| `undecodable-pixels` | warning | Pixel data could not be decoded or hashed, with the reason. This includes files with no Pixel Data and images with no contrast. |
| `acquisition-confounder` | info | A scanner (Manufacturer plus ManufacturerModelName), site (InstitutionName) or station (StationName) appears in only one split while the dataset has other values. A model can learn the scanner instead of the finding. Never fails the run, because `--fail-on` has no `info` level. See below. |
| `unreadable-file` | warning | The file is not valid DICOM or is truncated, with the parse error. |
| `insufficient-splits` | warning | Fewer than two splits were found (or no files at all), so a leakage audit cannot say anything. |

A missing `StudyInstanceUID`, `SeriesInstanceUID` or `FrameOfReferenceUID` never links two files.

### Acquisition confounders

The text report ends with a per-split count table for each of scanner, site and station that at least one file carries:

```
acquisition: scanner (3 of 3 files have the tag)
  value            train  val
  GE / Revolution      2    0
  Siemens / Flash      0    1
```

An attribute is evaluated only when at least 80 percent of the readable files have the tag and the dataset has two or more splits. Files without the tag are counted in a `(missing)` row. Values are compared trimmed and case-insensitively. The same table is in the JSON report under `summary.acquisition`.


Only files with the extension `.dcm` (any case) are read in folder mode. DICOM files without that extension but with the `DICM` preamble are out of scope for v0.1. Symbolic links are not followed.

### How pixel matching works

1. The middle frame is decoded (frame index `(n - 1) / 2` of `n` frames). Multi-channel images are averaged to one channel.
2. Samples are windowed to their 1st to 99th percentile and scaled to 0..1, which makes the result independent of the stored bit depth (8, 12 or 16 bit) and of a linear intensity change. Images with no contrast are reported as `undecodable-pixels`.
3. A 64-bit difference hash (dHash, 9x8 box-filtered grid) and a 16x16 thumbnail are stored per image.
4. Candidate pairs are found with a multi-index Hamming search (the 64 bits are split into `threshold + 1` chunks and only hashes sharing a chunk are compared), not an all-pairs scan. A quadratic version exists only as a test oracle.
5. A candidate is reported only if its thumbnails differ by at most 0.05 on average (0..1 scale).
6. With `--orientation-tolerant`, each image also gets the dHashes of its 7 rotated and mirrored versions (computed from the transformed pixels). These are used as queries against the normal index, so the index does not grow. A match is confirmed by comparing the thumbnail of one image, transformed the same way, with the other, and the finding message names the transform (for example `(one image rotated by 90 degrees)`). Cross-split matches stay direct pairs. This costs 7 extra resize passes per image and 56 bytes of memory per image.
7. Each confirmed pair that spans two splits is reported as its own error finding, so unrelated images are never chained into one large group. Matches inside a single split are grouped into clusters and reported as info.

Distances (out of 64 bits) measured on synthetic data, which led to an earlier default of 8: on 800 synthetic copies (resized to 40 to 160 pixels, with up to 3 blur passes), the largest hash distance was 8 and the 95th percentile was 3. The confirmation limit of 0.05 sits between the largest copy difference (0.043) and the smallest difference among unrelated pairs with a matching hash (0.050). These numbers come from synthetic images only. A test on real CT scans (below) showed that 8 produces many false matches on real data, so the default is now 2.

Decoding relies on `dicom-pixeldata` with its default decoders. Tests cover uncompressed Implicit VR Little Endian, Explicit VR Little Endian and Explicit VR Big Endian files. Compressed transfer syntaxes are not covered by tests in this repository.

## SARIF output

`--format sarif` writes a SARIF 2.1.0 log with one run, for code-scanning tools. Rule ids are the rule names above, severities map to `error`, `warning` and `note`, and each result lists the involved files (paths relative to `ROOT`, with forward slashes). The linking key is in `properties.key`, hashed unless `--show-ids` is given. The output has not been checked against the official SARIF JSON schema. A GitHub Actions example is in [examples/github-actions.yml](examples/github-actions.yml); it has not been run.

## PHI hygiene

Patient identifiers are not printed by default. The `key` of a `patient-overlap` finding is the first 8 hex characters of the SHA-256 of the normalised identifier (no salt), so the same patient has the same key in every run. A short unsalted hash of a guessable identifier can still be guessed, so treat the output as sensitive anyway. `--show-ids` prints the normalised value instead.

Institution and station names are treated the same way: an 8-hex SHA-256 prefix unless `--show-ids` is given. Manufacturer and model are printed as they are.

File paths and DICOM UIDs are printed as they are. Absolute paths are not included in reports.

## Limits

- This is not a medical device and not a de-identification tool.
- Header checks are only as good as the headers. Patients re-enrolled under a new ID, anonymised datasets with regenerated UIDs, or missing tags cannot be linked.
- A clean report is not proof that there is no leakage.
- A file with an `IssuerOfPatientID` and a file of the same patient without one get different keys.
- Perceptual matching can produce false positives (visually similar but distinct images) and false negatives (cropped copies, and rotated or mirrored copies unless `--orientation-tolerant` is given).
- Observed on synthetic data: 20,000 generated images made of random smooth blobs, all with different patients, produced 30 spurious pixel clusters (20 across splits, 10 within a split).
- Observed on real CT data: 280 slices from 14 patients of the LIDC-IDRI collection (The Cancer Imaging Archive, CC BY 3.0; 20 central slices per patient, split by patient into 8 train, 3 val and 3 test patients, so no real leakage). The header checks reported nothing, as they should. The pixel check at the default threshold of 8 reported 5 cross-split clusters containing 175 of the 280 files, all false positives: clusters grow by chaining, and similar-looking slices of different patients link them. At `--hash-threshold 4` it reported 2 clusters with 25 files. That run used the old transitive clustering. Re-run on the same data after cross-split matches became direct pairs: threshold 4 reported 6 false cross-split pairs involving 7 files, threshold 8 reported 126 pairs involving 78 files, and threshold 2 (now the default) reported none. Treat `pixel-near-duplicate` findings on CT data as leads to inspect, not proof.
- On the same real data, copies planted with new IDs (10 each) were found at thresholds 4 to 16 for exact copies, resized and blurred copies, noise and brightness changes. Copies cropped to 90% and copies rotated by 90 degrees were not found (0 of 10 each; at thresholds 8 to 16 one rotated copy was found). Those rotation runs predate `--orientation-tolerant`, which has been tested on synthetic data only, not on real scans. Second run on the same data (merged build, 10 planted copies per kind): at thresholds 2, 4 and 8, all 10 exact, resized and blurred, noisy and brightened copies were found; 0 of 10 cropped copies were found at any setting; rotated copies were found 10 of 10 with `--orientation-tolerant` and 0 of 10 without it at thresholds 2 and 4 (2 of 10 at threshold 8). With `--orientation-tolerant` on the clean dataset, threshold 4 reported 39 false cross-split pairs involving 22 files.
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
