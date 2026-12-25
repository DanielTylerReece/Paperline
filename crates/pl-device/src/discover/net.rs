// SPDX-License-Identifier: AGPL-3.0-or-later
//! The real network behind discovery: local interfaces, name lookup, connect and banner read.

use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use pl_secrets::store::BoxFuture;
use tokio::io::AsyncReadExt;
use tokio::net::TcpStream;

use super::{Iface, Network};

const SSH_PORT: u16 = 22;
/// RFC 4253 §4.2 limits the identification line to 255 bytes.
const MAX_BANNER: usize = 255;
/// `/sys/class/net/<if>/type` of Ethernet and Wi-Fi interfaces (ARPHRD_ETHER).
const ARPHRD_ETHER: u32 = 1;

pub(crate) struct RealNetwork;

impl Network for RealNetwork {
    fn interfaces(&self) -> Vec<Iface> {
        let all = match if_addrs::get_if_addrs() {
            Ok(all) => all,
            Err(error) => {
                tracing::debug!(kind = ?error.kind(), "discovery: cannot list the interfaces");
                return Vec::new();
            }
        };
        all.iter()
            .filter_map(|iface| to_iface(iface, link_type))
            .collect()
    }

    fn resolve<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Vec<IpAddr>> {
        Box::pin(async move {
            match tokio::net::lookup_host((name, SSH_PORT)).await {
                Ok(addrs) => addrs.map(|addr| addr.ip()).collect(),
                Err(_) => Vec::new(),
            }
        })
    }

    fn banner<'a>(&'a self, addr: IpAddr, timeout: Duration) -> BoxFuture<'a, Option<String>> {
        Box::pin(read_banner(SocketAddr::new(addr, SSH_PORT), timeout))
    }
}

/// The link type of interface `name` from `/sys/class/net/<name>/type`; `None` when unreadable.
fn link_type(name: &str) -> Option<u32> {
    std::fs::read_to_string(format!("/sys/class/net/{name}/type"))
        .ok()
        .and_then(|text| text.trim().parse::<u32>().ok())
}

/// One interface address as a scan sees it, or `None` when it is not the IPv4 address of a
/// running interface. `link_type` is asked only for those.
fn to_iface(
    iface: &if_addrs::Interface,
    link_type: impl FnOnce(&str) -> Option<u32>,
) -> Option<Iface> {
    // An interface that is not running (IFF_RUNNING) has no link, and the kernel may route its
    // subnet through another interface (the default route): never offer it for a sweep.
    if !iface.is_oper_up() {
        return None;
    }
    let if_addrs::IfAddr::V4(v4) = &iface.addr else {
        return None;
    };
    Some(Iface {
        name: iface.name.clone(),
        addr: v4.ip,
        // leading_ones of a u32 is at most 32.
        prefix: u32::from(v4.netmask).leading_ones() as u8,
        loopback: iface.is_loopback(),
        // A point-to-point link (IFF_POINTOPOINT) is a tunnel whatever its link type.
        tunnel: iface.is_p2p() || is_tunnel(link_type(&iface.name), &iface.name),
    })
}

/// True for interfaces a scan must not use: anything that is not Ethernet-type (WireGuard, tun,
/// PPP and other tunnels report other link types), layer-2 VPN devices, and interfaces whose
/// link type cannot be read (fail closed).
fn is_tunnel(link_type: Option<u32>, name: &str) -> bool {
    link_type != Some(ARPHRD_ETHER) || name.starts_with("tap") || name.starts_with("zt")
}

/// Connects and returns the first line the server sends, each step bounded by `timeout`.
pub(crate) async fn read_banner(addr: SocketAddr, timeout: Duration) -> Option<String> {
    let mut stream = tokio::time::timeout(timeout, TcpStream::connect(addr))
        .await
        .ok()?
        .ok()?;
    let line = tokio::time::timeout(timeout, async {
        let mut buf = [0u8; MAX_BANNER];
        let mut len = 0usize;
        loop {
            let read = stream.read(buf.get_mut(len..)?).await.ok()?;
            if read == 0 {
                return None;
            }
            len += read;
            let filled = buf.get(..len)?;
            if let Some(end) = filled.iter().position(|byte| *byte == b'\n') {
                return filled.get(..end).map(<[u8]>::to_vec);
            }
            if len == MAX_BANNER {
                return None;
            }
        }
    })
    .await
    .ok()??;
    clean_banner(&line)
}

/// A banner line as text: optional trailing CR removed, printable ASCII only, not empty.
fn clean_banner(line: &[u8]) -> Option<String> {
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    if line.is_empty()
        || !line
            .iter()
            .all(|byte| byte.is_ascii_graphic() || *byte == b' ')
    {
        return None;
    }
    String::from_utf8(line.to_vec()).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncWriteExt;
    use tokio::net::TcpListener;

    const SHORT: Duration = Duration::from_millis(300);

    /// A loopback server for one client. It sends `bytes`, closes its sending side at once when
    /// `hold` is zero (otherwise keeps it open), then reads until the client leaves (waiting at
    /// most `hold`, or 5 s when `hold` is zero). The handle gives the number of bytes the client
    /// sent, or `usize::MAX` if it was still connected when the wait ended.
    async fn serve(bytes: Vec<u8>, hold: Duration) -> (SocketAddr, tokio::task::JoinHandle<usize>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let Ok((mut socket, _)) = listener.accept().await else {
                return usize::MAX;
            };
            let _ = socket.write_all(&bytes).await;
            if hold.is_zero() {
                let _ = socket.shutdown().await;
            }
            let wait = if hold.is_zero() {
                Duration::from_secs(5)
            } else {
                hold
            };
            tokio::time::timeout(wait, async {
                let mut received = 0usize;
                let mut buf = [0u8; 1024];
                // EOF, or a reset from a client that closed with unread bytes, ends it.
                while let Ok(read) = socket.read(&mut buf).await {
                    if read == 0 {
                        break;
                    }
                    received += read;
                }
                received
            })
            .await
            .unwrap_or(usize::MAX)
        });
        (addr, server)
    }

    /// The tablet-safety property of a probe: it never sends the server a single byte.
    async fn sent_nothing(server: tokio::task::JoinHandle<usize>) {
        assert_eq!(
            server.await.unwrap(),
            0,
            "the client sent bytes or stayed connected"
        );
    }

    #[test]
    fn only_ethernet_type_interfaces_are_scanned() {
        assert!(!is_tunnel(Some(1), "wlan0"));
        assert!(!is_tunnel(Some(1), "enp1s0"));
        assert!(
            is_tunnel(Some(65534), "wg0"),
            "WireGuard and tun report ARPHRD_NONE"
        );
        assert!(
            is_tunnel(Some(65534), "corp-vpn0"),
            "the type decides, not the name"
        );
        assert!(is_tunnel(Some(512), "ppp0"));
        assert!(is_tunnel(Some(1), "tap0"), "layer-2 VPN device");
        assert!(is_tunnel(Some(1), "zt5u4abcde"), "ZeroTier");
        assert!(is_tunnel(None, "eth0"), "unknown link type fails closed");
    }

    #[test]
    fn banner_text_is_cleaned_and_checked() {
        assert_eq!(
            clean_banner(b"SSH-2.0-dropbear_2099.1\r").as_deref(),
            Some("SSH-2.0-dropbear_2099.1")
        );
        assert_eq!(clean_banner(b"SSH-2.0-x y").as_deref(), Some("SSH-2.0-x y"));
        assert_eq!(clean_banner(b""), None);
        assert_eq!(clean_banner(b"\r"), None);
        assert_eq!(clean_banner(b"SSH-2.0-\x1b[31m"), None, "control bytes");
        assert_eq!(clean_banner(&[b'S', 0xC3, 0xA9]), None, "non-ASCII");
    }

    #[tokio::test]
    async fn reads_the_first_line() {
        let (addr, server) = serve(
            b"SSH-2.0-dropbear_2099.1\r\nmore".to_vec(),
            Duration::from_secs(1),
        )
        .await;
        assert_eq!(
            read_banner(addr, SHORT).await.as_deref(),
            Some("SSH-2.0-dropbear_2099.1")
        );
        sent_nothing(server).await;
    }

    #[tokio::test]
    async fn a_255_byte_line_with_its_line_end_is_read() {
        // RFC 4253 §4.2: at most 255 bytes including CR LF. Here the LF is the 255th byte.
        let text = format!("SSH-2.0-dropbear_{}", "x".repeat(253 - 17));
        assert_eq!(format!("{text}\r\n").len(), 255);
        let (addr, server) =
            serve(format!("{text}\r\n").into_bytes(), Duration::from_secs(1)).await;
        assert_eq!(read_banner(addr, SHORT).await, Some(text));
        sent_nothing(server).await;
    }

    #[tokio::test]
    async fn a_256_byte_line_is_refused() {
        let text = format!("SSH-2.0-dropbear_{}", "x".repeat(254 - 17));
        assert_eq!(format!("{text}\r\n").len(), 256);
        let (addr, server) =
            serve(format!("{text}\r\n").into_bytes(), Duration::from_secs(1)).await;
        assert_eq!(read_banner(addr, SHORT).await, None);
        sent_nothing(server).await;
    }

    #[tokio::test]
    async fn a_line_longer_than_255_bytes_is_refused() {
        let (addr, server) = serve(vec![b'A'; 400], Duration::from_secs(1)).await;
        assert_eq!(read_banner(addr, SHORT).await, None);
        sent_nothing(server).await;
    }

    #[tokio::test]
    async fn a_silent_server_times_out() {
        let (addr, server) = serve(Vec::new(), Duration::from_secs(20)).await;
        let started = tokio::time::Instant::now();
        assert_eq!(read_banner(addr, SHORT).await, None);
        assert!(started.elapsed() < Duration::from_secs(5));
        sent_nothing(server).await;
    }

    #[tokio::test]
    async fn a_server_that_closes_without_a_line_gives_none() {
        let (addr, server) = serve(b"SSH-2.0-cut".to_vec(), Duration::ZERO).await;
        assert_eq!(read_banner(addr, SHORT).await, None);
        sent_nothing(server).await;
    }

    #[tokio::test]
    async fn a_closed_port_gives_none() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        drop(listener);
        assert_eq!(read_banner(addr, SHORT).await, None);
    }

    /// An interface address as `if_addrs` reports it (RFC 5737 and loopback addresses only).
    fn reported(
        name: &str,
        addr: [u8; 4],
        prefix: u8,
        running: bool,
        p2p: bool,
    ) -> if_addrs::Interface {
        let netmask =
            std::net::Ipv4Addr::from(u32::MAX.checked_shl(32 - u32::from(prefix)).unwrap_or(0));
        if_addrs::Interface {
            name: name.to_owned(),
            addr: if_addrs::IfAddr::V4(if_addrs::Ifv4Addr {
                ip: std::net::Ipv4Addr::from(addr),
                netmask,
                prefixlen: prefix,
                broadcast: None,
            }),
            index: Some(2),
            oper_status: if running {
                if_addrs::IfOperStatus::Up
            } else {
                if_addrs::IfOperStatus::Down
            },
            is_p2p: p2p,
        }
    }

    #[test]
    fn a_running_ethernet_address_is_offered_with_its_prefix() {
        let iface = to_iface(&reported("wlan0", [192, 0, 2, 7], 24, true, false), |_| {
            Some(1)
        });
        assert_eq!(
            iface,
            Some(Iface {
                name: "wlan0".to_owned(),
                addr: std::net::Ipv4Addr::new(192, 0, 2, 7),
                prefix: 24,
                loopback: false,
                tunnel: false,
            })
        );
    }

    #[test]
    fn loopback_and_non_ethernet_links_are_marked() {
        let lo = to_iface(&reported("lo", [127, 0, 0, 1], 8, true, false), |_| {
            Some(772)
        })
        .unwrap();
        assert!(lo.loopback);
        let wg = to_iface(&reported("wg0", [198, 51, 100, 2], 24, true, false), |_| {
            Some(65534)
        })
        .unwrap();
        assert!(wg.tunnel);
    }

    #[test]
    fn a_point_to_point_link_is_a_tunnel_whatever_its_link_type() {
        let ptp = to_iface(&reported("eth1", [198, 51, 100, 2], 24, true, true), |_| {
            Some(1)
        })
        .unwrap();
        assert!(ptp.tunnel);
    }

    #[test]
    fn an_interface_that_is_not_running_is_never_offered() {
        // Its subnet may be routed through another interface (the default route).
        assert_eq!(
            to_iface(&reported("eth0", [192, 0, 2, 7], 24, false, false), |_| {
                Some(1)
            }),
            None
        );
    }

    #[test]
    fn ipv6_addresses_are_not_offered_and_their_link_type_is_not_read() {
        let v6 = if_addrs::Interface {
            addr: if_addrs::IfAddr::V6(if_addrs::Ifv6Addr {
                ip: "2001:db8::7".parse().unwrap(),
                netmask: "ffff:ffff:ffff:ffff::".parse().unwrap(),
                prefixlen: 64,
                broadcast: None,
            }),
            ..reported("eth0", [192, 0, 2, 7], 24, true, false)
        };
        assert_eq!(
            to_iface(&v6, |_| panic!("link type read for an IPv6 address")),
            None
        );
    }

    #[test]
    fn the_real_interface_list_never_offers_loopback_for_scanning() {
        // Reads this machine's interface table only (a local kernel query); connects to nothing.
        for iface in RealNetwork.interfaces() {
            if iface.addr.is_loopback() {
                assert!(iface.loopback);
            }
        }
    }
}
