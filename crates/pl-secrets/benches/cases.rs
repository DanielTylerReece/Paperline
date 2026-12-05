// SPDX-License-Identifier: AGPL-3.0-or-later
// Benchmark cases for every pub fn in pl-secrets; included by divan.rs and gungraun.rs.
// Each task adds cases only between its own two marker lines.
macro_rules! cases {
    ($harness:ident) => {
        pl_bench::benches! { $harness;
            // --- a13: secrets ---
            secret_new => pl_secrets::secret::Secret::new {
                setup: vec![7u8; 32],
                run: |bytes: Vec<u8>| pl_secrets::secret::Secret::new(bytes),
            }
            // Inputs are built in `setup` (once, in a `static`, where the result borrows them) and
            // borrowed by `run`, so each run measures only the call it names: no construction,
            // zeroing or freeing of a secret inside the measurement.
            secret_expose => pl_secrets::secret::Secret::expose {
                setup: { static S: std::sync::OnceLock<pl_secrets::secret::Secret> = std::sync::OnceLock::new(); S.get_or_init(|| pl_secrets::secret::Secret::new(vec![7u8; 32])) },
                run: |s: &'static pl_secrets::secret::Secret| pl_secrets::secret::Secret::expose(s),
            }
            memory_new => pl_secrets::memory::MemoryStore::new {
                setup: (),
                run: |unit: ()| { let () = unit; pl_secrets::memory::MemoryStore::new() },
            }
            memory_get => pl_secrets::memory::MemoryStore::get {
                setup: { let rt = pl_bench::rt(); let store = pl_secrets::memory::MemoryStore::new(); let key = pl_secrets::secret::SecretKey { kind: pl_secrets::secret::SecretKind::DeviceToken, scope: "bd0af14d90fe22c38bb756b5daac25ff".to_owned() }; pl_bench::block_on(&rt, store.set(&key, pl_secrets::secret::Secret::new(vec![7u8; 512]))).unwrap(); (rt, store, key) },
                run: |s: &(tokio::runtime::Runtime, pl_secrets::memory::MemoryStore, pl_secrets::secret::SecretKey)| pl_bench::block_on(&s.0, pl_secrets::memory::MemoryStore::get(&s.1, &s.2)),
            }
            memory_set => pl_secrets::memory::MemoryStore::set {
                setup: (pl_bench::rt(), pl_secrets::memory::MemoryStore::new(), pl_secrets::secret::SecretKey { kind: pl_secrets::secret::SecretKind::DeviceToken, scope: "bd0af14d90fe22c38bb756b5daac25ff".to_owned() }, pl_secrets::secret::Secret::new(vec![7u8; 512])),
                run: |s: (tokio::runtime::Runtime, pl_secrets::memory::MemoryStore, pl_secrets::secret::SecretKey, pl_secrets::secret::Secret)| { let (rt, store, key, value) = s; let result = pl_bench::block_on(&rt, pl_secrets::memory::MemoryStore::set(&store, &key, value)); (rt, store, key, result) },
            }
            memory_delete => pl_secrets::memory::MemoryStore::delete {
                setup: { let rt = pl_bench::rt(); let store = pl_secrets::memory::MemoryStore::new(); let key = pl_secrets::secret::SecretKey { kind: pl_secrets::secret::SecretKind::DeviceToken, scope: "bd0af14d90fe22c38bb756b5daac25ff".to_owned() }; pl_bench::block_on(&rt, store.set(&key, pl_secrets::secret::Secret::new(vec![7u8; 512]))).unwrap(); (rt, store, key) },
                run: |s: &(tokio::runtime::Runtime, pl_secrets::memory::MemoryStore, pl_secrets::secret::SecretKey)| pl_bench::block_on(&s.0, pl_secrets::memory::MemoryStore::delete(&s.1, &s.2)),
            }
            memory_backend_name => pl_secrets::memory::MemoryStore::backend_name {
                setup: { static M: std::sync::OnceLock<pl_secrets::memory::MemoryStore> = std::sync::OnceLock::new(); M.get_or_init(|| pl_secrets::memory::MemoryStore::new()) },
                run: |store: &'static pl_secrets::memory::MemoryStore| pl_secrets::memory::MemoryStore::backend_name(store),
            }
            memory_persistent => pl_secrets::memory::MemoryStore::persistent {
                setup: pl_secrets::memory::MemoryStore::new(),
                run: |store: &pl_secrets::memory::MemoryStore| pl_secrets::memory::MemoryStore::persistent(store),
            }
            // --- end a13 ---
        }
    };
}
