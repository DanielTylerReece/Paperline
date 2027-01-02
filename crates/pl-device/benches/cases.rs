// SPDX-License-Identifier: AGPL-3.0-or-later
// Benchmark cases for every pub fn in pl-device; included by divan.rs and gungraun.rs.
// Each task adds cases only between its own two marker lines.
macro_rules! cases {
    ($harness:ident) => {
        pl_bench::benches! { $harness;
            // --- d1: discovery ---
            // A scripted /30 (RFC 5737 addresses) whose one other host is a dropbear server that
            // `remarkable` also resolves to: two lookups, the name check, one probe (the sweep
            // finds the address already claimed), one candidate. One probe because every start
            // after the first waits for its rate slot on a timer, and the number of timer wake-ups
            // varies from run to run (13 probes measured 3 % to 10 % apart under Callgrind). The
            // interface listing runs on a blocking-pool thread and is counted there (`worker:`).
            discovery_scan => pl_device::discover::scan {
                setup: (
                    pl_bench::rt(),
                    std::sync::Arc::new(
                        pl_device::discover::FakeNetwork::new()
                            .with_iface(pl_device::discover::Iface {
                                name: "eth0".to_owned(),
                                addr: std::net::Ipv4Addr::new(192, 0, 2, 2),
                                prefix: 30,
                                loopback: false,
                                tunnel: false,
                            })
                            .with_name("remarkable", std::net::Ipv4Addr::new(192, 0, 2, 1))
                            .with_host(
                                std::net::Ipv4Addr::new(192, 0, 2, 1),
                                "SSH-2.0-dropbear_2099.1",
                                std::time::Duration::ZERO,
                            ),
                    ) as std::sync::Arc<dyn pl_device::discover::Network>,
                    pl_device::discover::DiscoveryConfig::default(),
                    tokio_util::sync::CancellationToken::new(),
                ),
                run: |input: &(
                    tokio::runtime::Runtime,
                    std::sync::Arc<dyn pl_device::discover::Network>,
                    pl_device::discover::DiscoveryConfig,
                    tokio_util::sync::CancellationToken,
                )| {
                    pl_bench::block_on(
                        &input.0,
                        pl_device::discover::scan(std::sync::Arc::clone(&input.1), &input.2, input.3.clone()),
                    )
                },
                worker: "*::discover::list_interfaces",
            }
            discover => pl_device::discover::discover {
                // Already cancelled: measures the entry path only and opens no socket. The scan
                // itself is measured by the case above.
                setup: {
                    let cancel = tokio_util::sync::CancellationToken::new();
                    cancel.cancel();
                    (pl_bench::rt(), pl_device::discover::DiscoveryConfig::default(), cancel)
                },
                run: |input: &(
                    tokio::runtime::Runtime,
                    pl_device::discover::DiscoveryConfig,
                    tokio_util::sync::CancellationToken,
                )| {
                    pl_bench::block_on(&input.0, pl_device::discover::discover(&input.1, input.2.clone()))
                },
            }
            // --- end d1 ---
            // --- d2: ssh ---
            tablet_model_slug => pl_device::ssh::TabletModel::slug {
                setup: pl_device::ssh::TabletModel::PaperProMove,
                run: |model: &pl_device::ssh::TabletModel| pl_device::ssh::TabletModel::slug(model),
            }
            ssh_peek_host_key => pl_device::ssh::SshSession::peek_host_key {
                setup: {
                    let rig = pl_testkit::ssh::BenchRig::start();
                    let cfg = pl_device::ssh::SshConfig {
                        host: rig.host(),
                        port: rig.port(),
                        known_fingerprint: None,
                    };
                    (rig, cfg)
                },
                run: |input: &(pl_testkit::ssh::BenchRig, pl_device::ssh::SshConfig)| {
                    input.0.block_on(pl_device::ssh::SshSession::peek_host_key(&input.1))
                },
            }
            ssh_connect => pl_device::ssh::SshSession::connect {
                setup: {
                    let rig = pl_testkit::ssh::BenchRig::start();
                    let cfg = pl_device::ssh::SshConfig {
                        host: rig.host(),
                        port: rig.port(),
                        known_fingerprint: Some(rig.fingerprint()),
                    };
                    let password =
                        pl_secrets::secret::Secret::new(pl_testkit::ssh::BenchRig::PASSWORD.as_bytes().to_vec());
                    (rig, cfg, password)
                },
                run: |input: &(pl_testkit::ssh::BenchRig, pl_device::ssh::SshConfig, pl_secrets::secret::Secret)| {
                    input.0.block_on(pl_device::ssh::SshSession::connect(&input.1, &input.2))
                },
            }
            ssh_info => pl_device::ssh::SshSession::info {
                setup: {
                    let rig = pl_testkit::ssh::BenchRig::start();
                    let session = rig
                        .block_on(pl_device::ssh::SshSession::connect(
                            &pl_device::ssh::SshConfig {
                                host: rig.host(),
                                port: rig.port(),
                                known_fingerprint: Some(rig.fingerprint()),
                            },
                            &pl_secrets::secret::Secret::new(pl_testkit::ssh::BenchRig::PASSWORD.as_bytes().to_vec()),
                        ))
                        .expect("fixture connect");
                    (rig, session)
                },
                run: |input: &(pl_testkit::ssh::BenchRig, pl_device::ssh::SshSession)| {
                    input.0.block_on(pl_device::ssh::SshSession::info(&input.1))
                },
            }
            ssh_close => pl_device::ssh::SshSession::close {
                setup: {
                    let rig = pl_testkit::ssh::BenchRig::start();
                    let session = rig
                        .block_on(pl_device::ssh::SshSession::connect(
                            &pl_device::ssh::SshConfig {
                                host: rig.host(),
                                port: rig.port(),
                                known_fingerprint: Some(rig.fingerprint()),
                            },
                            &pl_secrets::secret::Secret::new(pl_testkit::ssh::BenchRig::PASSWORD.as_bytes().to_vec()),
                        ))
                        .expect("fixture connect");
                    (rig, Some(session))
                },
                run: |input: &mut (pl_testkit::ssh::BenchRig, Option<pl_device::ssh::SshSession>)| {
                    input.1.take().map(|session| input.0.block_on(pl_device::ssh::SshSession::close(session)))
                },
            }
            // --- end d2 ---
            // --- d3: tablet info ---
            // `SshSession::info` (which runs this task's `read`) is measured by D2's `ssh_info`
            // case, `TabletModel::slug` by D2's `tablet_model_slug`.
            tablet_model_display_name => pl_device::ssh::TabletModel::display_name {
                // `display_name` returns a borrow of the model, so the input is built once in a
                // static and the case returns that borrow (Global Constraints, "Benchmark cases").
                setup: {
                    static MODEL: std::sync::OnceLock<pl_device::ssh::TabletModel> = std::sync::OnceLock::new();
                    MODEL.get_or_init(|| pl_device::ssh::TabletModel::Unknown("reMarkable 9.0".to_owned()))
                },
                run: |model: &'static pl_device::ssh::TabletModel| pl_device::ssh::TabletModel::display_name(model),
            }
            default_page_size => pl_device::ssh::info::default_page_size {
                setup: pl_device::ssh::TabletModel::PaperPro,
                run: |model: &pl_device::ssh::TabletModel| pl_device::ssh::info::default_page_size(model),
            }
            save_cached => pl_device::ssh::info::save_cached {
                setup: {
                    let dir = tempfile::tempdir().expect("temp dir");
                    let path = dir.path().join("settings.toml");
                    std::fs::write(&path, "").expect("empty settings file");
                    let settings = pl_store::settings::Settings::load(&path).expect("settings");
                    let info = pl_device::ssh::TabletInfo {
                        model: pl_device::ssh::TabletModel::Rm2,
                        software: "3.29.1.0".to_owned(),
                        read_ms: 1_700_000_000_000,
                    };
                    (dir, settings, info)
                },
                run: |input: &mut (tempfile::TempDir, pl_store::settings::Settings, pl_device::ssh::TabletInfo)| {
                    pl_device::ssh::info::save_cached(&mut input.1, &input.2)
                },
            }
            load_cached => pl_device::ssh::info::load_cached {
                setup: {
                    let dir = tempfile::tempdir().expect("temp dir");
                    let path = dir.path().join("settings.toml");
                    std::fs::write(&path, "").expect("empty settings file");
                    let mut settings = pl_store::settings::Settings::load(&path).expect("settings");
                    let info = pl_device::ssh::TabletInfo {
                        model: pl_device::ssh::TabletModel::Rm2,
                        software: "3.29.1.0".to_owned(),
                        read_ms: 1_700_000_000_000,
                    };
                    pl_device::ssh::info::save_cached(&mut settings, &info);
                    // Fails loudly if the cache did not round-trip, instead of measuring `None`.
                    assert_eq!(pl_device::ssh::info::load_cached(&settings), Some(info), "cache must load");
                    (dir, settings)
                },
                run: |input: &(tempfile::TempDir, pl_store::settings::Settings)| {
                    pl_device::ssh::info::load_cached(&input.1)
                },
            }
            // --- end d3 ---
            // --- d4: backup ---
            backup_set_bundled => pl_device::backup::BackupSet::bundled {
                setup: (),
                run: |unit: ()| { let () = unit; pl_device::backup::BackupSet::bundled() },
            }
            backup_estimate => pl_device::backup::estimate {
                setup: {
                    let rig = pl_testkit::ssh::BenchRig::start();
                    let session = rig
                        .block_on(pl_device::ssh::SshSession::connect(
                            &pl_device::ssh::SshConfig {
                                host: rig.host(),
                                port: rig.port(),
                                known_fingerprint: Some(rig.fingerprint()),
                            },
                            &pl_secrets::secret::Secret::new(pl_testkit::ssh::BenchRig::PASSWORD.as_bytes().to_vec()),
                        ))
                        .expect("fixture connect");
                    (rig, session, pl_device::backup::BackupSet::bundled())
                },
                run: |input: &(pl_testkit::ssh::BenchRig, pl_device::ssh::SshSession, pl_device::backup::BackupSet)| {
                    input.0.block_on(pl_device::backup::estimate(&input.1, &input.2))
                },
            }
            backup_backup => pl_device::backup::backup {
                // The local re-hash runs as one blocking-pool job (`hash_copies`), which gungraun
                // counts only through `worker:`; `setup` never calls `backup`.
                setup: {
                    let rig = pl_testkit::ssh::BenchRig::start();
                    let session = rig
                        .block_on(pl_device::ssh::SshSession::connect(
                            &pl_device::ssh::SshConfig {
                                host: rig.host(),
                                port: rig.port(),
                                known_fingerprint: Some(rig.fingerprint()),
                            },
                            &pl_secrets::secret::Secret::new(pl_testkit::ssh::BenchRig::PASSWORD.as_bytes().to_vec()),
                        ))
                        .expect("fixture connect");
                    let plan = pl_device::backup::BackupPlan {
                        dest_root: rig.dest().to_path_buf(),
                        set: pl_device::backup::BackupSet::bundled(),
                    };
                    (rig, session, plan, tokio_util::sync::CancellationToken::new())
                },
                run: |input: &(
                    pl_testkit::ssh::BenchRig,
                    pl_device::ssh::SshSession,
                    pl_device::backup::BackupPlan,
                    tokio_util::sync::CancellationToken,
                )| {
                    input.0.block_on(pl_device::backup::backup(
                        &input.1,
                        &input.2,
                        &|_: pl_device::backup::BackupProgress| {},
                        input.3.clone(),
                    ))
                },
                worker: "*::backup::hash_copies",
            }
            list_backups => pl_device::backup::list_backups {
                // Two backup folders with the receipt `backup` writes, then the listing is
                // measured (the receipts read and parsed, the folder names parsed, the
                // newest-first sort). They are written here, not by `backup`: the heap two real
                // backups leave behind (SSH, runtime) differed from run to run and moved malloc's
                // paths, and so the Ir, by up to 2 %. Setup checks that both list as verified, so
                // a change of the receipt format fails loudly instead of measuring a fallback.
                setup: {
                    let dest = tempfile::tempdir().expect("bench folder");
                    for (n, taken) in ["2023-11-14T22:13:20Z", "2023-11-14T22:13:21Z"].iter().enumerate() {
                        let folder = dest.path().join(format!("rm2-20231114-22132{n}"));
                        std::fs::create_dir_all(folder.join("files/etc")).expect("backup folder");
                        std::fs::write(folder.join("files/etc/hosts"), b"127.0.0.1 localhost\n").expect("copy");
                        let receipt = format!(
                            "# Paperline tablet backup receipt (spec 11.4). Written once, never changed.\n\
                             format = 1\nmodel = \"rm2\"\nsoftware = \"20261101120000\"\ntaken = \"{taken}\"\n\
                             roots = [\"home/root\", \"etc\", \"usr/local\"]\nfiles = 15\nlinks = 1\n\
                             bytes = 337045\nverified = true\nmismatches = []\n"
                        );
                        std::fs::write(folder.join("receipt.toml"), receipt).expect("receipt");
                    }
                    let listed = pl_device::backup::list_backups(dest.path());
                    assert!(listed.len() == 2 && listed.iter().all(|s| s.verified), "receipts must parse: {listed:?}");
                    dest
                },
                run: |dest: &tempfile::TempDir| pl_device::backup::list_backups(dest.path()),
            }
            // --- end d4 ---
            // --- g46: backup retry pass ---
            backup_backup_changed => pl_device::backup::backup {
                // The tablet rewrites one file right after it hashed it, so the backup runs one
                // retry pass: the manifest again, compared with every file, and that file copied
                // again and read back. The local re-hash runs twice (the copy's and the pass's)
                // and `worker:` needs exactly one run, so the case counts the client's own thread
                // only; `backup_backup` counts the re-hash. The test
                // `the_bench_scenario_runs_one_retry_pass_and_verifies` (tests/backup.rs) runs this
                // setup and checks that it gives one retry pass and a verified backup.
                setup: {
                    let rig = pl_testkit::ssh::BenchRig::start();
                    rig.churn(
                        "home/root/.config/remarkable/xochitl.conf",
                        &[pl_testkit::ssh::Churn::Rewrite],
                        false,
                    );
                    let session = rig
                        .block_on(pl_device::ssh::SshSession::connect(
                            &pl_device::ssh::SshConfig {
                                host: rig.host(),
                                port: rig.port(),
                                known_fingerprint: Some(rig.fingerprint()),
                            },
                            &pl_secrets::secret::Secret::new(pl_testkit::ssh::BenchRig::PASSWORD.as_bytes().to_vec()),
                        ))
                        .expect("fixture connect");
                    let plan = pl_device::backup::BackupPlan {
                        dest_root: rig.dest().to_path_buf(),
                        set: pl_device::backup::BackupSet::bundled(),
                    };
                    (rig, session, plan, tokio_util::sync::CancellationToken::new())
                },
                run: |input: &(
                    pl_testkit::ssh::BenchRig,
                    pl_device::ssh::SshSession,
                    pl_device::backup::BackupPlan,
                    tokio_util::sync::CancellationToken,
                )| {
                    input.0.block_on(pl_device::backup::backup(
                        &input.1,
                        &input.2,
                        &|_: pl_device::backup::BackupProgress| {},
                        input.3.clone(),
                    ))
                },
            }
            // --- end g46 ---
            // --- g39: backups in Settings ---
            list_backup_folder => pl_device::backup::list_backup_folder {
                // `list_backups`'s two verified backup folders (written here, as there), listed with
                // whether the list was cut and whether the folder could be read: the same single
                // read of the folder. Setup checks the listing, so a change of the receipt format
                // fails loudly instead of measuring a fallback.
                setup: {
                    let dest = tempfile::tempdir().expect("bench folder");
                    for (n, taken) in ["2023-11-14T22:13:20Z", "2023-11-14T22:13:21Z"].iter().enumerate() {
                        let folder = dest.path().join(format!("rm2-20231114-22132{n}"));
                        std::fs::create_dir_all(folder.join("files/etc")).expect("backup folder");
                        std::fs::write(folder.join("files/etc/hosts"), b"127.0.0.1 localhost\n").expect("copy");
                        let receipt = format!(
                            "# Paperline tablet backup receipt (spec 11.4). Written once, never changed.\n\
                             format = 1\nmodel = \"rm2\"\nsoftware = \"20261101120000\"\ntaken = \"{taken}\"\n\
                             roots = [\"home/root\", \"etc\", \"usr/local\"]\nfiles = 15\nlinks = 1\n\
                             bytes = 337045\nverified = true\nmismatches = []\n"
                        );
                        std::fs::write(folder.join("receipt.toml"), receipt).expect("receipt");
                    }
                    let listing = pl_device::backup::list_backup_folder(dest.path());
                    assert!(
                        listing.backups.len() == 2 && listing.backups.iter().all(|s| s.verified) && !listing.cut && !listing.unreadable,
                        "receipts must parse: {listing:?}"
                    );
                    dest
                },
                run: |dest: &tempfile::TempDir| pl_device::backup::list_backup_folder(dest.path()),
            }
            // --- end g39 ---
        }
    };
}
