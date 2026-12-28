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
| `show_ids` | boolean | Whether raw patient identifiers were requested. |
| `fail_on` | string | `"error"`, `"warning"` or `"never"`. |

## `summary`

| Field | Type | Meaning |
|---|---|---|
| `files_scanned` | integer | Files read, including unreadable ones. |
| `files_by_split` | object | Split name to file count. |
| `findings_total` | integer | Length of `findings`. |
| `findings_by_severity` | object | Integer counts for `error`, `warning`, `info`. |
| `findings_by_rule` | object | Rule id to count; only rules with findings appear. |

## Finding

| Field | Type | Meaning |
|---|---|---|
| `rule` | string | One of the rule ids below. |
| `severity` | string | `"error"`, `"warning"` or `"info"`. |
| `message` | string | Human-readable description. Never contains a patient identifier. |
| `files` | array of strings | Paths relative to the dataset root, `/` separated, sorted. Empty for `insufficient-splits`. |
| `splits` | array of strings | Splits involved, sorted. |
| `key` | string or `null` | The linking value: for `patient-overlap` a hash prefix (or the normalised identifier with `--show-ids`); for the UID overlap rules and `sop-instance-duplicate` the UID; otherwise `null`. |

Rule ids, in report order: `insufficient-splits`, `unreadable-file`, `missing-patient-id`, `patient-overlap`, `study-overlap`, `series-overlap`, `frame-of-reference-overlap`, `sop-instance-duplicate`, `undecodable-pixels`, `pixel-near-duplicate`.

## Example

```json
{
  "schema_version": 1,
  "tool": { "name": "dicomaudit", "version": "0.1.0" },
  "settings": {
    "splits": null,
    "split_map": false,
    "hash_threshold": 8,
    "pixels": true,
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
