// XPath normalization and overlap detection for RimWorld mod patches

#[derive(Debug, Clone, PartialEq)]
pub struct NormalizedXPath {
    pub def_type: Option<String>,
    pub def_name: Option<String>,
    pub field_path: Option<String>,
    pub raw: String,
}

/// Normalize a RimWorld XPath expression into its components.
///
/// Example: `Defs/ThingDef[defName="Steel"]/statBases/MaxHitPoints`
/// → def_type: "ThingDef", def_name: "Steel", field_path: "statBases/MaxHitPoints"
///
/// Handles patterns:
/// - `Defs/ThingDef[defName="Steel"]/statBases/MaxHitPoints` — full path with predicate
/// - `Defs/ThingDef[defName="Steel"]` — just the def, no field path
/// - `Defs/ThingDef/statBases` — def type without defName predicate
pub fn normalize_xpath(xpath: &str) -> NormalizedXPath {
    let raw = xpath.to_string();
    let segments: Vec<&str> = xpath.split('/').collect();

    let mut def_type = None;
    let mut def_name = None;
    let mut field_path_start = None;

    for (i, segment) in segments.iter().enumerate() {
        // Skip "Defs" segment
        if *segment == "Defs" {
            continue;
        }

        // Look for a segment ending with "Def" (might have predicate)
        if segment.contains("Def")
            && let Some((dt, dn)) = parse_def_predicate(segment)
        {
            def_type = Some(dt);
            def_name = dn;
            field_path_start = Some(i + 1);
            break;
        }
    }

    // Collect remaining segments as field path
    let field_path = if let Some(start) = field_path_start {
        if start < segments.len() {
            Some(segments[start..].join("/"))
        } else {
            None
        }
    } else {
        None
    };

    NormalizedXPath {
        def_type,
        def_name,
        field_path,
        raw,
    }
}

/// Extract def type and optional def name from a segment like `ThingDef[defName="Steel"]`.
///
/// Returns (def_type, optional def_name).
fn parse_def_predicate(part: &str) -> Option<(String, Option<String>)> {
    if let Some(bracket_pos) = part.find('[') {
        // Has a predicate
        let def_type = part[..bracket_pos].to_string();
        let predicate = &part[bracket_pos..];
        let def_name = extract_def_name_predicate(predicate);
        Some((def_type, def_name))
    } else if part.ends_with("Def") {
        // No predicate, just the def type
        Some((part.to_string(), None))
    } else {
        None
    }
}

/// Extract the defName value from a predicate like `[defName="Steel"]` or `[defName='Steel']`.
fn extract_def_name_predicate(predicate: &str) -> Option<String> {
    // Look for defName="value" or defName='value' or defName = "value"
    let predicate = predicate.trim();

    // Find defName
    if let Some(defname_pos) = predicate.find("defName") {
        let after_defname = &predicate[defname_pos + "defName".len()..];

        // Skip whitespace and =
        let after_defname = after_defname.trim_start();
        if !after_defname.starts_with('=') {
            return None;
        }
        let after_eq = after_defname[1..].trim_start();

        // Extract quoted value
        if let Some(stripped) = after_eq.strip_prefix('"')
            && let Some(end_quote) = stripped.find('"')
        {
            return Some(stripped[..end_quote].to_string());
        } else if let Some(stripped) = after_eq.strip_prefix('\'')
            && let Some(end_quote) = stripped.find('\'')
        {
            return Some(stripped[..end_quote].to_string());
        }
    }

    None
}

fn field_paths_overlap(a: &str, b: &str) -> bool {
    a.split('/').zip(b.split('/')).all(|(a, b)| a == b)
}

/// Check if two normalized XPaths target overlapping nodes.
///
/// Overlap means:
/// 1. Same def_type and def_name (both must be Some and equal)
/// 2. Field paths overlap: either one is None (targets whole def), or one field path
///    is a prefix of the other BY PATH SEGMENTS (not string prefix).
///
/// Uses segment-by-segment comparison to avoid false positives like "statBases" vs "stat".
pub fn xpaths_overlap(a: &NormalizedXPath, b: &NormalizedXPath) -> bool {
    // Must have matching def_type and def_name
    match (&a.def_type, &b.def_type) {
        (Some(dt_a), Some(dt_b)) if dt_a == dt_b => {}
        _ => return false,
    }

    match (&a.def_name, &b.def_name) {
        (Some(dn_a), Some(dn_b)) if dn_a == dn_b => {}
        (None, _) | (_, None) => {} // None = wildcard, targets all defs of this type
        _ => return false,
    }

    // Check field path overlap
    match (&a.field_path, &b.field_path) {
        // If either has no field path, they target the whole def — overlap
        (None, _) | (_, None) => true,

        // Both have field paths — check segment-by-segment prefix
        (Some(fa), Some(fb)) => field_paths_overlap(fa, fb),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn old_vec_field_paths_overlap(a: &str, b: &str) -> bool {
        let segs_a: Vec<&str> = a.split('/').collect();
        let segs_b: Vec<&str> = b.split('/').collect();
        let min_len = segs_a.len().min(segs_b.len());

        segs_a[..min_len] == segs_b[..min_len]
    }

    #[test]
    fn field_paths_overlap_preserves_segment_prefixes() {
        let paths = [
            "",
            "a",
            "a/",
            "a//b",
            "a/b",
            "stat",
            "statBases",
            "statBases/Value",
        ];

        for a in paths {
            for b in paths {
                assert_eq!(
                    field_paths_overlap(a, b),
                    old_vec_field_paths_overlap(a, b),
                    "forward mismatch for ({a:?}, {b:?})"
                );
                assert_eq!(
                    field_paths_overlap(b, a),
                    old_vec_field_paths_overlap(b, a),
                    "reverse mismatch for ({a:?}, {b:?})"
                );
            }
        }

        assert!(!field_paths_overlap("stat", "statBases"));
        assert!(field_paths_overlap("statBases", "statBases/Value"));
        assert!(!field_paths_overlap("a//b", "a/b"));
        assert!(field_paths_overlap("a/", "a"));
    }

    #[test]
    fn xpaths_overlap_full_function_controls() {
        let different_types_a = normalize_xpath("Defs/ThingDef[defName=\"Steel\"]/statBases");
        let different_types_b = normalize_xpath("Defs/PawnKindDef[defName=\"Steel\"]/statBases");
        assert!(!xpaths_overlap(&different_types_a, &different_types_b));

        let different_names_a = normalize_xpath("Defs/ThingDef[defName=\"Steel\"]/statBases");
        let different_names_b = normalize_xpath("Defs/ThingDef[defName=\"Wood\"]/statBases");
        assert!(!xpaths_overlap(&different_names_a, &different_names_b));

        let wildcard_name = normalize_xpath("Defs/ThingDef/statBases");
        let specific_name = normalize_xpath("Defs/ThingDef[defName=\"Steel\"]/statBases");
        assert!(xpaths_overlap(&wildcard_name, &specific_name));

        let whole_def = normalize_xpath("Defs/ThingDef[defName=\"Steel\"]");
        let field_path = normalize_xpath("Defs/ThingDef[defName=\"Steel\"]/statBases/MaxHitPoints");
        assert!(xpaths_overlap(&whole_def, &field_path));
        assert!(xpaths_overlap(&field_path, &whole_def));
    }

    #[test]
    fn xpaths_overlap_distinguishes_none_from_trailing_slash_empty_field() {
        let whole_def = normalize_xpath("Defs/ThingDef[defName=\"Steel\"]");
        let trailing_slash = normalize_xpath("Defs/ThingDef[defName=\"Steel\"]/");
        let child = normalize_xpath("Defs/ThingDef[defName=\"Steel\"]/statBases");

        assert_eq!(whole_def.field_path, None);
        assert_eq!(trailing_slash.field_path.as_deref(), Some(""));

        assert!(xpaths_overlap(&whole_def, &trailing_slash));
        assert!(xpaths_overlap(&trailing_slash, &whole_def));

        assert!(xpaths_overlap(&whole_def, &child));
        assert!(xpaths_overlap(&child, &whole_def));

        assert!(!xpaths_overlap(&trailing_slash, &child));
        assert!(!xpaths_overlap(&child, &trailing_slash));
    }

    #[test]
    fn normalize_full_xpath() {
        let n = normalize_xpath("Defs/ThingDef[defName=\"Steel\"]/statBases/MaxHitPoints");
        assert_eq!(n.def_type, Some("ThingDef".into()));
        assert_eq!(n.def_name, Some("Steel".into()));
        assert_eq!(n.field_path, Some("statBases/MaxHitPoints".into()));
    }

    #[test]
    fn normalize_xpath_no_field() {
        let n = normalize_xpath("Defs/ThingDef[defName=\"Steel\"]");
        assert_eq!(n.def_type, Some("ThingDef".into()));
        assert_eq!(n.def_name, Some("Steel".into()));
        assert_eq!(n.field_path, None);
    }

    #[test]
    fn normalize_xpath_no_predicate() {
        let n = normalize_xpath("Defs/ThingDef/statBases");
        assert_eq!(n.def_type, Some("ThingDef".into()));
        assert_eq!(n.def_name, None);
        assert_eq!(n.field_path, Some("statBases".into()));
    }

    #[test]
    fn overlapping_same_path() {
        let a = normalize_xpath("Defs/ThingDef[defName=\"Steel\"]/statBases/MaxHitPoints");
        let b = normalize_xpath("Defs/ThingDef[defName=\"Steel\"]/statBases/MaxHitPoints");
        assert!(xpaths_overlap(&a, &b));
    }

    #[test]
    fn overlapping_prefix() {
        let a = normalize_xpath("Defs/ThingDef[defName=\"Steel\"]/statBases");
        let b = normalize_xpath("Defs/ThingDef[defName=\"Steel\"]/statBases/MaxHitPoints");
        assert!(xpaths_overlap(&a, &b));
    }

    #[test]
    fn non_overlapping_different_fields() {
        let a = normalize_xpath("Defs/ThingDef[defName=\"Steel\"]/statBases/MaxHitPoints");
        let b = normalize_xpath("Defs/ThingDef[defName=\"Steel\"]/costList");
        assert!(!xpaths_overlap(&a, &b));
    }

    #[test]
    fn non_overlapping_different_defs() {
        let a = normalize_xpath("Defs/ThingDef[defName=\"Steel\"]/statBases");
        let b = normalize_xpath("Defs/ThingDef[defName=\"Wood\"]/statBases");
        assert!(!xpaths_overlap(&a, &b));
    }

    #[test]
    fn wildcard_xpath_overlaps_with_specific() {
        let a = normalize_xpath("Defs/ThingDef/statBases");
        let b = normalize_xpath("Defs/ThingDef[defName=\"Steel\"]/statBases");
        assert!(
            xpaths_overlap(&a, &b),
            "Wildcard (no defName) should overlap with specific def"
        );
    }

    #[test]
    fn wildcard_xpath_overlaps_with_wildcard() {
        let a = normalize_xpath("Defs/ThingDef/statBases");
        let b = normalize_xpath("Defs/ThingDef/costList");
        assert!(
            !xpaths_overlap(&a, &b),
            "Same wildcard type but different fields should not overlap"
        );
    }

    #[test]
    fn non_overlapping_string_prefix_but_different_segment() {
        // "statBases" starts_with "stat" as a string, but they are different path segments
        let a = normalize_xpath("Defs/ThingDef[defName=\"Steel\"]/statBases");
        let b = normalize_xpath("Defs/ThingDef[defName=\"Steel\"]/stat");
        assert!(!xpaths_overlap(&a, &b));
    }
}
