//! The one validation-failure type shared across the whole domain layer.
//!
//! Lives in its own file, not inside whichever module first needed it
//! (`file_parameter.rs`, historically), because it's cross-cutting: normalization,
//! duplicate detection, shape/alignment checks, join validation, and every
//! other checkpoint in `src/domain/` all report failures through this same
//! type. A module that only cares about keys or shapes has no business
//! being the thing every other module imports diagnostics from.

/// A machine-checkable validation failure with a stable `code` for callers
/// to match on and a human-readable `message` for logs/CLI output. Intended
/// to grow richer context (which stream, which key, which source path) as
/// more validation is added on top of normalization and duplicate checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub code: DiagnosticCode,
    pub message: String,
}

/// Stable, matchable category for a [`Diagnostic`]. New variants are added
/// as new kinds of validation (joins, alignment, ...) are introduced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiagnosticCode {
    NormalizationFailed,
    DuplicateFileParameterMap,
    ShapeMismatch,
    NoInputShapes,
}
