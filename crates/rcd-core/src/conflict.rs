use crate::{ModSummary, Severity};
use serde::{Deserialize, Serialize, Serializer, ser::SerializeSeq};
use std::{borrow::Cow, sync::Arc};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DefTarget {
    pub def_type: String,
    pub def_name: String,
}

impl std::fmt::Display for DefTarget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:{}", self.def_type, self.def_name)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DefConflictMechanism {
    DirectReplacement {
        divergent_fields: Vec<String>,
    },
    XPathOverlap {
        xpath_a: String,
        xpath_b: String,
        wildcard: bool,
    },
    XPathOnReplacedDef {
        xpath: String,
        replaced_by: String,
    },
    #[serde(rename = "xpath_same_def_non_overlap")]
    XPathSameDefNonOverlap {
        xpath_pairs: Vec<(String, String)>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DefConflict {
    pub target: DefTarget,
    pub mods: Vec<ModSummary>,
    pub mechanism: DefConflictMechanism,
    pub winner: Option<String>,
    pub condition: Option<String>,
}

#[derive(Clone, Copy)]
enum ModRefs<'a> {
    Slice(&'a [ModSummary]),
    Pair([&'a ModSummary; 2]),
}

impl Serialize for ModRefs<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Slice(mods) => mods.serialize(serializer),
            Self::Pair([a, b]) => {
                let mut seq = serializer.serialize_seq(Some(2))?;
                seq.serialize_element(a)?;
                seq.serialize_element(b)?;
                seq.end()
            }
        }
    }
}

#[derive(Clone, Copy)]
enum ConditionRef<'a> {
    Text(&'a str),
    RequiredMod(&'a str),
}

impl Serialize for ConditionRef<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Text(text) => serializer.serialize_str(text),
            Self::RequiredMod(mod_id) => {
                serializer.collect_str(&format_args!("requires mod: {mod_id}"))
            }
        }
    }
}

#[derive(Clone, Copy, Serialize)]
struct DefTargetRef<'a> {
    def_type: &'a str,
    def_name: &'a str,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum DefMechanismRef<'a> {
    DirectReplacement {
        divergent_fields: &'a [String],
    },
    XPathOverlap {
        xpath_a: &'a str,
        xpath_b: &'a str,
        wildcard: bool,
    },
    XPathOnReplacedDef {
        xpath: &'a str,
        replaced_by: &'a str,
    },
    #[serde(rename = "xpath_same_def_non_overlap")]
    XPathSameDefNonOverlap {
        xpath_pairs: &'a [(String, String)],
    },
}

#[derive(Clone, Copy, Serialize)]
struct DefPayloadRef<'a> {
    target: DefTargetRef<'a>,
    mods: ModRefs<'a>,
    mechanism: DefMechanismRef<'a>,
    winner: Option<&'a str>,
    condition: Option<ConditionRef<'a>>,
}

impl<'a> From<&'a DefConflict> for DefPayloadRef<'a> {
    fn from(value: &'a DefConflict) -> Self {
        let mechanism = match &value.mechanism {
            DefConflictMechanism::DirectReplacement { divergent_fields } => {
                DefMechanismRef::DirectReplacement { divergent_fields }
            }
            DefConflictMechanism::XPathOverlap {
                xpath_a,
                xpath_b,
                wildcard,
            } => DefMechanismRef::XPathOverlap {
                xpath_a,
                xpath_b,
                wildcard: *wildcard,
            },
            DefConflictMechanism::XPathOnReplacedDef { xpath, replaced_by } => {
                DefMechanismRef::XPathOnReplacedDef { xpath, replaced_by }
            }
            DefConflictMechanism::XPathSameDefNonOverlap { xpath_pairs } => {
                DefMechanismRef::XPathSameDefNonOverlap { xpath_pairs }
            }
        };

        Self {
            target: DefTargetRef {
                def_type: &value.target.def_type,
                def_name: &value.target.def_name,
            },
            mods: ModRefs::Slice(&value.mods),
            mechanism,
            winner: value.winner.as_deref(),
            condition: value.condition.as_deref().map(ConditionRef::Text),
        }
    }
}

fn serialize_def_payload<S: Serializer>(
    payload: DefPayloadRef<'_>,
    severity: Severity,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    #[derive(Serialize)]
    #[serde(tag = "type", rename_all = "snake_case")]
    enum Repr<'a> {
        Def {
            #[serde(flatten)]
            payload: DefPayloadRef<'a>,
            severity: Severity,
        },
    }

    Repr::Def { payload, severity }.serialize(serializer)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HarmonyPatchKind {
    Prefix,
    Postfix,
    Transpiler,
    Finalizer,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HarmonyPatchInfo {
    pub mod_summary: ModSummary,
    pub dll_name: String,
    pub patch_kind: HarmonyPatchKind,
    pub priority: i32,
    pub before: Vec<String>,
    pub after: Vec<String>,
    pub returns_bool: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HarmonyTarget {
    pub type_name: String,
    pub method_name: String,
    pub parameter_types: Option<Vec<String>>,
}

impl std::fmt::Display for HarmonyTarget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}::{}", self.type_name, self.method_name)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HarmonyConflict {
    pub target: HarmonyTarget,
    pub patches: Vec<HarmonyPatchInfo>,
    pub short_circuit_risk: bool,
    pub execution_order: Option<Vec<String>>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Conflict {
    Def(DefConflict),
    Harmony(HarmonyConflict),
}

impl Serialize for Conflict {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        #[serde(tag = "type", rename_all = "snake_case")]
        enum HarmonyRepr<'a> {
            Harmony {
                #[serde(flatten)]
                payload: &'a HarmonyConflict,
                severity: Severity,
            },
        }

        let severity = self.severity();
        match self {
            Self::Def(payload) => serialize_def_payload(payload.into(), severity, serializer),
            Self::Harmony(payload) => {
                HarmonyRepr::Harmony { payload, severity }.serialize(serializer)
            }
        }
    }
}

impl Conflict {
    pub fn severity(&self) -> Severity {
        match self {
            Conflict::Def(dc) => match &dc.mechanism {
                DefConflictMechanism::DirectReplacement { .. } => Severity::Error,
                DefConflictMechanism::XPathOverlap { wildcard, .. } => {
                    xpath_overlap_severity(*wildcard)
                }
                DefConflictMechanism::XPathOnReplacedDef { .. } => Severity::Error,
                DefConflictMechanism::XPathSameDefNonOverlap { .. } => Severity::Info,
            },
            Conflict::Harmony(hc) => {
                let kinds: Vec<_> = hc.patches.iter().map(|p| p.patch_kind).collect();
                let has_prefix = kinds.contains(&HarmonyPatchKind::Prefix);
                let has_transpiler = kinds.contains(&HarmonyPatchKind::Transpiler);

                let mut transpiler_mods: Vec<&str> = hc
                    .patches
                    .iter()
                    .filter(|p| p.patch_kind == HarmonyPatchKind::Transpiler)
                    .map(|p| p.mod_summary.package_id.as_str())
                    .collect();
                transpiler_mods.sort_unstable();
                transpiler_mods.dedup();
                let has_multi_mod_transpilers = transpiler_mods.len() >= 2;

                if hc.short_circuit_risk {
                    Severity::Error
                } else if (has_prefix && has_transpiler) || has_multi_mod_transpilers {
                    Severity::Warning
                } else {
                    Severity::Info
                }
            }
        }
    }

    pub fn involved_mods(&self) -> Vec<&ModSummary> {
        match self {
            Conflict::Def(dc) => dc.mods.iter().collect(),
            Conflict::Harmony(hc) => hc.patches.iter().map(|p| &p.mod_summary).collect(),
        }
    }
}

fn xpath_overlap_severity(wildcard: bool) -> Severity {
    if wildcard {
        Severity::Info
    } else {
        Severity::Warning
    }
}

/// A normalized, matchable XPath operation. Borrowed by the owned detector,
/// shared by all results involving this operation in the JSON detector.
#[doc(hidden)]
pub struct XPathOverlapOp<'a> {
    mod_summary: Cow<'a, ModSummary>,
    xpath: Cow<'a, str>,
    def_type: Cow<'a, str>,
    def_name: Option<Cow<'a, str>>,
    required_mod: Option<Cow<'a, str>>,
    load_position: Option<usize>,
}

impl<'a> XPathOverlapOp<'a> {
    pub fn new(
        mod_summary: &'a ModSummary,
        xpath: &'a str,
        def_type: &'a str,
        def_name: Option<&'a str>,
        required_mod: Option<&'a str>,
        load_position: Option<usize>,
    ) -> Self {
        Self {
            mod_summary: Cow::Borrowed(mod_summary),
            xpath: Cow::Borrowed(xpath),
            def_type: Cow::Borrowed(def_type),
            def_name: def_name.map(Cow::Borrowed),
            required_mod: required_mod.map(Cow::Borrowed),
            load_position,
        }
    }

    pub fn into_shared(self) -> Arc<XPathOverlapOp<'static>> {
        Arc::new(XPathOverlapOp {
            mod_summary: Cow::Owned(self.mod_summary.into_owned()),
            xpath: Cow::Owned(self.xpath.into_owned()),
            def_type: Cow::Owned(self.def_type.into_owned()),
            def_name: self.def_name.map(|name| Cow::Owned(name.into_owned())),
            required_mod: self.required_mod.map(|id| Cow::Owned(id.into_owned())),
            load_position: self.load_position,
        })
    }

    pub fn conflict_with(&self, other: &XPathOverlapOp<'_>) -> Conflict {
        let winner = self.load_position.zip(other.load_position).map(|(a, b)| {
            let side = if a > b { self } else { other };
            side.mod_summary.package_id.clone()
        });
        let condition = self
            .required_mod
            .as_deref()
            .or(other.required_mod.as_deref())
            .map(|id| format!("requires mod: {id}"));
        Conflict::Def(DefConflict {
            target: DefTarget {
                def_type: self.def_type.to_string(),
                def_name: self
                    .def_name
                    .as_deref()
                    .or(other.def_name.as_deref())
                    .unwrap_or_default()
                    .to_owned(),
            },
            mods: vec![
                self.mod_summary.as_ref().clone(),
                other.mod_summary.as_ref().clone(),
            ],
            mechanism: DefConflictMechanism::XPathOverlap {
                xpath_a: self.xpath.to_string(),
                xpath_b: other.xpath.to_string(),
                wildcard: self.is_wildcard() || other.is_wildcard(),
            },
            winner,
            condition,
        })
    }

    fn is_wildcard(&self) -> bool {
        self.def_name.is_none()
    }
}

/// Internal cross-crate adapter; not a variant of `Conflict`.
#[doc(hidden)]
pub struct CompactXPathOverlap([Arc<XPathOverlapOp<'static>>; 2]);

impl CompactXPathOverlap {
    pub fn new(a: &Arc<XPathOverlapOp<'static>>, b: &Arc<XPathOverlapOp<'static>>) -> Self {
        Self([Arc::clone(a), Arc::clone(b)])
    }

    pub(crate) fn severity(&self) -> Severity {
        xpath_overlap_severity(self.0.iter().any(|op| op.is_wildcard()))
    }

    pub(crate) fn mods(&self) -> [&ModSummary; 2] {
        let [a, b] = &self.0;
        [a.mod_summary.as_ref(), b.mod_summary.as_ref()]
    }

    pub(crate) fn target(&self) -> (&str, &str) {
        let [a, b] = &self.0;
        (
            a.def_type.as_ref(),
            a.def_name
                .as_deref()
                .or(b.def_name.as_deref())
                .unwrap_or_default(),
        )
    }

    fn def_payload(&self) -> DefPayloadRef<'_> {
        let [a, b] = &self.0;
        let (target_def_type, target_def_name) = self.target();
        let winner = a.load_position.zip(b.load_position).map(|(left, right)| {
            let side = if left > right { a } else { b };
            side.mod_summary.package_id.as_str()
        });
        let condition = a
            .required_mod
            .as_deref()
            .or(b.required_mod.as_deref())
            .map(ConditionRef::RequiredMod);

        DefPayloadRef {
            target: DefTargetRef {
                def_type: target_def_type,
                def_name: target_def_name,
            },
            mods: ModRefs::Pair([a.mod_summary.as_ref(), b.mod_summary.as_ref()]),
            mechanism: DefMechanismRef::XPathOverlap {
                xpath_a: a.xpath.as_ref(),
                xpath_b: b.xpath.as_ref(),
                wildcard: a.is_wildcard() || b.is_wildcard(),
            },
            winner,
            condition,
        }
    }
}

impl Serialize for CompactXPathOverlap {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serialize_def_payload(self.def_payload(), self.severity(), serializer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::test_mod_summary;
    use serde_json::{Value, json};
    use std::sync::Arc;

    fn difficult_overlap_inputs() -> Vec<(
        &'static str,
        Arc<XPathOverlapOp<'static>>,
        Arc<XPathOverlapOp<'static>>,
    )> {
        let mut a_named = test_mod_summary("mod.a");
        a_named.author = Some("Author \"A\"\n雪".into());
        let mut b_named = test_mod_summary("mod.b");
        b_named.author = Some("B\\Back".into());

        let named_control = (
            "named_control_unequal_first_required",
            XPathOverlapOp::new(
                &a_named,
                "Defs/ThingDef[defName=\"雪\"]/@Label",
                "ThingDef",
                Some("Steel\"\\雪\n"),
                Some("req.first"),
                Some(5),
            )
            .into_shared(),
            XPathOverlapOp::new(
                &b_named,
                "Defs/ThingDef/label\t",
                "ThingDef",
                None,
                Some("req.second"),
                Some(3),
            )
            .into_shared(),
        );

        let wildcard_second_required = (
            "wildcard_absent_winner_second_required",
            XPathOverlapOp::new(
                &test_mod_summary("mod.w1"),
                "Defs/ThingDef/statBases",
                "ThingDef",
                None,
                None,
                None,
            )
            .into_shared(),
            XPathOverlapOp::new(
                &test_mod_summary("mod.w2"),
                "Defs/ThingDef/label",
                "ThingDef",
                None,
                Some("req.second"),
                Some(9),
            )
            .into_shared(),
        );

        let empty_equal = (
            "empty_target_equal_positions",
            XPathOverlapOp::new(
                &test_mod_summary("mod.e1"),
                "Defs/ThingDef[defName=\"\"]/label",
                "ThingDef",
                Some(""),
                Some("req.first"),
                Some(2),
            )
            .into_shared(),
            XPathOverlapOp::new(
                &test_mod_summary("mod.e2"),
                "Defs/ThingDef[defName=\"\"]/statBases",
                "ThingDef",
                Some(""),
                None,
                Some(2),
            )
            .into_shared(),
        );

        let named_absent = (
            "named_target_absent_positions",
            XPathOverlapOp::new(
                &test_mod_summary("mod.n1"),
                "Defs/ThingDef[defName=\"Named\"]/label",
                "ThingDef",
                Some("Named"),
                None,
                None,
            )
            .into_shared(),
            XPathOverlapOp::new(
                &test_mod_summary("mod.n2"),
                "Defs/ThingDef[defName=\"Named\"]/description",
                "ThingDef",
                Some("Named"),
                None,
                None,
            )
            .into_shared(),
        );

        vec![
            named_control,
            wildcard_second_required,
            empty_equal,
            named_absent,
        ]
    }

    fn expected_condition_for_case(name: &str) -> Value {
        match name {
            "named_control_unequal_first_required" => json!("requires mod: req.first"),
            "wildcard_absent_winner_second_required" => json!("requires mod: req.second"),
            "empty_target_equal_positions" => json!("requires mod: req.first"),
            "named_target_absent_positions" => Value::Null,
            _ => panic!("missing expected condition mapping for case {name}"),
        }
    }

    #[test]
    fn def_wire_baseline_all_mechanisms() {
        let source_revision = "b0c55f4c3bcc2b1d95b1bc50e5977992afeb0a34";

        let direct = Conflict::Def(DefConflict {
            target: DefTarget {
                def_type: "ThingDef".into(),
                def_name: "Steel".into(),
            },
            mods: vec![test_mod_summary("mod.a"), test_mod_summary("mod.b")],
            mechanism: DefConflictMechanism::DirectReplacement {
                divergent_fields: vec!["label".into(), "statBases/MaxHitPoints".into()],
            },
            winner: Some("mod.a".into()),
            condition: None,
        });

        let xpath_overlap = Conflict::Def(DefConflict {
            target: DefTarget {
                def_type: "ThingDef".into(),
                def_name: "Steel".into(),
            },
            mods: vec![test_mod_summary("mod.x1"), test_mod_summary("mod.x2")],
            mechanism: DefConflictMechanism::XPathOverlap {
                xpath_a: "Defs/ThingDef[defName=\"Steel\"]/label".into(),
                xpath_b: "Defs/ThingDef/label".into(),
                wildcard: true,
            },
            winner: None,
            condition: Some("requires mod: mod.x1".into()),
        });

        let xpath_on_replaced = Conflict::Def(DefConflict {
            target: DefTarget {
                def_type: "ThingDef".into(),
                def_name: "Steel".into(),
            },
            mods: vec![test_mod_summary("mod.r1"), test_mod_summary("mod.r2")],
            mechanism: DefConflictMechanism::XPathOnReplacedDef {
                xpath: "Defs/ThingDef[defName=\"Steel\"]/description".into(),
                replaced_by: "mod.r2".into(),
            },
            winner: Some("mod.r2".into()),
            condition: None,
        });

        let same_def_non_overlap = Conflict::Def(DefConflict {
            target: DefTarget {
                def_type: "ThingDef".into(),
                def_name: "Steel".into(),
            },
            mods: vec![test_mod_summary("mod.s1"), test_mod_summary("mod.s2")],
            mechanism: DefConflictMechanism::XPathSameDefNonOverlap {
                xpath_pairs: vec![
                    (
                        "Defs/ThingDef[defName=\"Steel\"]/label".into(),
                        "Defs/ThingDef[defName=\"Steel\"]/description".into(),
                    ),
                    (
                        "Defs/ThingDef/comps/li".into(),
                        "Defs/ThingDef/comps/li[2]".into(),
                    ),
                ],
            },
            winner: None,
            condition: Some("requires mod: mod.s1".into()),
        });

        let cases = [
            (
                "direct_replacement",
                direct,
                r#"{"type":"def","target":{"def_type":"ThingDef","def_name":"Steel"},"mods":[{"package_id":"mod.a","name":"mod.a","author":null,"is_base_content":false},{"package_id":"mod.b","name":"mod.b","author":null,"is_base_content":false}],"mechanism":{"direct_replacement":{"divergent_fields":["label","statBases/MaxHitPoints"]}},"winner":"mod.a","condition":null,"severity":"error"}"#,
            ),
            (
                "x_path_overlap",
                xpath_overlap,
                r#"{"type":"def","target":{"def_type":"ThingDef","def_name":"Steel"},"mods":[{"package_id":"mod.x1","name":"mod.x1","author":null,"is_base_content":false},{"package_id":"mod.x2","name":"mod.x2","author":null,"is_base_content":false}],"mechanism":{"x_path_overlap":{"xpath_a":"Defs/ThingDef[defName=\"Steel\"]/label","xpath_b":"Defs/ThingDef/label","wildcard":true}},"winner":null,"condition":"requires mod: mod.x1","severity":"info"}"#,
            ),
            (
                "x_path_on_replaced_def",
                xpath_on_replaced,
                r#"{"type":"def","target":{"def_type":"ThingDef","def_name":"Steel"},"mods":[{"package_id":"mod.r1","name":"mod.r1","author":null,"is_base_content":false},{"package_id":"mod.r2","name":"mod.r2","author":null,"is_base_content":false}],"mechanism":{"x_path_on_replaced_def":{"xpath":"Defs/ThingDef[defName=\"Steel\"]/description","replaced_by":"mod.r2"}},"winner":"mod.r2","condition":null,"severity":"error"}"#,
            ),
            (
                "xpath_same_def_non_overlap",
                same_def_non_overlap,
                r#"{"type":"def","target":{"def_type":"ThingDef","def_name":"Steel"},"mods":[{"package_id":"mod.s1","name":"mod.s1","author":null,"is_base_content":false},{"package_id":"mod.s2","name":"mod.s2","author":null,"is_base_content":false}],"mechanism":{"xpath_same_def_non_overlap":{"xpath_pairs":[["Defs/ThingDef[defName=\"Steel\"]/label","Defs/ThingDef[defName=\"Steel\"]/description"],["Defs/ThingDef/comps/li","Defs/ThingDef/comps/li[2]"]]}},"winner":null,"condition":"requires mod: mod.s1","severity":"info"}"#,
            ),
        ];

        for (name, conflict, baseline_json) in cases {
            assert_eq!(
                serde_json::to_string(&conflict).unwrap(),
                baseline_json,
                "{name} drifted from source revision {source_revision}",
            );
        }
    }

    #[test]
    fn def_wire_baseline_difficult_overlaps() {
        let source_revision = "b0c55f4c3bcc2b1d95b1bc50e5977992afeb0a34";
        let baseline = [
            (
                "named_control_unequal_first_required",
                r#"{"type":"def","target":{"def_type":"ThingDef","def_name":"Steel\"\\雪\n"},"mods":[{"package_id":"mod.a","name":"mod.a","author":"Author \"A\"\n雪","is_base_content":false},{"package_id":"mod.b","name":"mod.b","author":"B\\Back","is_base_content":false}],"mechanism":{"x_path_overlap":{"xpath_a":"Defs/ThingDef[defName=\"雪\"]/@Label","xpath_b":"Defs/ThingDef/label\t","wildcard":true}},"winner":"mod.a","condition":"requires mod: req.first","severity":"info"}"#,
            ),
            (
                "wildcard_absent_winner_second_required",
                r#"{"type":"def","target":{"def_type":"ThingDef","def_name":""},"mods":[{"package_id":"mod.w1","name":"mod.w1","author":null,"is_base_content":false},{"package_id":"mod.w2","name":"mod.w2","author":null,"is_base_content":false}],"mechanism":{"x_path_overlap":{"xpath_a":"Defs/ThingDef/statBases","xpath_b":"Defs/ThingDef/label","wildcard":true}},"winner":null,"condition":"requires mod: req.second","severity":"info"}"#,
            ),
            (
                "empty_target_equal_positions",
                r#"{"type":"def","target":{"def_type":"ThingDef","def_name":""},"mods":[{"package_id":"mod.e1","name":"mod.e1","author":null,"is_base_content":false},{"package_id":"mod.e2","name":"mod.e2","author":null,"is_base_content":false}],"mechanism":{"x_path_overlap":{"xpath_a":"Defs/ThingDef[defName=\"\"]/label","xpath_b":"Defs/ThingDef[defName=\"\"]/statBases","wildcard":false}},"winner":"mod.e2","condition":"requires mod: req.first","severity":"warning"}"#,
            ),
            (
                "named_target_absent_positions",
                r#"{"type":"def","target":{"def_type":"ThingDef","def_name":"Named"},"mods":[{"package_id":"mod.n1","name":"mod.n1","author":null,"is_base_content":false},{"package_id":"mod.n2","name":"mod.n2","author":null,"is_base_content":false}],"mechanism":{"x_path_overlap":{"xpath_a":"Defs/ThingDef[defName=\"Named\"]/label","xpath_b":"Defs/ThingDef[defName=\"Named\"]/description","wildcard":false}},"winner":null,"condition":null,"severity":"warning"}"#,
            ),
        ];

        let overlap_inputs = difficult_overlap_inputs();
        assert_eq!(
            overlap_inputs.len(),
            baseline.len(),
            "difficult overlap fixture/control length mismatch"
        );

        for ((name, a, b), (expected_name, baseline_json)) in
            overlap_inputs.into_iter().zip(baseline)
        {
            assert_eq!(
                name, expected_name,
                "baseline ordering mismatch for difficult overlap controls"
            );
            let compact = CompactXPathOverlap::new(&a, &b);
            let owned = a.conflict_with(&b);

            assert_eq!(
                serde_json::to_string(&owned).unwrap(),
                baseline_json,
                "owned {name} drifted from source revision {source_revision}",
            );
            assert_eq!(
                serde_json::to_string(&compact).unwrap(),
                baseline_json,
                "compact {name} drifted from source revision {source_revision}",
            );
        }
    }

    #[test]
    fn compact_overlap_shares_descriptors_and_chooses_second_on_equal_positions() {
        let mut a = test_mod_summary("mod.a");
        a.author = Some("Author \"A\"".into());
        let b = test_mod_summary("mod.b");
        let xpath_a = r#"Defs/ThingDef[defName="Steel"]/label"#;
        let xpath_b = "Defs/ThingDef/label";
        // Equal known positions cannot arise for distinct IDs in LoadOrder today,
        // but a match with equal positions has always selected the second side.
        let a = XPathOverlapOp::new(&a, xpath_a, "ThingDef", Some("Steel"), Some("A"), Some(2))
            .into_shared();
        let b =
            XPathOverlapOp::new(&b, xpath_b, "ThingDef", None, Some("B"), Some(2)).into_shared();
        let weak_a = std::sync::Arc::downgrade(&a);
        let first = CompactXPathOverlap::new(&a, &b);
        let second = CompactXPathOverlap::new(&a, &b);
        let owned = a.conflict_with(&b);
        drop(a);
        drop(b);
        assert_eq!(
            weak_a.strong_count(),
            2,
            "both rows must retain the same descriptor"
        );
        let bytes = serde_json::to_vec(&first).unwrap();
        assert_eq!(serde_json::to_vec(&second).unwrap(), bytes);
        assert_eq!(serde_json::to_vec(&owned).unwrap(), bytes);

        let decoded: Conflict = serde_json::from_slice(&bytes).unwrap();
        let def = match &decoded {
            Conflict::Def(def) => def,
            Conflict::Harmony(_) => panic!("expected Def"),
        };
        assert_eq!(def.winner.as_deref(), Some("mod.b"));
        assert_eq!(def.condition.as_deref(), Some("requires mod: A"));
        assert_eq!(def.mods[0].author.as_deref(), Some("Author \"A\""));

        let decoded_value: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            decoded_value["mechanism"]
                .as_object()
                .unwrap()
                .keys()
                .next()
                .unwrap(),
            "x_path_overlap"
        );
        assert_eq!(decoded_value["condition"], json!("requires mod: A"));
        assert_eq!(serde_json::to_vec(&decoded).unwrap(), bytes);
        drop(first);
        drop(second);
        assert!(weak_a.upgrade().is_none());
    }

    #[test]
    fn compact_overlap_difficult_cases_match_owned_construction() {
        for (name, a, b) in difficult_overlap_inputs() {
            let compact = CompactXPathOverlap::new(&a, &b);
            let owned = a.conflict_with(&b);
            assert_eq!(
                serde_json::to_vec(&compact).unwrap(),
                serde_json::to_vec(&owned).unwrap(),
                "owned/compact bytes diverged for {name}"
            );

            let decoded: Value = serde_json::to_value(&compact).unwrap();
            assert_eq!(
                decoded["mechanism"]
                    .as_object()
                    .unwrap()
                    .keys()
                    .next()
                    .unwrap(),
                "x_path_overlap",
                "mechanism key drifted for {name}"
            );
            assert_eq!(
                decoded["condition"],
                expected_condition_for_case(name),
                "condition drifted for {name}"
            );
        }
    }

    #[test]
    fn compact_overlap_payload_is_borrowed() {
        let mut left_mod = test_mod_summary("mod.left");
        left_mod.author = Some("left".into());
        let right_mod = test_mod_summary("mod.right");
        let left = XPathOverlapOp::new(
            &left_mod,
            "Defs/ThingDef[defName=\"Steel\"]/label",
            "ThingDef",
            Some("Steel"),
            Some("req.left"),
            Some(5),
        )
        .into_shared();
        let right = XPathOverlapOp::new(
            &right_mod,
            "Defs/ThingDef[defName=\"Steel\"]/description",
            "ThingDef",
            Some("Steel"),
            None,
            Some(2),
        )
        .into_shared();

        let compact = CompactXPathOverlap::new(&left, &right);
        let payload = compact.def_payload();

        assert_eq!(payload.target.def_type, left.def_type.as_ref());
        assert_eq!(payload.target.def_name, left.def_name.as_deref().unwrap());
        assert!(std::ptr::eq(
            payload.target.def_type.as_ptr(),
            left.def_type.as_ref().as_ptr()
        ));
        assert!(std::ptr::eq(
            payload.target.def_name.as_ptr(),
            left.def_name.as_deref().unwrap().as_ptr()
        ));

        match payload.mods {
            ModRefs::Pair([mod_a, mod_b]) => {
                assert!(std::ptr::eq(mod_a, left.mod_summary.as_ref()));
                assert!(std::ptr::eq(mod_b, right.mod_summary.as_ref()));
            }
            ModRefs::Slice(_) => panic!("expected pair-backed borrowed mods"),
        }

        match payload.mechanism {
            DefMechanismRef::XPathOverlap {
                xpath_a,
                xpath_b,
                wildcard,
            } => {
                assert!(!wildcard);
                assert!(std::ptr::eq(xpath_a.as_ptr(), left.xpath.as_ref().as_ptr()));
                assert!(std::ptr::eq(
                    xpath_b.as_ptr(),
                    right.xpath.as_ref().as_ptr()
                ));
            }
            _ => panic!("expected borrowed x_path_overlap mechanism"),
        }

        assert_eq!(payload.winner, Some("mod.left"));
        assert!(matches!(
            payload.condition,
            Some(ConditionRef::RequiredMod("req.left"))
        ));
    }

    #[test]
    fn serialized_conflict_includes_derived_severity() {
        let conflict = Conflict::Def(DefConflict {
            target: DefTarget {
                def_type: "ThingDef".into(),
                def_name: "Steel".into(),
            },
            mods: vec![],
            mechanism: DefConflictMechanism::DirectReplacement {
                divergent_fields: vec![],
            },
            winner: None,
            condition: None,
        });
        let value = serde_json::to_value(&conflict).unwrap();
        assert_eq!(value["type"], "def");
        assert_eq!(value["severity"], "error");
        let decoded: Conflict = serde_json::from_value(value).unwrap();
        assert_eq!(decoded.severity(), Severity::Error);
    }

    #[test]
    fn def_replacement_is_error() {
        let c = Conflict::Def(DefConflict {
            target: DefTarget {
                def_type: "ThingDef".into(),
                def_name: "Steel".into(),
            },
            mods: vec![test_mod_summary("mod.a"), test_mod_summary("mod.b")],
            mechanism: DefConflictMechanism::DirectReplacement {
                divergent_fields: vec!["statBases/MaxHitPoints".into()],
            },
            winner: None,
            condition: None,
        });
        assert_eq!(c.severity(), Severity::Error);
        assert_eq!(
            serde_json::to_value(&c).unwrap()["severity"],
            serde_json::to_value(c.severity()).unwrap()
        );
    }

    #[test]
    fn xpath_overlap_is_warning() {
        let c = Conflict::Def(DefConflict {
            target: DefTarget {
                def_type: "ThingDef".into(),
                def_name: "Steel".into(),
            },
            mods: vec![test_mod_summary("mod.a"), test_mod_summary("mod.b")],
            mechanism: DefConflictMechanism::XPathOverlap {
                xpath_a: "Defs/ThingDef[defName=\"Steel\"]/statBases".into(),
                xpath_b: "Defs/ThingDef[defName=\"Steel\"]/statBases".into(),
                wildcard: false,
            },
            winner: None,
            condition: None,
        });
        assert_eq!(c.severity(), Severity::Warning);
        assert_eq!(
            serde_json::to_value(&c).unwrap()["severity"],
            serde_json::to_value(c.severity()).unwrap()
        );
    }

    #[test]
    fn wildcard_xpath_overlap_is_info() {
        let c = Conflict::Def(DefConflict {
            target: DefTarget {
                def_type: "ThingDef".into(),
                def_name: String::new(),
            },
            mods: vec![test_mod_summary("mod.a"), test_mod_summary("mod.b")],
            mechanism: DefConflictMechanism::XPathOverlap {
                xpath_a: "Defs/ThingDef/statBases".into(),
                xpath_b: "Defs/ThingDef[defName=\"Steel\"]/statBases".into(),
                wildcard: true,
            },
            winner: None,
            condition: None,
        });
        assert_eq!(c.severity(), Severity::Info);
        assert_eq!(
            serde_json::to_value(&c).unwrap()["severity"],
            serde_json::to_value(c.severity()).unwrap()
        );
    }

    #[test]
    fn xpath_on_replaced_def_is_error() {
        let c = Conflict::Def(DefConflict {
            target: DefTarget {
                def_type: "ThingDef".into(),
                def_name: "Steel".into(),
            },
            mods: vec![test_mod_summary("mod.a"), test_mod_summary("mod.b")],
            mechanism: DefConflictMechanism::XPathOnReplacedDef {
                xpath: "Defs/ThingDef[defName=\"Steel\"]/statBases".into(),
                replaced_by: "mod.a".into(),
            },
            winner: None,
            condition: None,
        });
        assert_eq!(c.severity(), Severity::Error);
        assert_eq!(
            serde_json::to_value(&c).unwrap()["severity"],
            serde_json::to_value(c.severity()).unwrap()
        );
    }

    #[test]
    fn same_def_non_overlapping_xpaths_are_info() {
        let c = Conflict::Def(DefConflict {
            target: DefTarget {
                def_type: "ThingDef".into(),
                def_name: "Steel".into(),
            },
            mods: vec![test_mod_summary("mod.a"), test_mod_summary("mod.b")],
            mechanism: DefConflictMechanism::XPathSameDefNonOverlap {
                xpath_pairs: vec![("path/a".into(), "path/b".into())],
            },
            winner: None,
            condition: None,
        });
        assert_eq!(c.severity(), Severity::Info);
        assert_eq!(
            serde_json::to_value(&c).unwrap()["severity"],
            serde_json::to_value(c.severity()).unwrap()
        );
    }

    #[test]
    fn harmony_prefix_bool_is_error() {
        let c = Conflict::Harmony(HarmonyConflict {
            target: HarmonyTarget {
                type_name: "Pawn".into(),
                method_name: "Kill".into(),
                parameter_types: None,
            },
            patches: vec![
                HarmonyPatchInfo {
                    mod_summary: test_mod_summary("mod.a"),
                    dll_name: "ModA.dll".into(),
                    patch_kind: HarmonyPatchKind::Prefix,
                    priority: 400,
                    before: vec![],
                    after: vec![],
                    returns_bool: true,
                },
                HarmonyPatchInfo {
                    mod_summary: test_mod_summary("mod.b"),
                    dll_name: "ModB.dll".into(),
                    patch_kind: HarmonyPatchKind::Prefix,
                    priority: 400,
                    before: vec![],
                    after: vec![],
                    returns_bool: true,
                },
            ],
            short_circuit_risk: true,
            execution_order: None,
        });
        assert_eq!(c.severity(), Severity::Error);
        assert_eq!(
            serde_json::to_value(&c).unwrap()["severity"],
            serde_json::to_value(c.severity()).unwrap()
        );
    }

    #[test]
    fn harmony_postfix_only_is_info() {
        let c = Conflict::Harmony(HarmonyConflict {
            target: HarmonyTarget {
                type_name: "Pawn".into(),
                method_name: "GetGizmos".into(),
                parameter_types: None,
            },
            patches: vec![
                HarmonyPatchInfo {
                    mod_summary: test_mod_summary("mod.a"),
                    dll_name: "ModA.dll".into(),
                    patch_kind: HarmonyPatchKind::Postfix,
                    priority: 400,
                    before: vec![],
                    after: vec![],
                    returns_bool: false,
                },
                HarmonyPatchInfo {
                    mod_summary: test_mod_summary("mod.b"),
                    dll_name: "ModB.dll".into(),
                    patch_kind: HarmonyPatchKind::Postfix,
                    priority: 400,
                    before: vec![],
                    after: vec![],
                    returns_bool: false,
                },
            ],
            short_circuit_risk: false,
            execution_order: None,
        });
        assert_eq!(c.severity(), Severity::Info);
        assert_eq!(
            serde_json::to_value(&c).unwrap()["severity"],
            serde_json::to_value(c.severity()).unwrap()
        );
    }

    #[test]
    fn harmony_prefix_transpiler_is_warning() {
        let c = Conflict::Harmony(HarmonyConflict {
            target: HarmonyTarget {
                type_name: "Pawn".into(),
                method_name: "Kill".into(),
                parameter_types: None,
            },
            patches: vec![
                HarmonyPatchInfo {
                    mod_summary: test_mod_summary("mod.a"),
                    dll_name: "ModA.dll".into(),
                    patch_kind: HarmonyPatchKind::Prefix,
                    priority: 400,
                    before: vec![],
                    after: vec![],
                    returns_bool: false,
                },
                HarmonyPatchInfo {
                    mod_summary: test_mod_summary("mod.b"),
                    dll_name: "ModB.dll".into(),
                    patch_kind: HarmonyPatchKind::Transpiler,
                    priority: 400,
                    before: vec![],
                    after: vec![],
                    returns_bool: false,
                },
            ],
            short_circuit_risk: false,
            execution_order: None,
        });
        assert_eq!(c.severity(), Severity::Warning);
        assert_eq!(
            serde_json::to_value(&c).unwrap()["severity"],
            serde_json::to_value(c.severity()).unwrap()
        );
    }

    #[test]
    fn harmony_two_transpilers_is_warning() {
        let c = Conflict::Harmony(HarmonyConflict {
            target: HarmonyTarget {
                type_name: "Pawn".into(),
                method_name: "Kill".into(),
                parameter_types: None,
            },
            patches: vec![
                HarmonyPatchInfo {
                    mod_summary: test_mod_summary("mod.a"),
                    dll_name: "ModA.dll".into(),
                    patch_kind: HarmonyPatchKind::Transpiler,
                    priority: 400,
                    before: vec![],
                    after: vec![],
                    returns_bool: false,
                },
                HarmonyPatchInfo {
                    mod_summary: test_mod_summary("mod.b"),
                    dll_name: "ModB.dll".into(),
                    patch_kind: HarmonyPatchKind::Transpiler,
                    priority: 400,
                    before: vec![],
                    after: vec![],
                    returns_bool: false,
                },
            ],
            short_circuit_risk: false,
            execution_order: None,
        });
        assert_eq!(c.severity(), Severity::Warning);
        assert_eq!(
            serde_json::to_value(&c).unwrap()["severity"],
            serde_json::to_value(c.severity()).unwrap()
        );
    }

    #[test]
    fn conflict_json_roundtrip() {
        let c = Conflict::Def(DefConflict {
            target: DefTarget {
                def_type: "ThingDef".into(),
                def_name: "Steel".into(),
            },
            mods: vec![test_mod_summary("mod.a")],
            mechanism: DefConflictMechanism::DirectReplacement {
                divergent_fields: vec!["label".into()],
            },
            winner: Some("mod.a".into()),
            condition: None,
        });
        let json = serde_json::to_string(&c).unwrap();
        let parsed: Conflict = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.severity(), Severity::Error);
    }
}
