# Changelog

## Unreleased

- Metadata hygiene rules, header-only: `burned-in-annotation` (warning), `mixed-modality` (warning), `inconsistent-series-geometry` (warning) and `duplicate-instance-number` (info).
- `pixel-near-duplicate`: cross-split matches are now reported as direct pairs instead of transitive clusters. Matches within one split are still clustered (info).
- Default `--hash-threshold` lowered from 8 to 4, after false positives on real CT data.
- MIT license added.

## 0.1.0

Initial version.

- `dicomaudit check` command with text and JSON output and `--fail-on` exit codes.
- Header rules: `patient-overlap`, `missing-patient-id`, `study-overlap`, `series-overlap`, `frame-of-reference-overlap`, `sop-instance-duplicate`.
- Pixel rule `pixel-near-duplicate` using a 64-bit dHash, a multi-index Hamming search and a thumbnail confirmation step.
- Warnings for unreadable files, undecodable pixel data and datasets with fewer than two splits.
- Folder-based splits and `--split-map` JSON files.
- Patient identifiers shown as a SHA-256 prefix unless `--show-ids` is given.
