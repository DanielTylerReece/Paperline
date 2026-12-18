// SPDX-License-Identifier: AGPL-3.0-or-later
//! Everything `pl-render` can fail with.

/// A rendering, export or pen-file error. Messages name the failing step, never document content.
#[derive(Debug, thiserror::Error)]
pub enum RenderError {
    /// MuPDF reported an error (its message).
    #[error("MuPDF: {0}")]
    MuPdf(String),
    /// The document is encrypted and no or a wrong password was given.
    #[error("the document needs a password")]
    Password,
    /// A file operation failed.
    #[error("render I/O: {0}")]
    Io(#[from] std::io::Error),
    /// An export's file cannot be made, written, confirmed by the disk or named: the destination
    /// is to blame, not the document (E15 fix round 3, U3).
    #[error("export destination: {0}")]
    Output(std::io::Error),
    /// A `.rm` or other format file failed to parse.
    #[error("render format: {0}")]
    Format(#[from] pl_format::ids::FormatError),
    /// The caller cancelled.
    #[error("cancelled")]
    Cancelled,
    /// `pen-models.toml` is invalid (the reason names the field or tool).
    #[error("pen-models file: {0}")]
    BadPenFile(String),
    /// Calibration input the fit cannot use (Task C11b): too few crops of a pen (with how many
    /// were left out and why), a device raster of the wrong size, or a page that does not render
    /// exactly. The reason names counts and tool ids, never document content.
    #[error("calibration: {0}")]
    Calibration(String),
}

impl From<mupdf::Error> for RenderError {
    fn from(e: mupdf::Error) -> RenderError {
        RenderError::MuPdf(e.to_string())
    }
}
