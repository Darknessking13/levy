//! Post-typecheck semantic analyses. Milestones M6+ add move/borrow analysis,
//! exhaustiveness refinements, and contract checks here. For M0–M5 this pass
//! is a data-to-data identity that records no diagnostics.

use levy_diag::Diagnostic;
use levy_sema::CheckedProgram;

pub fn analyze_checked(_checked: &CheckedProgram) -> Vec<Diagnostic> {
    Vec::new()
}
