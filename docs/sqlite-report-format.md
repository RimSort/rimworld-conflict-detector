# SQLite report format (schema version 1)

`rcd scan --format sqlite --output <path>` writes a completed SQLite report artifact.

## Compatibility checks (required)

Consumers must check all of the following before trusting payload rows:

1. `PRAGMA user_version = 1`
2. `report.format = 'rcd-report'`
3. `report.json_schema_version = 3` (canonical report schema)
4. `report.status = 'complete'`

`report.analysis_incomplete = 1` means analysis was known to be degraded/skipped for at least one diagnostic; it does **not** mean export failure.

## Manifest returned by CLI and native FFI SQLite route

On success, the CLI (`scan --format sqlite`) and native
`rcd_analyze_to_sqlite` return the same compact JSON manifest:

```json
{"format":"sqlite","sqlite_schema_version":1,"json_schema_version":3,"path":"/abs/path/report.sqlite","summary":{...}}
```

`summary` equals the canonical report summary object.

For native callers, this success payload is intentionally a small manifest only:
it omits `conflicts` and `diagnostics`. Query the published SQLite file for rows.
Failure payloads keep the existing error envelopes and are not size-bounded.

## Tables

### `report`
Single row (`id = 1`):
- `format` (`rcd-report`)
- `json_schema_version` (currently `3`)
- `status` (`complete`)
- `analysis_incomplete` (`0`/`1`)
- `metadata_json` (canonical metadata object)
- `summary_json` (canonical summary object)

### `mods`
Ordered mod metadata (`ordinal` is zero-based source order):
- `ordinal` (PK)
- `package_id`
- `name`
- `author` (nullable)
- `is_base_content` (`0`/`1`)

### `findings`
One row per canonical finding, duplicates preserved:
- `ordinal` (PK)
- `kind` (`def` | `harmony`)
- `severity` (`info` | `warning` | `error`)
- `target_type`
- `target_name`
- `mechanism` (nullable; NULL for Harmony)
- `payload_json` (canonical finding JSON row)

### `finding_mods`
Membership index for filtering:
- `finding_ordinal` (FK to `findings.ordinal`)
- `package_id`
- PK `(finding_ordinal, package_id)`

Membership deduplicates package IDs per finding only.

### `diagnostics`
One row per canonical diagnostic, order preserved:
- `ordinal` (PK)
- `severity`
- `source`
- `affected_mod` (nullable)
- `code` (nullable)
- `analysis_incomplete` (`0`/`1`)
- `message`
- `payload_json` (canonical diagnostic JSON row)

## Required indexes

- `findings(severity, ordinal)`
- `findings(target_type, target_name, ordinal)`
- `finding_mods(package_id, finding_ordinal)`

## Query examples

Open read-only from Rust:

```rust
use rusqlite::{Connection, OpenFlags};

let db = Connection::open_with_flags(
    "/path/to/report.sqlite",
    OpenFlags::SQLITE_OPEN_READ_ONLY,
)?;
```

Verify compatibility and completion:

```sql
PRAGMA user_version;
SELECT format, json_schema_version, status, analysis_incomplete
FROM report
WHERE id = 1;
```

Filter by mod membership without duplicate result rows (`EXISTS`):

```sql
SELECT f.ordinal, f.kind, f.severity, f.target_type, f.target_name, f.payload_json
FROM findings f
WHERE EXISTS (
  SELECT 1
  FROM finding_mods fm
  WHERE fm.finding_ordinal = f.ordinal
    AND fm.package_id = ?1
)
ORDER BY f.ordinal;
```

Source-order keyset pagination (stable, no skip/dup across pages):

```sql
-- first page
SELECT ordinal, payload_json
FROM findings
WHERE ordinal > ?1   -- pass -1 for first page
ORDER BY ordinal
LIMIT ?2;
```

(Then set `?1` to the last returned ordinal for the next page.)
