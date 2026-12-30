//! Semantic analysis for Levy: module loading, name resolution, and type
//! checking (milestones M3 and M4).

pub mod check;
pub mod loader;
pub mod types;

pub use loader::{load_program, LoadedProgram};
pub use types::*;

use levy_diag::SourceMap;
use std::path::Path;

/// Load, parse, and type-check a Levy entry file and all modules it imports.
pub fn analyze(entry_path: &Path, sm: &mut SourceMap) -> CheckedProgram {
    let (loaded, diags) = load_program(entry_path, sm);
    check::check(loaded, diags)
}
