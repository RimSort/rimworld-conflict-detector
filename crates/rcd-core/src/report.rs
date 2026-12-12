use crate::conflict::CompactXPathOverlap;
use crate::diagnostic::Diagnostic;
use crate::{Conflict, ModSummary, Severity};
use serde::{Deserialize, Serialize, ser::SerializeSeq};
use std::collections::HashSet;

const SCHEMA_VERSION: u32 = 3;

pub(crate) const fn canonical_schema_version() -> u32 {
    SCHEMA_VERSION
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReportMetadata {
    pub timestamp: String,
    pub game_version: Option<String>,
    pub order_aware: bool,
    pub mods_scanned: Vec<ModSummary>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SeverityCounts {
    pub error: usize,
    pub warning: usize,
    pub info: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReportSummary {
    pub total_mods: usize,
    pub mods_with_conflicts: usize,
    pub conflicts_by_severity: SeverityCounts,
}

impl ReportSummary {
    fn has_errors(&self) -> bool {
        self.conflicts_by_severity.error > 0
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct Report {
    pub schema_version: u32,
    pub metadata: ReportMetadata,
    pub conflicts: Vec<Conflict>,
    pub diagnostics: Vec<Diagnostic>,
    pub summary: ReportSummary,
}

impl Report {
    pub fn build(
        metadata: ReportMetadata,
        conflicts: Vec<Conflict>,
        diagnostics: Vec<Diagnostic>,
    ) -> Self {
        let summary = summarize(
            metadata.mods_scanned.len(),
            conflicts.iter().map(ReportRow::Owned),
        );
        Self {
            schema_version: SCHEMA_VERSION,
            metadata,
            conflicts,
            diagnostics,
            summary,
        }
    }

    pub fn has_errors(&self) -> bool {
        self.summary.has_errors()
    }

    /// True if any diagnostic is Error-severity (resolution/parse failures),
    /// independent of conflict severities. Drives CLI exit code 3.
    pub fn has_error_diagnostics(&self) -> bool {
        has_error_diagnostics(&self.diagnostics)
    }

    pub fn conflicts_at_or_above(&self, min_severity: Severity) -> Vec<&Conflict> {
        self.conflicts
            .iter()
            .filter(|c| c.severity() >= min_severity)
            .collect()
    }
}

// Both report representations serialize through this schema. Keep the
// struct name and field order of the original derived Report serializer.
#[derive(Serialize)]
#[serde(rename = "Report")]
struct ReportWire<'a, C> {
    schema_version: u32,
    metadata: &'a ReportMetadata,
    conflicts: C,
    diagnostics: &'a Vec<Diagnostic>,
    summary: &'a ReportSummary,
}

impl Serialize for Report {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        ReportWire {
            schema_version: self.schema_version,
            metadata: &self.metadata,
            conflicts: &self.conflicts,
            diagnostics: &self.diagnostics,
            summary: &self.summary,
        }
        .serialize(serializer)
    }
}

/// An immutable scan result for serialization using the same schema as [`Report`].
/// Obtain one from [`crate::Engine::analyze_json`]. To work with owned conflicts,
/// use [`crate::Engine::analyze`] instead.
pub struct JsonReport {
    metadata: ReportMetadata,
    conflicts: Vec<JsonConflicts>,
    diagnostics: Vec<Diagnostic>,
    summary: ReportSummary,
}

impl JsonReport {
    pub(crate) fn build(
        metadata: ReportMetadata,
        conflicts: Vec<JsonConflicts>,
        diagnostics: Vec<Diagnostic>,
    ) -> Self {
        let summary = summarize(
            metadata.mods_scanned.len(),
            conflicts.iter().flat_map(JsonConflicts::rows),
        );
        Self {
            metadata,
            conflicts,
            diagnostics,
            summary,
        }
    }

    pub fn metadata(&self) -> &ReportMetadata {
        &self.metadata
    }

    pub fn diagnostics(&self) -> &[Diagnostic] {
        &self.diagnostics
    }

    pub fn has_errors(&self) -> bool {
        self.summary.has_errors()
    }

    pub fn has_error_diagnostics(&self) -> bool {
        has_error_diagnostics(&self.diagnostics)
    }

    pub(crate) fn rows(&self) -> impl Iterator<Item = ReportRow<'_>> {
        self.conflicts.iter().flat_map(JsonConflicts::rows)
    }

    pub(crate) fn summary(&self) -> &ReportSummary {
        &self.summary
    }

    pub(crate) fn schema_version(&self) -> u32 {
        canonical_schema_version()
    }
}

impl Serialize for JsonReport {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        ReportWire {
            schema_version: SCHEMA_VERSION,
            metadata: &self.metadata,
            conflicts: JsonRows(&self.conflicts),
            diagnostics: &self.diagnostics,
            summary: &self.summary,
        }
        .serialize(serializer)
    }
}

/// Internal detector result, with optional compact XPath overlap buckets.
#[doc(hidden)]
pub struct JsonConflicts {
    prefix: Vec<Conflict>,
    overlaps: Vec<Vec<CompactXPathOverlap>>,
    suffix: Vec<Conflict>,
}

impl JsonConflicts {
    /// Keep the matcher's already-ordered overlap buckets without merging or
    /// expanding them. Owned detection emits these same three phases in order.
    pub fn with_xpath_overlaps(
        prefix: Vec<Conflict>,
        overlaps: Vec<Vec<CompactXPathOverlap>>,
        suffix: Vec<Conflict>,
    ) -> Self {
        Self {
            prefix,
            overlaps,
            suffix,
        }
    }

    fn len(&self) -> usize {
        self.prefix.len() + self.overlaps.iter().map(Vec::len).sum::<usize>() + self.suffix.len()
    }

    pub(crate) fn rows(&self) -> impl Iterator<Item = ReportRow<'_>> {
        self.prefix
            .iter()
            .map(ReportRow::Owned)
            .chain(self.overlaps.iter().flatten().map(ReportRow::Overlap))
            .chain(self.suffix.iter().map(ReportRow::Owned))
    }
}

impl From<Vec<Conflict>> for JsonConflicts {
    fn from(conflicts: Vec<Conflict>) -> Self {
        Self::with_xpath_overlaps(conflicts, Vec::new(), Vec::new())
    }
}

struct JsonRows<'a>(&'a [JsonConflicts]);

impl Serialize for JsonRows<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut seq =
            serializer.serialize_seq(Some(self.0.iter().map(JsonConflicts::len).sum()))?;
        for row in self.0.iter().flat_map(JsonConflicts::rows) {
            match row {
                ReportRow::Owned(conflict) => seq.serialize_element(conflict)?,
                ReportRow::Overlap(overlap) => seq.serialize_element(overlap)?,
            }
        }
        seq.end()
    }
}

pub(crate) enum ReportRow<'a> {
    Owned(&'a Conflict),
    Overlap(&'a CompactXPathOverlap),
}

impl Serialize for ReportRow<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Owned(conflict) => conflict.serialize(serializer),
            Self::Overlap(overlap) => overlap.serialize(serializer),
        }
    }
}

impl<'a> ReportRow<'a> {
    pub(crate) fn kind(&self) -> &'static str {
        match self {
            Self::Owned(Conflict::Def(_)) | Self::Overlap(_) => "def",
            Self::Owned(Conflict::Harmony(_)) => "harmony",
        }
    }

    pub(crate) fn severity(&self) -> Severity {
        match self {
            Self::Owned(conflict) => conflict.severity(),
            Self::Overlap(overlap) => overlap.severity(),
        }
    }

    pub(crate) fn target(&self) -> (&str, &str) {
        match self {
            Self::Owned(Conflict::Def(conflict)) => {
                (&conflict.target.def_type, &conflict.target.def_name)
            }
            Self::Owned(Conflict::Harmony(conflict)) => {
                (&conflict.target.type_name, &conflict.target.method_name)
            }
            Self::Overlap(overlap) => overlap.target(),
        }
    }

    pub(crate) fn mechanism_key(&self) -> Option<&'static str> {
        match self {
            Self::Owned(Conflict::Def(conflict)) => Some(match &conflict.mechanism {
                crate::DefConflictMechanism::DirectReplacement { .. } => "direct_replacement",
                crate::DefConflictMechanism::XPathOverlap { .. } => "x_path_overlap",
                crate::DefConflictMechanism::XPathOnReplacedDef { .. } => "x_path_on_replaced_def",
                crate::DefConflictMechanism::XPathSameDefNonOverlap { .. } => {
                    "xpath_same_def_non_overlap"
                }
            }),
            Self::Owned(Conflict::Harmony(_)) => None,
            Self::Overlap(_) => Some("x_path_overlap"),
        }
    }

    pub(crate) fn visit_involved_mods(&self, mut visitor: impl FnMut(&crate::ModSummary)) {
        match self {
            Self::Owned(Conflict::Def(conflict)) => {
                for mod_summary in &conflict.mods {
                    visitor(mod_summary);
                }
            }
            Self::Owned(Conflict::Harmony(conflict)) => {
                for patch in &conflict.patches {
                    visitor(&patch.mod_summary);
                }
            }
            Self::Overlap(overlap) => {
                for mod_summary in overlap.mods() {
                    visitor(mod_summary);
                }
            }
        }
    }
}

fn summarize<'a>(
    total_mods: usize,
    conflicts: impl IntoIterator<Item = ReportRow<'a>>,
) -> ReportSummary {
    let mut counts = SeverityCounts {
        error: 0,
        warning: 0,
        info: 0,
    };
    let mut mods = HashSet::new();
    for row in conflicts {
        let severity = match row {
            ReportRow::Owned(c) => {
                mods.extend(c.involved_mods().into_iter().map(|m| m.package_id.as_str()));
                c.severity()
            }
            ReportRow::Overlap(c) => {
                mods.extend(c.mods().map(|m| m.package_id.as_str()));
                c.severity()
            }
        };
        match severity {
            Severity::Error => counts.error += 1,
            Severity::Warning => counts.warning += 1,
            Severity::Info => counts.info += 1,
        }
    }
    ReportSummary {
        total_mods,
        mods_with_conflicts: mods.len(),
        conflicts_by_severity: counts,
    }
}

fn has_error_diagnostics(diagnostics: &[Diagnostic]) -> bool {
    diagnostics.iter().any(|d| d.severity == Severity::Error)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conflict::*;
    use crate::testutil::test_mod_summary;

    fn test_metadata() -> ReportMetadata {
        ReportMetadata {
            timestamp: "2026-06-14T00:00:00Z".into(),
            game_version: Some("1.5".into()),
            order_aware: false,
            mods_scanned: vec![test_mod_summary("mod.a"), test_mod_summary("mod.b")],
        }
    }

    #[test]
    #[cfg(target_pointer_width = "64")]
    fn severity_counts_serialize_above_u32_max() {
        let count = u32::MAX as usize + 1;
        let counts = SeverityCounts {
            error: count,
            warning: 0,
            info: 0,
        };
        let _: usize = counts.error;
        let _: usize = counts.warning;
        let _: usize = counts.info;
        assert_eq!(
            serde_json::to_value(counts).unwrap()["error"],
            4_294_967_296u64
        );
    }

    #[test]
    fn report_counts_severities() {
        let conflicts = vec![
            Conflict::Def(DefConflict {
                target: DefTarget {
                    def_type: "ThingDef".into(),
                    def_name: "A".into(),
                },
                mods: vec![test_mod_summary("mod.a"), test_mod_summary("mod.b")],
                mechanism: DefConflictMechanism::DirectReplacement {
                    divergent_fields: vec!["label".into()],
                },
                winner: None,
                condition: None,
            }),
            Conflict::Def(DefConflict {
                target: DefTarget {
                    def_type: "ThingDef".into(),
                    def_name: "B".into(),
                },
                mods: vec![test_mod_summary("mod.a"), test_mod_summary("mod.b")],
                mechanism: DefConflictMechanism::XPathOverlap {
                    xpath_a: "a".into(),
                    xpath_b: "b".into(),
                    wildcard: false,
                },
                winner: None,
                condition: None,
            }),
        ];

        let report = Report::build(test_metadata(), conflicts, vec![]);
        let _: usize = report.summary.total_mods;
        let _: usize = report.summary.mods_with_conflicts;
        assert_eq!(report.summary.conflicts_by_severity.error, 1);
        assert_eq!(report.summary.conflicts_by_severity.warning, 1);
        assert!(report.has_errors());
    }

    #[test]
    fn has_error_diagnostics_ignores_warnings_and_conflicts() {
        let diag = |sev: crate::Severity| crate::Diagnostic {
            affected_mod: None,
            severity: sev,
            message: "m".into(),
            source: crate::DiagnosticSource::MetadataResolution,
            analysis_incomplete: false,
            code: None,
            params: Default::default(),
        };
        let meta = || ReportMetadata {
            timestamp: "t".into(),
            game_version: None,
            order_aware: false,
            mods_scanned: vec![],
        };
        let r = Report::build(
            meta(),
            vec![],
            vec![diag(crate::Severity::Warning), diag(crate::Severity::Info)],
        );
        assert!(!r.has_error_diagnostics());
        let r = Report::build(meta(), vec![], vec![diag(crate::Severity::Error)]);
        assert!(r.has_error_diagnostics());

        // Error-severity CONFLICTS must not leak into has_error_diagnostics:
        // the two channels are independent (drives exit 1 vs exit 3).
        let conflict_report = Report::build(
            meta(),
            vec![Conflict::Def(DefConflict {
                target: DefTarget {
                    def_type: "ThingDef".into(),
                    def_name: "A".into(),
                },
                mods: vec![test_mod_summary("mod.a"), test_mod_summary("mod.b")],
                mechanism: DefConflictMechanism::DirectReplacement {
                    divergent_fields: vec!["label".into()],
                },
                winner: None,
                condition: None,
            })],
            vec![diag(crate::Severity::Warning)],
        );
        assert!(conflict_report.has_errors());
        assert!(!conflict_report.has_error_diagnostics());
    }

    #[test]
    fn report_json_roundtrip() {
        let report = Report::build(test_metadata(), vec![], vec![]);
        let json = serde_json::to_string_pretty(&report).unwrap();
        let parsed: Report = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.schema_version, 3);
    }

    #[test]
    fn report_serializes_same_def_non_overlap_with_pinned_tag_and_xpath_pairs() {
        let conflict = Conflict::Def(DefConflict {
            target: DefTarget {
                def_type: "ThingDef".into(),
                def_name: "Steel".into(),
            },
            mods: vec![test_mod_summary("mod.a"), test_mod_summary("mod.b")],
            mechanism: DefConflictMechanism::XPathSameDefNonOverlap {
                xpath_pairs: vec![(
                    "Defs/ThingDef[defName='Steel']/label".into(),
                    "Defs/ThingDef[defName='Steel']/description".into(),
                )],
            },
            winner: None,
            condition: None,
        });
        let report = Report::build(test_metadata(), vec![conflict], vec![]);
        let json = serde_json::to_value(&report).unwrap();

        assert_eq!(json["schema_version"], 3);
        let roundtrip: Report = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(roundtrip.conflicts.len(), 1);
        let existing_xpath_overlap = serde_json::to_value(DefConflictMechanism::XPathOverlap {
            xpath_a: "a".into(),
            xpath_b: "b".into(),
            wildcard: false,
        })
        .unwrap();
        assert!(existing_xpath_overlap.get("x_path_overlap").is_some());
        assert_eq!(
            json["conflicts"][0]["mechanism"]["xpath_same_def_non_overlap"]["xpath_pairs"],
            serde_json::json!([[
                "Defs/ThingDef[defName='Steel']/label",
                "Defs/ThingDef[defName='Steel']/description"
            ]])
        );
    }

    #[test]
    fn report_filters_by_severity() {
        let conflicts = vec![
            Conflict::Def(DefConflict {
                target: DefTarget {
                    def_type: "ThingDef".into(),
                    def_name: "A".into(),
                },
                mods: vec![test_mod_summary("mod.a"), test_mod_summary("mod.b")],
                mechanism: DefConflictMechanism::DirectReplacement {
                    divergent_fields: vec!["label".into()],
                },
                winner: None,
                condition: None,
            }),
            Conflict::Def(DefConflict {
                target: DefTarget {
                    def_type: "ThingDef".into(),
                    def_name: "B".into(),
                },
                mods: vec![test_mod_summary("mod.a"), test_mod_summary("mod.b")],
                mechanism: DefConflictMechanism::XPathOverlap {
                    xpath_a: "a".into(),
                    xpath_b: "b".into(),
                    wildcard: false,
                },
                winner: None,
                condition: None,
            }),
        ];

        let report = Report::build(test_metadata(), conflicts, vec![]);
        let errors_only = report.conflicts_at_or_above(Severity::Error);
        assert_eq!(errors_only.len(), 1);
    }
}
