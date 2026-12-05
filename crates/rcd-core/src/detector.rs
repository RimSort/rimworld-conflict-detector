use crate::report::{JsonConflicts, JsonReport, ReportMetadata};
use crate::{Conflict, Diagnostic, LoadOrder, Mod, Report};

pub trait Detector: Send + Sync {
    fn name(&self) -> &str;
    fn analyze(&self, mods: &[Mod], order: Option<&LoadOrder>) -> (Vec<Conflict>, Vec<Diagnostic>);

    #[doc(hidden)]
    fn analyze_for_json(
        &self,
        mods: &[Mod],
        order: Option<&LoadOrder>,
    ) -> (JsonConflicts, Vec<Diagnostic>) {
        let (conflicts, diagnostics) = self.analyze(mods, order);
        (conflicts.into(), diagnostics)
    }
}

pub type ProgressFn = Box<dyn Fn(u32, u32, &str) + Send + Sync>;

pub struct Engine {
    detectors: Vec<Box<dyn Detector>>,
}

impl Engine {
    pub fn new() -> Self {
        Engine { detectors: vec![] }
    }

    pub fn add_detector(&mut self, detector: Box<dyn Detector>) {
        self.detectors.push(detector);
    }

    pub fn analyze(
        &self,
        mods: &[Mod],
        order: Option<&LoadOrder>,
        metadata: ReportMetadata,
        progress: Option<&ProgressFn>,
    ) -> Report {
        let mut conflicts = Vec::new();
        let diagnostics = self.run_detectors(mods, order, Vec::new(), progress, |detector| {
            let (batch, diagnostics) = detector.analyze(mods, order);
            append_batch(&mut conflicts, batch);
            diagnostics
        });
        Report::build(metadata, conflicts, diagnostics)
    }

    /// Run the same detectors in the same order, retaining compact findings
    /// for serialization where supported. Resolution diagnostics precede
    /// detector diagnostics and load-order validation.
    pub fn analyze_json(
        &self,
        mods: &[Mod],
        order: Option<&LoadOrder>,
        metadata: ReportMetadata,
        resolution_diagnostics: Vec<Diagnostic>,
        progress: Option<&ProgressFn>,
    ) -> JsonReport {
        let mut conflicts = Vec::with_capacity(self.detectors.len());
        let diagnostics =
            self.run_detectors(mods, order, resolution_diagnostics, progress, |detector| {
                let (batch, diagnostics) = detector.analyze_for_json(mods, order);
                conflicts.push(batch);
                diagnostics
            });
        JsonReport::build(metadata, conflicts, diagnostics)
    }

    fn run_detectors(
        &self,
        mods: &[Mod],
        order: Option<&LoadOrder>,
        mut diagnostics: Vec<Diagnostic>,
        progress: Option<&ProgressFn>,
        mut run: impl FnMut(&dyn Detector) -> Vec<Diagnostic>,
    ) -> Vec<Diagnostic> {
        for (i, detector) in self.detectors.iter().enumerate() {
            if let Some(progress) = progress {
                progress(i as u32, self.detectors.len() as u32, detector.name());
            }
            append_batch(&mut diagnostics, run(detector.as_ref()));
        }
        if let Some(order) = order {
            diagnostics.extend(crate::load_order::validate_load_order(mods, order));
        }
        diagnostics
    }
}

// Steal the first nonempty buffer instead of reallocating it into a new Vec.
fn append_batch<T>(out: &mut Vec<T>, batch: Vec<T>) {
    if !batch.is_empty() {
        if out.is_empty() {
            *out = batch;
        } else {
            out.extend(batch);
        }
    }
}

impl Default for Engine {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ModSummary;
    use crate::conflict::*;
    use std::sync::atomic::{AtomicPtr, Ordering};
    use std::sync::{Arc, Mutex};

    struct FakeDetector {
        conflicts: Vec<Conflict>,
    }

    impl Detector for FakeDetector {
        fn name(&self) -> &str {
            "fake"
        }

        fn analyze(
            &self,
            _mods: &[Mod],
            _order: Option<&LoadOrder>,
        ) -> (Vec<Conflict>, Vec<Diagnostic>) {
            (self.conflicts.clone(), vec![])
        }
    }

    #[test]
    fn engine_merges_detector_results() {
        let mut engine = Engine::new();
        engine.add_detector(Box::new(FakeDetector {
            conflicts: vec![Conflict::Def(DefConflict {
                target: DefTarget {
                    def_type: "ThingDef".into(),
                    def_name: "A".into(),
                },
                mods: vec![ModSummary {
                    package_id: "mod.a".into(),
                    name: "Mod A".into(),
                    author: None,
                    is_base_content: false,
                }],
                mechanism: DefConflictMechanism::DirectReplacement {
                    divergent_fields: vec!["label".into()],
                },
                winner: None,
                condition: None,
            })],
        }));

        let metadata = ReportMetadata {
            timestamp: "2026-06-14T00:00:00Z".into(),
            game_version: None,
            order_aware: false,
            mods_scanned: vec![],
        };

        let report = engine.analyze(&[], None, metadata, None);
        assert_eq!(report.conflicts.len(), 1);
    }

    #[test]
    fn engine_reuses_first_nonempty_conflict_buffer() {
        struct StealingDetector {
            shared: Arc<Shared>,
        }

        struct Shared {
            conflicts: Mutex<Option<Vec<Conflict>>>,
            conflict_ptr: AtomicPtr<Conflict>,
        }

        impl Detector for StealingDetector {
            fn name(&self) -> &str {
                "stealing"
            }

            fn analyze(
                &self,
                _mods: &[Mod],
                _order: Option<&LoadOrder>,
            ) -> (Vec<Conflict>, Vec<Diagnostic>) {
                let conflicts = self
                    .shared
                    .conflicts
                    .lock()
                    .expect("conflicts poisoned")
                    .take()
                    .expect("conflicts already taken");
                self.shared
                    .conflict_ptr
                    .store(conflicts.as_ptr() as *mut Conflict, Ordering::SeqCst);
                (conflicts, vec![])
            }
        }

        let shared = Arc::new(Shared {
            conflicts: Mutex::new(Some(vec![Conflict::Def(DefConflict {
                target: DefTarget {
                    def_type: "ThingDef".into(),
                    def_name: "A".into(),
                },
                mods: vec![ModSummary {
                    package_id: "mod.a".into(),
                    name: "Mod A".into(),
                    author: None,
                    is_base_content: false,
                }],
                mechanism: DefConflictMechanism::DirectReplacement {
                    divergent_fields: vec!["label".into()],
                },
                winner: None,
                condition: None,
            })])),
            conflict_ptr: AtomicPtr::new(std::ptr::null_mut()),
        });

        let mut engine = Engine::new();
        engine.add_detector(Box::new(StealingDetector {
            shared: shared.clone(),
        }));

        let metadata = ReportMetadata {
            timestamp: "2026-06-14T00:00:00Z".into(),
            game_version: None,
            order_aware: false,
            mods_scanned: vec![],
        };

        let report = engine.analyze(&[], None, metadata, None);
        assert_eq!(
            report.conflicts.as_ptr(),
            shared.conflict_ptr.load(Ordering::SeqCst) as *const Conflict
        );
    }
}
