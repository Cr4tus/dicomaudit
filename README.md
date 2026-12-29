# dicomaudit

[![CI](https://github.com/Cr4tus/dicomaudit/actions/workflows/ci.yml/badge.svg)](https://github.com/Cr4tus/dicomaudit/actions/workflows/ci.yml)

`dicomaudit` checks a folder of DICOM images for leakage between the train, validation and test splits. It is a command-line tool written in Rust.

Status: v0.1, early. Not published to crates.io. Not a medical device.

## Why

A patient usually has many scans. If some of them land in the training set and others in the test set, the model is tested on a patient it has already seen, and the accuracy you measure is too high. The model can look safe when it is not.

Most of this leakage is invisible in the pixels. Two slices of one patient look different, so a tool that only compares images will not link them. The link is in the DICOM headers, in tags such as `PatientID` and `StudyInstanceUID`. `dicomaudit` reads those headers and also compares pixels, so it catches both kinds.

[`labelint`](https://crates.io/crates/labelint) is a separate linter for general computer-vision datasets that finds pixel-level duplicates across splits. In a test with `labelint` 0.18.0, a folder of `.dcm` files was not loaded ("no images in class folders"), and it cannot link images by `PatientID`. The two tools are complementary; `dicomaudit` does not lint labels.

## Install

```sh
cargo install --path .
```

## Quick start

Lay the data out as `ROOT/<split>/**/*.dcm`, for example `data/train/`, `data/val/` and `data/test/`. Subfolders (such as class folders) are allowed.

```sh
dicomaudit check data
```

If your data is not laid out by folder, write a JSON file that maps each path to a split and pass it with `--split-map`:

```sh
dicomaudit check data --split-map map.json   # {"patients/a1.dcm": "train", "patients/b7.dcm": "test"}
```

The example below uses a small generated dataset with planted leaks: an exact pixel copy, a resized and blurred copy, one patient in two splits, one study in two splits, and a broken file. You can generate it from a checkout of this repository with `DICOMAUDIT_GEN_DIR=<dir> cargo test --test generate demo -- --ignored`, which writes the `train`, `val` and `test` folders into `<dir>`; the output below calls that folder `demo`.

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
  [error] near-identical pixels across splits: test, train
    test/img02_resized_blurred.dcm
    train/img02.dcm
  [error] near-identical pixels across splits: train, val
    train/img01.dcm
    val/img01_copy.dcm

Summary: 4 errors, 1 warning, 0 info in 0.02s
```

The exit code is 0 when nothing at or above `--fail-on` was found, 1 when something was, and 2 for a usage or I/O error (missing root, unknown split, bad split map). That makes it usable as a CI gate.

## How it works

`check` runs three groups of checks.

**Header checks.** Every DICOM file carries tags that say who the patient is and which scan it belongs to. The tool reads them without decoding the image and groups files by `PatientID` (plus `IssuerOfPatientID` when present), `StudyInstanceUID`, `SeriesInstanceUID`, `FrameOfReferenceUID` and `SOPInstanceUID`. A value that shows up in two splits is a finding. These checks are exact and fast, and `--no-pixels` runs only these.

**Pixel check.** This finds copies that have new IDs, which the headers cannot show.

1. The middle frame is decoded and its values are scaled to 0..1 between the 1st and 99th percentile. This removes the effect of bit depth and of a simple brightness change.
2. The image is shrunk to a 9x8 grid and, for each cell, the tool records whether it is brighter than its right-hand neighbour. That gives a 64-bit fingerprint (a difference hash) that stays almost the same after resizing, blur, noise or a brightness change. A 16x16 thumbnail is kept as well.
3. Two images are candidates when their fingerprints differ in at most `--hash-threshold` bits (default 2). To avoid comparing every pair, the fingerprint is cut into chunks and only images that share a chunk are compared.
4. A candidate is reported only if the two thumbnails also differ by at most 0.05 on average.
5. Each match across two splits is reported as its own pair of files. Matches inside one split are grouped and reported as info.

With `--orientation-tolerant` the tool also looks for copies that are rotated by 90, 180 or 270 degrees or mirrored. It is off by default because it costs time and adds false matches.

**Metadata checks.** These read headers only: burned-in text, series that mix modalities, series whose size, spacing or orientation changes, repeated instance numbers, and scanners or sites that appear in only one split. A model can learn the scanner instead of the disease, so the last check matters for dataset design.

## Rules

Every finding has a rule id, a severity, a message and the files involved. Paths are relative to `ROOT`.

| Rule | Severity | What it checks |
|---|---|---|
| `patient-overlap` | error | The same patient in two or more splits. Values are trimmed and case-folded. |
| `study-overlap` | error | The same `StudyInstanceUID` in two or more splits. |
| `series-overlap` | error | The same `SeriesInstanceUID` in two or more splits. |
| `frame-of-reference-overlap` | error | The same `FrameOfReferenceUID` in two or more splits. |
| `sop-instance-duplicate` | error / warning | The same `SOPInstanceUID` in more than one file: error across splits, warning within one split. |
| `pixel-near-duplicate` | error / info | Near-identical pixels: error across splits, info within one split. |
| `missing-patient-id` | warning | A file with no `PatientID`. It cannot be checked for patient overlap and is never silently skipped. |
| `burned-in-annotation` | warning | `BurnedInAnnotation` (0028,0301) is `YES`: the pixels may contain text with patient data. |
| `mixed-modality` | warning | One series whose files carry more than one `Modality`. |
| `inconsistent-series-geometry` | warning | In one series, files differ from the most common `Rows`/`Columns`, `PixelSpacing` or `ImageOrientationPatient` (tolerance 0.001). Nothing is reported unless one value covers more than half of the series, which keeps 3-plane localizer series quiet. Multi-frame files keep spacing and orientation in functional groups, which are not read. |
| `duplicate-instance-number` | info | Two files with different SOP Instance UIDs share an `InstanceNumber` in one series. |
| `acquisition-confounder` | info | A scanner, site or station used for at least 2 patients appears in only one split. See below. |
| `undecodable-pixels` | warning | Pixel data could not be decoded or hashed, or the image has no contrast. Segmentations, reports and radiotherapy objects (`SEG`, `SR`, `PR`, `KO`, `DOC`, `REG`, `RTSTRUCT`, `RTPLAN`, `RTDOSE`) are not hashed. |
| `unreadable-file` | warning | The file is not valid DICOM or is truncated. |
| `insufficient-splits` | warning | Fewer than two splits were found, so no leakage check is possible. |

A missing `StudyInstanceUID`, `SeriesInstanceUID` or `FrameOfReferenceUID` never links two files. In folder mode only files ending in `.dcm` (any case) are read, and symbolic links are not followed.

### Acquisition confounders

The text report ends with a table that counts each scanner (manufacturer plus model), site and station per split:

```text
acquisition: scanner (3 of 3 files have the tag)
  value            train  val
  GE / Revolution      2    0
  Siemens / Flash      0    1
```

An attribute is checked only when at least 80 percent of the readable files have the tag and there are two or more splits. A value is reported only if at least 2 different patients carry it, because a scanner that scanned one patient is in one split by definition. Segmentation, report and radiotherapy files are left out of the table. The table is also in the JSON report under `summary.acquisition`. The rule is info only, so it never fails the run.

## Options for `check`

```sh
dicomaudit check <ROOT> [--splits train,val,test] [--split-map FILE] [--format text|json|sarif]
                        [--hash-threshold N] [--no-pixels] [--orientation-tolerant]
                        [--fail-on error|warning|never] [--show-ids]
```

| Option | Meaning |
|---|---|
| `--splits a,b` | Only audit these split folders. Each must exist. Cannot be combined with `--split-map`. |
| `--split-map FILE` | JSON object `{"relative/path.dcm": "train", ...}` with paths relative to `ROOT`. Every listed file must exist. |
| `--format` | `text` (default), `json` or `sarif`. The JSON shape is in [docs/output-schema.md](docs/output-schema.md). |
| `--hash-threshold N` | Maximum number of differing bits between two fingerprints, 0 to 32. Default 2. |
| `--no-pixels` | Skip the pixel check. Much faster. |
| `--orientation-tolerant` | Also find rotated and mirrored copies. Off by default. |
| `--fail-on` | Lowest severity that makes the exit code 1: `error` (default), `warning` or `never`. |
| `--show-ids` | Print raw patient, institution and station values instead of hash prefixes. |

## Other commands

### `stats`: dataset summary

`dicomaudit stats <ROOT>` counts files, patients, studies, series, instances, frames and modalities per split. It does not decode pixels and never prints patient IDs. It takes `--splits`, `--split-map` and `--format text|json|markdown`. The markdown output is a table you can paste into a dataset card.

```text
$ dicomaudit stats demo --format markdown
| Split | Files | Unreadable | Patients | No PatientID | Studies | Series | Instances | Frames | Modalities |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| test | 2 | 0 | 2 | 0 | 2 | 2 | 2 | 2 | unknown 2 |
| train | 4 | 0 | 3 | 0 | 4 | 4 | 4 | 4 | unknown 4 |
| val | 4 | 1 | 3 | 0 | 3 | 3 | 3 | 3 | unknown 3 |
| Total | 10 | 1 | 7 | 0 | 8 | 9 | 9 | 9 | unknown 9 |
```

The demo files have no `Modality` tag, so they show as `unknown`. The Total row counts distinct values, so a patient who is in two splits counts once there.

### `split`: write a split without leakage

`dicomaudit split <ROOT>` reads the headers under `ROOT` (any layout) and writes a split map that `check --split-map` accepts. Files linked through any of the IDs above end up in the same split, and whole groups are then assigned to splits to match the ratios by file count.

```sh
dicomaudit split <ROOT> [--ratios 0.7,0.15,0.15] [--names train,val,test] [--seed N]
                        [--group-by patient|study] [--output FILE]
dicomaudit check <ROOT> --split-map map.json
```

- The same files, options and `--seed` give byte-identical output. The seed only breaks ties between groups of equal size.
- `--group-by study` ignores the patient, so one patient can land in several splits and `check` will then report `patient-overlap`.
- The map goes to stdout (or `--output`). Progress and warnings go to stderr.
- A file without the grouping key is its own group and is counted in a warning. If one group is more than twice the target size of the split it lands in, a warning names it by a hash prefix. The map is still written.

## SARIF and CI

`--format sarif` writes a SARIF 2.1.0 log for code-scanning tools. Rule ids are the rule names, severities map to `error`, `warning` and `note`, and each result lists the files involved (paths relative to `ROOT`). The linking key is in `properties.key`, hashed unless `--show-ids` is given. Two outputs from real data (93 and 171 results) were validated against the official SARIF 2.1.0 schema with no errors. A GitHub Actions example is in [examples/github-actions.yml](examples/github-actions.yml); it has not been run.

## Privacy

DICOM files contain patient data, so the tool avoids printing it. A patient key is the first 8 hex characters of the SHA-256 of the normalised ID, with no salt. Institution and station names are shortened the same way. `--show-ids` prints the real values. A short unsalted hash of an ID that is easy to guess can be guessed, so treat reports as sensitive anyway. Manufacturer and model are printed as they are. File paths and DICOM UIDs are printed as they are, and absolute paths are never included.

The tool is read-only: it never modifies, moves or deletes anything in the dataset.

## Limits and measurements

- A clean report is not proof that there is no leakage. Header checks are only as good as the headers: a patient re-enrolled under a new ID, anonymised data with regenerated UIDs, or missing tags cannot be linked.
- The pixel check finds visually similar images, so it can report two different images that look alike. Treat `pixel-near-duplicate` as a lead to inspect.
- It does not find cropped copies. Rotated and mirrored copies are found only with `--orientation-tolerant`.
- Decoding uses `dicom-pixeldata`. Tests cover uncompressed Implicit VR Little Endian, Explicit VR Little Endian and Explicit VR Big Endian files. Compressed transfer syntaxes are not covered by tests here.
- The metadata rules, `split`, `stats` and SARIF were also run on 1,260 real files (41 patients, 6 TCIA collections, mostly MR plus some CT and SEG). Not covered: site and station values (TCIA removes them), real `BurnedInAnnotation=YES` data, multi-frame files, `--group-by study` and `--orientation-tolerant`.
- Localizer (scout) images from different patients can still match each other in the pixel check.

**Real CT test.** 280 slices from 14 patients of the LIDC-IDRI collection (The Cancer Imaging Archive, CC BY 3.0; 20 central slices per patient), split by patient into 8 train, 3 val and 3 test patients, so there was no real leakage.

- The header checks reported nothing. When two patients' slices were split across train and val, they reported exactly those two patients (`patient-overlap`, `study-overlap`, `series-overlap` and `frame-of-reference-overlap`).
- On the clean set the pixel check reported 126 false pairs (78 files) at threshold 8, 6 pairs (7 files) at threshold 4, and none at threshold 2. That is why the default is 2. (An earlier version grouped matches into clusters; it reported 5 clusters covering 175 of the 280 files at threshold 8.)
- Copies planted with new IDs, 10 of each kind: at thresholds 2, 4 and 8 all 10 exact, resized and blurred, noisy and brightened copies were found. 0 of 10 cropped copies were found. Rotated copies were found 10 of 10 with `--orientation-tolerant` and 0 of 10 without it at thresholds 2 and 4.
- With `--orientation-tolerant` on the clean set, threshold 4 reported 39 false pairs (22 files). This was not measured at the default of 2.

**Synthetic data.** On 20,000 generated images with different patients, the default reported 4 spurious findings and `--orientation-tolerant` reported 50 (38 errors, 12 info). The images are simple blobs, so the number says little about real scans.

## Performance

Measured on one machine (10 cores, macOS, release build, warm file cache) with 20,000 generated 64x64 16-bit files (234 MB):

| Run | Time |
|---|---|
| `--no-pixels`, 1 thread | 0.56 s |
| `--no-pixels`, 10 threads | 0.22 s |
| default, 1 thread | 7.5 s |
| default, 10 threads | 4.7 to 5.0 s |

With `--orientation-tolerant` the same files took 4.8 s with 10 threads and 8.6 s with 1 thread. Results are the same for any thread count. Real scans are larger, so expect decoding to dominate.

## Development

```sh
cargo fmt --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --all-features
```

Test fixtures are generated at test time; no DICOM files are committed. The minimum supported Rust version is 1.88.

CI runs these checks on Linux, macOS and Windows, plus a weekly `cargo deny` check of advisories and licenses. Pushing a `v*` tag builds release binaries and attaches them to a draft GitHub release. The workflows are in [.github/workflows](.github/workflows). Windows test results are not yet confirmed.

## License

MIT. See [LICENSE](LICENSE).
