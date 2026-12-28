# Changelog

## Unreleased

- `--format sarif` writes SARIF 2.1.0 for code-scanning tools. Example workflow in `examples/github-actions.yml`.

- New `acquisition-confounder` rule (info) and a per-split table of scanner, site and station counts in text and JSON (`summary.acquisition`). Institution and station names are hashed unless `--show-ids` is given.
- Metadata hygiene rules, header-only: `burned-in-annotation` (warning), `mixed-modality` (warning), `inconsistent-series-geometry` (warning) and `duplicate-instance-number` (info).
- `dicomaudit stats <ROOT>`: per-split counts of files, patients, studies, series, instances, frames and modalities, as text, JSON or a Markdown table. No pass/fail logic.
- `dicomaudit split` command: writes a split map (readable by `check --split-map`) that keeps linked files together, using union-find over patient, study, series, frame-of-reference and SOP instance keys. Options `--ratios`, `--names`, `--seed`, `--group-by`, `--output`.
- New `--orientation-tolerant` option: also finds pixel copies that are rotated by 90, 180 or 270 degrees or mirrored. Off by default. The JSON `settings` object gains `orientation_tolerant`.
- `pixel-near-duplicate`: cross-split matches are now reported as direct pairs instead of transitive clusters. Matches within one split are still clustered (info).
- Default `--hash-threshold` lowered from 8 to 2, after false positives on real CT data.
- `inconsistent-series-geometry` reports nothing unless one value covers more than half of the series (3-plane localizers no longer fire).
- Segmentation, report and radiotherapy objects (`SEG`, `SR`, `PR`, `KO`, `DOC`, `REG`, `RTSTRUCT`, `RTPLAN`, `RTDOSE`) are skipped by the pixel check and the acquisition table.
- `acquisition-confounder` is reported only for values carried by at least 2 patients.
- MIT license added.

## 0.1.0

Initial version.

- `dicomaudit check` command with text and JSON output and `--fail-on` exit codes.
- Header rules: `patient-overlap`, `missing-patient-id`, `study-overlap`, `series-overlap`, `frame-of-reference-overlap`, `sop-instance-duplicate`.
- Pixel rule `pixel-near-duplicate` using a 64-bit dHash, a multi-index Hamming search and a thumbnail confirmation step.
- Warnings for unreadable files, undecodable pixel data and datasets with fewer than two splits.
- Folder-based splits and `--split-map` JSON files.
- Patient identifiers shown as a SHA-256 prefix unless `--show-ids` is given.
