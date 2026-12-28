# JSON output schema

`dicomaudit check --format json` writes one JSON object to standard output. The current `schema_version` is `1`. A change that removes or renames a field, or changes its meaning, increases the version.

The output contains no timing and no absolute paths. For the same dataset and options it is byte-identical between runs and for any thread count. Findings are sorted by rule (in the order listed below), then by file list, key and message.

## Top level

| Field | Type | Meaning |
|---|---|---|
| `schema_version` | integer | Always `1` for this schema. |
| `tool` | object | `name` (string, `"dicomaudit"`) and `version` (string). |
| `settings` | object | The options used, see below. |
| `summary` | object | Counts, see below. |
| `findings` | array | Zero or more finding objects. |

## `settings`

| Field | Type | Meaning |
|---|---|---|
| `splits` | array of strings or `null` | Value of `--splits`; `null` when all split directories are used. |
| `split_map` | boolean | Whether `--split-map` was used. |
| `hash_threshold` | integer | Hamming threshold in effect. |
| `pixels` | boolean | `false` with `--no-pixels`. |
| `orientation_tolerant` | boolean | Whether `--orientation-tolerant` was used. With it, a `pixel-near-duplicate` message can end in `(one image rotated by 90 degrees)` or similar. |
| `show_ids` | boolean | Whether raw patient identifiers, institution and station names were requested. |
| `fail_on` | string | `"error"`, `"warning"` or `"never"`. |

## `summary`

| Field | Type | Meaning |
|---|---|---|
| `files_scanned` | integer | Files read, including unreadable ones. |
| `files_by_split` | object | Split name to file count. |
| `findings_total` | integer | Length of `findings`. |
| `findings_by_severity` | object | Integer counts for `error`, `warning`, `info`. |
| `findings_by_rule` | object | Rule id to count; only rules with findings appear. |
| `acquisition` | array | One table per attribute, see below. Empty when no file could be read. Added after schema 1 was published; it is additive, so the version is unchanged. |

## `summary.acquisition`

Three objects, in the order `scanner`, `site`, `station`:

| Field | Type | Meaning |
|---|---|---|
| `attribute` | string | `"scanner"` (Manufacturer 0008,0070 plus ManufacturerModelName 0008,1090), `"site"` (InstitutionName 0008,0080) or `"station"` (StationName 0008,1010). |
| `files_total` | integer | Readable files. |
| `files_with_value` | integer | Readable files that have the tag. |
| `evaluated` | boolean | `true` when at least 80 percent of the readable files have the tag and there are two or more splits. Only then can `acquisition-confounder` findings appear. |
| `values` | array | One object per distinct value (compared trimmed and case-insensitively), sorted by lower-cased value. `value` is a string and `files_by_split` maps every split to a file count, 0 included. For `site` and `station`, `value` is an 8-hex SHA-256 prefix of the lower-cased name, or the name itself with `--show-ids`. Manufacturer and model are always raw. |
| `missing_by_split` | object | Split name to the number of readable files without the tag. |

## Finding

| Field | Type | Meaning |
|---|---|---|
| `rule` | string | One of the rule ids below. |
| `severity` | string | `"error"`, `"warning"` or `"info"`. |
| `message` | string | Human-readable description. Never contains a patient identifier. |
| `files` | array of strings | Paths relative to the dataset root, `/` separated, sorted. Empty for `insufficient-splits`. |
| `splits` | array of strings | Splits involved, sorted. |
| `key` | string or `null` | The linking value: for `patient-overlap` a hash prefix (or the normalised identifier with `--show-ids`); for the UID overlap rules and `sop-instance-duplicate` the UID; otherwise `null`. |

Rule ids, in report order: `insufficient-splits`, `unreadable-file`, `missing-patient-id`, `patient-overlap`, `study-overlap`, `series-overlap`, `frame-of-reference-overlap`, `sop-instance-duplicate`, `undecodable-pixels`, `pixel-near-duplicate`, `acquisition-confounder`, `burned-in-annotation`, `mixed-modality`, `inconsistent-series-geometry`, `duplicate-instance-number`.

`acquisition-confounder` is always `info`. It is raised when an evaluated attribute has two or more distinct values and one of them occurs in a single split and is carried by at least 2 patients. Segmentation, report and radiotherapy files are not counted. `key` is the displayed value (a hash prefix for site and station) and `files` lists the files with it.

The four metadata hygiene rules (the last four) only read header values. For `mixed-modality`, `inconsistent-series-geometry` and `duplicate-instance-number`, `key` is the `SeriesInstanceUID`; `burned-in-annotation` has a `null` key and lists every affected file in one finding. `inconsistent-series-geometry` lists only the files that differ from the most common value in the series (and reports nothing unless one value covers more than half of the series) and does not read per-frame geometry stored in functional groups of multi-frame files.

## Example

```json
{
  "schema_version": 1,
  "tool": { "name": "dicomaudit", "version": "0.1.0" },
  "settings": {
    "splits": null,
    "split_map": false,
    "hash_threshold": 2,
    "pixels": true,
    "orientation_tolerant": false,
    "show_ids": false,
    "fail_on": "error"
  },
  "summary": {
    "files_scanned": 2,
    "files_by_split": { "train": 1, "val": 1 },
    "findings_total": 1,
    "findings_by_severity": { "error": 1, "warning": 0, "info": 0 },
    "findings_by_rule": { "study-overlap": 1 }
  },
  "findings": [
    {
      "rule": "study-overlap",
      "severity": "error",
      "message": "study appears in 2 splits: train, val",
      "files": ["train/a.dcm", "val/b.dcm"],
      "splits": ["train", "val"],
      "key": "1.2.3.4"
    }
  ]
}
```

## SARIF

`--format sarif` is a separate format and does not use `schema_version`. It is a SARIF 2.1.0 log with one run. `tool.driver` has the name `dicomaudit`, the crate version and one `rules` entry per rule (`id`, `shortDescription`, `defaultConfiguration.level`). Each finding is a `result` with `ruleId`, `level` (`error`, `warning` or `note` for info), `message.text`, one `locations` entry per file (`artifactLocation.uri`, relative to the dataset root, forward slashes) and `properties` with `splits` and, when present, `key`. Results keep the order of the JSON `findings`. Output is byte-identical for equal inputs.

# `stats` output

`dicomaudit stats --format json` writes one JSON object with the same `schema_version` (`1`) and `tool` fields as above. It is deterministic and contains no patient identifiers, timing or absolute paths.

| Field | Type | Meaning |
|---|---|---|
| `schema_version` | integer | `1`. |
| `tool` | object | `name` and `version`. |
| `settings` | object | `splits` (array of strings or `null`) and `split_map` (boolean). |
| `splits` | object | Split name to a counts object, keys sorted. |
| `totals` | object | A counts object over the whole dataset. Values are distinct counts, so a patient present in two splits counts once. |

Counts object:

| Field | Type | Meaning |
|---|---|---|
| `files` | integer | All files, including unreadable ones. |
| `unreadable` | integer | Files that are not valid DICOM or are truncated. |
| `patients` | integer | Distinct patients, using the same key as `patient-overlap` (case-folded `PatientID`, plus issuer when present). |
| `files_without_patient_id` | integer | Readable files with no `PatientID`. They are not counted in `patients`. |
| `studies` | integer | Distinct `StudyInstanceUID` values. Files without one are not counted. |
| `series` | integer | Distinct `SeriesInstanceUID` values. Files without one are not counted. |
| `instances` | integer | Readable files. |
| `frames` | integer | Sum of `NumberOfFrames` (1 when absent) over readable files. |
| `modalities` | object | Upper-cased `Modality` value to file count. Files without a value are counted as `"unknown"`. |

```json
{
  "schema_version": 1,
  "tool": { "name": "dicomaudit", "version": "0.1.0" },
  "settings": { "splits": null, "split_map": false },
  "splits": {
    "train": {
      "files": 3, "unreadable": 0, "patients": 2, "files_without_patient_id": 0,
      "studies": 2, "series": 3, "instances": 3, "frames": 5,
      "modalities": { "CT": 2, "MR": 1 }
    }
  },
  "totals": {
    "files": 3, "unreadable": 0, "patients": 2, "files_without_patient_id": 0,
    "studies": 2, "series": 3, "instances": 3, "frames": 5,
    "modalities": { "CT": 2, "MR": 1 }
  }
}
```

## Split map

`dicomaudit split` writes a JSON object from path (relative to `ROOT`, `/` separators) to split name, with keys in sorted order and a trailing newline. It is the format read by `check --split-map`.

```json
{
  "a/1.dcm": "train",
  "a/2.dcm": "train",
  "b/1.dcm": "val"
}
```
