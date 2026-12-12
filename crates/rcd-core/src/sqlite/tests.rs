use super::{SqliteReportError, validate_output_path, write_report, write_report_with_connection};
use crate::conflict::{
    CompactXPathOverlap, Conflict, DefConflict, DefConflictMechanism, DefTarget, HarmonyConflict,
    HarmonyPatchInfo, HarmonyPatchKind, HarmonyTarget, XPathOverlapOp,
};
use crate::diagnostic::{Diagnostic, DiagnosticSource};
use crate::report::{JsonConflicts, JsonReport, ReportMetadata};
use crate::{ModSummary, Severity};
use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

const FINDINGS_TABLE: &str = "findings";
const DIAGNOSTICS_TABLE: &str = "diagnostics";

fn mod_summary(package_id: &str, name: &str, author: Option<&str>) -> ModSummary {
    ModSummary {
        package_id: package_id.to_owned(),
        name: name.to_owned(),
        author: author.map(str::to_owned),
        is_base_content: false,
    }
}

fn fixture_report() -> JsonReport {
    let mod_a = mod_summary("mod.alpha", "Mod \"Alpha\"", Some("Author α"));
    let mod_b = mod_summary("mod.beta", "Mod Beta", Some("Author β"));
    let mod_c = mod_summary("mod.gamma", "Mod Gamma", None);
    let mut mod_a_duplicate = mod_summary("mod.alpha", "Mod Alpha Duplicate", None);
    mod_a_duplicate.is_base_content = true;

    let direct_replacement = Conflict::Def(DefConflict {
        target: DefTarget {
            def_type: "ThingDef".to_owned(),
            def_name: "Steel\0Quoted".to_owned(),
        },
        mods: vec![mod_a.clone(), mod_b.clone()],
        mechanism: DefConflictMechanism::DirectReplacement {
            divergent_fields: vec!["label".to_owned(), "description".to_owned()],
        },
        winner: Some(mod_b.package_id.clone()),
        condition: Some("requires mod: mod.core".to_owned()),
    });

    let xpath_on_replaced = Conflict::Def(DefConflict {
        target: DefTarget {
            def_type: "RecipeDef".to_owned(),
            def_name: "CookMealSimple".to_owned(),
        },
        mods: vec![mod_b.clone(), mod_c.clone()],
        mechanism: DefConflictMechanism::XPathOnReplacedDef {
            xpath: "Defs/RecipeDef[defName='CookMealSimple']/workAmount".to_owned(),
            replaced_by: mod_c.package_id.clone(),
        },
        winner: Some(mod_c.package_id.clone()),
        condition: None,
    });

    let overlap_a = XPathOverlapOp::new(
        &mod_a,
        "Defs/ThingDef[defName='Steel']/label",
        "ThingDef",
        Some("Steel"),
        Some("mod.core"),
        Some(0),
    )
    .into_shared();
    let overlap_b = XPathOverlapOp::new(
        &mod_b,
        "Defs/ThingDef[defName='Steel']/description",
        "ThingDef",
        Some("Steel"),
        None,
        Some(1),
    )
    .into_shared();
    let overlap_c = XPathOverlapOp::new(
        &mod_c,
        "Defs/ThingDef/graphicData",
        "ThingDef",
        None,
        None,
        Some(2),
    )
    .into_shared();
    let overlap_wild_a = XPathOverlapOp::new(
        &mod_b,
        "Defs/ThingDef/label",
        "ThingDef",
        None,
        None,
        Some(3),
    )
    .into_shared();
    let overlap_wild_b = XPathOverlapOp::new(
        &mod_c,
        "Defs/ThingDef/description",
        "ThingDef",
        None,
        Some("mod.beta"),
        Some(4),
    )
    .into_shared();

    let same_def_non_overlap = Conflict::Def(DefConflict {
        target: DefTarget {
            def_type: "ThingDef".to_owned(),
            def_name: "CommsConsole".to_owned(),
        },
        mods: vec![mod_a.clone(), mod_c.clone()],
        mechanism: DefConflictMechanism::XPathSameDefNonOverlap {
            xpath_pairs: vec![
                (
                    "Defs/ThingDef[defName='CommsConsole']/label".to_owned(),
                    "Defs/ThingDef[defName='CommsConsole']/statBases".to_owned(),
                ),
                (
                    "Defs/ThingDef[defName='CommsConsole']/description".to_owned(),
                    "Defs/ThingDef[defName='CommsConsole']/graphicData".to_owned(),
                ),
            ],
        },
        winner: None,
        condition: Some("when enabled".to_owned()),
    });

    let empty_named_target = Conflict::Def(DefConflict {
        target: DefTarget {
            def_type: "ThingDef".to_owned(),
            def_name: "".to_owned(),
        },
        mods: vec![mod_a.clone(), mod_c.clone()],
        mechanism: DefConflictMechanism::DirectReplacement {
            divergent_fields: vec!["label".to_owned()],
        },
        winner: None,
        condition: None,
    });

    let harmony_conflict = Conflict::Harmony(HarmonyConflict {
        target: HarmonyTarget {
            type_name: "Verse.Pawn".to_owned(),
            method_name: "TickRare".to_owned(),
            parameter_types: Some(vec!["System.String".to_owned(), "System.Int32".to_owned()]),
        },
        patches: vec![
            HarmonyPatchInfo {
                mod_summary: mod_a.clone(),
                dll_name: "Alpha.dll".to_owned(),
                patch_kind: HarmonyPatchKind::Prefix,
                priority: 400,
                before: vec!["mod.beta".to_owned()],
                after: vec![],
                returns_bool: true,
            },
            HarmonyPatchInfo {
                mod_summary: mod_a.clone(),
                dll_name: "Alpha.dll".to_owned(),
                patch_kind: HarmonyPatchKind::Postfix,
                priority: 400,
                before: vec![],
                after: vec![],
                returns_bool: false,
            },
            HarmonyPatchInfo {
                mod_summary: mod_c.clone(),
                dll_name: "Gamma.dll".to_owned(),
                patch_kind: HarmonyPatchKind::Transpiler,
                priority: 300,
                before: vec![],
                after: vec!["mod.alpha".to_owned()],
                returns_bool: false,
            },
        ],
        short_circuit_risk: false,
        execution_order: Some(vec!["mod.alpha".to_owned(), "mod.gamma".to_owned()]),
    });

    let warning_diagnostic = Diagnostic {
        affected_mod: Some("mod.gamma".to_owned()),
        severity: Severity::Warning,
        message: "Skipped parse detail \"Ω\" and NUL \0 marker".to_owned(),
        source: DiagnosticSource::XmlParsing,
        analysis_incomplete: true,
        code: Some("xml_parse_warning".to_owned()),
        params: [
            ("path".to_owned(), "/tmp/mod_gamma/About.xml".to_owned()),
            ("reason".to_owned(), "unexpected token".to_owned()),
        ]
        .into_iter()
        .collect(),
    };
    let error_diagnostic = Diagnostic {
        affected_mod: None,
        severity: Severity::Error,
        message: "Load order mismatch".to_owned(),
        source: DiagnosticSource::MetadataResolution,
        analysis_incomplete: false,
        code: Some("load_order_violation".to_owned()),
        params: [
            ("mod".to_owned(), "mod.beta".to_owned()),
            ("required_after".to_owned(), "mod.alpha".to_owned()),
        ]
        .into_iter()
        .collect(),
    };

    let diagnostics = vec![
        warning_diagnostic.clone(),
        error_diagnostic,
        warning_diagnostic,
    ];

    JsonReport::build(
        ReportMetadata {
            timestamp: "fixed".to_owned(),
            game_version: Some("1.5".to_owned()),
            order_aware: true,
            mods_scanned: vec![mod_a, mod_b, mod_c, mod_a_duplicate],
        },
        vec![JsonConflicts::with_xpath_overlaps(
            vec![
                direct_replacement.clone(),
                xpath_on_replaced,
                empty_named_target,
            ],
            vec![vec![
                CompactXPathOverlap::new(&overlap_a, &overlap_b),
                CompactXPathOverlap::new(&overlap_a, &overlap_c),
                CompactXPathOverlap::new(&overlap_wild_a, &overlap_wild_b),
            ]],
            vec![same_def_non_overlap, harmony_conflict, direct_replacement],
        )],
        diagnostics,
    )
}

fn payloads(db: &Connection, table: &str) -> Vec<Value> {
    assert!(matches!(table, FINDINGS_TABLE | DIAGNOSTICS_TABLE));
    let mut statement = db
        .prepare(&format!(
            "SELECT payload_json FROM {table} ORDER BY ordinal ASC"
        ))
        .unwrap();
    statement
        .query_map([], |row| row.get::<_, String>(0))
        .unwrap()
        .map(|json| serde_json::from_str::<Value>(&json.unwrap()).unwrap())
        .collect()
}

fn readonly(path: &Path) -> Connection {
    Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap()
}

fn assert_contiguous_ordinals(db: &Connection, table: &str, expected_len: usize) {
    let mut statement = db
        .prepare(&format!("SELECT ordinal FROM {table} ORDER BY ordinal ASC"))
        .unwrap();
    let ordinals: Vec<i64> = statement
        .query_map([], |row| row.get::<_, i64>(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let expected: Vec<i64> = (0..expected_len).map(|i| i as i64).collect();
    assert_eq!(ordinals, expected, "table={table}");
}

fn mechanism_key_from_payload(payload: &Value) -> Option<String> {
    payload
        .get("mechanism")
        .and_then(Value::as_object)
        .and_then(|object| object.keys().next().cloned())
}

fn expected_membership(payload: &Value) -> Vec<String> {
    let mut ids = BTreeSet::new();
    match payload["type"].as_str().unwrap() {
        "def" => {
            for entry in payload["mods"].as_array().unwrap() {
                ids.insert(entry["package_id"].as_str().unwrap().to_owned());
            }
        }
        "harmony" => {
            for entry in payload["patches"].as_array().unwrap() {
                ids.insert(
                    entry["mod_summary"]["package_id"]
                        .as_str()
                        .unwrap()
                        .to_owned(),
                );
            }
        }
        other => panic!("unexpected finding type: {other}"),
    }
    ids.into_iter().collect()
}

#[test]
fn sqlite_rows_match_canonical_report() {
    let report = fixture_report();
    let dir = tempfile::tempdir().unwrap();
    let destination = dir.path().join("report.sqlite");

    let artifact = write_report(&report, &destination).unwrap();
    let db = readonly(&destination);

    let expected = serde_json::to_value(&report).unwrap();
    assert_eq!(
        db.pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))
            .unwrap(),
        1
    );
    assert_eq!(
        payloads(&db, FINDINGS_TABLE),
        expected["conflicts"].as_array().unwrap().clone()
    );
    assert_eq!(
        payloads(&db, DIAGNOSTICS_TABLE),
        expected["diagnostics"].as_array().unwrap().clone()
    );
    assert_eq!(artifact.format, "sqlite");
    assert_eq!(artifact.sqlite_schema_version, 1);
    assert_eq!(artifact.json_schema_version, 3);
    assert!(artifact.path.is_absolute());

    let (status, analysis_incomplete, metadata_json, summary_json): (String, i64, String, String) =
        db.query_row(
            "SELECT status, analysis_incomplete, metadata_json, summary_json FROM report WHERE id = 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .unwrap();
    assert_eq!(status, "complete");
    assert_eq!(analysis_incomplete, 1);
    assert_eq!(
        serde_json::from_str::<Value>(&metadata_json).unwrap(),
        expected["metadata"]
    );
    assert_eq!(
        serde_json::from_str::<Value>(&summary_json).unwrap(),
        expected["summary"]
    );

    assert_contiguous_ordinals(
        &db,
        "mods",
        expected["metadata"]["mods_scanned"]
            .as_array()
            .unwrap()
            .len(),
    );
    assert_contiguous_ordinals(
        &db,
        FINDINGS_TABLE,
        expected["conflicts"].as_array().unwrap().len(),
    );
    assert_contiguous_ordinals(
        &db,
        DIAGNOSTICS_TABLE,
        expected["diagnostics"].as_array().unwrap().len(),
    );

    let integrity: String = db
        .query_row("PRAGMA integrity_check", [], |row| row.get(0))
        .unwrap();
    assert_eq!(integrity, "ok");
    let fk_rows: i64 = db
        .query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(fk_rows, 0);
}

#[test]
fn sqlite_projection_matches_payload() {
    let report = fixture_report();
    let dir = tempfile::tempdir().unwrap();
    let destination = dir.path().join("projection.sqlite");
    write_report(&report, &destination).unwrap();

    let db = readonly(&destination);
    let mut statement = db
        .prepare(
            "SELECT ordinal, kind, severity, target_type, target_name, mechanism, payload_json
             FROM findings ORDER BY ordinal ASC",
        )
        .unwrap();

    let rows: Vec<(i64, String, String, String, String, Option<String>, Value)> = statement
        .query_map([], |row| {
            let payload_json: String = row.get(6)?;
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
                serde_json::from_str::<Value>(&payload_json).unwrap(),
            ))
        })
        .unwrap()
        .map(Result::unwrap)
        .collect();

    let mut mechanisms = BTreeSet::new();
    let mut paged_ordinals = Vec::new();
    let mut cursor = -1_i64;
    loop {
        let mut page_statement = db
            .prepare("SELECT ordinal FROM findings WHERE ordinal > ? ORDER BY ordinal ASC LIMIT 2")
            .unwrap();
        let page: Vec<i64> = page_statement
            .query_map([cursor], |row| row.get::<_, i64>(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        if page.is_empty() {
            break;
        }
        cursor = *page.last().unwrap();
        paged_ordinals.extend(page);
    }

    for (ordinal, kind, severity, target_type, target_name, mechanism, payload) in &rows {
        assert_eq!(kind, payload["type"].as_str().unwrap());
        assert_eq!(severity, payload["severity"].as_str().unwrap());
        match kind.as_str() {
            "def" => {
                assert_eq!(target_type, payload["target"]["def_type"].as_str().unwrap());
                assert_eq!(target_name, payload["target"]["def_name"].as_str().unwrap());
            }
            "harmony" => {
                assert_eq!(
                    target_type,
                    payload["target"]["type_name"].as_str().unwrap()
                );
                assert_eq!(
                    target_name,
                    payload["target"]["method_name"].as_str().unwrap()
                );
            }
            other => panic!("unexpected kind {other}"),
        }

        let payload_mechanism = mechanism_key_from_payload(payload);
        assert_eq!(*mechanism, payload_mechanism);
        if let Some(value) = mechanism.clone() {
            mechanisms.insert(value);
        }

        let actual_membership: Vec<String> = db
            .prepare(
                "SELECT package_id FROM finding_mods WHERE finding_ordinal = ? ORDER BY package_id ASC",
            )
            .unwrap()
            .query_map([ordinal], |row| row.get::<_, String>(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(actual_membership, expected_membership(payload));
    }

    assert!(mechanisms.contains("direct_replacement"));
    assert!(mechanisms.contains("x_path_overlap"));
    assert!(mechanisms.contains("x_path_on_replaced_def"));
    assert!(mechanisms.contains("xpath_same_def_non_overlap"));

    let expected = serde_json::to_value(&report).unwrap();
    let expected_conflicts = expected["conflicts"].as_array().unwrap().clone();
    let expected_mods = expected["metadata"]["mods_scanned"]
        .as_array()
        .unwrap()
        .clone();
    let expected_diagnostics = expected["diagnostics"].as_array().unwrap().clone();
    assert_eq!(rows.len(), expected_conflicts.len());

    let duplicate_count = expected_conflicts
        .iter()
        .filter(|payload| {
            payload["mechanism"].get("direct_replacement").is_some()
                && payload["target"]["def_name"] == json!("Steel\0Quoted")
        })
        .count();
    assert_eq!(duplicate_count, 2, "fixture must include repeated findings");

    let expected_ordinals: Vec<i64> = (0..rows.len() as i64).collect();
    assert_eq!(paged_ordinals, expected_ordinals);

    let mut mod_statement = db
        .prepare(
            "SELECT ordinal, package_id, name, author, is_base_content FROM mods ORDER BY ordinal ASC",
        )
        .unwrap();
    let mod_rows: Vec<(i64, String, String, Option<String>, i64)> = mod_statement
        .query_map([], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
            ))
        })
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(mod_rows.len(), expected_mods.len());
    for (index, (ordinal, package_id, name, author, is_base_content)) in mod_rows.iter().enumerate()
    {
        let expected_mod = &expected_mods[index];
        assert_eq!(*ordinal, index as i64);
        assert_eq!(package_id, expected_mod["package_id"].as_str().unwrap());
        assert_eq!(name, expected_mod["name"].as_str().unwrap());
        assert_eq!(author.as_deref(), expected_mod["author"].as_str());
        let expected_is_base_content = if expected_mod["is_base_content"].as_bool().unwrap() {
            1_i64
        } else {
            0_i64
        };
        assert_eq!(*is_base_content, expected_is_base_content);
    }
    assert_eq!(
        mod_rows
            .iter()
            .filter(|(_, package_id, _, _, _)| package_id == "mod.alpha")
            .count(),
        2,
        "fixture must include duplicate metadata entries"
    );

    let mut diagnostic_statement = db
        .prepare(
            "SELECT ordinal, severity, source, affected_mod, code, analysis_incomplete, message, payload_json
             FROM diagnostics ORDER BY ordinal ASC",
        )
        .unwrap();
    let diagnostic_rows: Vec<(
        i64,
        String,
        String,
        Option<String>,
        Option<String>,
        i64,
        String,
        Value,
    )> = diagnostic_statement
        .query_map([], |row| {
            let payload_json: String = row.get(7)?;
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
                row.get(6)?,
                serde_json::from_str::<Value>(&payload_json).unwrap(),
            ))
        })
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(diagnostic_rows.len(), expected_diagnostics.len());
    for (ordinal, severity, source, affected_mod, code, analysis_incomplete, message, payload) in
        &diagnostic_rows
    {
        assert_eq!(severity, payload["severity"].as_str().unwrap());
        assert_eq!(source, payload["source"].as_str().unwrap());
        assert_eq!(affected_mod.as_deref(), payload["affected_mod"].as_str());
        assert_eq!(code.as_deref(), payload["code"].as_str());
        let expected_analysis_incomplete = if payload["analysis_incomplete"].as_bool().unwrap() {
            1_i64
        } else {
            0_i64
        };
        assert_eq!(*analysis_incomplete, expected_analysis_incomplete);
        assert_eq!(message, payload["message"].as_str().unwrap());
        assert_eq!(*payload, expected_diagnostics[*ordinal as usize]);
    }
    assert!(
        diagnostic_rows[0].7 == diagnostic_rows[2].7,
        "fixture must include duplicate diagnostics"
    );

    let empty_target_rows: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM findings WHERE target_name = ''",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let null_target_rows: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM findings WHERE target_name IS NULL",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(empty_target_rows >= 2);
    assert_eq!(null_target_rows, 0);
    assert!(
        expected_conflicts.iter().any(|payload| {
            payload["target"]["def_name"] == json!("")
                && payload["mechanism"].get("direct_replacement").is_some()
        }),
        "fixture must include explicit empty target names"
    );
    assert!(
        expected_conflicts.iter().any(|payload| {
            payload["target"]["def_name"] == json!("")
                && payload["mechanism"]
                    .get("x_path_overlap")
                    .and_then(|mechanism| mechanism["wildcard"].as_bool())
                    == Some(true)
        }),
        "fixture must include wildcard overlaps that keep empty target names distinct from explicit empty names"
    );

    let warning_ordinals: Vec<i64> = db
        .prepare("SELECT ordinal FROM findings WHERE severity = ? ORDER BY ordinal ASC")
        .unwrap()
        .query_map(["warning"], |row| row.get::<_, i64>(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let expected_warning_ordinals: Vec<i64> = rows
        .iter()
        .filter_map(|(ordinal, _, severity, _, _, _, _)| {
            (severity == "warning").then_some(*ordinal)
        })
        .collect();
    assert_eq!(warning_ordinals, expected_warning_ordinals);

    let empty_target_ordinals: Vec<i64> = db
        .prepare(
            "SELECT ordinal FROM findings WHERE target_type = ? AND target_name = ? ORDER BY ordinal ASC",
        )
        .unwrap()
        .query_map(["ThingDef", ""], |row| row.get::<_, i64>(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let expected_empty_target_ordinals: Vec<i64> = rows
        .iter()
        .filter_map(|(ordinal, _, _, target_type, target_name, _, _)| {
            (target_type == "ThingDef" && target_name.is_empty()).then_some(*ordinal)
        })
        .collect();
    assert_eq!(empty_target_ordinals, expected_empty_target_ordinals);

    let exists_mod_alpha_ordinals: Vec<i64> = db
        .prepare(
            "SELECT f.ordinal
             FROM findings f
             WHERE EXISTS (
               SELECT 1 FROM finding_mods fm
               WHERE fm.finding_ordinal = f.ordinal
                 AND fm.package_id = ?
             )
             ORDER BY f.ordinal",
        )
        .unwrap()
        .query_map(["mod.alpha"], |row| row.get::<_, i64>(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let expected_exists_mod_alpha_ordinals: Vec<i64> = rows
        .iter()
        .filter_map(|(ordinal, _, _, _, _, _, payload)| {
            expected_membership(payload)
                .iter()
                .any(|package_id| package_id == "mod.alpha")
                .then_some(*ordinal)
        })
        .collect();
    assert_eq!(
        exists_mod_alpha_ordinals,
        expected_exists_mod_alpha_ordinals
    );

    let empty_report = JsonReport::build(
        ReportMetadata {
            timestamp: "fixed".to_owned(),
            game_version: None,
            order_aware: false,
            mods_scanned: vec![],
        },
        vec![],
        vec![],
    );
    let empty_dir = tempfile::tempdir().unwrap();
    let empty_destination = empty_dir.path().join("empty.sqlite");
    write_report(&empty_report, &empty_destination).unwrap();
    let empty_db = readonly(&empty_destination);
    let empty_findings: i64 = empty_db
        .query_row("SELECT COUNT(*) FROM findings", [], |row| row.get(0))
        .unwrap();
    let empty_diagnostics: i64 = empty_db
        .query_row("SELECT COUNT(*) FROM diagnostics", [], |row| row.get(0))
        .unwrap();
    assert_eq!(empty_findings, 0);
    assert_eq!(empty_diagnostics, 0);
}

#[test]
fn validate_output_path_normalizes_relative_dot_components_to_absolute_path() {
    let cwd = std::env::current_dir().unwrap();
    let parent_dir = tempfile::Builder::new()
        .prefix("sqlite-path-normalize-")
        .tempdir_in(&cwd)
        .unwrap();

    let relative_output = PathBuf::from(".")
        .join(parent_dir.path().file_name().unwrap())
        .join("normalized.sqlite");

    let expected = cwd
        .join(parent_dir.path().file_name().unwrap())
        .join("normalized.sqlite");

    let validated = validate_output_path(&relative_output).unwrap();
    assert!(validated.is_absolute());
    assert_eq!(validated.as_os_str(), expected.as_os_str());
}

#[cfg(windows)]
fn current_drive_prefix(cwd: &Path) -> String {
    use std::path::{Component, Prefix};

    let prefix = cwd
        .components()
        .find_map(|component| match component {
            Component::Prefix(prefix) => Some(prefix.kind()),
            _ => None,
        })
        .expect("cwd must include a Windows drive prefix");

    match prefix {
        Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => format!("{}:", letter as char),
        other => panic!("unsupported Windows prefix kind for test: {other:?}"),
    }
}

#[cfg(windows)]
#[test]
fn drive_relative_output_path_is_resolved_to_absolute_and_reopenable() {
    let cwd = std::env::current_dir().unwrap();
    let report = fixture_report();
    let parent_dir = tempfile::Builder::new()
        .prefix("sqlite-drive-relative-")
        .tempdir_in(&cwd)
        .unwrap();

    let drive_prefix = current_drive_prefix(&cwd);
    let relative_parent = parent_dir.path().strip_prefix(&cwd).unwrap();
    let drive_relative = PathBuf::from(format!(
        "{}{}",
        drive_prefix,
        relative_parent.join("drive-relative.sqlite").display()
    ));

    assert!(
        !drive_relative.is_absolute(),
        "fixture must remain drive-relative: {}",
        drive_relative.display()
    );

    let validated = validate_output_path(&drive_relative).unwrap();
    assert!(validated.is_absolute());

    let artifact = write_report(&report, &drive_relative).unwrap();
    assert!(artifact.path.is_absolute());
    assert_eq!(artifact.path.as_os_str(), validated.as_os_str());

    let db = Connection::open_with_flags(&artifact.path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    assert_eq!(
        db.query_row("SELECT status FROM report", [], |row| row
            .get::<_, String>(0))
            .unwrap(),
        "complete"
    );
}

#[test]
fn sqlite_failures_never_publish_or_clobber() {
    let report = fixture_report();

    let dir = tempfile::tempdir().unwrap();
    let existing_destination = dir.path().join("existing.sqlite");
    let sentinel = b"do-not-overwrite";
    fs::write(&existing_destination, sentinel).unwrap();
    assert!(matches!(
        write_report(&report, &existing_destination),
        Err(SqliteReportError::ExistingDestination { .. })
    ));
    assert_eq!(fs::read(&existing_destination).unwrap(), sentinel);

    let bad_parent_destination = dir.path().join("missing").join("report.sqlite");
    assert!(matches!(
        write_report(&report, &bad_parent_destination),
        Err(SqliteReportError::InvalidOutput(_))
    ));

    #[cfg(unix)]
    {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt;
        use std::os::unix::fs::symlink;

        let dangling = dir.path().join("dangling.sqlite");
        symlink(dir.path().join("missing-target.sqlite"), &dangling).unwrap();
        assert!(matches!(
            write_report(&report, &dangling),
            Err(SqliteReportError::ExistingDestination { .. })
        ));

        let invalid_utf8 = OsString::from_vec(vec![b'r', b'e', b'p', 0xff, b't']);
        let invalid_utf8_path = Path::new(&invalid_utf8);
        assert!(matches!(
            validate_output_path(invalid_utf8_path),
            Err(SqliteReportError::InvalidOutput(_))
        ));
    }

    let failing_destination = dir.path().join("sqlite-space.sqlite");
    let large_report = JsonReport::build(
        ReportMetadata {
            timestamp: "fixed".to_owned(),
            game_version: Some("1.5".to_owned()),
            order_aware: false,
            mods_scanned: vec![mod_summary("mod.large", "Large", None)],
        },
        vec![JsonConflicts::from(
            (0..400)
                .map(|n| {
                    Conflict::Def(DefConflict {
                        target: DefTarget {
                            def_type: "ThingDef".to_owned(),
                            def_name: format!("Large{n}"),
                        },
                        mods: vec![mod_summary("mod.large", "Large", None)],
                        mechanism: DefConflictMechanism::DirectReplacement {
                            divergent_fields: vec!["very_long_field_name_repeated".repeat(6)],
                        },
                        winner: None,
                        condition: None,
                    })
                })
                .collect::<Vec<Conflict>>(),
        )],
        vec![],
    );
    let space_failure = write_report_with_connection(&large_report, &failing_destination, |path| {
        let connection = Connection::open(path)?;
        connection.execute_batch("PRAGMA max_page_count = 1;")?;
        Ok(connection)
    });
    assert!(space_failure.is_err());
    assert!(!failing_destination.exists());

    let race_destination = dir.path().join("race.sqlite");
    let race_sentinel = b"occupied";
    let race_result = write_report_with_connection(&report, &race_destination, |path| {
        fs::write(&race_destination, race_sentinel).unwrap();
        Connection::open(path)
    });
    assert!(race_result.is_err());
    assert_eq!(fs::read(&race_destination).unwrap(), race_sentinel);

    let residual_files: Vec<_> = fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    assert!(
        residual_files.iter().all(|path| {
            path.file_name().unwrap() == "existing.sqlite"
                || path.file_name().unwrap() == "race.sqlite"
                || path.file_name().unwrap() == "dangling.sqlite"
        }),
        "unexpected residual files: {residual_files:?}"
    );
}
