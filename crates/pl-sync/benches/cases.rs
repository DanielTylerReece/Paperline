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
            // As in b2, network cases talk to a wiremock server started in `setup` on 127.0.0.1 through
            // `Http::new_without_proxy`. User tokens are JWTs built at run time (a literal would trip the
            // secret scanner) that expire in 2100, so a paired `Auth` answers from its cache: each case takes
            // one fixed path whatever the time. Every case borrows what it only reads and returns the
            // function's result.
            auth_new => pl_sync::auth::Auth::new {
                // Consumes its inputs and returns them inside the `Auth`.
                setup: (
                    std::sync::Arc::new(pl_sync::http::Http::new_without_proxy(&pl_sync::http::HttpConfig { user_agent: "Paperline/0.0.0 (Linux)".to_owned(), extra_ca_pem: None, timeout: std::time::Duration::from_secs(5) }).expect("HTTP client")),
                    pl_sync::server::ServerKind::rmfakecloud("https://rm.example.invalid/").expect("a valid base URL"),
                    std::sync::Arc::new(pl_secrets::memory::MemoryStore::new()),
                    "bench".to_owned(),
                ),
                run: |input: (std::sync::Arc<pl_sync::http::Http>, pl_sync::server::ServerKind, std::sync::Arc<pl_secrets::memory::MemoryStore>, String)| {
                    pl_sync::auth::Auth::new(input.0, input.1, input.2, input.3, uuid::Uuid::nil())
                },
            }
            auth_probe => pl_sync::auth::Auth::probe {
                setup: {
                    let rt = pl_bench::rt();
                    let server = pl_bench::block_on(&rt, wiremock::MockServer::start());
                    pl_bench::block_on(&rt, wiremock::Mock::given(wiremock::matchers::path("/health"))
                        .respond_with(wiremock::ResponseTemplate::new(200).set_body_string("Working, 0 clients"))
                        .mount(&server));
                    let http = pl_sync::http::Http::new_without_proxy(&pl_sync::http::HttpConfig { user_agent: "Paperline/0.0.0 (Linux)".to_owned(), extra_ca_pem: None, timeout: std::time::Duration::from_secs(5) }).expect("HTTP client");
                    let configured = pl_sync::server::ServerKind::rmfakecloud(&server.uri()).expect("wiremock base URL");
                    (rt, server, http, configured)
                },
                run: |input: &(tokio::runtime::Runtime, wiremock::MockServer, pl_sync::http::Http, pl_sync::server::ServerKind)| {
                    pl_bench::block_on(&input.0, pl_sync::auth::Auth::probe(&input.2, &input.3))
                },
            }
            auth_pair => pl_sync::auth::Auth::pair {
                // Both token POSTs, the keyring write and the token's claims.
                setup: {
                    let rt = pl_bench::rt();
                    let server = pl_bench::block_on(&rt, wiremock::MockServer::start());
                    let enc = |v: serde_json::Value| base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, serde_json::to_vec(&v).expect("JSON"));
                    let user = format!("{}.{}.c2ln", enc(serde_json::json!({"alg": "HS256"})), enc(serde_json::json!({"sub": "plbench", "scopes": "sync:tortoise", "iat": 0, "exp": 4_102_444_800i64})));
                    pl_bench::block_on(&rt, wiremock::Mock::given(wiremock::matchers::path("/token/json/2/device/new")).respond_with(wiremock::ResponseTemplate::new(200).set_body_string("device.tok.en")).mount(&server));
                    pl_bench::block_on(&rt, wiremock::Mock::given(wiremock::matchers::path("/token/json/2/user/new")).respond_with(wiremock::ResponseTemplate::new(200).set_body_string(user)).mount(&server));
                    let http = std::sync::Arc::new(pl_sync::http::Http::new_without_proxy(&pl_sync::http::HttpConfig { user_agent: "Paperline/0.0.0 (Linux)".to_owned(), extra_ca_pem: None, timeout: std::time::Duration::from_secs(5) }).expect("HTTP client"));
                    let auth = pl_sync::auth::Auth::new(http, pl_sync::server::ServerKind::rmfakecloud(&server.uri()).expect("wiremock base URL"), std::sync::Arc::new(pl_secrets::memory::MemoryStore::new()), "bench".to_owned(), uuid::Uuid::nil());
                    (rt, server, auth)
                },
                run: |input: &(tokio::runtime::Runtime, wiremock::MockServer, pl_sync::auth::Auth)| {
                    pl_bench::block_on(&input.0, pl_sync::auth::Auth::pair(&input.2, "abcdefgh"))
                },
            }
            auth_user_token => pl_sync::auth::Auth::user_token {
                // The hot path: a paired `Auth` answering from its cache.
                setup: {
                    let rt = pl_bench::rt();
                    let server = pl_bench::block_on(&rt, wiremock::MockServer::start());
                    let enc = |v: serde_json::Value| base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, serde_json::to_vec(&v).expect("JSON"));
                    let user = format!("{}.{}.c2ln", enc(serde_json::json!({"alg": "HS256"})), enc(serde_json::json!({"sub": "plbench", "scopes": "sync:tortoise", "iat": 0, "exp": 4_102_444_800i64})));
                    pl_bench::block_on(&rt, wiremock::Mock::given(wiremock::matchers::path("/token/json/2/device/new")).respond_with(wiremock::ResponseTemplate::new(200).set_body_string("device.tok.en")).mount(&server));
                    pl_bench::block_on(&rt, wiremock::Mock::given(wiremock::matchers::path("/token/json/2/user/new")).respond_with(wiremock::ResponseTemplate::new(200).set_body_string(user)).mount(&server));
                    let http = std::sync::Arc::new(pl_sync::http::Http::new_without_proxy(&pl_sync::http::HttpConfig { user_agent: "Paperline/0.0.0 (Linux)".to_owned(), extra_ca_pem: None, timeout: std::time::Duration::from_secs(5) }).expect("HTTP client"));
                    let auth = pl_sync::auth::Auth::new(http, pl_sync::server::ServerKind::rmfakecloud(&server.uri()).expect("wiremock base URL"), std::sync::Arc::new(pl_secrets::memory::MemoryStore::new()), "bench".to_owned(), uuid::Uuid::nil());
                    pl_bench::block_on(&rt, auth.pair("abcdefgh")).expect("pairing");
                    (rt, server, auth)
                },
                run: |input: &(tokio::runtime::Runtime, wiremock::MockServer, pl_sync::auth::Auth)| {
                    pl_bench::block_on(&input.0, pl_sync::auth::Auth::user_token(&input.2))
                },
            }
            auth_on_unauthorized => pl_sync::auth::Auth::on_unauthorized {
                // A fresh `Auth` whose device token is only in the keyring, so the call always refreshes (one
                // keyring read, one `user/new` POST). Pairing in `setup` would leave a token under a second
                // old, which the call reuses or not depending on how long `setup` took.
                setup: {
                    let rt = pl_bench::rt();
                    let server = pl_bench::block_on(&rt, wiremock::MockServer::start());
                    let enc = |v: serde_json::Value| base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, serde_json::to_vec(&v).expect("JSON"));
                    let user = format!("{}.{}.c2ln", enc(serde_json::json!({"alg": "HS256"})), enc(serde_json::json!({"sub": "plbench", "scopes": "sync:tortoise", "iat": 0, "exp": 4_102_444_800i64})));
                    pl_bench::block_on(&rt, wiremock::Mock::given(wiremock::matchers::path("/token/json/2/user/new")).respond_with(wiremock::ResponseTemplate::new(200).set_body_string(user)).mount(&server));
                    let store = std::sync::Arc::new(pl_secrets::memory::MemoryStore::new());
                    let key = pl_secrets::secret::SecretKey { kind: pl_secrets::secret::SecretKind::DeviceToken, scope: "bench".to_owned() };
                    pl_bench::block_on(&rt, pl_secrets::store::SecretStore::set(store.as_ref(), &key, pl_secrets::secret::Secret::new(b"device.tok.en".to_vec()))).expect("keyring");
                    let http = std::sync::Arc::new(pl_sync::http::Http::new_without_proxy(&pl_sync::http::HttpConfig { user_agent: "Paperline/0.0.0 (Linux)".to_owned(), extra_ca_pem: None, timeout: std::time::Duration::from_secs(5) }).expect("HTTP client"));
                    let auth = pl_sync::auth::Auth::new(http, pl_sync::server::ServerKind::rmfakecloud(&server.uri()).expect("wiremock base URL"), store, "bench".to_owned(), uuid::Uuid::nil());
                    (rt, server, auth)
                },
                run: |input: &(tokio::runtime::Runtime, wiremock::MockServer, pl_sync::auth::Auth)| {
                    pl_bench::block_on(&input.0, pl_sync::auth::Auth::on_unauthorized(&input.2))
                },
            }
            auth_account => pl_sync::auth::Auth::account {
                // A paired `Auth`: the account from its cache.
                setup: {
                    let rt = pl_bench::rt();
                    let server = pl_bench::block_on(&rt, wiremock::MockServer::start());
                    let enc = |v: serde_json::Value| base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, serde_json::to_vec(&v).expect("JSON"));
                    let user = format!("{}.{}.c2ln", enc(serde_json::json!({"alg": "HS256"})), enc(serde_json::json!({"sub": "plbench", "scopes": "sync:tortoise", "iat": 0, "exp": 4_102_444_800i64})));
                    pl_bench::block_on(&rt, wiremock::Mock::given(wiremock::matchers::path("/token/json/2/device/new")).respond_with(wiremock::ResponseTemplate::new(200).set_body_string("device.tok.en")).mount(&server));
                    pl_bench::block_on(&rt, wiremock::Mock::given(wiremock::matchers::path("/token/json/2/user/new")).respond_with(wiremock::ResponseTemplate::new(200).set_body_string(user)).mount(&server));
                    let http = std::sync::Arc::new(pl_sync::http::Http::new_without_proxy(&pl_sync::http::HttpConfig { user_agent: "Paperline/0.0.0 (Linux)".to_owned(), extra_ca_pem: None, timeout: std::time::Duration::from_secs(5) }).expect("HTTP client"));
                    let auth = pl_sync::auth::Auth::new(http, pl_sync::server::ServerKind::rmfakecloud(&server.uri()).expect("wiremock base URL"), std::sync::Arc::new(pl_secrets::memory::MemoryStore::new()), "bench".to_owned(), uuid::Uuid::nil());
                    pl_bench::block_on(&rt, auth.pair("abcdefgh")).expect("pairing");
                    (rt, server, auth)
                },
                run: |input: &(tokio::runtime::Runtime, wiremock::MockServer, pl_sync::auth::Auth)| {
                    pl_bench::block_on(&input.0, pl_sync::auth::Auth::account(&input.2))
                },
            }
            auth_unpair => pl_sync::auth::Auth::unpair {
                // A paired `Auth`: forgets both tokens and deletes the keyring item (no request).
                setup: {
                    let rt = pl_bench::rt();
                    let server = pl_bench::block_on(&rt, wiremock::MockServer::start());
                    let enc = |v: serde_json::Value| base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, serde_json::to_vec(&v).expect("JSON"));
                    let user = format!("{}.{}.c2ln", enc(serde_json::json!({"alg": "HS256"})), enc(serde_json::json!({"sub": "plbench", "scopes": "sync:tortoise", "iat": 0, "exp": 4_102_444_800i64})));
                    pl_bench::block_on(&rt, wiremock::Mock::given(wiremock::matchers::path("/token/json/2/device/new")).respond_with(wiremock::ResponseTemplate::new(200).set_body_string("device.tok.en")).mount(&server));
                    pl_bench::block_on(&rt, wiremock::Mock::given(wiremock::matchers::path("/token/json/2/user/new")).respond_with(wiremock::ResponseTemplate::new(200).set_body_string(user)).mount(&server));
                    let http = std::sync::Arc::new(pl_sync::http::Http::new_without_proxy(&pl_sync::http::HttpConfig { user_agent: "Paperline/0.0.0 (Linux)".to_owned(), extra_ca_pem: None, timeout: std::time::Duration::from_secs(5) }).expect("HTTP client"));
                    let auth = pl_sync::auth::Auth::new(http, pl_sync::server::ServerKind::rmfakecloud(&server.uri()).expect("wiremock base URL"), std::sync::Arc::new(pl_secrets::memory::MemoryStore::new()), "bench".to_owned(), uuid::Uuid::nil());
                    pl_bench::block_on(&rt, auth.pair("abcdefgh")).expect("pairing");
                    (rt, server, auth)
                },
                run: |input: &(tokio::runtime::Runtime, wiremock::MockServer, pl_sync::auth::Auth)| {
                    pl_bench::block_on(&input.0, pl_sync::auth::Auth::unpair(&input.2))
                },
            }
            transport_new => pl_sync::transport::HttpTransport::new {
                // Consumes its inputs and returns them inside the transport.
                setup: {
                    let http = std::sync::Arc::new(pl_sync::http::Http::new_without_proxy(&pl_sync::http::HttpConfig { user_agent: "Paperline/0.0.0 (Linux)".to_owned(), extra_ca_pem: None, timeout: std::time::Duration::from_secs(5) }).expect("HTTP client"));
                    let configured = pl_sync::server::ServerKind::rmfakecloud("https://rm.example.invalid/").expect("a valid base URL");
                    let auth = std::sync::Arc::new(pl_sync::auth::Auth::new(http.clone(), configured.clone(), std::sync::Arc::new(pl_secrets::memory::MemoryStore::new()), "bench".to_owned(), uuid::Uuid::nil()));
                    (http, configured, auth)
                },
                run: |input: (std::sync::Arc<pl_sync::http::Http>, pl_sync::server::ServerKind, std::sync::Arc<pl_sync::auth::Auth>)| {
                    pl_sync::transport::HttpTransport::new(input.0, input.1, input.2)
                },
            }
            transport_with_cpu => pl_sync::transport::HttpTransport::with_cpu {
                // Consumes the transport and the hand-off and returns the transport.
                setup: {
                    let http = std::sync::Arc::new(pl_sync::http::Http::new_without_proxy(&pl_sync::http::HttpConfig { user_agent: "Paperline/0.0.0 (Linux)".to_owned(), extra_ca_pem: None, timeout: std::time::Duration::from_secs(5) }).expect("HTTP client"));
                    let configured = pl_sync::server::ServerKind::rmfakecloud("https://rm.example.invalid/").expect("a valid base URL");
                    let auth = std::sync::Arc::new(pl_sync::auth::Auth::new(http.clone(), configured.clone(), std::sync::Arc::new(pl_secrets::memory::MemoryStore::new()), "bench".to_owned(), uuid::Uuid::nil()));
                    (pl_sync::transport::HttpTransport::new(http, configured, auth), pl_sync::transport::CpuHandoff::inline())
                },
                run: |input: (pl_sync::transport::HttpTransport, pl_sync::transport::CpuHandoff)| {
                    pl_sync::transport::HttpTransport::with_cpu(input.0, input.1)
                },
            }
            transport_get_root => pl_sync::transport::HttpTransport::get_root {
                setup: {
                    let rt = pl_bench::rt();
                    let server = pl_bench::block_on(&rt, wiremock::MockServer::start());
                    let enc = |v: serde_json::Value| base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, serde_json::to_vec(&v).expect("JSON"));
                    let user = format!("{}.{}.c2ln", enc(serde_json::json!({"alg": "HS256"})), enc(serde_json::json!({"sub": "plbench", "scopes": "sync:tortoise", "iat": 0, "exp": 4_102_444_800i64})));
                    pl_bench::block_on(&rt, wiremock::Mock::given(wiremock::matchers::path("/token/json/2/device/new")).respond_with(wiremock::ResponseTemplate::new(200).set_body_string("device.tok.en")).mount(&server));
                    pl_bench::block_on(&rt, wiremock::Mock::given(wiremock::matchers::path("/token/json/2/user/new")).respond_with(wiremock::ResponseTemplate::new(200).set_body_string(user)).mount(&server));
                    pl_bench::block_on(&rt, wiremock::Mock::given(wiremock::matchers::path("/sync/v4/root")).respond_with(wiremock::ResponseTemplate::new(200).set_body_string(r#"{"generation":0,"schemaVersion":3}"#)).mount(&server));
                    let http = std::sync::Arc::new(pl_sync::http::Http::new_without_proxy(&pl_sync::http::HttpConfig { user_agent: "Paperline/0.0.0 (Linux)".to_owned(), extra_ca_pem: None, timeout: std::time::Duration::from_secs(5) }).expect("HTTP client"));
                    let configured = pl_sync::server::ServerKind::rmfakecloud(&server.uri()).expect("wiremock base URL");
                    let auth = std::sync::Arc::new(pl_sync::auth::Auth::new(http.clone(), configured.clone(), std::sync::Arc::new(pl_secrets::memory::MemoryStore::new()), "bench".to_owned(), uuid::Uuid::nil()));
                    pl_bench::block_on(&rt, auth.pair("abcdefgh")).expect("pairing");
                    (rt, server, pl_sync::transport::HttpTransport::new(http, configured, auth))
                },
                run: |input: &(tokio::runtime::Runtime, wiremock::MockServer, pl_sync::transport::HttpTransport)| {
                    pl_bench::block_on(&input.0, pl_sync::transport::HttpTransport::get_root(&input.2))
                },
            }
            transport_get_blob => pl_sync::transport::HttpTransport::get_blob {
                // A 16 KiB `.content`, its SHA-256 checked inline (`CpuHandoff::inline`).
                setup: {
                    let rt = pl_bench::rt();
                    let server = pl_bench::block_on(&rt, wiremock::MockServer::start());
                    let enc = |v: serde_json::Value| base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, serde_json::to_vec(&v).expect("JSON"));
                    let user = format!("{}.{}.c2ln", enc(serde_json::json!({"alg": "HS256"})), enc(serde_json::json!({"sub": "plbench", "scopes": "sync:tortoise", "iat": 0, "exp": 4_102_444_800i64})));
                    let blob = vec![42u8; 16_384];
                    let hash = pl_format::ids::Hash::of(&blob);
                    pl_bench::block_on(&rt, wiremock::Mock::given(wiremock::matchers::path("/token/json/2/device/new")).respond_with(wiremock::ResponseTemplate::new(200).set_body_string("device.tok.en")).mount(&server));
                    pl_bench::block_on(&rt, wiremock::Mock::given(wiremock::matchers::path("/token/json/2/user/new")).respond_with(wiremock::ResponseTemplate::new(200).set_body_string(user)).mount(&server));
                    pl_bench::block_on(&rt, wiremock::Mock::given(wiremock::matchers::path(format!("/sync/v3/files/{}", hash.to_hex()))).respond_with(wiremock::ResponseTemplate::new(200).set_body_bytes(blob)).mount(&server));
                    let http = std::sync::Arc::new(pl_sync::http::Http::new_without_proxy(&pl_sync::http::HttpConfig { user_agent: "Paperline/0.0.0 (Linux)".to_owned(), extra_ca_pem: None, timeout: std::time::Duration::from_secs(5) }).expect("HTTP client"));
                    let configured = pl_sync::server::ServerKind::rmfakecloud(&server.uri()).expect("wiremock base URL");
                    let auth = std::sync::Arc::new(pl_sync::auth::Auth::new(http.clone(), configured.clone(), std::sync::Arc::new(pl_secrets::memory::MemoryStore::new()), "bench".to_owned(), uuid::Uuid::nil()));
                    pl_bench::block_on(&rt, auth.pair("abcdefgh")).expect("pairing");
                    (rt, server, pl_sync::transport::HttpTransport::new(http, configured, auth), hash)
                },
                run: |input: &(tokio::runtime::Runtime, wiremock::MockServer, pl_sync::transport::HttpTransport, pl_format::ids::Hash)| {
                    pl_bench::block_on(&input.0, pl_sync::transport::HttpTransport::get_blob(&input.2, &input.3, "b.content", pl_sync::transport::BlobKind::File))
                },
            }
            transport_get_blob_to_cache => pl_sync::transport::HttpTransport::get_blob_to_cache {
                // A 256 KiB payload streamed into an empty cache. The commit (last hash bytes, fsync, rename)
                // runs on tokio's blocking pool, in `transport::commit_blob`, which the worker glob collects there.
                setup: {
                    let rt = pl_bench::rt();
                    let server = pl_bench::block_on(&rt, wiremock::MockServer::start());
                    let enc = |v: serde_json::Value| base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, serde_json::to_vec(&v).expect("JSON"));
                    let user = format!("{}.{}.c2ln", enc(serde_json::json!({"alg": "HS256"})), enc(serde_json::json!({"sub": "plbench", "scopes": "sync:tortoise", "iat": 0, "exp": 4_102_444_800i64})));
                    let blob = vec![42u8; 262_144];
                    let hash = pl_format::ids::Hash::of(&blob);
                    pl_bench::block_on(&rt, wiremock::Mock::given(wiremock::matchers::path("/token/json/2/device/new")).respond_with(wiremock::ResponseTemplate::new(200).set_body_string("device.tok.en")).mount(&server));
                    pl_bench::block_on(&rt, wiremock::Mock::given(wiremock::matchers::path("/token/json/2/user/new")).respond_with(wiremock::ResponseTemplate::new(200).set_body_string(user)).mount(&server));
                    pl_bench::block_on(&rt, wiremock::Mock::given(wiremock::matchers::path(format!("/sync/v3/files/{}", hash.to_hex()))).respond_with(wiremock::ResponseTemplate::new(200).set_body_bytes(blob)).mount(&server));
                    let http = std::sync::Arc::new(pl_sync::http::Http::new_without_proxy(&pl_sync::http::HttpConfig { user_agent: "Paperline/0.0.0 (Linux)".to_owned(), extra_ca_pem: None, timeout: std::time::Duration::from_secs(5) }).expect("HTTP client"));
                    let configured = pl_sync::server::ServerKind::rmfakecloud(&server.uri()).expect("wiremock base URL");
                    let auth = std::sync::Arc::new(pl_sync::auth::Auth::new(http.clone(), configured.clone(), std::sync::Arc::new(pl_secrets::memory::MemoryStore::new()), "bench".to_owned(), uuid::Uuid::nil()));
                    pl_bench::block_on(&rt, auth.pair("abcdefgh")).expect("pairing");
                    let dir = tempfile::tempdir().expect("temp dir");
                    let cache = pl_store::blobs::BlobCache::open(dir.path()).expect("blob cache");
                    (rt, server, pl_sync::transport::HttpTransport::new(http, configured, auth), hash, cache, dir)
                },
                run: |input: &(tokio::runtime::Runtime, wiremock::MockServer, pl_sync::transport::HttpTransport, pl_format::ids::Hash, pl_store::blobs::BlobCache, tempfile::TempDir)| {
                    pl_bench::block_on(&input.0, pl_sync::transport::HttpTransport::get_blob_to_cache(&input.2, &input.3, "b.pdf", &input.4))
                },
                worker: "*::transport::commit_blob",
            }
            // --- end b3 ---
            // --- b4: mirror ---
            // Each setup opens a temp catalogue and blob cache over the in-process FakeTransport (a small synthetic
            // library). Only the calling thread is counted: setup's first poll runs catalogue writer jobs, which a
            // `worker:` glob would count with the measured ones, so the catalogue writes the measured calls make
            // (`fetch_payload`'s states; `poll_unchanged` makes none) are left to pl-store's own cases, and the
            // SQLite reads they hand to tokio's blocking pool are not counted either. Every case borrows its input
            // or returns what it consumed, so the store, the runtime and the temp directory are dropped outside the
            // measurement.
            mirror_new => pl_sync::mirror::Mirror::new {
                // Consumes the transport, catalogue and cache and returns them inside the mirror.
                setup: {
                    let dir = tempfile::tempdir().expect("temp dir");
                    let account = pl_store::paths::Paths::for_tests(dir.path()).account_dir(&pl_store::paths::AccountKey::derive("http://127.0.0.1:1", "bench"));
                    let store = pl_store::catalogue::StoreHandle::open(&account).expect("catalogue");
                    let blobs = std::sync::Arc::new(pl_store::blobs::BlobCache::open(&account.blobs).expect("blob cache"));
                    let fake: std::sync::Arc<dyn pl_sync::transport::Transport> = std::sync::Arc::new(pl_sync::transport::FakeTransport::new());
                    let quarantine = dir.path().join("q");
                    (fake, store, blobs, quarantine, dir)
                },
                run: |input: (std::sync::Arc<dyn pl_sync::transport::Transport>, pl_store::catalogue::StoreHandle, std::sync::Arc<pl_store::blobs::BlobCache>, std::path::PathBuf, tempfile::TempDir)| {
                    let (fake, store, blobs, quarantine, dir) = input;
                    (pl_sync::mirror::Mirror::new(fake, store, blobs, quarantine), dir)
                },
            }
            mirror_with_cpu => pl_sync::mirror::Mirror::with_cpu {
                // Consumes the mirror and the hand-off and returns the mirror.
                setup: {
                    let dir = tempfile::tempdir().expect("temp dir");
                    let account = pl_store::paths::Paths::for_tests(dir.path()).account_dir(&pl_store::paths::AccountKey::derive("http://127.0.0.1:1", "bench"));
                    let store = pl_store::catalogue::StoreHandle::open(&account).expect("catalogue");
                    let blobs = std::sync::Arc::new(pl_store::blobs::BlobCache::open(&account.blobs).expect("blob cache"));
                    let fake: std::sync::Arc<dyn pl_sync::transport::Transport> = std::sync::Arc::new(pl_sync::transport::FakeTransport::new());
                    (pl_sync::mirror::Mirror::new(fake, store, blobs, dir.path().join("q")), pl_sync::transport::CpuHandoff::inline(), dir)
                },
                run: |input: (pl_sync::mirror::Mirror, pl_sync::transport::CpuHandoff, tempfile::TempDir)| {
                    let (mirror, cpu, dir) = input;
                    (pl_sync::mirror::Mirror::with_cpu(mirror, cpu), dir)
                },
            }
            mirror_poll_unchanged => pl_sync::mirror::Mirror::poll {
                // P16, the hot path of every interval: the root pointer is unchanged, so one request and nothing else.
                setup: {
                    let rt = pl_bench::rt();
                    let dir = tempfile::tempdir().expect("temp dir");
                    let account = pl_store::paths::Paths::for_tests(dir.path()).account_dir(&pl_store::paths::AccountKey::derive("http://127.0.0.1:1", "bench"));
                    let store = pl_store::catalogue::StoreHandle::open(&account).expect("catalogue");
                    let blobs = std::sync::Arc::new(pl_store::blobs::BlobCache::open(&account.blobs).expect("blob cache"));
                    let fake = std::sync::Arc::new(pl_sync::transport::FakeTransport::new());
                    let docs = pl_format::fixtures::library(5, &pl_format::fixtures::LibraryShape { notebooks: 4, pdfs: 2, epubs: 1, folders: 1 }, &|_, seed, _| format!("%PDF-1.7 {seed}").into_bytes());
                    fake.install(&docs, pl_format::index::Schema::V3);
                    let mirror = pl_sync::mirror::Mirror::new(fake, store, blobs, dir.path().join("q"));
                    let first = pl_bench::block_on(&rt, pl_sync::mirror::Mirror::poll(&mirror)).expect("first poll");
                    assert!(matches!(first, pl_sync::mirror::MirrorOutcome::Updated { docs_changed: 8, .. }), "the setup mirrored the library");
                    (rt, mirror, dir)
                },
                run: |input: &(tokio::runtime::Runtime, pl_sync::mirror::Mirror, tempfile::TempDir)| {
                    pl_bench::block_on(&input.0, pl_sync::mirror::Mirror::poll(&input.1))
                },
            }
            mirror_fetch_payload => pl_sync::mirror::Mirror::fetch_payload {
                // An 8-page notebook's payload (8 `.rm` pages) after its first poll.
                setup: {
                    let rt = pl_bench::rt();
                    let dir = tempfile::tempdir().expect("temp dir");
                    let account = pl_store::paths::Paths::for_tests(dir.path()).account_dir(&pl_store::paths::AccountKey::derive("http://127.0.0.1:1", "bench"));
                    let store = pl_store::catalogue::StoreHandle::open(&account).expect("catalogue");
                    let blobs = std::sync::Arc::new(pl_store::blobs::BlobCache::open(&account.blobs).expect("blob cache"));
                    let fake = std::sync::Arc::new(pl_sync::transport::FakeTransport::new());
                    let doc = pl_format::fixtures::notebook(6, 8, &pl_format::fixtures::PageSpec { strokes: 4, points_per_stroke: 16, layers: 1, text: false, template: "Blank" });
                    fake.install(std::slice::from_ref(&doc), pl_format::index::Schema::V3);
                    let mirror = pl_sync::mirror::Mirror::new(fake, store, blobs, dir.path().join("q"));
                    pl_bench::block_on(&rt, pl_sync::mirror::Mirror::poll(&mirror)).expect("first poll");
                    (rt, mirror, doc.id, dir)
                },
                run: |input: &(tokio::runtime::Runtime, pl_sync::mirror::Mirror, pl_format::ids::DocId, tempfile::TempDir)| {
                    pl_bench::block_on(&input.0, pl_sync::mirror::Mirror::fetch_payload(&input.1, input.2, &[]))
                },
            }
            mirror_verify_library => pl_sync::mirror::Mirror::verify_library {
                // The same library as `mirror_poll_unchanged`: an unchanged poll, then every cached index and JSON
                // file re-hashed (hashing inline, `CpuHandoff::inline`).
                setup: {
                    let rt = pl_bench::rt();
                    let dir = tempfile::tempdir().expect("temp dir");
                    let account = pl_store::paths::Paths::for_tests(dir.path()).account_dir(&pl_store::paths::AccountKey::derive("http://127.0.0.1:1", "bench"));
                    let store = pl_store::catalogue::StoreHandle::open(&account).expect("catalogue");
                    let blobs = std::sync::Arc::new(pl_store::blobs::BlobCache::open(&account.blobs).expect("blob cache"));
                    let fake = std::sync::Arc::new(pl_sync::transport::FakeTransport::new());
                    let docs = pl_format::fixtures::library(7, &pl_format::fixtures::LibraryShape { notebooks: 4, pdfs: 2, epubs: 1, folders: 1 }, &|_, seed, _| format!("%PDF-1.7 {seed}").into_bytes());
                    fake.install(&docs, pl_format::index::Schema::V3);
                    let mirror = pl_sync::mirror::Mirror::new(fake, store, blobs, dir.path().join("q"));
                    pl_bench::block_on(&rt, pl_sync::mirror::Mirror::poll(&mirror)).expect("first poll");
                    (rt, mirror, dir)
                },
                run: |input: &(tokio::runtime::Runtime, pl_sync::mirror::Mirror, tempfile::TempDir)| {
                    pl_bench::block_on(&input.0, pl_sync::mirror::Mirror::verify_library(&input.1))
                },
            }
            transport_get_blob_capped => pl_sync::transport::HttpTransport::get_blob_capped {
                // The mirror's document-index download: a synthetic 4-page notebook's index under the 1 MiB cap a
                // root line declaring few files gives it, parsed and checked against its name inline
                // (`CpuHandoff::inline`).
                setup: {
                    let rt = pl_bench::rt();
                    let server = pl_bench::block_on(&rt, wiremock::MockServer::start());
                    let enc = |v: serde_json::Value| base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, serde_json::to_vec(&v).expect("JSON"));
                    let user = format!("{}.{}.c2ln", enc(serde_json::json!({"alg": "HS256"})), enc(serde_json::json!({"sub": "plbench", "scopes": "sync:tortoise", "iat": 0, "exp": 4_102_444_800i64})));
                    let spec = pl_format::fixtures::PageSpec { strokes: 1, points_per_stroke: 2, layers: 1, text: false, template: "Blank" };
                    let doc = pl_format::fixtures::notebook(1, 4, &spec);
                    let (hash, blob) = pl_format::fixtures::doc_index(&doc, pl_format::index::Schema::V3);
                    pl_bench::block_on(&rt, wiremock::Mock::given(wiremock::matchers::path("/token/json/2/device/new")).respond_with(wiremock::ResponseTemplate::new(200).set_body_string("device.tok.en")).mount(&server));
                    pl_bench::block_on(&rt, wiremock::Mock::given(wiremock::matchers::path("/token/json/2/user/new")).respond_with(wiremock::ResponseTemplate::new(200).set_body_string(user)).mount(&server));
                    pl_bench::block_on(&rt, wiremock::Mock::given(wiremock::matchers::path(format!("/sync/v3/files/{}", hash.to_hex()))).respond_with(wiremock::ResponseTemplate::new(200).set_body_bytes(blob)).mount(&server));
                    let http = std::sync::Arc::new(pl_sync::http::Http::new_without_proxy(&pl_sync::http::HttpConfig { user_agent: "Paperline/0.0.0 (Linux)".to_owned(), extra_ca_pem: None, timeout: std::time::Duration::from_secs(5) }).expect("HTTP client"));
                    let configured = pl_sync::server::ServerKind::rmfakecloud(&server.uri()).expect("wiremock base URL");
                    let auth = std::sync::Arc::new(pl_sync::auth::Auth::new(http.clone(), configured.clone(), std::sync::Arc::new(pl_secrets::memory::MemoryStore::new()), "bench".to_owned(), uuid::Uuid::nil()));
                    pl_bench::block_on(&rt, auth.pair("abcdefgh")).expect("pairing");
                    (rt, server, pl_sync::transport::HttpTransport::new(http, configured, auth), hash, format!("{}.docSchema", doc.id.0))
                },
                run: |input: &(tokio::runtime::Runtime, wiremock::MockServer, pl_sync::transport::HttpTransport, pl_format::ids::Hash, String)| {
                    pl_bench::block_on(&input.0, pl_sync::transport::HttpTransport::get_blob_capped(&input.2, &input.3, &input.4, pl_sync::transport::BlobKind::Index, 1 << 20))
                },
            }
            // --- end b4 ---
            // --- b5: notify ---
            // --- end b5 ---
            // --- b6: engine ---
            // Each engine runs on a current-thread runtime the case never drives, so `run` measures exactly the call:
            // the start (building the HTTP client, which reads the machine's CA certificates like `http_new`, and
            // queueing the engine task) or the O(1) enqueue or `arc-swap` load of a handle method. An engine never
            // runs, so its data directory (which does not exist) is never touched. The reading cases share one engine
            // per case, built once in a `static`; the sending cases hand out an engine for at most 200 sends, so the
            // command queue (256) never fills and divan measures the enqueue, not the dropped-command path. Inputs are
            // borrowed or returned, so the runtime, the engine and the temp directory are dropped outside the
            // measurement.
            engine_start => pl_sync::engine::SyncEngine::start {
                // Consumes the configuration and returns the handle with the runtime and the directory.
                setup: {
                    let dir = tempfile::tempdir().expect("temp dir");
                    let cfg = pl_sync::engine::EngineConfig { server: pl_sync::server::ServerKind::rmfakecloud("http://127.0.0.1:9/").expect("server"), http: pl_sync::http::HttpConfig { user_agent: "Paperline/0.0.0 (Linux)".to_owned(), extra_ca_pem: None, timeout: std::time::Duration::from_secs(1) }, paths: pl_store::paths::Paths::for_tests(dir.path()), secrets: std::sync::Arc::new(pl_secrets::memory::MemoryStore::new()), device_id: uuid::Uuid::nil(), schedule: pl_sync::notify::PollSchedule { interval: None, at_startup: false }, cpu: None };
                    (pl_bench::rt(), cfg, dir)
                },
                run: |input: (tokio::runtime::Runtime, pl_sync::engine::EngineConfig, tempfile::TempDir)| {
                    let (rt, cfg, dir) = input;
                    (pl_sync::engine::SyncEngine::start(rt.handle(), cfg), rt, dir)
                },
            }
            engine_start_without_proxy => pl_sync::engine::SyncEngine::start_without_proxy {
                // Consumes the configuration and returns the handle with the runtime and the directory.
                setup: {
                    let dir = tempfile::tempdir().expect("temp dir");
                    let cfg = pl_sync::engine::EngineConfig { server: pl_sync::server::ServerKind::rmfakecloud("http://127.0.0.1:9/").expect("server"), http: pl_sync::http::HttpConfig { user_agent: "Paperline/0.0.0 (Linux)".to_owned(), extra_ca_pem: None, timeout: std::time::Duration::from_secs(1) }, paths: pl_store::paths::Paths::for_tests(dir.path()), secrets: std::sync::Arc::new(pl_secrets::memory::MemoryStore::new()), device_id: uuid::Uuid::nil(), schedule: pl_sync::notify::PollSchedule { interval: None, at_startup: false }, cpu: None };
                    (pl_bench::rt(), cfg, dir)
                },
                run: |input: (tokio::runtime::Runtime, pl_sync::engine::EngineConfig, tempfile::TempDir)| {
                    let (rt, cfg, dir) = input;
                    (pl_sync::engine::SyncEngine::start_without_proxy(rt.handle(), cfg), rt, dir)
                },
            }
            handle_pair => pl_sync::engine::SyncHandle::pair {
                setup: {
                    // A fresh engine after every 200 sends, so its queue (256) never fills and every call measures
                    // the enqueue, in divan's long runs too (B6 review M10); the old one is dropped here, unmeasured.
                    static H: std::sync::Mutex<Option<(std::sync::Arc<(tokio::runtime::Runtime, pl_sync::engine::SyncHandle)>, u32)>> = std::sync::Mutex::new(None);
                    let mut slot = H.lock().expect("bench engine");
                    if slot.as_ref().is_none_or(|(_, sent)| *sent >= 200) {
                        let rt = pl_bench::rt();
                        let cfg = pl_sync::engine::EngineConfig { server: pl_sync::server::ServerKind::rmfakecloud("http://127.0.0.1:9/").expect("server"), http: pl_sync::http::HttpConfig { user_agent: "Paperline/0.0.0 (Linux)".to_owned(), extra_ca_pem: None, timeout: std::time::Duration::from_secs(1) }, paths: pl_store::paths::Paths::for_tests(std::path::Path::new("/nonexistent/paperline-bench")), secrets: std::sync::Arc::new(pl_secrets::memory::MemoryStore::new()), device_id: uuid::Uuid::nil(), schedule: pl_sync::notify::PollSchedule { interval: None, at_startup: false }, cpu: None };
                        let handle = pl_sync::engine::SyncEngine::start_without_proxy(rt.handle(), cfg);
                        *slot = Some((std::sync::Arc::new((rt, handle)), 0));
                    }
                    let (engine, sent) = slot.as_mut().expect("an engine");
                    *sent += 1;
                    std::sync::Arc::clone(engine)
                },
                run: |input: &std::sync::Arc<(tokio::runtime::Runtime, pl_sync::engine::SyncHandle)>| pl_sync::engine::SyncHandle::pair(&input.1, "abcdefgh".to_owned()),
            }
            handle_unpair => pl_sync::engine::SyncHandle::unpair {
                setup: {
                    // A fresh engine after every 200 sends, so its queue (256) never fills and every call measures
                    // the enqueue, in divan's long runs too (B6 review M10); the old one is dropped here, unmeasured.
                    static H: std::sync::Mutex<Option<(std::sync::Arc<(tokio::runtime::Runtime, pl_sync::engine::SyncHandle)>, u32)>> = std::sync::Mutex::new(None);
                    let mut slot = H.lock().expect("bench engine");
                    if slot.as_ref().is_none_or(|(_, sent)| *sent >= 200) {
                        let rt = pl_bench::rt();
                        let cfg = pl_sync::engine::EngineConfig { server: pl_sync::server::ServerKind::rmfakecloud("http://127.0.0.1:9/").expect("server"), http: pl_sync::http::HttpConfig { user_agent: "Paperline/0.0.0 (Linux)".to_owned(), extra_ca_pem: None, timeout: std::time::Duration::from_secs(1) }, paths: pl_store::paths::Paths::for_tests(std::path::Path::new("/nonexistent/paperline-bench")), secrets: std::sync::Arc::new(pl_secrets::memory::MemoryStore::new()), device_id: uuid::Uuid::nil(), schedule: pl_sync::notify::PollSchedule { interval: None, at_startup: false }, cpu: None };
                        let handle = pl_sync::engine::SyncEngine::start_without_proxy(rt.handle(), cfg);
                        *slot = Some((std::sync::Arc::new((rt, handle)), 0));
                    }
                    let (engine, sent) = slot.as_mut().expect("an engine");
                    *sent += 1;
                    std::sync::Arc::clone(engine)
                },
                run: |input: &std::sync::Arc<(tokio::runtime::Runtime, pl_sync::engine::SyncHandle)>| pl_sync::engine::SyncHandle::unpair(&input.1, true),
            }
            handle_sync_now => pl_sync::engine::SyncHandle::sync_now {
                setup: {
                    // A fresh engine after every 200 sends, so its queue (256) never fills and every call measures
                    // the enqueue, in divan's long runs too (B6 review M10); the old one is dropped here, unmeasured.
                    static H: std::sync::Mutex<Option<(std::sync::Arc<(tokio::runtime::Runtime, pl_sync::engine::SyncHandle)>, u32)>> = std::sync::Mutex::new(None);
                    let mut slot = H.lock().expect("bench engine");
                    if slot.as_ref().is_none_or(|(_, sent)| *sent >= 200) {
                        let rt = pl_bench::rt();
                        let cfg = pl_sync::engine::EngineConfig { server: pl_sync::server::ServerKind::rmfakecloud("http://127.0.0.1:9/").expect("server"), http: pl_sync::http::HttpConfig { user_agent: "Paperline/0.0.0 (Linux)".to_owned(), extra_ca_pem: None, timeout: std::time::Duration::from_secs(1) }, paths: pl_store::paths::Paths::for_tests(std::path::Path::new("/nonexistent/paperline-bench")), secrets: std::sync::Arc::new(pl_secrets::memory::MemoryStore::new()), device_id: uuid::Uuid::nil(), schedule: pl_sync::notify::PollSchedule { interval: None, at_startup: false }, cpu: None };
                        let handle = pl_sync::engine::SyncEngine::start_without_proxy(rt.handle(), cfg);
                        *slot = Some((std::sync::Arc::new((rt, handle)), 0));
                    }
                    let (engine, sent) = slot.as_mut().expect("an engine");
                    *sent += 1;
                    std::sync::Arc::clone(engine)
                },
                run: |input: &std::sync::Arc<(tokio::runtime::Runtime, pl_sync::engine::SyncHandle)>| pl_sync::engine::SyncHandle::sync_now(&input.1),
            }
            handle_window_focused => pl_sync::engine::SyncHandle::window_focused {
                setup: {
                    // A fresh engine after every 200 sends, so its queue (256) never fills and every call measures
                    // the enqueue, in divan's long runs too (B6 review M10); the old one is dropped here, unmeasured.
                    static H: std::sync::Mutex<Option<(std::sync::Arc<(tokio::runtime::Runtime, pl_sync::engine::SyncHandle)>, u32)>> = std::sync::Mutex::new(None);
                    let mut slot = H.lock().expect("bench engine");
                    if slot.as_ref().is_none_or(|(_, sent)| *sent >= 200) {
                        let rt = pl_bench::rt();
                        let cfg = pl_sync::engine::EngineConfig { server: pl_sync::server::ServerKind::rmfakecloud("http://127.0.0.1:9/").expect("server"), http: pl_sync::http::HttpConfig { user_agent: "Paperline/0.0.0 (Linux)".to_owned(), extra_ca_pem: None, timeout: std::time::Duration::from_secs(1) }, paths: pl_store::paths::Paths::for_tests(std::path::Path::new("/nonexistent/paperline-bench")), secrets: std::sync::Arc::new(pl_secrets::memory::MemoryStore::new()), device_id: uuid::Uuid::nil(), schedule: pl_sync::notify::PollSchedule { interval: None, at_startup: false }, cpu: None };
                        let handle = pl_sync::engine::SyncEngine::start_without_proxy(rt.handle(), cfg);
                        *slot = Some((std::sync::Arc::new((rt, handle)), 0));
                    }
                    let (engine, sent) = slot.as_mut().expect("an engine");
                    *sent += 1;
                    std::sync::Arc::clone(engine)
                },
                run: |input: &std::sync::Arc<(tokio::runtime::Runtime, pl_sync::engine::SyncHandle)>| pl_sync::engine::SyncHandle::window_focused(&input.1),
            }
            handle_fetch_payload => pl_sync::engine::SyncHandle::fetch_payload {
                setup: {
                    // A fresh engine after every 200 sends, so its queue (256) never fills and every call measures
                    // the enqueue, in divan's long runs too (B6 review M10); the old one is dropped here, unmeasured.
                    static H: std::sync::Mutex<Option<(std::sync::Arc<(tokio::runtime::Runtime, pl_sync::engine::SyncHandle)>, u32)>> = std::sync::Mutex::new(None);
                    let mut slot = H.lock().expect("bench engine");
                    if slot.as_ref().is_none_or(|(_, sent)| *sent >= 200) {
                        let rt = pl_bench::rt();
                        let cfg = pl_sync::engine::EngineConfig { server: pl_sync::server::ServerKind::rmfakecloud("http://127.0.0.1:9/").expect("server"), http: pl_sync::http::HttpConfig { user_agent: "Paperline/0.0.0 (Linux)".to_owned(), extra_ca_pem: None, timeout: std::time::Duration::from_secs(1) }, paths: pl_store::paths::Paths::for_tests(std::path::Path::new("/nonexistent/paperline-bench")), secrets: std::sync::Arc::new(pl_secrets::memory::MemoryStore::new()), device_id: uuid::Uuid::nil(), schedule: pl_sync::notify::PollSchedule { interval: None, at_startup: false }, cpu: None };
                        let handle = pl_sync::engine::SyncEngine::start_without_proxy(rt.handle(), cfg);
                        *slot = Some((std::sync::Arc::new((rt, handle)), 0));
                    }
                    let (engine, sent) = slot.as_mut().expect("an engine");
                    *sent += 1;
                    std::sync::Arc::clone(engine)
                },
                run: |input: &std::sync::Arc<(tokio::runtime::Runtime, pl_sync::engine::SyncHandle)>| pl_sync::engine::SyncHandle::fetch_payload(&input.1, pl_format::ids::DocId(uuid::Uuid::nil()), Vec::new()),
            }
            handle_retry => pl_sync::engine::SyncHandle::retry {
                setup: {
                    // A fresh engine after every 200 sends, so its queue (256) never fills and every call measures
                    // the enqueue, in divan's long runs too (B6 review M10); the old one is dropped here, unmeasured.
                    static H: std::sync::Mutex<Option<(std::sync::Arc<(tokio::runtime::Runtime, pl_sync::engine::SyncHandle)>, u32)>> = std::sync::Mutex::new(None);
                    let mut slot = H.lock().expect("bench engine");
                    if slot.as_ref().is_none_or(|(_, sent)| *sent >= 200) {
                        let rt = pl_bench::rt();
                        let cfg = pl_sync::engine::EngineConfig { server: pl_sync::server::ServerKind::rmfakecloud("http://127.0.0.1:9/").expect("server"), http: pl_sync::http::HttpConfig { user_agent: "Paperline/0.0.0 (Linux)".to_owned(), extra_ca_pem: None, timeout: std::time::Duration::from_secs(1) }, paths: pl_store::paths::Paths::for_tests(std::path::Path::new("/nonexistent/paperline-bench")), secrets: std::sync::Arc::new(pl_secrets::memory::MemoryStore::new()), device_id: uuid::Uuid::nil(), schedule: pl_sync::notify::PollSchedule { interval: None, at_startup: false }, cpu: None };
                        let handle = pl_sync::engine::SyncEngine::start_without_proxy(rt.handle(), cfg);
                        *slot = Some((std::sync::Arc::new((rt, handle)), 0));
                    }
                    let (engine, sent) = slot.as_mut().expect("an engine");
                    *sent += 1;
                    std::sync::Arc::clone(engine)
                },
                run: |input: &std::sync::Arc<(tokio::runtime::Runtime, pl_sync::engine::SyncHandle)>| pl_sync::engine::SyncHandle::retry(&input.1, pl_format::ids::DocId(uuid::Uuid::nil())),
            }
            handle_verify_library => pl_sync::engine::SyncHandle::verify_library {
                setup: {
                    // A fresh engine after every 200 sends, so its queue (256) never fills and every call measures
                    // the enqueue, in divan's long runs too (B6 review M10); the old one is dropped here, unmeasured.
                    static H: std::sync::Mutex<Option<(std::sync::Arc<(tokio::runtime::Runtime, pl_sync::engine::SyncHandle)>, u32)>> = std::sync::Mutex::new(None);
                    let mut slot = H.lock().expect("bench engine");
                    if slot.as_ref().is_none_or(|(_, sent)| *sent >= 200) {
                        let rt = pl_bench::rt();
                        let cfg = pl_sync::engine::EngineConfig { server: pl_sync::server::ServerKind::rmfakecloud("http://127.0.0.1:9/").expect("server"), http: pl_sync::http::HttpConfig { user_agent: "Paperline/0.0.0 (Linux)".to_owned(), extra_ca_pem: None, timeout: std::time::Duration::from_secs(1) }, paths: pl_store::paths::Paths::for_tests(std::path::Path::new("/nonexistent/paperline-bench")), secrets: std::sync::Arc::new(pl_secrets::memory::MemoryStore::new()), device_id: uuid::Uuid::nil(), schedule: pl_sync::notify::PollSchedule { interval: None, at_startup: false }, cpu: None };
                        let handle = pl_sync::engine::SyncEngine::start_without_proxy(rt.handle(), cfg);
                        *slot = Some((std::sync::Arc::new((rt, handle)), 0));
                    }
                    let (engine, sent) = slot.as_mut().expect("an engine");
                    *sent += 1;
                    std::sync::Arc::clone(engine)
                },
                run: |input: &std::sync::Arc<(tokio::runtime::Runtime, pl_sync::engine::SyncHandle)>| pl_sync::engine::SyncHandle::verify_library(&input.1),
            }
            handle_set_schedule => pl_sync::engine::SyncHandle::set_schedule {
                setup: {
                    // A fresh engine after every 200 sends, so its queue (256) never fills and every call measures
                    // the enqueue, in divan's long runs too (B6 review M10); the old one is dropped here, unmeasured.
                    static H: std::sync::Mutex<Option<(std::sync::Arc<(tokio::runtime::Runtime, pl_sync::engine::SyncHandle)>, u32)>> = std::sync::Mutex::new(None);
                    let mut slot = H.lock().expect("bench engine");
                    if slot.as_ref().is_none_or(|(_, sent)| *sent >= 200) {
                        let rt = pl_bench::rt();
                        let cfg = pl_sync::engine::EngineConfig { server: pl_sync::server::ServerKind::rmfakecloud("http://127.0.0.1:9/").expect("server"), http: pl_sync::http::HttpConfig { user_agent: "Paperline/0.0.0 (Linux)".to_owned(), extra_ca_pem: None, timeout: std::time::Duration::from_secs(1) }, paths: pl_store::paths::Paths::for_tests(std::path::Path::new("/nonexistent/paperline-bench")), secrets: std::sync::Arc::new(pl_secrets::memory::MemoryStore::new()), device_id: uuid::Uuid::nil(), schedule: pl_sync::notify::PollSchedule { interval: None, at_startup: false }, cpu: None };
                        let handle = pl_sync::engine::SyncEngine::start_without_proxy(rt.handle(), cfg);
                        *slot = Some((std::sync::Arc::new((rt, handle)), 0));
                    }
                    let (engine, sent) = slot.as_mut().expect("an engine");
                    *sent += 1;
                    std::sync::Arc::clone(engine)
                },
                run: |input: &std::sync::Arc<(tokio::runtime::Runtime, pl_sync::engine::SyncHandle)>| pl_sync::engine::SyncHandle::set_schedule(&input.1, pl_sync::notify::PollSchedule::default()),
            }
            handle_shutdown => pl_sync::engine::SyncHandle::shutdown {
                setup: {
                    // A fresh engine after every 200 sends, so its queue (256) never fills and every call measures
                    // the enqueue, in divan's long runs too (B6 review M10); the old one is dropped here, unmeasured.
                    static H: std::sync::Mutex<Option<(std::sync::Arc<(tokio::runtime::Runtime, pl_sync::engine::SyncHandle)>, u32)>> = std::sync::Mutex::new(None);
                    let mut slot = H.lock().expect("bench engine");
                    if slot.as_ref().is_none_or(|(_, sent)| *sent >= 200) {
                        let rt = pl_bench::rt();
                        let cfg = pl_sync::engine::EngineConfig { server: pl_sync::server::ServerKind::rmfakecloud("http://127.0.0.1:9/").expect("server"), http: pl_sync::http::HttpConfig { user_agent: "Paperline/0.0.0 (Linux)".to_owned(), extra_ca_pem: None, timeout: std::time::Duration::from_secs(1) }, paths: pl_store::paths::Paths::for_tests(std::path::Path::new("/nonexistent/paperline-bench")), secrets: std::sync::Arc::new(pl_secrets::memory::MemoryStore::new()), device_id: uuid::Uuid::nil(), schedule: pl_sync::notify::PollSchedule { interval: None, at_startup: false }, cpu: None };
                        let handle = pl_sync::engine::SyncEngine::start_without_proxy(rt.handle(), cfg);
                        *slot = Some((std::sync::Arc::new((rt, handle)), 0));
                    }
                    let (engine, sent) = slot.as_mut().expect("an engine");
                    *sent += 1;
                    std::sync::Arc::clone(engine)
                },
                run: |input: &std::sync::Arc<(tokio::runtime::Runtime, pl_sync::engine::SyncHandle)>| pl_sync::engine::SyncHandle::shutdown(&input.1),
            }
            handle_events => pl_sync::engine::SyncHandle::events {
                setup: {
                    static H: std::sync::OnceLock<(tokio::runtime::Runtime, pl_sync::engine::SyncHandle)> = std::sync::OnceLock::new();
                    H.get_or_init(|| {
                        let rt = pl_bench::rt();
                        let cfg = pl_sync::engine::EngineConfig { server: pl_sync::server::ServerKind::rmfakecloud("http://127.0.0.1:9/").expect("server"), http: pl_sync::http::HttpConfig { user_agent: "Paperline/0.0.0 (Linux)".to_owned(), extra_ca_pem: None, timeout: std::time::Duration::from_secs(1) }, paths: pl_store::paths::Paths::for_tests(std::path::Path::new("/nonexistent/paperline-bench")), secrets: std::sync::Arc::new(pl_secrets::memory::MemoryStore::new()), device_id: uuid::Uuid::nil(), schedule: pl_sync::notify::PollSchedule { interval: None, at_startup: false }, cpu: None };
                        let handle = pl_sync::engine::SyncEngine::start_without_proxy(rt.handle(), cfg);
                        (rt, handle)
                    })
                },
                run: |input: &'static (tokio::runtime::Runtime, pl_sync::engine::SyncHandle)| pl_sync::engine::SyncHandle::events(&input.1),
            }
            handle_status => pl_sync::engine::SyncHandle::status {
                setup: {
                    static H: std::sync::OnceLock<(tokio::runtime::Runtime, pl_sync::engine::SyncHandle)> = std::sync::OnceLock::new();
                    H.get_or_init(|| {
                        let rt = pl_bench::rt();
                        let cfg = pl_sync::engine::EngineConfig { server: pl_sync::server::ServerKind::rmfakecloud("http://127.0.0.1:9/").expect("server"), http: pl_sync::http::HttpConfig { user_agent: "Paperline/0.0.0 (Linux)".to_owned(), extra_ca_pem: None, timeout: std::time::Duration::from_secs(1) }, paths: pl_store::paths::Paths::for_tests(std::path::Path::new("/nonexistent/paperline-bench")), secrets: std::sync::Arc::new(pl_secrets::memory::MemoryStore::new()), device_id: uuid::Uuid::nil(), schedule: pl_sync::notify::PollSchedule { interval: None, at_startup: false }, cpu: None };
                        let handle = pl_sync::engine::SyncEngine::start_without_proxy(rt.handle(), cfg);
                        (rt, handle)
                    })
                },
                run: |input: &'static (tokio::runtime::Runtime, pl_sync::engine::SyncHandle)| pl_sync::engine::SyncHandle::status(&input.1),
            }
            handle_store => pl_sync::engine::SyncHandle::store {
                setup: {
                    static H: std::sync::OnceLock<(tokio::runtime::Runtime, pl_sync::engine::SyncHandle)> = std::sync::OnceLock::new();
                    H.get_or_init(|| {
                        let rt = pl_bench::rt();
                        let cfg = pl_sync::engine::EngineConfig { server: pl_sync::server::ServerKind::rmfakecloud("http://127.0.0.1:9/").expect("server"), http: pl_sync::http::HttpConfig { user_agent: "Paperline/0.0.0 (Linux)".to_owned(), extra_ca_pem: None, timeout: std::time::Duration::from_secs(1) }, paths: pl_store::paths::Paths::for_tests(std::path::Path::new("/nonexistent/paperline-bench")), secrets: std::sync::Arc::new(pl_secrets::memory::MemoryStore::new()), device_id: uuid::Uuid::nil(), schedule: pl_sync::notify::PollSchedule { interval: None, at_startup: false }, cpu: None };
                        let handle = pl_sync::engine::SyncEngine::start_without_proxy(rt.handle(), cfg);
                        (rt, handle)
                    })
                },
                run: |input: &'static (tokio::runtime::Runtime, pl_sync::engine::SyncHandle)| pl_sync::engine::SyncHandle::store(&input.1),
            }
            handle_blobs => pl_sync::engine::SyncHandle::blobs {
                setup: {
                    static H: std::sync::OnceLock<(tokio::runtime::Runtime, pl_sync::engine::SyncHandle)> = std::sync::OnceLock::new();
                    H.get_or_init(|| {
                        let rt = pl_bench::rt();
                        let cfg = pl_sync::engine::EngineConfig { server: pl_sync::server::ServerKind::rmfakecloud("http://127.0.0.1:9/").expect("server"), http: pl_sync::http::HttpConfig { user_agent: "Paperline/0.0.0 (Linux)".to_owned(), extra_ca_pem: None, timeout: std::time::Duration::from_secs(1) }, paths: pl_store::paths::Paths::for_tests(std::path::Path::new("/nonexistent/paperline-bench")), secrets: std::sync::Arc::new(pl_secrets::memory::MemoryStore::new()), device_id: uuid::Uuid::nil(), schedule: pl_sync::notify::PollSchedule { interval: None, at_startup: false }, cpu: None };
                        let handle = pl_sync::engine::SyncEngine::start_without_proxy(rt.handle(), cfg);
                        (rt, handle)
                    })
                },
                run: |input: &'static (tokio::runtime::Runtime, pl_sync::engine::SyncHandle)| pl_sync::engine::SyncHandle::blobs(&input.1),
            }
            handle_account_paths => pl_sync::engine::SyncHandle::account_paths {
                setup: {
                    static H: std::sync::OnceLock<(tokio::runtime::Runtime, pl_sync::engine::SyncHandle)> = std::sync::OnceLock::new();
                    H.get_or_init(|| {
                        let rt = pl_bench::rt();
                        let cfg = pl_sync::engine::EngineConfig { server: pl_sync::server::ServerKind::rmfakecloud("http://127.0.0.1:9/").expect("server"), http: pl_sync::http::HttpConfig { user_agent: "Paperline/0.0.0 (Linux)".to_owned(), extra_ca_pem: None, timeout: std::time::Duration::from_secs(1) }, paths: pl_store::paths::Paths::for_tests(std::path::Path::new("/nonexistent/paperline-bench")), secrets: std::sync::Arc::new(pl_secrets::memory::MemoryStore::new()), device_id: uuid::Uuid::nil(), schedule: pl_sync::notify::PollSchedule { interval: None, at_startup: false }, cpu: None };
                        let handle = pl_sync::engine::SyncEngine::start_without_proxy(rt.handle(), cfg);
                        (rt, handle)
                    })
                },
                run: |input: &'static (tokio::runtime::Runtime, pl_sync::engine::SyncHandle)| pl_sync::engine::SyncHandle::account_paths(&input.1),
            }
            handle_transport_counts => pl_sync::engine::SyncHandle::transport_counts {
                setup: {
                    static H: std::sync::OnceLock<(tokio::runtime::Runtime, pl_sync::engine::SyncHandle)> = std::sync::OnceLock::new();
                    H.get_or_init(|| {
                        let rt = pl_bench::rt();
                        let cfg = pl_sync::engine::EngineConfig { server: pl_sync::server::ServerKind::rmfakecloud("http://127.0.0.1:9/").expect("server"), http: pl_sync::http::HttpConfig { user_agent: "Paperline/0.0.0 (Linux)".to_owned(), extra_ca_pem: None, timeout: std::time::Duration::from_secs(1) }, paths: pl_store::paths::Paths::for_tests(std::path::Path::new("/nonexistent/paperline-bench")), secrets: std::sync::Arc::new(pl_secrets::memory::MemoryStore::new()), device_id: uuid::Uuid::nil(), schedule: pl_sync::notify::PollSchedule { interval: None, at_startup: false }, cpu: None };
                        let handle = pl_sync::engine::SyncEngine::start_without_proxy(rt.handle(), cfg);
                        (rt, handle)
                    })
                },
                run: |input: &'static (tokio::runtime::Runtime, pl_sync::engine::SyncHandle)| pl_sync::engine::SyncHandle::transport_counts(&input.1),
            }
            // --- end b6 ---
            // --- b7: protocol suite ---
            // --- end b7 ---
            // --- b8: server info ---
            // Pure functions: each borrows what it reads and returns what it builds.
            official_default => pl_sync::server::ServerKind::official_default {
                setup: (),
                run: |unit: ()| { let () = unit; pl_sync::server::ServerKind::official_default() },
            }
            official_with_overrides => pl_sync::server::ServerKind::official_with_overrides {
                setup: ("https://auth.example.invalid", "https://sync.example.invalid/x"),
                run: |hosts: &(&'static str, &'static str)| pl_sync::server::ServerKind::official_with_overrides(Some(hosts.0), Some(hosts.1)),
            }
            cloud_limit_warning => pl_sync::server::cloud_limit_warning {
                setup: (
                    pl_sync::server::ServerKind::official_default(),
                    pl_sync::auth::AccountInfo { account_id: "a".to_owned(), scopes: vec!["intgr".to_owned(), "docedit".to_owned(), "sync:fox".to_owned()], sync15: true, level: Some("free".to_owned()), expires_ms: 0 },
                ),
                run: |input: &(pl_sync::server::ServerKind, pl_sync::auth::AccountInfo)| pl_sync::server::cloud_limit_warning(&input.0, &input.1),
            }
            // --- end b8 ---
        }
    };
}
