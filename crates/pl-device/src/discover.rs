// SPDX-License-Identifier: AGPL-3.0-or-later
//! LAN discovery of the tablet (spec §11.3 step 2; step 1 was dropped, §20 #22).
//! Nothing here runs by itself: a scan happens only while `discover` or `scan` is awaited.

use std::collections::{BTreeMap, BTreeSet};
use std::net::{IpAddr, Ipv4Addr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use pl_secrets::store::BoxFuture;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::task::JoinSet;
use tokio::time::MissedTickBehavior;
use tokio_util::sync::CancellationToken;

mod net;

/// Host names probed in addition to the subnet sweep (spec §11.3). Research note R6: no DHCP
/// hostname and has no mDNS on Wi-Fi, so these normally do not resolve; a failed lookup is cheap.
const NAMES: [&str; 2] = ["remarkable", "remarkable.local"];
/// How the tablet's SSH server announces itself (dropbear, research note R6). A candidate signal only:
/// dropbear also runs on routers and IoT devices.
const TABLET_BANNER_PREFIX: &str = "SSH-2.0-dropbear_";
/// The widest subnet ever swept, whatever `DiscoveryConfig::max_prefix` says: bounds the target list
/// (65,534 addresses per interface) of a misconfigured scan.
const WIDEST_PREFIX: u8 = 16;

/// How a tablet address was obtained.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FoundBy {
    /// Found by the local network scan.
    LanScan,
    /// Typed by the user.
    Manual,
}

/// A host that answered on port 22 with the tablet's kind of SSH banner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    /// Address of the host.
    pub addr: IpAddr,
    /// First line the SSH server sent (at most 255 printable ASCII bytes).
    pub banner: String,
    /// How it was found.
    pub via: FoundBy,
}

/// Limits of one scan (spec §11.3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveryConfig {
    /// Subnets larger than this prefix are clamped to it around the host's own address. A value
    /// below 16 counts as 16.
    pub max_prefix: u8,
    /// Timeout of one TCP connect, and again of the banner read.
    pub connect_timeout: Duration,
    /// Most connections open at once.
    pub concurrency: usize,
    /// Most connections started per second.
    pub rate_per_s: u32,
    /// The whole scan stops after this long.
    pub overall: Duration,
}

impl Default for DiscoveryConfig {
    fn default() -> DiscoveryConfig {
        DiscoveryConfig {
            max_prefix: 22,
            connect_timeout: Duration::from_millis(300),
            concurrency: 64,
            rate_per_s: 200,
            overall: Duration::from_secs(30),
        }
    }
}

/// One IPv4 address of a local interface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Iface {
    /// Interface name.
    pub name: String,
    /// The host's own address on it.
    pub addr: Ipv4Addr,
    /// Prefix length of the connected subnet.
    pub prefix: u8,
    /// Loopback interfaces are never scanned.
    pub loopback: bool,
    /// Tunnel interfaces (VPNs) are never scanned.
    pub tunnel: bool,
}

/// The network operations a scan needs. The product uses the real network; tests use
/// [`FakeNetwork`].
pub trait Network: Send + Sync {
    /// IPv4 addresses of the local interfaces. May block briefly (called on a blocking thread).
    fn interfaces(&self) -> Vec<Iface>;
    /// Addresses a host name resolves to; empty when it does not resolve.
    fn resolve<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Vec<IpAddr>>;
    /// Connects to port 22 of `addr` and returns the first line the server sends, or `None`
    /// (closed port, timeout, no line within 255 bytes, non-printable bytes).
    fn banner<'a>(&'a self, addr: IpAddr, timeout: Duration) -> BoxFuture<'a, Option<String>>;
}

type Found = Arc<Mutex<BTreeMap<IpAddr, String>>>;
type Claimed = Arc<Mutex<BTreeSet<IpAddr>>>;

/// Scans the real network for the tablet. Call only from an explicit user action.
pub async fn discover(cfg: &DiscoveryConfig, cancel: CancellationToken) -> Vec<Candidate> {
    scan(Arc::new(net::RealNetwork), cfg, cancel).await
}

/// The scan over any [`Network`]. Returns candidates sorted by address; on cancel or when
/// `cfg.overall` runs out it returns what it has found so far.
pub async fn scan(
    net: Arc<dyn Network>,
    cfg: &DiscoveryConfig,
    cancel: CancellationToken,
) -> Vec<Candidate> {
    if cancel.is_cancelled() {
        return Vec::new();
    }
    let found: Found = Arc::default();
    {
        let work = sweep(net, cfg, Arc::clone(&found));
        // Dropping `work` (cancel or time limit) drops its JoinSets, which aborts every probe.
        tokio::select! {
            biased;
            () = cancel.cancelled() => {}
            () = tokio::time::sleep(cfg.overall) => {}
            () = work => {}
        }
    }
    let map = found.lock().map(|m| m.clone()).unwrap_or_default();
    map.into_iter()
        .map(|(addr, banner)| Candidate {
            addr,
            banner,
            via: FoundBy::LanScan,
        })
        .collect()
}

/// Starts connections no faster than the rate and never more than the limit at once.
struct Limiter {
    permits: Arc<Semaphore>,
    ticker: tokio::sync::Mutex<tokio::time::Interval>,
}

impl Limiter {
    fn new(cfg: &DiscoveryConfig) -> Limiter {
        let period = (Duration::from_secs(1) / cfg.rate_per_s.max(1)).max(Duration::from_nanos(1));
        let mut ticker = tokio::time::interval(period);
        // After a late tick the next one is a full period later: the rate is a ceiling.
        ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
        Limiter {
            // `Semaphore::new` panics above `MAX_PERMITS`.
            permits: Arc::new(Semaphore::new(
                cfg.concurrency.clamp(1, Semaphore::MAX_PERMITS),
            )),
            ticker: tokio::sync::Mutex::new(ticker),
        }
    }

    /// Waits for a free connection slot, then for the next rate tick.
    async fn slot(&self) -> Option<OwnedSemaphorePermit> {
        let permit = Arc::clone(&self.permits).acquire_owned().await.ok()?;
        self.ticker.lock().await.tick().await;
        Some(permit)
    }
}

async fn sweep(net: Arc<dyn Network>, cfg: &DiscoveryConfig, found: Found) {
    let limiter = Limiter::new(cfg);
    let claimed: Claimed = Arc::default();
    let timeout = cfg.connect_timeout;
    let names = async {
        let mut probes = JoinSet::new();
        for name in NAMES {
            for addr in net.resolve(name).await {
                probe(&mut probes, &net, &limiter, &claimed, &found, addr, timeout).await;
            }
        }
        while probes.join_next().await.is_some() {}
    };
    let subnets = async {
        let lister = Arc::clone(&net);
        let ifaces = tokio::task::spawn_blocking(move || list_interfaces(&*lister))
            .await
            .unwrap_or_default();
        let mut probes = JoinSet::new();
        for addr in enumerate_targets(&ifaces, cfg.max_prefix) {
            probe(
                &mut probes,
                &net,
                &limiter,
                &claimed,
                &found,
                IpAddr::V4(addr),
                timeout,
            )
            .await;
            // Reap finished probes so the set stays small.
            while probes.try_join_next().is_some() {}
        }
        while probes.join_next().await.is_some() {}
    };
    tokio::join!(names, subnets);
}

/// The interface listing, the one job of a scan that runs on a blocking-pool thread. Not inlined:
/// the `discovery_scan` benchmark counts this job on that thread (`worker:`), which needs a symbol.
#[inline(never)]
fn list_interfaces(net: &dyn Network) -> Vec<Iface> {
    net.interfaces()
}

/// Starts one probe unless `addr` was already claimed by the other path (name or sweep).
async fn probe(
    probes: &mut JoinSet<()>,
    net: &Arc<dyn Network>,
    limiter: &Limiter,
    claimed: &Claimed,
    found: &Found,
    addr: IpAddr,
    timeout: Duration,
) {
    let fresh = claimed.lock().map(|mut c| c.insert(addr)).unwrap_or(false);
    if !fresh {
        return;
    }
    let Some(permit) = limiter.slot().await else {
        return;
    };
    let net = Arc::clone(net);
    let found = Arc::clone(found);
    probes.spawn(async move {
        let banner = net.banner(addr, timeout).await;
        drop(permit);
        if let Some(banner) = banner
            && is_tablet_banner(&banner)
            && let Ok(mut map) = found.lock()
        {
            map.insert(addr, banner);
        }
    });
}

/// Addresses to probe: every host of each scannable subnet except the host itself, nearest
/// addresses first, without duplicates.
fn enumerate_targets(ifaces: &[Iface], max_prefix: u8) -> Vec<Ipv4Addr> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for iface in ifaces {
        // /31 and /32 have no other hosts to scan; prefix 0 is not a connected subnet.
        if iface.loopback || iface.tunnel || iface.prefix == 0 || iface.prefix > 30 {
            continue;
        }
        let prefix = u32::from(iface.prefix.max(max_prefix).clamp(WIDEST_PREFIX, 30));
        let own = u32::from(iface.addr);
        let mask = u32::MAX << (32 - prefix);
        let network = own & mask;
        let broadcast = network | !mask;
        let mut hosts: Vec<u32> = (network + 1..broadcast).filter(|h| *h != own).collect();
        // Stable sort: equal distances keep ascending order.
        hosts.sort_by_key(|h| h.abs_diff(own));
        for host in hosts {
            if seen.insert(host) {
                out.push(Ipv4Addr::from(host));
            }
        }
    }
    out
}

/// True when the banner is the tablet's kind of SSH server (dropbear, research note R6).
fn is_tablet_banner(banner: &str) -> bool {
    banner.starts_with(TABLET_BANNER_PREFIX)
}

/// A scripted network for tests and benchmarks.
#[cfg(any(test, feature = "fake"))]
pub struct FakeNetwork {
    ifaces: Vec<Iface>,
    hosts: BTreeMap<IpAddr, (String, Duration)>,
    silent_delay: Duration,
    names: BTreeMap<String, Vec<IpAddr>>,
    starts: Mutex<Vec<(IpAddr, tokio::time::Instant)>>,
    in_flight: std::sync::atomic::AtomicUsize,
    peak: std::sync::atomic::AtomicUsize,
}

#[cfg(any(test, feature = "fake"))]
impl FakeNetwork {
    /// A network with no interfaces, hosts or names.
    #[allow(clippy::new_without_default)]
    pub fn new() -> FakeNetwork {
        FakeNetwork {
            ifaces: Vec::new(),
            hosts: BTreeMap::new(),
            silent_delay: Duration::ZERO,
            names: BTreeMap::new(),
            starts: Mutex::new(Vec::new()),
            in_flight: std::sync::atomic::AtomicUsize::new(0),
            peak: std::sync::atomic::AtomicUsize::new(0),
        }
    }

    /// Adds a local interface.
    pub fn with_iface(mut self, iface: Iface) -> FakeNetwork {
        self.ifaces.push(iface);
        self
    }

    /// Adds a host that answers with `banner` after `delay`.
    pub fn with_host(mut self, addr: Ipv4Addr, banner: &str, delay: Duration) -> FakeNetwork {
        self.hosts
            .insert(IpAddr::V4(addr), (banner.to_owned(), delay));
        self
    }

    /// How long a host that is not listed takes to fail (default: at once).
    pub fn with_silent_delay(mut self, delay: Duration) -> FakeNetwork {
        self.silent_delay = delay;
        self
    }

    /// Makes `name` resolve to `addr`.
    pub fn with_name(mut self, name: &str, addr: Ipv4Addr) -> FakeNetwork {
        self.names
            .entry(name.to_owned())
            .or_default()
            .push(IpAddr::V4(addr));
        self
    }

    /// Every address a connection was started to, in start order.
    pub fn connects(&self) -> Vec<IpAddr> {
        self.starts
            .lock()
            .map(|s| s.iter().map(|(addr, _)| *addr).collect())
            .unwrap_or_default()
    }

    /// When each connection was started, in start order.
    pub fn start_times(&self) -> Vec<tokio::time::Instant> {
        self.starts
            .lock()
            .map(|s| s.iter().map(|(_, at)| *at).collect())
            .unwrap_or_default()
    }

    /// The most connections that were open at the same time.
    pub fn peak_in_flight(&self) -> usize {
        self.peak.load(std::sync::atomic::Ordering::SeqCst)
    }
}

#[cfg(any(test, feature = "fake"))]
impl Network for FakeNetwork {
    fn interfaces(&self) -> Vec<Iface> {
        self.ifaces.clone()
    }

    fn resolve<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Vec<IpAddr>> {
        Box::pin(async move { self.names.get(name).cloned().unwrap_or_default() })
    }

    fn banner<'a>(&'a self, addr: IpAddr, _timeout: Duration) -> BoxFuture<'a, Option<String>> {
        use std::sync::atomic::Ordering::SeqCst;
        Box::pin(async move {
            if let Ok(mut starts) = self.starts.lock() {
                starts.push((addr, tokio::time::Instant::now()));
            }
            let now = self.in_flight.fetch_add(1, SeqCst) + 1;
            self.peak.fetch_max(now, SeqCst);
            let answer = match self.hosts.get(&addr) {
                Some((banner, delay)) => {
                    tokio::time::sleep(*delay).await;
                    Some(banner.clone())
                }
                None => {
                    tokio::time::sleep(self.silent_delay).await;
                    None
                }
            };
            self.in_flight.fetch_sub(1, SeqCst);
            answer
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DROPBEAR: &str = "SSH-2.0-dropbear_2099.1";

    // Every address below is an RFC 5737 documentation address (192.0.2.0/24, 198.51.100.0/24,
    // 203.0.113.0/24) or loopback: the scan logic does not depend on the address class.
    fn eth(addr: [u8; 4], prefix: u8) -> Iface {
        Iface {
            name: "eth0".to_owned(),
            addr: Ipv4Addr::from(addr),
            prefix,
            loopback: false,
            tunnel: false,
        }
    }

    /// Default limits, but with a rate high enough that tests are not slowed by it.
    fn fast() -> DiscoveryConfig {
        DiscoveryConfig {
            rate_per_s: 100_000,
            ..DiscoveryConfig::default()
        }
    }

    fn v4(a: u8, b: u8, c: u8, d: u8) -> IpAddr {
        IpAddr::V4(Ipv4Addr::new(a, b, c, d))
    }

    #[test]
    fn default_config_is_the_spec_values() {
        let cfg = DiscoveryConfig::default();
        assert_eq!(cfg.max_prefix, 22);
        assert_eq!(cfg.connect_timeout, Duration::from_millis(300));
        assert_eq!(cfg.concurrency, 64);
        assert_eq!(cfg.rate_per_s, 200);
        assert_eq!(cfg.overall, Duration::from_secs(30));
    }

    #[test]
    fn a_slash_24_gives_every_other_host_nearest_first() {
        let targets = enumerate_targets(&[eth([192, 0, 2, 10], 24)], 22);
        assert_eq!(targets.len(), 253);
        assert!(
            !targets.contains(&Ipv4Addr::new(192, 0, 2, 10)),
            "own address"
        );
        assert!(
            !targets.contains(&Ipv4Addr::new(192, 0, 2, 0)),
            "network address"
        );
        assert!(
            !targets.contains(&Ipv4Addr::new(192, 0, 2, 255)),
            "broadcast address"
        );
        assert_eq!(targets[0], Ipv4Addr::new(192, 0, 2, 9));
        assert_eq!(targets[1], Ipv4Addr::new(192, 0, 2, 11));
    }

    #[test]
    fn a_larger_subnet_is_clamped_to_the_slash_22_around_the_host() {
        let targets = enumerate_targets(&[eth([198, 51, 100, 9], 16)], 22);
        assert_eq!(
            targets.len(),
            1021,
            "1024 minus network, broadcast and self"
        );
        assert!(targets.iter().all(|t| {
            let o = t.octets();
            o[0] == 198 && o[1] == 51 && (100..=103).contains(&o[2])
        }));
    }

    #[test]
    fn a_smaller_subnet_is_not_widened() {
        assert_eq!(enumerate_targets(&[eth([192, 0, 2, 2], 28)], 22).len(), 13);
    }

    #[test]
    fn a_max_prefix_below_16_counts_as_16() {
        let targets = enumerate_targets(&[eth([198, 51, 100, 9], 12)], 0);
        assert_eq!(
            targets.len(),
            65_533,
            "a /16: 65,536 minus network, broadcast and self"
        );
        assert!(targets.iter().all(|t| t.octets()[..2] == [198, 51]));
    }

    #[test]
    fn loopback_tunnel_and_hostless_prefixes_are_skipped() {
        let lo = Iface {
            name: "lo".to_owned(),
            addr: Ipv4Addr::new(127, 0, 0, 1),
            prefix: 8,
            loopback: true,
            tunnel: false,
        };
        let wg = Iface {
            name: "wg0".to_owned(),
            addr: Ipv4Addr::new(198, 51, 100, 2),
            prefix: 24,
            loopback: false,
            tunnel: true,
        };
        let ifaces = [
            lo,
            wg,
            eth([192, 0, 2, 1], 31),
            eth([192, 0, 2, 9], 32),
            eth([192, 0, 2, 9], 0),
        ];
        assert!(enumerate_targets(&ifaces, 22).is_empty());
    }

    #[test]
    fn two_interfaces_on_one_subnet_give_each_address_once() {
        let targets =
            enumerate_targets(&[eth([203, 0, 113, 2], 28), eth([203, 0, 113, 3], 28)], 22);
        let unique: BTreeSet<_> = targets.iter().collect();
        assert_eq!(unique.len(), targets.len());
        // .1 to .14 minus nothing: each own address is a target of the other interface.
        assert_eq!(targets.len(), 14);
    }

    #[test]
    fn only_dropbear_banners_match() {
        assert!(is_tablet_banner(DROPBEAR));
        assert!(
            is_tablet_banner("SSH-2.0-dropbear_2099.1"),
            "a dropbear banner (invented version)"
        );
        assert!(!is_tablet_banner("SSH-2.0-OpenSSH_9.9"));
        assert!(!is_tablet_banner(""));
    }

    #[tokio::test]
    async fn finds_dropbear_hosts_and_ignores_other_ssh_servers() {
        let net = Arc::new(
            FakeNetwork::new()
                .with_iface(eth([192, 0, 2, 2], 28))
                .with_host(Ipv4Addr::new(192, 0, 2, 5), DROPBEAR, Duration::ZERO)
                .with_host(
                    Ipv4Addr::new(192, 0, 2, 9),
                    "SSH-2.0-OpenSSH_9.9",
                    Duration::ZERO,
                ),
        );
        let found = scan(net.clone(), &fast(), CancellationToken::new()).await;
        assert_eq!(
            found,
            vec![Candidate {
                addr: v4(192, 0, 2, 5),
                banner: DROPBEAR.to_owned(),
                via: FoundBy::LanScan
            }]
        );
        assert_eq!(net.connects().len(), 13);
    }

    #[tokio::test]
    async fn several_candidates_come_back_sorted() {
        let net = Arc::new(
            FakeNetwork::new()
                .with_iface(eth([192, 0, 2, 2], 28))
                .with_host(Ipv4Addr::new(192, 0, 2, 12), DROPBEAR, Duration::ZERO)
                .with_host(Ipv4Addr::new(192, 0, 2, 4), DROPBEAR, Duration::ZERO),
        );
        let found = scan(net, &fast(), CancellationToken::new()).await;
        let addrs: Vec<IpAddr> = found.iter().map(|c| c.addr).collect();
        assert_eq!(addrs, vec![v4(192, 0, 2, 4), v4(192, 0, 2, 12)]);
    }

    #[tokio::test]
    async fn names_are_probed_even_without_a_matching_subnet() {
        let net = Arc::new(
            FakeNetwork::new()
                .with_name("remarkable.local", Ipv4Addr::new(203, 0, 113, 5))
                .with_host(Ipv4Addr::new(203, 0, 113, 5), DROPBEAR, Duration::ZERO),
        );
        let found = scan(net.clone(), &fast(), CancellationToken::new()).await;
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].addr, v4(203, 0, 113, 5));
        assert_eq!(net.connects(), vec![v4(203, 0, 113, 5)]);
    }

    #[tokio::test]
    async fn an_address_reached_by_name_and_by_sweep_is_probed_once() {
        let net = Arc::new(
            FakeNetwork::new()
                .with_iface(eth([192, 0, 2, 2], 28))
                .with_name("remarkable", Ipv4Addr::new(192, 0, 2, 5))
                .with_host(Ipv4Addr::new(192, 0, 2, 5), DROPBEAR, Duration::ZERO),
        );
        scan(net.clone(), &fast(), CancellationToken::new()).await;
        let hits = net
            .connects()
            .into_iter()
            .filter(|a| *a == v4(192, 0, 2, 5))
            .count();
        assert_eq!(hits, 1);
    }

    #[tokio::test]
    async fn never_more_connections_at_once_than_the_limit() {
        let net = Arc::new(
            FakeNetwork::new()
                .with_iface(eth([192, 0, 2, 2], 28))
                .with_silent_delay(Duration::from_millis(40)),
        );
        let cfg = DiscoveryConfig {
            concurrency: 4,
            ..fast()
        };
        scan(net.clone(), &cfg, CancellationToken::new()).await;
        assert_eq!(net.connects().len(), 13);
        assert!(net.peak_in_flight() <= 4, "peak {}", net.peak_in_flight());
        assert!(net.peak_in_flight() >= 2, "the scan is concurrent");
    }

    #[tokio::test]
    async fn an_oversized_concurrency_limit_is_clamped_not_a_panic() {
        let net = Arc::new(
            FakeNetwork::new()
                .with_iface(eth([192, 0, 2, 2], 28))
                .with_host(Ipv4Addr::new(192, 0, 2, 5), DROPBEAR, Duration::ZERO),
        );
        let cfg = DiscoveryConfig {
            concurrency: usize::MAX,
            ..fast()
        };
        let found = scan(net.clone(), &cfg, CancellationToken::new()).await;
        assert_eq!(found.len(), 1);
        assert_eq!(net.connects().len(), 13);
    }

    #[tokio::test]
    async fn connections_start_no_faster_than_the_rate() {
        let net = Arc::new(FakeNetwork::new().with_iface(eth([192, 0, 2, 2], 28)));
        let cfg = DiscoveryConfig {
            rate_per_s: 50,
            ..DiscoveryConfig::default()
        };
        scan(net.clone(), &cfg, CancellationToken::new()).await;
        let times = net.start_times();
        assert_eq!(times.len(), 13);
        let spread = times[12].duration_since(times[0]);
        // 12 gaps of 20 ms; allow 10 % for timer granularity. Only a lower bound is asserted.
        assert!(
            spread >= Duration::from_millis(216),
            "13 connects in {spread:?}"
        );
    }

    #[tokio::test]
    async fn the_overall_limit_stops_the_scan() {
        let net = Arc::new(
            FakeNetwork::new()
                .with_iface(eth([192, 0, 2, 2], 28))
                .with_silent_delay(Duration::from_secs(20)),
        );
        let cfg = DiscoveryConfig {
            overall: Duration::from_millis(150),
            ..fast()
        };
        let started = tokio::time::Instant::now();
        let found = scan(net, &cfg, CancellationToken::new()).await;
        assert!(found.is_empty());
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[tokio::test]
    async fn cancel_returns_what_was_found_so_far() {
        // Own address .2 in a /29: targets .1 .3 .4 .5 .6, nearest first.
        let net = Arc::new(
            FakeNetwork::new()
                .with_iface(eth([192, 0, 2, 2], 29))
                .with_host(Ipv4Addr::new(192, 0, 2, 1), DROPBEAR, Duration::ZERO)
                .with_silent_delay(Duration::from_secs(20)),
        );
        let cancel = CancellationToken::new();
        let trigger = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(150)).await;
            trigger.cancel();
        });
        let started = tokio::time::Instant::now();
        let found = scan(net, &fast(), cancel).await;
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].addr, v4(192, 0, 2, 1));
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[tokio::test]
    async fn an_already_cancelled_scan_opens_no_connection() {
        let net = Arc::new(FakeNetwork::new().with_iface(eth([192, 0, 2, 2], 28)));
        let cancel = CancellationToken::new();
        cancel.cancel();
        assert!(scan(net.clone(), &fast(), cancel).await.is_empty());
        assert!(net.connects().is_empty());
    }

    /// Compiles only if `discover`'s future is `Send`: the bridge (E9) runs it on a
    /// multi-threaded runtime. If this stops compiling, report it to the controller; never
    /// delete it.
    fn discover_future(
        cfg: &DiscoveryConfig,
    ) -> impl std::future::Future<Output = Vec<Candidate>> + Send + '_ {
        discover(cfg, CancellationToken::new())
    }

    #[test]
    fn the_discovery_future_is_send() {
        // The check is the signature of `discover_future`; naming it here keeps it compiled.
        let _check = discover_future;
    }
}
