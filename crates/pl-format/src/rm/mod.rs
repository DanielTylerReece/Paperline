// SPDX-License-Identifier: AGPL-3.0-or-later
//! The `.rm` v6 scene file (R3 §2): lossless container, typed block views, ordered scene.
pub mod blocks;
pub mod file;
pub mod scene;
pub(crate) mod wire;

/// Builders for synthetic `.rm` files and block payloads, shared by the `rm` test modules.
#[cfg(test)]
pub(crate) mod testutil {
    use crate::crdt::CrdtId;
    use crate::rm::file::HEADER;
    use crate::rm::wire::Writer;

    /// `1:20`, a typical item id.
    pub(crate) const A: CrdtId = CrdtId {
        author: 1,
        counter: 20,
    };

    /// The fixed synthetic author A (index contract C0).
    pub(crate) const AUTHOR_A: &str = "5a5a5a5a-0000-4000-8000-00000000000a";

    /// `author:counter`.
    pub(crate) fn id(author: u8, counter: u64) -> CrdtId {
        CrdtId { author, counter }
    }

    /// The configuration of the `rm` `proptest!` properties
    /// (`#![proptest_config(crate::rm::testutil::proptest_config(N))]`): proptest's default
    /// (`PROPTEST_CASES` honoured). Under miri, which interprets every case: `miri_cases` cases
    /// and no failure file, because proptest's file persistence calls `getcwd`, which miri's
    /// isolation refuses.
    pub(crate) fn proptest_config(miri_cases: u32) -> proptest::test_runner::Config {
        let config = proptest::test_runner::Config::default();
        if cfg!(miri) {
            proptest::test_runner::Config {
                cases: miri_cases,
                failure_persistence: None,
                ..config
            }
        } else {
            config
        }
    }

    /// One change to a well-framed file, applied after its 43-byte header.
    #[derive(Debug, Clone)]
    pub(crate) enum Damage {
        /// XOR one byte with a non-zero mask.
        Flip(proptest::sample::Index, u8),
        /// Cut the file short (possibly at a block boundary).
        Truncate(proptest::sample::Index),
        /// Append bytes.
        Extend(Vec<u8>),
    }

    impl Damage {
        /// `original` with this change applied.
        pub(crate) fn apply(&self, original: &[u8]) -> Vec<u8> {
            let mut bytes = original.to_vec();
            let body = bytes.len() - HEADER.len();
            match self {
                Damage::Flip(at, mask) if body > 0 => {
                    let i = HEADER.len() + at.index(body);
                    bytes[i] ^= mask;
                }
                Damage::Flip(..) => {}
                Damage::Truncate(at) => bytes.truncate(HEADER.len() + at.index(body + 1)),
                Damage::Extend(tail) => bytes.extend_from_slice(tail),
            }
            bytes
        }
    }

    /// Any [`Damage`].
    pub(crate) fn any_damage() -> impl proptest::strategy::Strategy<Value = Damage> {
        use proptest::prelude::*;
        prop_oneof![
            (any::<proptest::sample::Index>(), 1..=255u8)
                .prop_map(|(at, mask)| Damage::Flip(at, mask)),
            any::<proptest::sample::Index>().prop_map(Damage::Truncate),
            proptest::collection::vec(any::<u8>(), 1..32).prop_map(Damage::Extend),
        ]
    }

    /// A file made of the header and the given `(min, cur, kind, payload)` blocks.
    pub(crate) fn file(blocks: &[(u8, u8, u8, &[u8])]) -> Vec<u8> {
        let mut out = HEADER.to_vec();
        for (min, cur, kind, payload) in blocks {
            out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            out.extend_from_slice(&[0, *min, *cur, *kind]);
            out.extend_from_slice(payload);
        }
        out
    }

    /// A one-block file.
    pub(crate) fn one(min: u8, cur: u8, kind: u8, payload: &[u8]) -> Vec<u8> {
        file(&[(min, cur, kind, payload)])
    }

    /// The scene item envelope, fields 1-5 (R3 §2.4).
    pub(crate) fn envelope(
        w: &mut Writer,
        parent: CrdtId,
        item: CrdtId,
        left: CrdtId,
        right: CrdtId,
        deleted: u32,
    ) {
        w.id(1, parent);
        w.id(2, item);
        w.id(3, left);
        w.id(4, right);
        w.u32f(5, deleted);
    }

    /// Field `index` holding an LWW bool register.
    pub(crate) fn lww_bool(w: &mut Writer, index: u64, ts: CrdtId, v: bool) {
        w.sub(index, |s| {
            s.id(1, ts);
            s.byte(2, u8::from(v));
        });
    }

    /// A valid `0x00` MigrationInfo payload.
    pub(crate) fn migration_payload() -> Vec<u8> {
        let mut w = Writer::new();
        w.id(1, id(1, 1));
        w.byte(2, 1);
        w.into_bytes()
    }

    /// A valid `0x0A` PageInfo payload.
    pub(crate) fn page_info_payload() -> Vec<u8> {
        let mut w = Writer::new();
        for (index, value) in [(1, 1), (2, 0), (3, 0), (4, 0)] {
            w.u32f(index, value);
        }
        w.into_bytes()
    }

    /// A valid `0x02` TreeNode payload: layer `0:11` named "Layer 1".
    pub(crate) fn tree_node_payload() -> Vec<u8> {
        let mut w = Writer::new();
        w.id(1, id(0, 11));
        w.sub(2, |s| {
            s.id(1, id(0, 12));
            s.sub(2, |t| {
                t.varuint(7);
                t.u8(1);
                t.raw(b"Layer 1");
            });
        });
        w.into_bytes()
    }

    /// A valid `0x05` line payload with one point record of the given block version (1 or 2).
    pub(crate) fn line_payload(cur_version: u8) -> Vec<u8> {
        let mut w = Writer::new();
        envelope(&mut w, id(0, 11), A, CrdtId::NULL, CrdtId::NULL, 0);
        w.sub(6, |v| {
            v.u8(0x03);
            v.u32f(1, 15);
            v.u32f(2, 0);
            v.f64f(3, 2.0);
            v.f32f(4, 0.0);
            v.sub(5, |p| {
                if cur_version == 1 {
                    for f in [1.0f32, 2.0, 0.5, 0.0, 4.0, 0.5] {
                        p.f32(f);
                    }
                } else {
                    p.f32(1.0);
                    p.f32(2.0);
                    p.u16(2);
                    p.u16(16);
                    p.u8(0);
                    p.u8(128);
                }
            });
            v.id(6, id(0, 1));
        });
        w.into_bytes()
    }

    /// A valid `0x0E` ImageInfo payload declaring one asset; its flags register's timestamp
    /// (`1:70`) is the highest id.
    pub(crate) fn image_info_payload() -> Vec<u8> {
        let mut w = Writer::new();
        w.sub(1, |list| {
            list.varuint(1);
            list.sub(0, |a| {
                a.raw(&[0x42; 16]);
                a.sub(1, |l| {
                    l.id(1, id(1, 60));
                    l.sub(2, |s| {
                        s.varuint(5);
                        s.u8(1);
                        s.raw(b"a.png");
                    });
                });
                a.sub(2, |l| {
                    l.id(1, id(1, 70));
                    l.sub(2, |b| b.raw(&[0x11, 0x00]));
                });
            });
        });
        w.into_bytes()
    }

    /// A RootText payload: "ab" (1:16..17), bold-on (1:18), a deleted run of 3 (1:19..21),
    /// "\nc" (2:30..31); styles: first paragraph PLAIN, the paragraph after 2:30 a second-level
    /// heading (3, f2 = 2, f3 = 3); field 5 carries the highest id, its timestamp 1:99.
    pub(crate) fn root_text_payload() -> Vec<u8> {
        let mut w = Writer::new();
        w.id(1, CrdtId::NULL);
        w.sub(2, |s| {
            s.sub(1, |a| {
                a.sub(1, |items| {
                    items.varuint(4);
                    let item = |i: &mut Writer,
                                idv: CrdtId,
                                left: CrdtId,
                                del: u32,
                                text: Option<&str>,
                                fmt: Option<u32>| {
                        i.sub(0, |t| {
                            t.id(2, idv);
                            t.id(3, left);
                            t.id(4, CrdtId::NULL);
                            t.u32f(5, del);
                            if let Some(text) = text {
                                t.sub(6, |st| {
                                    st.varuint(text.len() as u64);
                                    st.u8(1);
                                    st.raw(text.as_bytes());
                                    if let Some(code) = fmt {
                                        st.u32f(2, code);
                                    }
                                });
                            }
                        });
                    };
                    item(items, id(1, 16), CrdtId::NULL, 0, Some("ab"), None);
                    item(items, id(1, 18), id(1, 17), 0, Some(""), Some(1));
                    item(items, id(1, 19), id(1, 18), 3, None, None);
                    item(items, id(2, 30), id(1, 21), 0, Some("\nc"), None);
                });
            });
            s.sub(2, |b| {
                b.sub(1, |styles| {
                    styles.varuint(2);
                    styles.crdt_id(CrdtId::NULL);
                    styles.id(1, id(1, 15));
                    styles.sub(2, |v| v.byte(1, 1));
                    styles.crdt_id(id(2, 30));
                    styles.id(1, id(2, 32));
                    styles.sub(2, |v| {
                        v.byte(1, 3);
                        v.byte(2, 2);
                        v.u32f(3, 3);
                    });
                });
            });
        });
        w.sub(3, |p| {
            p.f64(-468.0);
            p.f64(234.0);
        });
        w.f32f(4, 936.0);
        // Field 5 (LWW width, unknown to rmscene): 5:sub { 1:sub { 1:id ts, 2:b4 f32 } }.
        w.sub(5, |o| {
            o.sub(1, |l| {
                l.id(1, id(1, 99));
                l.f32f(2, 936.0);
            });
        });
        w.into_bytes()
    }
}
