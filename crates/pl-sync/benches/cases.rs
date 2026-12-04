// SPDX-License-Identifier: AGPL-3.0-or-later
// Benchmark cases for every pub fn in pl-sync; included by divan.rs and gungraun.rs.
// Each task adds cases only between its own two marker lines.
macro_rules! cases {
    ($harness:ident) => {
        pl_bench::benches! { $harness;
            // --- b2: http, server, transport ---
            // Network cases talk to a wiremock server started in `setup` on 127.0.0.1 (its own
            // thread, so only the client side is counted) through `Http::new_without_proxy`, so a
            // developer's proxy variables change nothing; every case borrows its input and returns
            // the function's result, so the runtime, the server and the reply are dropped outside
            // the measurement.
            http_new => pl_sync::http::Http::new {
                setup: pl_sync::http::HttpConfig { user_agent: "Paperline/0.0.0 (Linux)".to_owned(), extra_ca_pem: None, timeout: std::time::Duration::from_secs(5) },
                run: |cfg: &pl_sync::http::HttpConfig| pl_sync::http::Http::new(cfg),
            }
            http_new_without_proxy => pl_sync::http::Http::new_without_proxy {
                setup: pl_sync::http::HttpConfig { user_agent: "Paperline/0.0.0 (Linux)".to_owned(), extra_ca_pem: None, timeout: std::time::Duration::from_secs(5) },
                run: |cfg: &pl_sync::http::HttpConfig| pl_sync::http::Http::new_without_proxy(cfg),
            }
            http_get => pl_sync::http::Http::get {
                setup: {
                    let rt = pl_bench::rt();
                    let server = pl_bench::block_on(&rt, wiremock::MockServer::start());
                    pl_bench::block_on(&rt, wiremock::Mock::given(wiremock::matchers::path("/sync/v4/root"))
                        .respond_with(wiremock::ResponseTemplate::new(200).set_body_string(r#"{"generation":0,"schemaVersion":3}"#))
                        .mount(&server));
                    let http = pl_sync::http::Http::new_without_proxy(&pl_sync::http::HttpConfig { user_agent: "Paperline/0.0.0 (Linux)".to_owned(), extra_ca_pem: None, timeout: std::time::Duration::from_secs(5) }).expect("HTTP client");
                    let url = url::Url::parse(&server.uri()).expect("wiremock URL").join("sync/v4/root").expect("root URL");
                    (rt, server, http, url)
                },
                run: |input: &(tokio::runtime::Runtime, wiremock::MockServer, pl_sync::http::Http, url::Url)| {
                    pl_bench::block_on(&input.0, pl_sync::http::Http::get(&input.2, &input.3, None, &[], 65_536))
                },
            }
            http_get_stream => pl_sync::http::Http::get_stream {
                setup: {
                    let rt = pl_bench::rt();
                    let server = pl_bench::block_on(&rt, wiremock::MockServer::start());
                    pl_bench::block_on(&rt, wiremock::Mock::given(wiremock::matchers::path("/sync/v3/files/ab"))
                        .respond_with(wiremock::ResponseTemplate::new(200).set_body_bytes(vec![7u8; 65_536]))
                        .mount(&server));
                    let http = pl_sync::http::Http::new_without_proxy(&pl_sync::http::HttpConfig { user_agent: "Paperline/0.0.0 (Linux)".to_owned(), extra_ca_pem: None, timeout: std::time::Duration::from_secs(5) }).expect("HTTP client");
                    let url = url::Url::parse(&server.uri()).expect("wiremock URL").join("sync/v3/files/ab").expect("blob URL");
                    (rt, server, http, url, pl_secrets::secret::Secret::new(b"bench".to_vec()))
                },
                run: |input: &(tokio::runtime::Runtime, wiremock::MockServer, pl_sync::http::Http, url::Url, pl_secrets::secret::Secret)| {
                    pl_bench::block_on(&input.0, pl_sync::http::Http::get_stream(&input.2, &input.3, &input.4, &[("rm-filename", "d.pdf")]))
                },
            }
            http_post_token => pl_sync::http::Http::post_token {
                setup: {
                    let rt = pl_bench::rt();
                    let server = pl_bench::block_on(&rt, wiremock::MockServer::start());
                    pl_bench::block_on(&rt, wiremock::Mock::given(wiremock::matchers::path("/token/json/2/user/new"))
                        .respond_with(wiremock::ResponseTemplate::new(200).set_body_string("a.b.c"))
                        .mount(&server));
                    let http = pl_sync::http::Http::new_without_proxy(&pl_sync::http::HttpConfig { user_agent: "Paperline/0.0.0 (Linux)".to_owned(), extra_ca_pem: None, timeout: std::time::Duration::from_secs(5) }).expect("HTTP client");
                    let configured = pl_sync::server::ServerKind::rmfakecloud(&server.uri()).expect("wiremock base URL");
                    (rt, server, http, configured, pl_secrets::secret::Secret::new(b"device".to_vec()))
                },
                run: |input: &(tokio::runtime::Runtime, wiremock::MockServer, pl_sync::http::Http, pl_sync::server::ServerKind, pl_secrets::secret::Secret)| {
                    pl_bench::block_on(&input.0, pl_sync::http::Http::post_token(&input.2, &input.3, pl_sync::http::TokenPath::User, Some(&input.4), None))
                },
            }
            http_log => pl_sync::http::Http::log {
                // Returns the borrow itself: the client is built once in a `static`.
                setup: { static H: std::sync::OnceLock<pl_sync::http::Http> = std::sync::OnceLock::new(); H.get_or_init(|| pl_sync::http::Http::new_without_proxy(&pl_sync::http::HttpConfig { user_agent: "Paperline/0.0.0 (Linux)".to_owned(), extra_ca_pem: None, timeout: std::time::Duration::from_secs(5) }).expect("HTTP client")) },
                run: |http: &'static pl_sync::http::Http| pl_sync::http::Http::log(http),
            }
            log_counts => pl_sync::http::TransportLog::counts {
                setup: { static H: std::sync::OnceLock<pl_sync::http::Http> = std::sync::OnceLock::new(); H.get_or_init(|| pl_sync::http::Http::new_without_proxy(&pl_sync::http::HttpConfig { user_agent: "Paperline/0.0.0 (Linux)".to_owned(), extra_ca_pem: None, timeout: std::time::Duration::from_secs(5) }).expect("HTTP client")).log() },
                run: |log: &'static pl_sync::http::TransportLog| pl_sync::http::TransportLog::counts(log),
            }
            log_entries => pl_sync::http::TransportLog::entries {
                // A log holding 64 entries: 64 GETs answered 404 by a wiremock server in `setup`.
                setup: {
                    static H: std::sync::OnceLock<pl_sync::http::Http> = std::sync::OnceLock::new();
                    H.get_or_init(|| {
                        let rt = pl_bench::rt();
                        let server = pl_bench::block_on(&rt, wiremock::MockServer::start());
                        let http = pl_sync::http::Http::new_without_proxy(&pl_sync::http::HttpConfig { user_agent: "Paperline/0.0.0 (Linux)".to_owned(), extra_ca_pem: None, timeout: std::time::Duration::from_secs(5) }).expect("HTTP client");
                        let base = url::Url::parse(&server.uri()).expect("wiremock URL");
                        for i in 0..64u32 {
                            let url = base.join(&format!("sync/v3/files/{i:064x}")).expect("blob URL");
                            pl_bench::block_on(&rt, http.get(&url, None, &[], 1024)).expect("a wiremock reply");
                        }
                        http
                    })
                    .log()
                },
                run: |log: &'static pl_sync::http::TransportLog| pl_sync::http::TransportLog::entries(log),
            }
            validate_ca_pem => pl_sync::http::validate_ca_pem {
                // The first system root that `validate_ca_pem` accepts, PEM-encoded: one real CA on any distribution
                // (`rustls_native_certs` finds the bundle, `SSL_CERT_FILE`/`SSL_CERT_DIR` included).
                setup: {
                    rustls_native_certs::load_native_certs()
                        .certs
                        .iter()
                        .map(|der| {
                            let body = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, der.as_ref());
                            let lines: Vec<&str> = body.as_bytes().chunks(64).map(|line| std::str::from_utf8(line).expect("base64 is ASCII")).collect();
                            format!("-----BEGIN CERTIFICATE-----\n{}\n-----END CERTIFICATE-----\n", lines.join("\n")).into_bytes()
                        })
                        .find(|pem| pl_sync::http::validate_ca_pem(pem).is_ok())
                        .expect("a usable system root certificate")
                },
                run: |pem: &Vec<u8>| pl_sync::http::validate_ca_pem(pem),
            }
            server_rmfakecloud => pl_sync::server::ServerKind::rmfakecloud {
                setup: "https://rm.example.invalid/sub",
                run: |raw: &'static str| pl_sync::server::ServerKind::rmfakecloud(raw),
            }
            server_origin => pl_sync::server::ServerKind::origin {
                setup: pl_sync::server::ServerKind::rmfakecloud("https://rm.example.invalid:8443/sub").expect("a valid base URL"),
                run: |server: &pl_sync::server::ServerKind| pl_sync::server::ServerKind::origin(server),
            }
            cpu_new => pl_sync::transport::CpuHandoff::new {
                // Consumes the pool handle and returns it inside the hand-off.
                setup: std::sync::Arc::new(rayon::ThreadPoolBuilder::new().num_threads(1).build().expect("rayon pool")),
                run: |pool: std::sync::Arc<rayon::ThreadPool>| pl_sync::transport::CpuHandoff::new(pool, 16),
            }
            cpu_inline => pl_sync::transport::CpuHandoff::inline {
                setup: (),
                run: |unit: ()| { let () = unit; pl_sync::transport::CpuHandoff::inline() },
            }
            // --- end b2 ---
            // --- b3: auth ---
            // --- end b3 ---
            // --- b4: mirror ---
            // --- end b4 ---
            // --- b5: notify ---
            // --- end b5 ---
            // --- b6: engine ---
            // --- end b6 ---
            // --- b7: protocol suite ---
            // --- end b7 ---
            // --- b8: server info ---
            // --- end b8 ---
        }
    };
}
