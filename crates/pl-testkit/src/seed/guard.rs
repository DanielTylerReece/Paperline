// SPDX-License-Identifier: AGPL-3.0-or-later
//! The refusal rule (index Global Constraints, "Test writers live only in pl-testkit"): a seeding
//! request may go only to a loopback IP literal whose port belongs to a container this process
//! started. Host names (even `localhost`), other addresses, other schemes, userinfo, queries and
//! fragments are refused before any connection is opened.

use std::collections::HashSet;

use url::{Host, Url};

use crate::cloud::TestkitError;

/// `Ok(())` only for `http://<loopback IP>:<port>/…` with `port` in `started`.
pub(crate) fn check_target(url: &Url, started: &HashSet<u16>) -> Result<(), TestkitError> {
    check_loopback(url)?;
    match url.port() {
        Some(port) if started.contains(&port) => Ok(()),
        _ => Err(TestkitError::Refused(
            "seeding only to a container this process started",
        )),
    }
}

/// The address half of the rule, also used for `FaultProxy`'s upstream: plain `http` to a loopback
/// IP literal, with no userinfo, query or fragment (any port).
pub(crate) fn check_loopback(url: &Url) -> Result<(), TestkitError> {
    if url.scheme() != "http" {
        return Err(TestkitError::Refused(
            "seeding only over plain http to a local test container",
        ));
    }
    if !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(TestkitError::Refused(
            "seeding URLs carry no userinfo, query or fragment",
        ));
    }
    let loopback = match url.host() {
        Some(Host::Ipv4(addr)) => addr.is_loopback(),
        Some(Host::Ipv6(addr)) => addr.is_loopback(),
        _ => false,
    };
    if !loopback {
        return Err(TestkitError::Refused(
            "seeding only to a loopback IP literal",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    fn ours() -> HashSet<u16> {
        [41_000u16].into_iter().collect()
    }

    #[test]
    fn accepts_loopback_ip_literals_on_a_started_port() {
        check_target(&url("http://127.0.0.1:41000/sync/v3/files/ab"), &ours()).unwrap();
        check_target(&url("http://[::1]:41000/sync/v3/root"), &ours()).unwrap();
    }

    #[test]
    fn refuses_a_port_this_process_did_not_start() {
        assert!(matches!(
            check_target(&url("http://127.0.0.1:41001/"), &ours()),
            Err(TestkitError::Refused(_))
        ));
        assert!(matches!(
            check_target(&url("http://127.0.0.1/"), &ours()),
            Err(TestkitError::Refused(_))
        ));
    }

    #[test]
    fn refuses_host_names_even_localhost() {
        for u in [
            "http://localhost:41000/",
            "http://rm.example.com:41000/",
            "http://127.0.0.1.nip.io:41000/",
        ] {
            assert!(
                matches!(
                    check_target(&url(u), &ours()),
                    Err(TestkitError::Refused(_))
                ),
                "{u}"
            );
        }
    }

    #[test]
    fn refuses_addresses_that_are_not_loopback() {
        for u in [
            "http://192.0.2.5:41000/",
            "http://198.51.100.2:41000/",
            "http://0.0.0.0:41000/",
            "http://[2001:db8::1]:41000/",
        ] {
            assert!(
                matches!(
                    check_target(&url(u), &ours()),
                    Err(TestkitError::Refused(_))
                ),
                "{u}"
            );
        }
    }

    #[test]
    fn refuses_other_schemes() {
        for u in [
            "https://127.0.0.1:41000/",
            "ws://127.0.0.1:41000/",
            "file:///tmp/x",
        ] {
            assert!(
                matches!(
                    check_target(&url(u), &ours()),
                    Err(TestkitError::Refused(_))
                ),
                "{u}"
            );
        }
    }

    #[test]
    fn refuses_userinfo_queries_and_fragments() {
        for u in [
            "http://u:p@127.0.0.1:41000/",
            "http://127.0.0.1:41000/?x=1",
            "http://127.0.0.1:41000/#f",
        ] {
            assert!(
                matches!(
                    check_target(&url(u), &ours()),
                    Err(TestkitError::Refused(_))
                ),
                "{u}"
            );
        }
    }
}
