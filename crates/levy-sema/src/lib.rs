//! Semantic analysis for Levy: module loading, name resolution, and type
//! checking (milestones M3 and M4).

pub mod check;
pub mod fragment;
pub mod loader;
pub mod project;
pub mod types;

pub use loader::{load_program, load_program_with_root, LoadedProgram};
pub use types::*;

use levy_diag::SourceMap;
use std::path::Path;

/// Load, parse, and type-check a Levy entry file and all modules it imports.
pub fn analyze(entry_path: &Path, sm: &mut SourceMap) -> CheckedProgram {
    analyze_with_root(entry_path, sm, None)
}

pub fn analyze_with_root(
    entry_path: &Path,
    sm: &mut SourceMap,
    root: Option<&Path>,
) -> CheckedProgram {
    let (loaded, diags) = load_program_with_root(entry_path, sm, root);
    check::check(loaded, diags)
}

pub fn analyze_project(
    entry_path: &Path,
    sm: &mut SourceMap,
    project: &project::Project,
) -> CheckedProgram {
    let (loaded, diags) = loader::load_project(entry_path, sm, project);
    check::check(loaded, diags)
}
