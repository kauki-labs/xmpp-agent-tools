//! The merge of live discovery and a document.

use crate::model::{Directory, DocEntry, Live};

/// Merge the live source and the document entries. Live wins for presence and for `joined`.
pub fn merge(_live: &Live, _document: &[DocEntry]) -> Directory {
    Directory::default()
}

#[cfg(test)]
mod tests;
