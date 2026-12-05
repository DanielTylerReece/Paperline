// SPDX-License-Identifier: AGPL-3.0-or-later
//! Background prefetch policy (spec §6.2 step 6): only for an rmfakecloud on the LAN, documents
//! modified in the last 30 days; the official cloud fetches payloads on demand only.

use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use pl_format::ids::DocId;
use pl_format::json::{DocKind, Parent};
use pl_store::catalogue::{CatalogueSnapshot, DocRow, DocState};

use crate::server::ServerKind;

/// 30 days.
#[allow(dead_code)] // B6 (engine) reads the window with the plan
pub(crate) const WINDOW_MS: i64 = 30 * 24 * 60 * 60 * 1000;
/// How far ahead of this clock a `lastModified` may be and still count as recent (a tablet clock running fast).
const AHEAD_MS: i64 = 24 * 60 * 60 * 1000;

/// How long a host name may take to resolve before the server counts as not on the LAN.
const RESOLVE_TIMEOUT: Duration = Duration::from_secs(2);

/// Documents to prefetch, newest first: documents (not folders or templates), neither deleted nor in the trash,
/// in `MetadataOnly`, modified in the last 30 days. `lastModified` comes from the server, so the age saturates
/// instead of overflowing; a document dated up to a day ahead of this clock (a tablet clock running fast) counts as
/// recent, and one dated later is an ordinary bogus date that never jumps the queue.
#[allow(dead_code)] // B6 (engine) runs the plan after each poll
pub(crate) fn plan(snapshot: &CatalogueSnapshot, now_ms: i64, lan_rmfakecloud: bool) -> Vec<DocId> {
    if !lan_rmfakecloud {
        return Vec::new();
    }
    let mut docs: Vec<&DocRow> = snapshot
        .docs
        .iter()
        .filter(|row| {
            matches!(row.kind, DocKind::Document)
                && !row.deleted
                && !matches!(row.parent, Parent::Trash)
                && matches!(row.state, DocState::MetadataOnly)
                && row.modified_ms.is_some_and(|modified| {
                    modified <= now_ms.saturating_add(AHEAD_MS)
                        && now_ms.saturating_sub(modified) <= WINDOW_MS
                })
        })
        .collect();
    docs.sort_by_key(|row| std::cmp::Reverse(row.modified_ms));
    docs.into_iter().map(|row| row.id).collect()
}

/// RFC 1918, loopback, link-local, IPv6 unique-local; IPv4-mapped addresses by their IPv4 part.
/// Shared address space (100.64/10, CGNAT and tailnets) is not "the LAN".
#[allow(dead_code)] // B6 (engine), through `lan_rmfakecloud`
pub(crate) fn is_private(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_private() || v4.is_loopback() || v4.is_link_local(),
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_private(IpAddr::V4(v4));
            }
            let [first, ..] = v6.segments();
            v6.is_loopback() || (first & 0xfe00) == 0xfc00 || (first & 0xffc0) == 0xfe80
        }
    }
}

/// An rmfakecloud whose host is, or resolves only to, private addresses (a name that does not resolve within two
/// seconds is not on the LAN). The official cloud never is.
#[allow(dead_code)] // B6 (engine) decides once per server whether to prefetch
pub(crate) async fn lan_rmfakecloud(server: &ServerKind) -> bool {
    let ServerKind::RmFakeCloud { base } = server else {
        return false;
    };
    match base.host() {
        Some(url::Host::Ipv4(v4)) => is_private(IpAddr::V4(v4)),
        Some(url::Host::Ipv6(v6)) => is_private(IpAddr::V6(v6)),
        Some(url::Host::Domain(name)) => {
            let port = base.port_or_known_default().unwrap_or(443);
            match tokio::time::timeout(RESOLVE_TIMEOUT, tokio::net::lookup_host((name, port))).await
            {
                Ok(Ok(found)) => {
                    let found: Vec<SocketAddr> = found.collect();
                    !found.is_empty() && found.iter().all(|addr| is_private(addr.ip()))
                }
                _ => false,
            }
        }
        None => false,
    }
}
