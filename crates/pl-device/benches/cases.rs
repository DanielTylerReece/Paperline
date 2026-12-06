// SPDX-License-Identifier: AGPL-3.0-or-later
// Benchmark cases for every pub fn in pl-device; included by divan.rs and gungraun.rs.
// Each task adds cases only between its own two marker lines.
macro_rules! cases {
    ($harness:ident) => {
        pl_bench::benches! { $harness;
            // --- d1: discovery ---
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
            // --- end d4 ---
        }
    };
}
