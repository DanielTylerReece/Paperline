// SPDX-License-Identifier: AGPL-3.0-or-later
//! Parsing of rmfakecloud's own request log (`FakeCloud::server_log`) for the end-to-end read-only proof (F4):
//! gin's `[GIN] <date> - <time> | <status> | <latency> | <client> | <METHOD> "<path>"` lines and logrus's
//! `[auth-middleware] UserId: <uid> deviceId: <id> newSync: <bool>` lines (rmfakecloud v0.0.32, `internal/app`).
//! In v0.0.32 gin writes through logrus, so a request line arrives as the `msg="…"` field of a logrus entry with its
//! inner quotes escaped; the field is unwrapped first, and a bare gin line is parsed as it is.

/// One line of interest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerLogLine {
    /// A gin request line.
    Request {
        /// The HTTP method, as logged (upper case).
        method: String,
        /// The path with its query, without the quotes.
        path: String,
        /// The response status.
        status: u16,
    },
    /// An auth-middleware line: a request that carried a user token.
    Auth {
        /// The token's device id (empty when the line names none).
        device_id: String,
    },
}

/// The only paths Paperline may POST to (index "Read-only server").
pub const TOKEN_PATHS: [&str; 2] = ["/token/json/2/device/new", "/token/json/2/user/new"];

/// Every request and auth line in `text`, in order; anything else is skipped.
pub fn parse_server_log(text: &str) -> Vec<ServerLogLine> {
    text.lines()
        .filter_map(|line| {
            let unwrapped = logrus_msg(line);
            let body = unwrapped.as_deref().unwrap_or(line);
            request(body).or_else(|| auth(body))
        })
        .collect()
}

/// The prefix of a gin request line.
const GIN: &str = "[GIN] ";

/// The value of a logrus `msg="…"` field up to its closing unescaped quote, with `\"` and `\\` unescaped; `None`
/// when the line has no such field or the field is not closed.
fn logrus_msg(line: &str) -> Option<String> {
    let start = line.find("msg=\"")? + "msg=\"".len();
    let mut out = String::new();
    let mut chars = line.get(start..)?.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next()? {
                '"' => out.push('"'),
                '\\' => out.push('\\'),
                other => {
                    out.push('\\');
                    out.push(other);
                }
            },
            '"' => return Some(out),
            other => out.push(other),
        }
    }
    None
}

/// A gin request line: `[GIN] <date> - <time> | <status> | <latency> | <client> | <METHOD> "<path>"`. The line is
/// cut at its first four `|` only, so a `|` inside the path stays part of the path.
fn request(line: &str) -> Option<ServerLogLine> {
    let rest = line.strip_prefix(GIN)?;
    let fields: Vec<&str> = rest.splitn(5, '|').map(str::trim).collect();
    let [_, status, _, _, last] = fields.as_slice() else {
        return None;
    };
    let status = status.parse().ok()?;
    let (method, path) = last.split_once(char::is_whitespace)?;
    let path = path.trim().trim_matches('"');
    if method.is_empty()
        || !method.bytes().all(|b| b.is_ascii_uppercase())
        || !path.starts_with('/')
    {
        return None;
    }
    Some(ServerLogLine::Request {
        method: method.to_owned(),
        path: path.to_owned(),
        status,
    })
}

/// An auth-middleware line: `[auth-middleware] UserId: <uid> deviceId: <id> newSync: <bool>`. An empty id is kept
/// as the empty string, never read as the next word.
fn auth(line: &str) -> Option<ServerLogLine> {
    let at = line.find("[auth-middleware]")?;
    let after = line.get(at..)?.split_once("deviceId:")?.1;
    let id = after
        .split_once(" newSync:")
        .map_or(after, |(id, _)| id)
        .split_whitespace()
        .next()
        .unwrap_or("");
    Some(ServerLogLine::Auth {
        device_id: id.trim_matches('"').to_owned(),
    })
}

/// What in `lines` contradicts "read-only, and only `device_id` talked": a method other than GET or POST, a POST
/// outside the token paths, or an authenticated request from another device (or from none). Lines without a single
/// request are `no request line parsed`: an empty log, or one whose request lines all came in a shape the parser
/// does not know (a changed log format), proves nothing and never reads as clean. A violation names a method, a path
/// or a device id, never a token.
pub fn read_only_violations(lines: &[ServerLogLine], device_id: &str) -> Vec<String> {
    let mut out = Vec::new();
    if !lines
        .iter()
        .any(|line| matches!(line, ServerLogLine::Request { .. }))
    {
        out.push("no request line parsed".to_owned());
    }
    for line in lines {
        match line {
            ServerLogLine::Request { method, path, .. } if method != "GET" && method != "POST" => {
                out.push(format!("method {method} {path}"))
            }
            ServerLogLine::Request { method, path, .. }
                if method == "POST"
                    && !TOKEN_PATHS.contains(&path.split('?').next().unwrap_or(path)) =>
            {
                out.push(format!("POST to a non-token path {path}"));
            }
            ServerLogLine::Auth { device_id: d } if d.is_empty() => {
                out.push("request without a device id".to_owned())
            }
            ServerLogLine::Auth { device_id: d } if d != device_id => {
                out.push(format!("request from another device {d}"))
            }
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEVICE: &str = "22222222-0000-4000-8000-000000000001";
    // rmfakecloud v0.0.32: gin writes through logrus, so a request line is the msg of a logrus entry with its inner
    // quotes escaped (`\"`). The last request is a bare gin line: both forms are parsed.
    const LOG: &str = concat!(
        "time=\"2026-11-29T10:15:01Z\" level=info msg=\"Data: /data\"\n",
        "time=\"2026-11-29T10:15:02Z\" level=info msg=\"[GIN] 2026/11/29 - 10:15:02 | 200 |    1.234567ms |      192.0.2.10 | POST     \\\"/token/json/2/device/new\\\"\"\n",
        "time=\"2026-11-29T10:15:02Z\" level=info msg=\"[GIN] 2026/11/29 - 10:15:02 | 200 |     812.5µs |      192.0.2.10 | POST     \\\"/token/json/2/user/new\\\"\"\n",
        "time=\"2026-11-29T10:15:03Z\" level=info msg=\"[auth-middleware] UserId: plreference deviceId: 22222222-0000-4000-8000-000000000001 newSync: true\"\n",
        "time=\"2026-11-29T10:15:03Z\" level=info msg=\"[GIN] 2026/11/29 - 10:15:03 | 200 |      2.1ms |      192.0.2.10 | GET      \\\"/sync/v3/root\\\"\"\n",
        "[GIN] 2026/11/29 - 10:15:03 | 404 |      0.3ms |      192.0.2.10 | GET      \"/sync/v3/files/ab?x=1\"\n",
    );

    #[test]
    fn requests_and_auth_lines_are_parsed() {
        let lines = parse_server_log(LOG);
        assert_eq!(lines.len(), 5);
        assert_eq!(
            lines[0],
            ServerLogLine::Request {
                method: "POST".into(),
                path: "/token/json/2/device/new".into(),
                status: 200
            }
        );
        assert_eq!(
            lines[2],
            ServerLogLine::Auth {
                device_id: DEVICE.into()
            }
        );
        assert_eq!(
            lines[4],
            ServerLogLine::Request {
                method: "GET".into(),
                path: "/sync/v3/files/ab?x=1".into(),
                status: 404
            }
        );
    }

    #[test]
    fn a_clean_read_only_run_has_no_violation() {
        assert!(read_only_violations(&parse_server_log(LOG), DEVICE).is_empty());
    }

    #[test]
    fn writes_foreign_posts_and_foreign_devices_are_violations() {
        let bad = format!(
            "{LOG}time=\"x\" level=info msg=\"[GIN] 2026/11/29 - 10:15:04 | 200 | 1ms | 192.0.2.10 | PUT      \\\"/sync/v3/root\\\"\"\n\
             [GIN] 2026/11/29 - 10:15:04 | 200 | 1ms | 192.0.2.10 | POST     \"/sync/v3/check-files\"\n\
             time=\"x\" level=info msg=\"[GIN] 2026/11/29 - 10:15:04 | 200 | 1ms | 192.0.2.10 | DELETE   \\\"/sync/v3/files/ab\\\"\"\n\
             time=\"x\" level=info msg=\"[auth-middleware] UserId: u deviceId: 33333333-0000-4000-8000-000000000001 newSync: true\"\n"
        );
        let v = read_only_violations(&parse_server_log(&bad), DEVICE);
        assert_eq!(v.len(), 4, "{v:?}");
        assert!(v.iter().any(|s| s == "method PUT /sync/v3/root"));
        assert!(
            v.iter()
                .any(|s| s == "POST to a non-token path /sync/v3/check-files")
        );
        assert!(v.iter().any(|s| s == "method DELETE /sync/v3/files/ab"));
        assert!(
            v.iter()
                .any(|s| s == "request from another device 33333333-0000-4000-8000-000000000001")
        );
    }

    #[test]
    fn a_bar_inside_a_path_keeps_the_request() {
        let log = "time=\"x\" level=info msg=\"[GIN] 2026/11/29 - 10:15:04 | 200 | 1ms | 192.0.2.10 | PUT      \\\"/sync/v3/files/a|b\\\"\"\n";
        let lines = parse_server_log(log);
        assert_eq!(
            lines,
            [ServerLogLine::Request {
                method: "PUT".into(),
                path: "/sync/v3/files/a|b".into(),
                status: 200
            }]
        );
        assert_eq!(
            read_only_violations(&lines, DEVICE),
            ["method PUT /sync/v3/files/a|b"]
        );
    }

    #[test]
    fn an_auth_line_without_a_device_id_is_a_violation() {
        let lines = parse_server_log(concat!(
            "time=\"x\" level=info msg=\"[auth-middleware] UserId: u deviceId:  newSync: false\"\n",
            "[GIN] 2026/11/29 - 10:15:03 | 200 |      2.1ms |      192.0.2.10 | GET      \"/sync/v3/root\"\n",
        ));
        assert_eq!(
            lines[0],
            ServerLogLine::Auth {
                device_id: String::new()
            }
        );
        assert_eq!(
            read_only_violations(&lines, DEVICE),
            ["request without a device id"]
        );
    }

    #[test]
    fn a_log_without_a_request_line_is_a_violation() {
        // Empty, unrelated, auth lines only, or request lines in a shape the parser does not know (a changed format):
        // such a log proves nothing, so it must not read as a clean read-only run.
        for log in [
            "",
            "hello\n",
            "time=\"x\" level=info msg=\"[auth-middleware] UserId: u deviceId: 22222222-0000-4000-8000-000000000001 newSync: true\"\n",
            "time=\"x\" level=info msg=\"[GIN] 2026-11-29T10:15:04Z status=200 PUT /sync/v3/root\"\n",
        ] {
            assert_eq!(
                read_only_violations(&parse_server_log(log), DEVICE),
                ["no request line parsed"],
                "{log:?}"
            );
        }
    }

    #[test]
    fn unrelated_and_malformed_lines_are_ignored() {
        assert!(parse_server_log("[GIN] nonsense\nhello\n[GIN] a | b | c\ntime=\"x\" level=info msg=\"[GIN] a | b | c\"\ntime=\"x\" msg=\"[GIN] 2026/11/29 - 10:15:04 | 200 | 1ms | 192.0.2.10 | PUT\n").is_empty());
    }
}
