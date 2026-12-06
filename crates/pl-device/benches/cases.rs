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
                // Two real backups of the bench tree, renamed to fixed stamps, then the listing is
                // measured (the receipts read, the names parsed, the newest-first sort). The real
                // names carry the time of the run, which moved Ir and, with a `-2` suffix, DHAT
                // between runs; fixed names make every run list the same. The same-second
                // tie-break is a unit test, not a bench.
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
                    for _ in 0..2 {
                        rig.block_on(pl_device::backup::backup(
                            &session,
                            &plan,
                            &|_: pl_device::backup::BackupProgress| {},
                            tokio_util::sync::CancellationToken::new(),
                        ))
                        .expect("bench backup");
                    }
                    let slug = rig.block_on(session.info()).expect("tablet info").model.slug();
                    let mut made: Vec<std::path::PathBuf> = std::fs::read_dir(rig.dest())
                        .expect("backup folder")
                        .map(|entry| entry.expect("backup folder entry").path())
                        .collect();
                    made.sort();
                    for (n, from) in made.iter().enumerate() {
                        std::fs::rename(from, rig.dest().join(format!("{slug}-20231114-22132{n}")))
                            .expect("fixed backup name");
                    }
                    (rig, session)
                },
                run: |input: &(pl_testkit::ssh::BenchRig, pl_device::ssh::SshSession)| {
                    pl_device::backup::list_backups(input.0.dest())
                },
            }
            // --- end d4 ---
        }
    };
}
