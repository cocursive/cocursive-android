// /crates/apk-policy-synthesizer/src/lib.rs
pub mod evolutionary_dsl;
pub mod forge_client;

#[cfg(test)]
mod tests {
    use crate::evolutionary_dsl::{
        evaluate_local_anchor_guard, hash_vm_instructions, AnchorRejectReason, CellEliteEntry,
        CollaborativePolicySynthesizer, FailedHypothesis, PolicyProgram, RegimeCell, VmOp,
        IMMUTABLE_ANCHOR_MIN_COSINE, RING_BENCHMARK_SEED,
    };
    use crate::forge_client::{
        endpoint_allows_bearer_token, exchange_http11_over_stream, mask_worker_token,
        normalize_forge_base_url, parse_forge_endpoint, ForgeHttpClient, NegotiatedForgeSchema,
        COMPUTE_TOKEN_SYMBOL, DEFAULT_FORGE_TIMEOUT_MS, MAX_HTTP_RESPONSE_BYTES,
    };
    use apk_mmap_coder::lan_ring::{CollaborativeLanRing, VirtualPhoneNode};
    use apk_mmap_coder::mmap_gguf::QWEN25_VOCAB_SIZE;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    #[test]
    fn local_anchor_guard_matches_chrono_g0_and_rejects_2bit_outlier_collapse() {
        let g0 = PolicyProgram::baseline_g0();
        let telem = RegimeCell::TranscontinentalMobile.canonical_inputs();
        let eval =
            evaluate_local_anchor_guard(&g0, RegimeCell::TranscontinentalMobile, &telem)
                .expect("G0 baseline must pass 0.965 Anchor Guard");
        assert!(eval.anchor_cosine >= IMMUTABLE_ANCHOR_MIN_COSINE);
        assert!(eval.vm_steps <= 150);
        assert!(eval.effective_tokens_per_sec > 5.0);

        let bad_2bit = PolicyProgram {
            policy_id: "bad-2bit".to_string(),
            generation: 1,
            author: "test".to_string(),
            instructions: vec![
                VmOp::LoadConst { dst: 10, val: 2.0 },
                VmOp::LoadConst { dst: 11, val: 0.20 },
                VmOp::LoadConst {
                    dst: 12,
                    val: 120.0,
                },
                VmOp::LoadConst { dst: 13, val: 16.0 },
                VmOp::LoadConst {
                    dst: 14,
                    val: 0.975,
                },
            ],
        };
        let err =
            evaluate_local_anchor_guard(&bad_2bit, RegimeCell::TranscontinentalMobile, &telem)
                .expect_err("2-bit quantization must fail 0.965 Anchor Guard");
        assert!(matches!(
            err.0,
            AnchorRejectReason::CosineBelowAnchor { .. }
        ));
    }

    #[test]
    fn forge_http_client_negotiates_canonical_and_aliased_schemas() {
        let g0 = PolicyProgram::baseline_g0();
        let telem = RegimeCell::TranscontinentalMobile.canonical_inputs();
        let eval =
            evaluate_local_anchor_guard(&g0, RegimeCell::TranscontinentalMobile, &telem)
                .expect("eval G0");
        let elite = CellEliteEntry {
            cell: RegimeCell::TranscontinentalMobile,
            telemetry: telem,
            program: g0.clone(),
            active_outputs: eval.outputs,
            anchor_cosine: eval.anchor_cosine,
            effective_tokens_per_sec: eval.effective_tokens_per_sec,
            vm_steps: eval.vm_steps,
            promotions_count: 0,
            samples_ingested: 4,
        };

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock forge server");
        let addr = listener.local_addr().expect("addr");
        let server_thread = std::thread::spawn(move || {
            // Request 1: GET /api/apk-forge/job using aliased `weakest_regime` & `failed_hypotheses`
            let (mut s1, _) = listener.accept().expect("accept 1");
            let mut b1 = [0u8; 2048];
            let _ = s1.read(&mut b1);
            let job_json = serde_json::json!({
                "weakest_regime": "TranscontinentalMobile",
                "telemetry": telem,
                "current_elite": elite,
                "immutable_anchor_min_cosine": 0.965,
                "max_vm_steps": 150,
                "failed_hypotheses": [{
                    "policy_id": "bad-2bit",
                    "target_cell": "TranscontinentalMobile",
                    "reason": { "CosineBelowAnchor": { "measured": 0.931, "minimum": 0.965 } },
                    "measured_cosine": 0.931,
                    "measured_tps": null,
                    "vm_steps": 5
                }],
                "server_version": "aethermesh-chrono-0.1"
            })
            .to_string();
            let resp1 = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{job_json}",
                job_json.len()
            );
            s1.write_all(resp1.as_bytes()).expect("write job");
            drop(s1);

            // Request 2: POST /api/apk-forge/submit
            let (mut s2, _) = listener.accept().expect("accept 2");
            let mut b2 = [0u8; 8192];
            let n2 = s2.read(&mut b2).expect("read submit");
            let req_txt = String::from_utf8_lossy(&b2[..n2]).into_owned();
            assert!(req_txt.contains("POST /api/apk-forge/submit"));
            assert!(req_txt.contains("\"target_cell\":\"TranscontinentalMobile\""));

            let sub_json = serde_json::json!({
                "promoted": true,
                "target_cell": "TranscontinentalMobile",
                "evaluation": eval,
                "reject_reason": null,
                "incumbent_tps": 15.5
            })
            .to_string();
            let resp2 = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{sub_json}",
                sub_json.len()
            );
            s2.write_all(resp2.as_bytes()).expect("write submit");
        });

        let mut client = ForgeHttpClient::new(format!("http://{addr}"));
        let job = client.fetch_job().expect("fetch aliased job");
        assert_eq!(client.negotiated_schema(), NegotiatedForgeSchema::RegimeAliased);
        assert_eq!(job.weakest_cell, RegimeCell::TranscontinentalMobile);
        assert_eq!(job.recent_failed_hypotheses.len(), 1);
        assert!(job.extra_fields.contains_key("server_version"));

        let res = client
            .submit_winning_policy(RegimeCell::TranscontinentalMobile, &g0)
            .expect("submit candidate");
        assert!(res.promoted);
        server_thread.join().expect("join mock server");
    }

    #[test]
    fn forge_url_normalization_https_domains_lan_http_and_default_host_headers() {
        // Explicit https:// and bare production domains normalize to https:// (8000ms WAN timeout)
        let prod = ForgeHttpClient::new("https://cocursive.com/");
        assert_eq!(prod.base_url(), "https://cocursive.com");
        assert_eq!(prod.timeout().as_millis(), DEFAULT_FORGE_TIMEOUT_MS as u128);

        let bare_domain = ForgeHttpClient::new("cocursive.com");
        assert_eq!(bare_domain.base_url(), "https://cocursive.com");
        assert_eq!(
            normalize_forge_base_url("api.cocursive.com/mesh/"),
            "https://api.cocursive.com/mesh"
        );

        // Bare private/localhost IPs and explicit local/test http:// preserve http://
        assert_eq!(
            ForgeHttpClient::new("127.0.0.1").base_url(),
            "http://127.0.0.1"
        );
        assert_eq!(
            ForgeHttpClient::new("127.0.0.1:8080/").base_url(),
            "http://127.0.0.1:8080"
        );
        assert_eq!(
            ForgeHttpClient::new("10.0.2.2:8080").base_url(),
            "http://10.0.2.2:8080"
        );
        assert_eq!(
            ForgeHttpClient::new("192.168.1.100").base_url(),
            "http://192.168.1.100"
        );
        assert_eq!(
            ForgeHttpClient::new("http://192.168.1.100:8080/").base_url(),
            "http://192.168.1.100:8080"
        );
        assert_eq!(
            ForgeHttpClient::new("10.0.0.42").base_url(),
            "http://10.0.0.42"
        );
        assert_eq!(
            ForgeHttpClient::new("172.20.1.5:8080").base_url(),
            "http://172.20.1.5:8080"
        );
        assert_eq!(
            ForgeHttpClient::new("localhost").base_url(),
            "http://localhost"
        );
        assert_eq!(
            ForgeHttpClient::new("http://forge.test:8080").base_url(),
            "http://forge.test:8080"
        );

        // Public hosts ALWAYS normalize to https:// even with custom ports or accidental http://!
        assert_eq!(
            ForgeHttpClient::new("cocursive.com:8443").base_url(),
            "https://cocursive.com:8443"
        );
        assert_eq!(
            ForgeHttpClient::new("cocursive.com:8080").base_url(),
            "https://cocursive.com:8080"
        );
        assert_eq!(
            ForgeHttpClient::new("api.cocursive.com:8443/v1/").base_url(),
            "https://api.cocursive.com:8443/v1"
        );
        assert_eq!(
            ForgeHttpClient::new("http://cocursive.com").base_url(),
            "https://cocursive.com"
        );
        assert_eq!(
            ForgeHttpClient::new("http://cocursive.com:8443/").base_url(),
            "https://cocursive.com:8443"
        );

        let ep_https_custom =
            parse_forge_endpoint("https://cocursive.com:8443", "/api/apk-forge/job")
                .expect("https:8443 ep");
        assert!(ep_https_custom.is_https);
        assert_eq!(ep_https_custom.port, 8443);
        assert_eq!(ep_https_custom.host_header, "cocursive.com:8443");

        // Default ports (:443 on HTTPS, :80 on HTTP) omit :port from the Host header
        let ep_https =
            parse_forge_endpoint("https://cocursive.com", "/api/apk-forge/job").expect("https ep");
        assert!(ep_https.is_https);
        assert_eq!(ep_https.host, "cocursive.com");
        assert_eq!(ep_https.port, 443);
        assert_eq!(ep_https.host_header, "cocursive.com");
        assert_eq!(ep_https.full_path, "/api/apk-forge/job");

        let ep_https_explicit =
            parse_forge_endpoint("https://cocursive.com:443", "/api/apk-forge/submit")
                .expect("https:443 ep");
        assert_eq!(ep_https_explicit.host_header, "cocursive.com");

        let ep_http_80 =
            parse_forge_endpoint("http://192.168.1.100:80", "/api/apk-forge/job").expect("http:80");
        assert!(!ep_http_80.is_https);
        assert_eq!(ep_http_80.port, 80);
        assert_eq!(ep_http_80.host_header, "192.168.1.100");

        // Non-default custom port retains :port in Host header
        let ep_http_custom = parse_forge_endpoint("http://192.168.1.100:8080", "/api/apk-forge/job")
            .expect("http:8080");
        assert_eq!(ep_http_custom.port, 8080);
        assert_eq!(ep_http_custom.host_header, "192.168.1.100:8080");
    }

    #[test]
    fn miner_pairing_bearer_auth_job_nonce_roundtrip_and_token_masking() {
        // 1. Verify token masking never leaks raw ccw_... secret
        let raw_secret = "ccw_9f8e7d6c5b4a3210secret99";
        let masked = mask_worker_token(raw_secret);
        assert_eq!(masked, "ccw_****et99");
        assert!(!masked.contains("9f8e7d6c"));

        let authed_client_dbg = format!(
            "{:?}",
            ForgeHttpClient::new("https://cocursive.com")
                .with_worker_token(Some(raw_secret.to_string()))
        );
        assert!(authed_client_dbg.contains("ccw_****et99"));
        assert!(!authed_client_dbg.contains(raw_secret));

        // 2. Mock server verifying:
        //    a) POST /api/miner/pair/claim
        //    b) GET /api/miner/worker/status with Authorization: Bearer
        //    c) GET /api/apk-forge/job with Authorization: Bearer + job_id & job_nonce
        //    d) POST /api/apk-forge/submit echoing job_id & job_nonce + returning reward_minted_micro
        //    e) Legacy backward-compat submit without job_id/job_nonce when server omits them
        let g0 = PolicyProgram::baseline_g0();
        let telem = RegimeCell::TranscontinentalMobile.canonical_inputs();
        let eval =
            evaluate_local_anchor_guard(&g0, RegimeCell::TranscontinentalMobile, &telem)
                .expect("eval G0");
        let elite = CellEliteEntry {
            cell: RegimeCell::TranscontinentalMobile,
            telemetry: telem,
            program: g0.clone(),
            active_outputs: eval.outputs,
            anchor_cosine: eval.anchor_cosine,
            effective_tokens_per_sec: eval.effective_tokens_per_sec,
            vm_steps: eval.vm_steps,
            promotions_count: 1,
            samples_ingested: 8,
        };

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind miner mock server");
        let addr = listener.local_addr().expect("local addr");
        let secret_expected = raw_secret.to_string();
        let eval_clone = eval.clone();
        let elite_clone = elite.clone();

        let server_thread = std::thread::spawn(move || {
            let reply_json = |mut sock: std::net::TcpStream, body: String| {
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                sock.write_all(resp.as_bytes()).expect("write HTTP 200");
                drop(sock);
            };

            // (a) POST /api/miner/pair/claim
            let (mut s1, _) = listener.accept().expect("accept pair claim");
            let mut buf = [0u8; 4096];
            let n1 = s1.read(&mut buf).expect("read pair claim");
            let req1 = String::from_utf8_lossy(&buf[..n1]).into_owned();
            assert!(req1.contains("POST /api/miner/pair/claim HTTP/1.1"));
            assert!(req1.contains("\"pairing_code\":\"K9P-4X2\""));
            assert!(req1.contains("\"platform\":\"ANDROID-NDK\""));
            reply_json(
                s1,
                serde_json::json!({
                    "worker_token": secret_expected,
                    "account_handle": "cc1_alex_ro",
                    "device_id": "dev_pixel_01",
                    "label": "Pixel Drawer Node"
                })
                .to_string(),
            );

            // (b) GET /api/miner/worker/status
            let (mut s2, _) = listener.accept().expect("accept worker status");
            let n2 = s2.read(&mut buf).expect("read worker status");
            let req2 = String::from_utf8_lossy(&buf[..n2]).into_owned();
            assert!(req2.contains("GET /api/miner/worker/status HTTP/1.1"));
            assert!(req2.contains(&format!("Authorization: Bearer {secret_expected}")));
            reply_json(
                s2,
                serde_json::json!({
                    "account_handle": "cc1_alex_ro",
                    "device_id": "dev_pixel_01",
                    "device_label": "Pixel Drawer Node",
                    "account_balance_micro": 12_500_000u64,
                    "device_earned_micro": 4_200_000u64,
                    "verified_batches": 84u64,
                    "promotions_won": 2u64,
                    "display_symbol": COMPUTE_TOKEN_SYMBOL
                })
                .to_string(),
            );

            // (c) GET /api/apk-forge/job returning job_id + job_nonce
            let (mut s3, _) = listener.accept().expect("accept forge job");
            let n3 = s3.read(&mut buf).expect("read forge job");
            let req3 = String::from_utf8_lossy(&buf[..n3]).into_owned();
            assert!(req3.contains(&format!("Authorization: Bearer {secret_expected}")));
            reply_json(
                s3,
                serde_json::json!({
                    "weakest_cell": "TranscontinentalMobile",
                    "telemetry": telem,
                    "current_elite": elite_clone,
                    "immutable_anchor_min_cosine": 0.965,
                    "max_vm_steps": 150,
                    "recent_failed_hypotheses": [],
                    "job_id": "job_2026_991",
                    "job_nonce": "nonce_pouc_abc123"
                })
                .to_string(),
            );

            // (d) POST /api/apk-forge/submit echoing job_id + job_nonce + Bearer header
            let (mut s4, _) = listener.accept().expect("accept forge submit");
            let mut big_buf = [0u8; 8192];
            let n4 = s4.read(&mut big_buf).expect("read forge submit");
            let req4 = String::from_utf8_lossy(&big_buf[..n4]).into_owned();
            assert!(req4.contains(&format!("Authorization: Bearer {secret_expected}")));
            assert!(req4.contains("\"job_id\":\"job_2026_991\""));
            assert!(req4.contains("\"job_nonce\":\"nonce_pouc_abc123\""));
            reply_json(
                s4,
                serde_json::json!({
                    "promoted": true,
                    "target_cell": "TranscontinentalMobile",
                    "evaluation": eval_clone,
                    "reject_reason": null,
                    "incumbent_tps": 9.25,
                    "reward_minted_micro": 250_000u64,
                    "account_balance_micro": 12_750_000u64
                })
                .to_string(),
            );

            // (e) Legacy server GET /api/apk-forge/job WITHOUT job_id/job_nonce
            let (mut s5, _) = listener.accept().expect("accept legacy job");
            let _ = s5.read(&mut buf);
            reply_json(
                s5,
                serde_json::json!({
                    "weakest_cell": "TranscontinentalMobile",
                    "telemetry": telem,
                    "current_elite": elite,
                    "immutable_anchor_min_cosine": 0.965,
                    "max_vm_steps": 150,
                    "recent_failed_hypotheses": []
                })
                .to_string(),
            );

            // (f) Legacy POST /api/apk-forge/submit must omit job_id and job_nonce
            let (mut s6, _) = listener.accept().expect("accept legacy submit");
            let n6 = s6.read(&mut big_buf).expect("read legacy submit");
            let req6 = String::from_utf8_lossy(&big_buf[..n6]).into_owned();
            assert!(!req6.contains("\"job_id\""));
            assert!(!req6.contains("\"job_nonce\""));
            reply_json(
                s6,
                serde_json::json!({
                    "promoted": false,
                    "target_cell": "TranscontinentalMobile",
                    "evaluation": eval,
                    "reject_reason": null,
                    "incumbent_tps": 47.8
                })
                .to_string(),
            );
        });

        let mut client = ForgeHttpClient::new(format!("http://{addr}"));
        let claim = client
            .claim_pairing_code("k9p-4x2", "Pixel_7_arm64-v8a", "ANDROID-NDK")
            .expect("claim pairing code");
        assert_eq!(claim.account_handle, "cc1_alex_ro");
        assert_eq!(claim.device_id, "dev_pixel_01");
        assert!(!format!("{claim:?}").contains(raw_secret));

        client.set_worker_token(Some(claim.worker_token));
        let status = client.fetch_worker_status().expect("fetch worker status");
        assert_eq!(status.account_balance_micro, 12_500_000);
        assert_eq!(status.device_earned_micro, 4_200_000);
        assert_eq!(status.verified_batches, 84);
        assert_eq!(status.promotions_won, 2);
        assert_eq!(status.display_symbol, "Ŧ");

        let job = client.fetch_job().expect("fetch PoUC job");
        assert_eq!(job.job_id.as_deref(), Some("job_2026_991"));
        assert_eq!(job.job_nonce.as_deref(), Some("nonce_pouc_abc123"));

        let sub = client
            .submit_winning_policy(RegimeCell::TranscontinentalMobile, &g0)
            .expect("submit PoUC candidate");
        assert!(sub.promoted);
        assert_eq!(sub.reward_minted_micro, Some(250_000));
        assert_eq!(sub.account_balance_micro, Some(12_750_000));

        // Verify legacy job clears challenge and omits job_id/job_nonce on submit
        let legacy_job = client.fetch_job().expect("fetch legacy job");
        assert!(legacy_job.job_id.is_none());
        let legacy_sub = client
            .submit_winning_policy(RegimeCell::TranscontinentalMobile, &g0)
            .expect("submit legacy candidate");
        assert!(!legacy_sub.promoted);
        assert!(legacy_sub.reward_minted_micro.is_none());

        server_thread.join().expect("join miner mock server");
    }

    #[test]
    fn grammar_constrained_synthesizer_emits_100pct_valid_programs_across_ring() {
        let tmp_dir = std::env::temp_dir().join("aethermesh_apk_test_m3_synth");
        let _ = std::fs::create_dir_all(&tmp_dir);
        let vault_path = tmp_dir.join("qwen25_synth_test.gguf");

        let mut p1 = VirtualPhoneNode::spawn(
            "p1-1gb",
            1024,
            240,
            32,
            "MT6737",
            &vault_path,
            16,
            64,
            QWEN25_VOCAB_SIZE,
            RING_BENCHMARK_SEED,
        )
        .expect("p1");
        let mut p2 = VirtualPhoneNode::spawn(
            "p2-4gb",
            4096,
            2000,
            64,
            "Snapdragon 778G",
            &vault_path,
            16,
            64,
            QWEN25_VOCAB_SIZE,
            RING_BENCHMARK_SEED,
        )
        .expect("p2");

        let peers = vec![p1.beacon.clone(), p2.beacon.clone()];
        let ring = CollaborativeLanRing::connect(
            &peers,
            &vault_path,
            16,
            64,
            QWEN25_VOCAB_SIZE,
            RING_BENCHMARK_SEED,
        )
        .expect("connect 2-phone ring");

        let mut synth = CollaborativePolicySynthesizer::new(RING_BENCHMARK_SEED);
        synth.ingest_failed_hypotheses(&[FailedHypothesis {
            policy_id: "prior-2bit".to_string(),
            target_cell: RegimeCell::TranscontinentalMobile,
            reason: AnchorRejectReason::CosineBelowAnchor {
                measured: 0.92,
                minimum: 0.965,
            },
            measured_cosine: Some(0.92),
            measured_tps: None,
            vm_steps: 5,
        }]);

        for _ in 0..8 {
            let bundle = synth
                .propose_next_with_ring(&ring, Some(RegimeCell::TranscontinentalMobile))
                .expect("synthesize grammar-constrained proposal");
            assert!(bundle.canary_verdict.passed);
            let (outputs, steps) = bundle
                .program
                .evaluate(&RegimeCell::TranscontinentalMobile.canonical_inputs())
                .expect("100% syntactically & numerically valid Policy VM execution");
            assert!(steps <= 150);
            assert_ne!(
                outputs.quant_bits, 2,
                "negative-constraint filter must mask out rejected 2-bit quantization"
            );
        }

        p1.shutdown();
        p2.shutdown();
        let _ = std::fs::remove_file(&vault_path);
    }

    #[test]
    fn bearer_token_suppressed_on_non_loopback_cleartext_http_and_allowed_on_https_or_loopback() {
        let secret = "ccw_live_secret_token_do_not_leak_over_lan";

        // 1. HTTPS endpoints (default & custom port, public & private) allow Bearer auth.
        for https_url in [
            "https://cocursive.com",
            "cocursive.com:8443",
            "https://192.168.1.50:8443",
        ] {
            let client = ForgeHttpClient::new(https_url).with_worker_token(Some(secret.to_string()));
            let ep = parse_forge_endpoint(client.base_url(), "/api/apk-forge/job").expect("ep");
            assert!(ep.is_https);
            assert!(endpoint_allows_bearer_token(&ep));
            let req = client.build_http11_request(&ep, "GET", None, true);
            assert!(
                req.contains(&format!("Authorization: Bearer {secret}\r\n")),
                "HTTPS endpoint {} must include Bearer header",
                client.base_url()
            );
        }

        // 2. Approved loopback cleartext HTTP endpoints (`127.0.0.1`, `localhost`, `10.0.2.2`, `[::1]`) allow Bearer auth.
        for loopback_url in [
            "http://127.0.0.1:8080",
            "http://localhost:8080",
            "http://10.0.2.2:8080",
            "http://[::1]:8080",
        ] {
            let client =
                ForgeHttpClient::new(loopback_url).with_worker_token(Some(secret.to_string()));
            let ep = parse_forge_endpoint(client.base_url(), "/api/apk-forge/job").expect("ep");
            assert!(!ep.is_https);
            assert!(endpoint_allows_bearer_token(&ep));
            let req = client.build_http11_request(&ep, "GET", None, true);
            assert!(
                req.contains(&format!("Authorization: Bearer {secret}\r\n")),
                "Loopback endpoint {} must allow Bearer header for local dev/emulator",
                client.base_url()
            );
        }

        // 3. Non-loopback cleartext HTTP endpoints (RFC1918 LAN IPs, non-10.0.2.2 10.x, .local, .test)
        //    MUST suppress `Authorization: Bearer` on Forge requests and refuse `fetch_worker_status`.
        for lan_cleartext_url in [
            "http://192.168.1.50:8080",
            "192.168.0.12:8080",
            "http://10.0.0.42:8080",
            "http://10.0.2.3:8080",
            "http://172.20.1.5:8080",
            "http://phone-anchor.local:8080",
            "http://forge.test:8080",
        ] {
            let client =
                ForgeHttpClient::new(lan_cleartext_url).with_worker_token(Some(secret.to_string()));
            let ep = parse_forge_endpoint(client.base_url(), "/api/apk-forge/job").expect("ep");
            assert!(!ep.is_https);
            assert!(!endpoint_allows_bearer_token(&ep));

            let job_req = client.build_http11_request(&ep, "GET", None, true);
            assert!(
                !job_req.to_ascii_lowercase().contains("authorization:"),
                "Cleartext non-loopback {} must suppress Authorization header",
                client.base_url()
            );
            assert!(
                !job_req.contains(secret),
                "Cleartext non-loopback {} must never leak worker_token",
                client.base_url()
            );

            let status_err = client
                .fetch_worker_status()
                .expect_err("fetch_worker_status must refuse cleartext non-loopback HTTP");
            assert!(status_err.contains("refusing to transmit Authorization: Bearer"));
        }

        // Also guard raw manual `http://cocursive.com` ParsedForgeEndpoint even if normalize_forge_base_url was bypassed.
        let raw_public_http_ep =
            parse_forge_endpoint("http://cocursive.com:8080", "/api/apk-forge/submit")
                .expect("raw public http ep");
        assert!(!endpoint_allows_bearer_token(&raw_public_http_ep));
        let dummy_client =
            ForgeHttpClient::new("https://cocursive.com").with_worker_token(Some(secret.to_string()));
        let raw_req =
            dummy_client.build_http11_request(&raw_public_http_ep, "POST", Some("{}"), true);
        assert!(!raw_req.contains(secret));
        assert!(!raw_req.to_ascii_lowercase().contains("authorization:"));
    }

    struct MockHttpDuplex {
        inbound: std::io::Cursor<Vec<u8>>,
        outbound: Vec<u8>,
    }

    impl MockHttpDuplex {
        fn new(response_wire: Vec<u8>) -> Self {
            Self {
                inbound: std::io::Cursor::new(response_wire),
                outbound: Vec::new(),
            }
        }
    }

    impl Read for MockHttpDuplex {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            self.inbound.read(buf)
        }
    }

    impl Write for MockHttpDuplex {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.outbound.extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn http_response_cap_aborts_oversized_content_length_streaming_and_chunked_payloads() {
        assert_eq!(MAX_HTTP_RESPONSE_BYTES, 256 * 1024);

        // 1. Valid compact response (< 256 KiB) succeeds for both Content-Length and chunked.
        let ok_chunked = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nF\r\n{\"status\":\"ok\"}\r\n0\r\n\r\n".to_vec();
        let mut s_ok = MockHttpDuplex::new(ok_chunked);
        let (code, body) =
            exchange_http11_over_stream(&mut s_ok, b"GET / HTTP/1.1\r\n\r\n").expect("valid chunked");
        assert_eq!(code, 200);
        assert_eq!(body, "{\"status\":\"ok\"}");

        // 2. Oversized Content-Length (both 300 KiB and >4 GiB 32-bit usize overflow attempt) aborts immediately on headers!
        for bad_clen in ["300000", "10737418240"] {
            let hdr_only = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {bad_clen}\r\n\r\n{{\"tiny\":1}}"
            )
            .into_bytes();
            let mut s_clen = MockHttpDuplex::new(hdr_only);
            let err = exchange_http11_over_stream(&mut s_clen, b"GET / HTTP/1.1\r\n\r\n")
                .expect_err("oversized Content-Length must abort early");
            assert!(
                err.contains("MAX_HTTP_RESPONSE_BYTES"),
                "unexpected error for Content-Length {bad_clen}: {err}"
            );
        }

        // 3. Unbounded connection-close stream (> 256 KiB without Content-Length) over real TCP socket aborts cleanly.
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind oversized mock server");
        let addr = listener.local_addr().expect("addr");
        let server_thread = std::thread::spawn(move || {
            let (mut sock, _) = listener.accept().expect("accept");
            let mut req_buf = [0u8; 1024];
            let _ = sock.read(&mut req_buf);
            let _ = sock.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n");
            let block = [b'A'; 8192];
            // Attempt to stream 320 KiB; client will abort & close early right at 256 KiB.
            for _ in 0..40 {
                if sock.write_all(&block).is_err() {
                    break;
                }
            }
        });

        let mut client = ForgeHttpClient::new(format!("http://{addr}"));
        let stream_err = client
            .fetch_job()
            .expect_err("unbounded >256 KiB TCP response must abort");
        assert!(
            stream_err.contains("MAX_HTTP_RESPONSE_BYTES"),
            "unexpected streaming cap error: {stream_err}"
        );
        server_thread.join().expect("join oversized server");

        // 4. Poisoned chunked transfer header advertising 0x50000 (320 KiB) in a tiny packet aborts before allocating.
        let poisoned_chunk =
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n50000\r\n{\"poison\":true}\r\n0\r\n\r\n"
                .to_vec();
        let mut s_chunk = MockHttpDuplex::new(poisoned_chunk);
        let chunk_err = exchange_http11_over_stream(&mut s_chunk, b"GET / HTTP/1.1\r\n\r\n")
            .expect_err("poisoned >256 KiB chunked size must abort");
        assert!(chunk_err.contains("MAX_HTTP_RESPONSE_BYTES"));
    }

    #[test]
    fn synthesizer_never_resubmits_incumbent_program_and_evolves_distinct_candidates_across_ticks() {
        let tmp_dir = std::env::temp_dir().join("aethermesh_apk_test_distinct_anti_farm");
        let _ = std::fs::create_dir_all(&tmp_dir);
        let vault_path = tmp_dir.join("qwen25_distinct_test.gguf");

        let mut p1 = VirtualPhoneNode::spawn(
            "p1-1gb-af",
            1024,
            240,
            32,
            "MT6737",
            &vault_path,
            16,
            64,
            QWEN25_VOCAB_SIZE,
            RING_BENCHMARK_SEED,
        )
        .expect("p1");
        let mut p2 = VirtualPhoneNode::spawn(
            "p2-4gb-af",
            4096,
            2000,
            64,
            "Snapdragon 778G",
            &vault_path,
            16,
            64,
            QWEN25_VOCAB_SIZE,
            RING_BENCHMARK_SEED,
        )
        .expect("p2");

        let peers = vec![p1.beacon.clone(), p2.beacon.clone()];
        let ring = CollaborativeLanRing::connect(
            &peers,
            &vault_path,
            16,
            64,
            QWEN25_VOCAB_SIZE,
            RING_BENCHMARK_SEED,
        )
        .expect("connect ring");

        let mut synth = CollaborativePolicySynthesizer::new(RING_BENCHMARK_SEED);
        let telem = RegimeCell::TranscontinentalMobile.canonical_inputs();

        // Seed an incumbent elite produced by the exact same synthesizer seed & grammar (worst-case collision test!),
        // with server generation = 42.
        let mut clone_synth = CollaborativePolicySynthesizer::new(RING_BENCHMARK_SEED);
        let seed_bundle = clone_synth
            .propose_next_with_ring(&ring, Some(RegimeCell::TranscontinentalMobile))
            .expect("seed bundle");
        let seed_eval = seed_bundle.local_eval.expect("seed eval");
        let mut incumbent = CellEliteEntry {
            cell: RegimeCell::TranscontinentalMobile,
            telemetry: telem,
            program: PolicyProgram {
                generation: 42,
                ..seed_bundle.program
            },
            active_outputs: seed_eval.outputs,
            anchor_cosine: seed_eval.anchor_cosine,
            effective_tokens_per_sec: seed_eval.effective_tokens_per_sec,
            vm_steps: seed_eval.vm_steps,
            promotions_count: 3,
            samples_ingested: 19,
        };

        let mut seen_hashes = std::collections::BTreeSet::new();
        seen_hashes.insert(hash_vm_instructions(&incumbent.program.instructions));

        for tick in 0..16u32 {
            synth.observe_incumbent_elite(&incumbent);
            let bundle = synth
                .propose_next_with_ring(&ring, Some(RegimeCell::TranscontinentalMobile))
                .expect("propose distinct candidate");
            assert!(bundle.canary_verdict.passed);
            assert_ne!(
                bundle.program.instructions, incumbent.program.instructions,
                "tick {tick} must never resubmit incumbent current_elite.program.instructions verbatim"
            );
            assert_ne!(bundle.program.policy_id, incumbent.program.policy_id);
            assert!(
                bundle.program.generation > incumbent.program.generation,
                "candidate generation {} must advance past incumbent generation {}",
                bundle.program.generation,
                incumbent.program.generation
            );

            let h = hash_vm_instructions(&bundle.program.instructions);
            assert!(
                seen_hashes.insert(h),
                "tick {tick} emitted duplicate PolicyProgram bytecode across ticks"
            );

            let ev = evaluate_local_anchor_guard(
                &bundle.program,
                RegimeCell::TranscontinentalMobile,
                &telem,
            )
            .expect("distinct mutated candidate must remain 100% Anchor-valid");
            assert!(ev.anchor_cosine >= IMMUTABLE_ANCHOR_MIN_COSINE);
            assert!(ev.vm_steps <= 150);

            // Simulate server promoting every 3rd candidate to stress dynamic incumbent rotation.
            if tick % 3 == 1 {
                incumbent.program = bundle.program;
                incumbent.active_outputs = ev.outputs;
                incumbent.effective_tokens_per_sec = ev.effective_tokens_per_sec;
            }
        }

        p1.shutdown();
        p2.shutdown();
        let _ = std::fs::remove_file(&vault_path);
    }
}
