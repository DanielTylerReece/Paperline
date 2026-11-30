// SPDX-License-Identifier: AGPL-3.0-or-later
//! CRDT identifiers and last-writer-wins registers (R3 §2.1, §2.8).

/// The identity of an item, a text character or a register write: `author:counter`.
/// `author` indexes the file's author table (0 = the implicit initial author). Counters behave as
/// a Lamport clock shared by every id-bearing field of a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct CrdtId {
    /// Index into the file's author table.
    pub author: u8,
    /// Lamport counter.
    pub counter: u64,
}

impl CrdtId {
    /// `0:0`: "none", and the start or end of a sequence when used as an origin.
    pub const NULL: CrdtId = CrdtId {
        author: 0,
        counter: 0,
    };
    /// Anchor target "top of the text" (R3 §2.4 TreeNode field 7). Not a clock value.
    pub const ANCHOR_TOP: CrdtId = CrdtId {
        author: 0,
        counter: 0xFFFF_FFFF_FFFE,
    };
    /// Anchor target "bottom of the text". Not a clock value.
    pub const ANCHOR_BOTTOM: CrdtId = CrdtId {
        author: 0,
        counter: 0xFFFF_FFFF_FFFF,
    };

    /// True for `0:0`.
    pub fn is_null(&self) -> bool {
        *self == CrdtId::NULL
    }

    /// True for the two anchor sentinels, which the clock ignores (spec §7.2 W7).
    pub fn is_sentinel(&self) -> bool {
        *self == CrdtId::ANCHOR_TOP || *self == CrdtId::ANCHOR_BOTTOM
    }
}

/// A last-writer-wins register: the value and the id of the write that set it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Lww<T> {
    /// The write's id; `0:0` means "initial, never written".
    pub ts: CrdtId,
    /// The value.
    pub value: T,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn null_and_sentinels_are_recognised() {
        assert!(CrdtId::NULL.is_null());
        assert!(CrdtId::default().is_null());
        assert!(
            !CrdtId {
                author: 1,
                counter: 0
            }
            .is_null()
        );
        assert!(CrdtId::ANCHOR_TOP.is_sentinel() && CrdtId::ANCHOR_BOTTOM.is_sentinel());
        assert!(
            !CrdtId {
                author: 1,
                counter: 0xFFFF_FFFF_FFFE
            }
            .is_sentinel()
        );
        assert!(!CrdtId::NULL.is_sentinel());
    }

    #[test]
    fn ids_order_by_author_then_counter() {
        let mut ids = [
            CrdtId {
                author: 2,
                counter: 1,
            },
            CrdtId {
                author: 1,
                counter: 9,
            },
            CrdtId {
                author: 1,
                counter: 2,
            },
        ];
        ids.sort();
        assert_eq!(
            ids.iter()
                .map(|i| (i.author, i.counter))
                .collect::<Vec<_>>(),
            vec![(1, 2), (1, 9), (2, 1)]
        );
    }
}
