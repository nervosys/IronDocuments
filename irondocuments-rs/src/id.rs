// SPDX-License-Identifier: AGPL-3.0-or-later
//! Runtime identities, independent of storage and presentation adapters.

use serde::{Deserialize, Serialize};

/// A Lamport-ordered identity within a document lineage.
/// Pair this with the document identity when referring across documents.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct NodeId {
    pub counter: u64,
    pub actor: u64,
}

impl NodeId {
    pub const ROOT: Self = Self {
        counter: 0,
        actor: 0,
    };

    pub fn is_root(&self) -> bool {
        *self == Self::ROOT
    }
}
