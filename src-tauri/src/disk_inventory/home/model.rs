//! Wire types for the home scan. Byte counts are decimal strings elsewhere in
//! this module; the types here carry only guidance text.
use serde::{Deserialize, Serialize};

/// Copyable text. It may only remove data its owning tool recreates on demand,
/// so `recreated_by` is required: anything nothing recreates is prose in
/// [`Guidance::text`], never a command.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Command {
    pub text: String,
    pub removes: String,
    pub recreated_by: String,
    pub source: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Guidance {
    pub text: String,
    pub commands: Vec<Command>,
    pub link_view: Option<String>,
}
