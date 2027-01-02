// SPDX-License-Identifier: AGPL-3.0-or-later
//! Task C13a: default builds contain no Tracy client (index Tracy rule). With `--features profiling`
//! (or `profiling-vm` on a host that hides invariant TSC) the client is linked and starts, and it
//! listens on loopback only.

#[test]
fn the_tracy_client_is_linked_only_with_the_profiling_feature() {
    #[cfg(feature = "profiling")]
    let _layer = pl_render::profiling::tracy_layer(); // a real reference, so the linker keeps the client

    let exe = std::env::current_exe().unwrap();
    let out = std::process::Command::new("nm")
        .arg("--defined-only")
        .arg(&exe)
        .output()
        .expect("nm (binutils) runs");
    assert!(
        out.status.success(),
        "nm failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let symbols = String::from_utf8_lossy(&out.stdout);
    // A stripped or unreadable symbol table would make the default-build assertion pass vacuously.
    assert!(
        symbols.lines().any(|l| l.contains("no_tracy_client")),
        "nm listed none of this test binary's own symbols"
    );
    // The client is one C++ translation unit (TracyClient.cpp). Once it is linked, a static
    // initialiser constructs its `tracy::Profiler`, so that class's symbols are always kept. The C
    // API (`___tracy_*`) survives only for the functions something calls (a binary that emits no
    // zone has no `___tracy_emit_zone_begin*`), so it cannot prove presence; it must still be absent
    // from a default build.
    let profiler = symbols
        .lines()
        .filter(|l| l.contains("5tracy8Profiler"))
        .count();
    let c_api = symbols.lines().filter(|l| l.contains("___tracy_")).count();
    if cfg!(feature = "profiling") {
        assert!(profiler > 0, "profiling build without the Tracy client");
    } else {
        assert_eq!(
            (profiler, c_api),
            (0, 0),
            "a default build must not contain the Tracy client"
        );
    }
}

#[test]
fn span_names_are_unique_and_namespaced() {
    use pl_render::profiling::*;
    let names = [
        SPAN_TILE,
        SPAN_DISPLAY_LIST,
        SPAN_TEXT,
        SPAN_TESSELLATE_PAGE,
        SPAN_TESSELLATE_CHUNK,
    ];
    let set: std::collections::HashSet<_> = names.iter().collect();
    assert_eq!(set.len(), names.len());
    assert!(names.iter().all(|n| n.starts_with("pl_render::")));
}

/// The client starts at process start-up (its worker thread names itself "Tracy Profiler") and its
/// data port is bound to loopback only (`tracy-client/only-localhost`; the `broadcast` feature, the
/// one UDP sender, is off). Reads this process's own sockets from `/proc` (Linux only, like the app).
#[cfg(feature = "profiling")]
#[test]
fn the_tracy_client_starts_and_listens_on_loopback_only() {
    let _layer = pl_render::profiling::tracy_layer();

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let started = tracy_thread_running();
        let listening = own_tcp_listen_addresses();
        if started && !listening.is_empty() {
            for (table, local) in &listening {
                assert!(
                    is_loopback(table, local),
                    "Tracy listens on a non-loopback address: {table} {local}"
                );
            }
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "within 10 s: Tracy Profiler thread running = {started}, listening sockets = {listening:?}"
        );
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

#[cfg(feature = "profiling")]
fn tracy_thread_running() -> bool {
    std::fs::read_dir("/proc/self/task")
        .unwrap()
        .filter_map(|t| std::fs::read_to_string(t.unwrap().path().join("comm")).ok())
        .any(|comm| comm.trim_end() == "Tracy Profiler")
}

/// `(table, local address)` of every TCP socket in LISTEN state that this process owns, in the
/// kernel's hex notation (`/proc/net/tcp`: `0100007F:1F96` is 127.0.0.1:8086).
#[cfg(feature = "profiling")]
fn own_tcp_listen_addresses() -> Vec<(&'static str, String)> {
    let inodes: std::collections::HashSet<String> = std::fs::read_dir("/proc/self/fd")
        .unwrap()
        .filter_map(|fd| std::fs::read_link(fd.unwrap().path()).ok())
        .filter_map(|target| {
            let target = target.to_string_lossy().into_owned();
            target
                .strip_prefix("socket:[")?
                .strip_suffix(']')
                .map(str::to_owned)
        })
        .collect();
    let mut listening = Vec::new();
    for table in ["tcp", "tcp6"] {
        let Ok(text) = std::fs::read_to_string(format!("/proc/self/net/{table}")) else {
            continue;
        };
        for line in text.lines().skip(1) {
            let fields: Vec<&str> = line.split_whitespace().collect();
            // sl, local_address, rem_address, st, tx:rx, tr:when, retrnsmt, uid, timeout, inode
            if fields.len() > 9 && fields[3] == "0A" && inodes.contains(fields[9]) {
                listening.push((table, fields[1].to_owned()));
            }
        }
    }
    listening
}

#[cfg(feature = "profiling")]
fn is_loopback(table: &str, local: &str) -> bool {
    let addr = local.split(':').next().unwrap();
    match table {
        // One little-endian u32: the first octet is the last byte, so 127.0.0.0/8 ends in "7F".
        "tcp" => addr.len() == 8 && addr.ends_with("7F"),
        // ::1, or 127.0.0.0/8 mapped into IPv6 (::ffff:127.x.y.z).
        _ => {
            addr == "00000000000000000000000001000000"
                || (addr.starts_with("0000000000000000FFFF0000") && addr.ends_with("7F"))
        }
    }
}
