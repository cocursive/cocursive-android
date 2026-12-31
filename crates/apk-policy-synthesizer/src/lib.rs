// /crates/apk-policy-synthesizer/src/lib.rs
pub mod evolutionary_dsl;
pub mod forge_client;

#[cfg(test)]
mod tests {
    use crate::evolutionary_dsl::{
        encode_decode_fwht_sign_coherent, evaluate_local_anchor_guard, fwht_inplace,
        hash_vm_instructions, prune_candidate_dead_stores, select_adaptive_quant_bits,
        simplify_and_prune_vm_instructions, AnchorRejectReason, CellEliteEntry,
        CollaborativePolicySynthesizer, FailedHypothesis, NegativeConstraintFilter, PolicyInputs,
        PolicyProgram, RegimeCell, SynthesizedAstGenome, VmOp, IMMUTABLE_ANCHOR_MIN_COSINE,
        RING_BENCHMARK_SEED,
    };
    use crate::forge_client::{
        endpoint_allowed_by_android_network_policy, endpoint_allows_bearer_token,
        exchange_http11_over_stream, is_trusted_update_https_url, mask_worker_token,
        normalize_forge_base_url, parse_apk_update_manifest, parse_forge_endpoint, ForgeHttpClient,
        NegotiatedForgeSchema, COMPUTE_TOKEN_SYMBOL, DEFAULT_FORGE_TIMEOUT_MS, FORGE_USER_AGENT,
        MAX_HTTP_RESPONSE_BYTES,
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

        // Bare strict loopback IPs (`127.0.0.1`, `localhost`, `[::1]`) default to http://;
        // bare RFC1918 LAN IPs (`10.0.2.2`, `192.168.x`, `10.x`, `172.16-31.x`) normalize safely to https://!
        assert_eq!(
            ForgeHttpClient::new("127.0.0.1").base_url(),
            "http://127.0.0.1"
        );
        assert_eq!(
            ForgeHttpClient::new("127.0.0.1:8080/").base_url(),
            "http://127.0.0.1:8080"
        );
        assert_eq!(
            ForgeHttpClient::new("[::1]:8080/").base_url(),
            "http://[::1]:8080"
        );
        assert_eq!(
            ForgeHttpClient::new("10.0.2.2:8080").base_url(),
            "https://10.0.2.2:8080"
        );
        assert_eq!(
            ForgeHttpClient::new("192.168.1.100").base_url(),
            "https://192.168.1.100"
        );
        assert_eq!(
            ForgeHttpClient::new("http://192.168.1.100:8080/").base_url(),
            "http://192.168.1.100:8080"
        );
        assert_eq!(
            ForgeHttpClient::new("10.0.0.42").base_url(),
            "https://10.0.0.42"
        );
        assert_eq!(
            ForgeHttpClient::new("172.20.1.5:8080").base_url(),
            "https://172.20.1.5:8080"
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
                    "account_handle": "cc1_miner_demo",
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
                    "account_handle": "cc1_miner_demo",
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
        assert_eq!(claim.account_handle, "cc1_miner_demo");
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

        // 2. Approved strict host-loopback cleartext HTTP endpoints (`127.0.0.1`, `localhost`, `[::1]`) allow Bearer auth.
        for loopback_url in [
            "http://127.0.0.1:8080",
            "http://localhost:8080",
            "http://[::1]:8080",
        ] {
            let client =
                ForgeHttpClient::new(loopback_url).with_worker_token(Some(secret.to_string()));
            let ep = parse_forge_endpoint(client.base_url(), "/api/apk-forge/job").expect("ep");
            assert!(!ep.is_https);
            assert!(endpoint_allows_bearer_token(&ep));
            assert!(endpoint_allowed_by_android_network_policy(&ep));
            let req = client.build_http11_request(&ep, "GET", None, true);
            assert!(
                req.contains(&format!("Authorization: Bearer {secret}\r\n")),
                "Loopback endpoint {} must allow Bearer header for local dev",
                client.base_url()
            );
        }

        // 3. Non-loopback cleartext HTTP endpoints (including `10.0.2.2`, RFC1918 LAN IPs, `.localhost` subdomains, `.local`, `.test`)
        //    MUST suppress `Authorization: Bearer`, fail Android network_security_config check, and refuse `fetch_worker_status` & `claim_pairing_code`.
        for lan_cleartext_url in [
            "http://10.0.2.2:8080",
            "http://192.168.1.50:8080",
            "http://192.168.0.12:8080",
            "http://10.0.0.42:8080",
            "http://10.0.2.3:8080",
            "http://172.20.1.5:8080",
            "http://evil.localhost:8080",
            "http://phone-anchor.local:8080",
            "http://forge.test:8080",
        ] {
            let client =
                ForgeHttpClient::new(lan_cleartext_url).with_worker_token(Some(secret.to_string()));
            let ep = parse_forge_endpoint(client.base_url(), "/api/apk-forge/job").expect("ep");
            assert!(!ep.is_https);
            assert!(!endpoint_allows_bearer_token(&ep));
            assert!(!endpoint_allowed_by_android_network_policy(&ep));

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

            let claim_err = client
                .claim_pairing_code("K9P-4X2", "Pixel", "ANDROID-NDK")
                .expect_err("claim_pairing_code must refuse cleartext non-loopback HTTP");
            assert!(claim_err.contains("refusing to claim worker_token"));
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

    #[test]
    fn sign_coherent_fwht_matches_server_weighting_and_cuts_feedback_on_sign_inversion() {
        // 1. Verify Radix-4 fwht_inplace is an exact orthonormal involution.
        let orig: Vec<f32> = (0..64)
            .map(|i| ((i as f32) * 0.37).sin() * if i == 7 { 25.0 } else { 1.0 })
            .collect();
        let mut buf = orig.clone();
        fwht_inplace(&mut buf);
        fwht_inplace(&mut buf);
        for (&a, &b) in orig.iter().zip(buf.iter()) {
            assert!((a - b).abs() < 1e-5, "FWHT involution mismatch: {a} vs {b}");
        }

        // 2. Verify sign-coherent error feedback cuts strictly to 0.0 when x * prev_input <= 0
        //    and applies `beta * (|x| / (|x| + 1.25 * |x - prev| + 1e-7)) * err` when x * prev > 0.
        let dim = 32usize;
        let beta = 0.75f32;
        let step1: Vec<f32> = (0..dim)
            .map(|i| if i % 2 == 0 { 2.4 + (i as f32) * 0.1 } else { -1.8 - (i as f32) * 0.05 })
            .collect();

        let mut err_sc = vec![0.0f32; dim];
        let mut prev_sc = vec![0.0f32; dim];
        let _dec1 = encode_decode_fwht_sign_coherent(&step1, &mut err_sc, &mut prev_sc, beta, 4);
        assert_eq!(prev_sc, step1);
        assert!(
            err_sc.iter().any(|e| e.abs() > 1e-4),
            "4-bit step 1 must leave non-zero quantization residual in error_buf"
        );

        // Step 2A: Invert every channel's sign (`x * prev < 0`) -> `w` MUST be 0.0 everywhere,
        // meaning output must match a fresh zero-error-buf encode of `step2_flipped`!
        let step2_flipped: Vec<f32> = step1.iter().map(|&v| -0.9 * v).collect();
        let mut err_flip = err_sc.clone();
        let mut prev_flip = prev_sc.clone();
        let dec_flipped =
            encode_decode_fwht_sign_coherent(&step2_flipped, &mut err_flip, &mut prev_flip, beta, 4);

        let mut zero_err = vec![0.0f32; dim];
        let mut zero_prev = vec![0.0f32; dim];
        let dec_fresh =
            encode_decode_fwht_sign_coherent(&step2_flipped, &mut zero_err, &mut zero_prev, beta, 4);
        assert_eq!(
            dec_flipped, dec_fresh,
            "sign-inverted channels must cut feedback weight w to 0.0"
        );

        // Step 2B: Same-sign continuation (`x * prev > 0`) -> weighted feedback actively reduces cumulative error!
        let step2_coherent: Vec<f32> = step1.iter().map(|&v| 0.95 * v).collect();
        let mut err_coh = err_sc;
        let mut prev_coh = prev_sc;
        let dec_coherent = encode_decode_fwht_sign_coherent(
            &step2_coherent,
            &mut err_coh,
            &mut prev_coh,
            beta,
            4,
        );
        let mut zero_err2 = vec![0.0f32; dim];
        let mut zero_prev2 = vec![0.0f32; dim];
        let dec_uncorrected = encode_decode_fwht_sign_coherent(
            &step2_coherent,
            &mut zero_err2,
            &mut zero_prev2,
            0.0,
            4,
        );
        assert_ne!(
            dec_coherent, dec_uncorrected,
            "same-sign channels must apply non-zero sign-coherent error feedback"
        );
    }

    #[test]
    fn dead_store_pruning_eliminates_overwritten_r10_to_r14_outputs_and_preserves_semantics() {
        let unpruned = vec![
            // Dead early writes to all 5 output registers r10..=r14 and scratch r5..r9, r15:
            VmOp::LoadConst { dst: 10, val: 4.0 },
            VmOp::LoadConst { dst: 11, val: 0.25 },
            VmOp::Clamp {
                dst: 12,
                src: 0,
                lo: 90.0,
                hi: 300.0,
            },
            VmOp::LoadConst { dst: 13, val: 5.0 },
            VmOp::LoadConst {
                dst: 14,
                val: 0.990,
            },
            VmOp::Mul { dst: 6, a: 0, b: 1 },
            VmOp::LoadConst {
                dst: 15,
                val: 999.0,
            },
            VmOp::RepeatBlock { span: 2, count: 0 }, // No-op zero-count RepeatBlock
            // Live read-modify-write chain on r10 (4.0 + 4.0 = 8.0) -> MUST be preserved!
            VmOp::LoadConst { dst: 10, val: 4.0 },
            VmOp::Add {
                dst: 10,
                a: 10,
                b: 10,
            },
            VmOp::Move { dst: 10, src: 10 }, // Identity move -> MUST be pruned!
            // Redundant SelectGt on r11 where both branches equal constant 0.52 -> folds to LoadConst!
            VmOp::LoadConst { dst: 11, val: 0.52 },
            VmOp::LoadConst { dst: 5, val: 0.52 },
            VmOp::LoadConst { dst: 15, val: 90.0 },
            VmOp::SelectGt {
                dst: 11,
                lhs: 0,
                rhs: 15,
                if_true: 5,
                if_false: 11,
            },
            // Final live definitions for r12, r13, r14 (overwriting earlier r12..r14 dead stores):
            VmOp::Clamp {
                dst: 12,
                src: 0,
                lo: 80.0,
                hi: 450.0,
            },
            VmOp::LoadConst { dst: 13, val: 14.0 },
            VmOp::LoadConst {
                dst: 14,
                val: 0.978,
            },
        ];

        let prog_raw = PolicyProgram {
            policy_id: "raw-dead-stores".to_string(),
            generation: 7,
            author: "test".to_string(),
            instructions: unpruned.clone(),
        };
        let mut prog_pruned = prog_raw.clone();
        prune_candidate_dead_stores(&mut prog_pruned);

        assert_eq!(
            prog_pruned.instructions.len(),
            6,
            "expected exactly 6 live instructions after pruning r10..r14 dead stores, got {}: {:?}",
            prog_pruned.instructions.len(),
            prog_pruned.instructions
        );
        assert!(prog_pruned.instructions.len() < unpruned.len());

        // Verify bit-identical VM outputs across all 4 regime profiles with strictly fewer VM steps!
        for cell in RegimeCell::ALL {
            let inp = cell.canonical_inputs();
            let (out_raw, steps_raw) = prog_raw.evaluate(&inp).expect("eval raw");
            let (out_pruned, steps_pruned) = prog_pruned.evaluate(&inp).expect("eval pruned");
            assert_eq!(out_raw, out_pruned, "pruning altered outputs on {cell:?}");
            assert_eq!(out_pruned.quant_bits, 8);
            assert!((out_pruned.error_beta - 0.52).abs() < 1e-6);
            assert!(steps_pruned < steps_raw);
        }

        // Also ensure direct simplify_and_prune_vm_instructions prunes consecutive r10..r14 overwrites to 1 op each.
        let minimal = simplify_and_prune_vm_instructions(vec![
            VmOp::LoadConst { dst: 10, val: 4.0 },
            VmOp::LoadConst { dst: 10, val: 6.0 },
        ]);
        assert_eq!(minimal, vec![VmOp::LoadConst { dst: 10, val: 6.0 }]);
    }

    #[test]
    fn adaptive_quant_bits_beta_search_space_and_live_job_telemetry_override_canonical_fallback() {
        // 1. Adaptive {4, 6, 8}-bit selection responds to bandwidth & RTT without fixed 75% 6-bit bias.
        let low_up = PolicyInputs {
            rtt_ms: 190.0,
            jitter_ms: 40.0,
            upload_mbps: 5.5,
            free_ram_mb: 512.0,
            ema_accept_rate: 0.72,
        };
        let high_bw_lan = PolicyInputs {
            rtt_ms: 9.0,
            jitter_ms: 1.5,
            upload_mbps: 240.0,
            free_ram_mb: 2048.0,
            ema_accept_rate: 0.80,
        };
        assert_eq!(select_adaptive_quant_bits(&low_up, 0.20), 4.0);
        assert_eq!(select_adaptive_quant_bits(&low_up, 0.70), 6.0);
        assert_eq!(select_adaptive_quant_bits(&low_up, 0.92), 8.0);
        assert_eq!(select_adaptive_quant_bits(&high_bw_lan, 0.20), 8.0);
        assert_eq!(select_adaptive_quant_bits(&high_bw_lan, 0.60), 6.0);
        assert_eq!(select_adaptive_quant_bits(&high_bw_lan, 0.90), 4.0);

        // 2. Live telemetry (`> 0`) overrides canonical_inputs, while missing/zero/negative falls back to canonical_inputs.
        let mut synth = CollaborativePolicySynthesizer::new(RING_BENCHMARK_SEED);
        assert_eq!(
            synth.active_telemetry_for_cell(RegimeCell::ConstrainedUpload),
            RegimeCell::ConstrainedUpload.canonical_inputs()
        );

        let live_fiber_like = PolicyInputs {
            rtt_ms: 12.0,
            jitter_ms: 2.0,
            upload_mbps: 180.0,
            free_ram_mb: 3072.0,
            ema_accept_rate: 0.82,
        };
        synth.observe_job_telemetry(RegimeCell::ConstrainedUpload, Some(live_fiber_like));
        assert_eq!(
            synth.active_telemetry_for_cell(RegimeCell::ConstrainedUpload),
            live_fiber_like
        );

        // Probing surrogate sensitivity with 180 Mbps live telemetry can upgrade from 4-bit to 6/8-bit
        // and keeps error_beta inside `[0.10, 0.88]`.
        let mut seed_genome = SynthesizedAstGenome::default_anchor();
        seed_genome.q_bits = 4.0;
        seed_genome.error_beta = 0.22;
        let probed =
            synth.probe_surrogate_sensitivity(RegimeCell::ConstrainedUpload, seed_genome);
        assert!(
            (0.10..=0.88).contains(&probed.error_beta),
            "error_beta {} escaped [0.10, 0.88]",
            probed.error_beta
        );
        assert!(probed.q_bits >= 6.0);

        // Invalid (0.0 or negative) telemetry must fall back cleanly to canonical_inputs.
        synth.observe_job_telemetry(
            RegimeCell::ConstrainedUpload,
            Some(PolicyInputs::zero()),
        );
        assert_eq!(
            synth.active_telemetry_for_cell(RegimeCell::ConstrainedUpload),
            RegimeCell::ConstrainedUpload.canonical_inputs()
        );
    }

    #[test]
    fn forge_http_client_sends_v045_user_agent_reuses_keepalive_socket_and_retries_on_idle_drop() {
        assert_eq!(FORGE_USER_AGENT, "CoCursive-Android-NDK/0.4.5");
        assert_eq!(
            FORGE_USER_AGENT,
            format!("CoCursive-Android-NDK/{}", env!("CARGO_PKG_VERSION"))
        );

        let g0 = PolicyProgram::baseline_g0();
        let telem = RegimeCell::RegionalCellular.canonical_inputs();
        let eval =
            evaluate_local_anchor_guard(&g0, RegimeCell::RegionalCellular, &telem).expect("eval");
        let elite = CellEliteEntry {
            cell: RegimeCell::RegionalCellular,
            telemetry: telem,
            program: g0.clone(),
            active_outputs: eval.outputs,
            anchor_cosine: eval.anchor_cosine,
            effective_tokens_per_sec: eval.effective_tokens_per_sec,
            vm_steps: eval.vm_steps,
            promotions_count: 1,
            samples_ingested: 6,
        };

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind keep-alive mock server");
        let addr = listener.local_addr().expect("addr");
        let accept_counter = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let accept_counter_srv = std::sync::Arc::clone(&accept_counter);

        let server_thread = std::thread::spawn(move || {
            // Connection #1 handles TWO sequential HTTP/1.1 Keep-Alive requests on the SAME socket,
            // then simulates Caddy closing the idle socket before Request #3!
            let (mut conn1, _) = listener.accept().expect("accept conn 1");
            accept_counter_srv.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let mut buf = [0u8; 8192];

            // Request 1 on conn1: GET /api/apk-forge/job
            let n1 = conn1.read(&mut buf).expect("read req 1");
            let req1 = String::from_utf8_lossy(&buf[..n1]);
            assert!(req1.contains("User-Agent: CoCursive-Android-NDK/0.4.5\r\n"));
            assert!(req1.contains("Connection: keep-alive\r\n"));
            let job_body = serde_json::json!({
                "weakest_cell": "RegionalCellular",
                "telemetry": telem,
                "current_elite": elite,
                "immutable_anchor_min_cosine": 0.965,
                "max_vm_steps": 150,
                "recent_failed_hypotheses": []
            })
            .to_string();
            let resp1 = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: keep-alive\r\n\r\n{job_body}",
                job_body.len()
            );
            conn1.write_all(resp1.as_bytes()).expect("write resp 1");
            conn1.flush().expect("flush resp 1");

            // Request 2 on THE SAME conn1: POST /api/apk-forge/submit (zero new TCP accept!)
            let n2 = conn1.read(&mut buf).expect("read req 2 on reused keep-alive socket");
            assert!(n2 > 0, "client must reuse keep-alive conn1 for second request");
            let req2 = String::from_utf8_lossy(&buf[..n2]);
            assert!(req2.contains("POST /api/apk-forge/submit HTTP/1.1"));
            assert!(req2.contains("User-Agent: CoCursive-Android-NDK/0.4.5\r\n"));
            let sub_body = serde_json::json!({
                "promoted": false,
                "target_cell": "RegionalCellular",
                "evaluation": eval,
                "reject_reason": null,
                "incumbent_tps": 35.0
            })
            .to_string();
            let resp2 = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: keep-alive\r\n\r\n{sub_body}",
                sub_body.len()
            );
            conn1.write_all(resp2.as_bytes()).expect("write resp 2");
            conn1.flush().expect("flush resp 2");

            // Simulate server/Caddy closing the idle socket while client still has it pooled!
            drop(conn1);

            // Connection #2: Client must transparently reconnect (1 automatic retry) for Request 3!
            let (mut conn2, _) = listener.accept().expect("accept conn 2 after idle close");
            accept_counter_srv.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let n3 = conn2.read(&mut buf).expect("read req 3 on reconnected socket");
            let req3 = String::from_utf8_lossy(&buf[..n3]);
            assert!(req3.contains("GET /api/apk-forge/job HTTP/1.1"));
            conn2.write_all(resp1.as_bytes()).expect("write resp 3");
        });

        let mut client = ForgeHttpClient::new(format!("http://{addr}"));
        let _j1 = client.fetch_job().expect("req 1 fetch_job");
        assert!(client.has_pooled_connection());
        let _s2 = client
            .submit_winning_policy(RegimeCell::RegionalCellular, &g0)
            .expect("req 2 submit over reused keep-alive socket");
        assert!(client.has_pooled_connection());
        let _j3 = client
            .fetch_job()
            .expect("req 3 fetch_job must succeed via transparent 1-retry reconnect");

        server_thread.join().expect("join keep-alive server");
        assert_eq!(
            accept_counter.load(std::sync::atomic::Ordering::SeqCst),
            2,
            "3 HTTP requests (2 keep-alive + 1 post-drop reconnect) must use exactly 2 TCP accepts"
        );
    }

    #[test]
    fn update_checker_manifest_parser_enforces_https_domain_allowlist_and_sha256_integrity() {
        let valid_sha = "a1b2c3d4e5f60718293a4b5c6d7e8f90112233445566778899aabbccddeeff00";
        let manifest_v10 = serde_json::json!({
            "version_code": 10,
            "version_name": "0.4.5",
            "download_url": "https://cocursive.com/AetherMesh-Optimizer.apk",
            "github_release_url": "https://github.com/cocursive/aethermesh-optimizer/releases/tag/v0.4.5",
            "sha256": format!("{valid_sha}  AetherMesh-Optimizer.apk"),
            "notes": "Sign-coherent FWHT & keep-alive battery optimization."
        })
        .to_string();

        // Newer version_code (10 > 9) returns Some(VerifiedApkUpdate).
        let upd = parse_apk_update_manifest(&manifest_v10, 9)
            .expect("valid manifest")
            .expect("update should be available for v9 -> v10");
        assert_eq!(upd.version_code, 10);
        assert_eq!(upd.version_name, "0.4.5");
        assert_eq!(upd.sha256, valid_sha);
        assert_eq!(upd.sha256_short, "a1b2c3d4...ddeeff00");
        assert!(upd.github_release_url.is_some());

        // Same or newer installed version (10 <= 10, 10 <= 11) returns Ok(None).
        assert!(parse_apk_update_manifest(&manifest_v10, 10)
            .expect("same version")
            .is_none());
        assert!(parse_apk_update_manifest(&manifest_v10, 11)
            .expect("newer installed version")
            .is_none());

        // Strict HTTPS & prefix allowlist checks (`cocursive.com` & `https://github.com/cocursive/...` ONLY).
        assert!(is_trusted_update_https_url(
            "https://cocursive.com/AetherMesh-Optimizer.apk"
        ));
        assert!(is_trusted_update_https_url(
            "https://cdn.cocursive.com/releases/AetherMesh-Optimizer.apk"
        ));
        assert!(is_trusted_update_https_url(
            "https://github.com/cocursive/cocursive-android/releases/download/v0.4.5/AetherMesh-Optimizer.apk"
        ));

        for bad_url in [
            "http://cocursive.com/AetherMesh-Optimizer.apk",
            "https://evil-domain.org/AetherMesh-Optimizer.apk",
            "https://cocursive.com.evil.org/AetherMesh-Optimizer.apk",
            "https://cocursive.com@evil.org/AetherMesh-Optimizer.apk",
            "https://github.com/org/repo/releases/download/v0.4.5/app.apk",
            "https://github.com/cocursive/../attacker/releases/download/v0.4.5/app.apk",
            "https://github.com/cocursive/%2e%2e/attacker/app.apk",
            "https://github.com/cocursive",
            "https://github.com/cocursive/",
            "https://gist.github.com/cocursive/raw/app.apk",
            "javascript:alert(1)",
            "file:///sdcard/Download/app.apk",
        ] {
            assert!(
                !is_trusted_update_https_url(bad_url),
                "untrusted update URL must be rejected: {bad_url}"
            );
            let bad_manifest = serde_json::json!({
                "version_code": 12,
                "version_name": "0.5.0",
                "download_url": bad_url,
                "sha256": valid_sha
            })
            .to_string();
            assert!(
                parse_apk_update_manifest(&bad_manifest, 9).is_err(),
                "manifest with untrusted download_url must fail closed: {bad_url}"
            );
        }

        // Missing, empty, null, or malformed SHA-256 must ALL fail closed (`[F-10]`).
        for bad_sha in [
            serde_json::Value::Null,
            serde_json::Value::String(String::new()),
            serde_json::Value::String("   ".to_string()),
            serde_json::Value::String("deadbeef_too_short".to_string()),
            serde_json::Value::String("zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz".to_string()),
        ] {
            let bad_sha_manifest = serde_json::json!({
                "version_code": 12,
                "version_name": "0.5.0",
                "download_url": "https://cocursive.com/AetherMesh-Optimizer.apk",
                "sha256": bad_sha
            })
            .to_string();
            assert!(
                parse_apk_update_manifest(&bad_sha_manifest, 9).is_err(),
                "manifest with missing/invalid sha256 {bad_sha:?} must fail closed"
            );
        }
    }

    #[test]
    fn chunked_http_decoder_reassembles_split_multibyte_utf8_token_symbol_and_4byte_codepoints() {
        // Split `Ŧ` (U+0166, UTF-8 bytes 0xC5 0xA6) AND 4-byte `🌙` (U+1F319, 0xF0 0x9F 0x8C 0x99)
        // directly mid-codepoint across 1-byte HTTP/1.1 chunks!
        let mut wire = Vec::new();
        wire.extend_from_slice(
            b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\n\r\n",
        );

        let prefix = b"{\"display_symbol\":\"";
        wire.extend_from_slice(format!("{:X}\r\n", prefix.len()).as_bytes());
        wire.extend_from_slice(prefix);
        wire.extend_from_slice(b"\r\n");

        // `Ŧ` = [0xC5, 0xA6] split across TWO separate 1-byte HTTP chunks:
        wire.extend_from_slice(b"1\r\n\xC5\r\n");
        wire.extend_from_slice(b"1;ext=mid_codepoint\r\n\xA6\r\n");

        let mid = b"\",\"note\":\"";
        wire.extend_from_slice(format!("{:X}\r\n", mid.len()).as_bytes());
        wire.extend_from_slice(mid);
        wire.extend_from_slice(b"\r\n");

        // `🌙` = [0xF0, 0x9F, 0x8C, 0x99] split across FOUR 1-byte HTTP chunks:
        for &b in "🌙".as_bytes() {
            wire.extend_from_slice(b"1\r\n");
            wire.push(b);
            wire.extend_from_slice(b"\r\n");
        }

        let suffix = b"\"}";
        wire.extend_from_slice(format!("{:X}\r\n", suffix.len()).as_bytes());
        wire.extend_from_slice(suffix);
        wire.extend_from_slice(b"\r\n0\r\n\r\n");

        let mut duplex = MockHttpDuplex::new(wire);
        let (status, body) =
            exchange_http11_over_stream(&mut duplex, b"GET /api/miner/worker/status HTTP/1.1\r\n\r\n")
                .expect("split multi-byte UTF-8 across HTTP chunks must never panic or corrupt");
        assert_eq!(status, 200);
        assert!(
            !body.contains('\u{FFFD}'),
            "reassembled UTF-8 body must not contain replacement characters: {body}"
        );

        let parsed: serde_json::Value = serde_json::from_str(&body).expect("valid JSON");
        assert_eq!(parsed["display_symbol"].as_str(), Some(COMPUTE_TOKEN_SYMBOL));
        assert_eq!(parsed["note"].as_str(), Some("🌙"));
    }

    #[test]
    fn fwht_quant_bits_validation_handles_zero_and_above_8_without_overflow_or_nan() {
        let delta: Vec<f32> = (0..64).map(|i| ((i as f32) * 0.23).cos() * 4.5).collect();
        for extreme_bits in [0u8, 1, 2, 4, 6, 8, 9, 15, 16, 31, 64, 255] {
            let mut err_buf = vec![0.0f32; delta.len()];
            let mut prev_buf = vec![0.25f32; delta.len()];
            let decoded = encode_decode_fwht_sign_coherent(
                &delta,
                &mut err_buf,
                &mut prev_buf,
                0.65,
                extreme_bits,
            );
            assert_eq!(decoded.len(), delta.len());
            assert!(
                decoded.iter().all(|v| v.is_finite()),
                "non-finite FWHT output for quant_bits={extreme_bits}"
            );
            assert!(
                err_buf.iter().all(|v| v.is_finite()),
                "non-finite error_buf for quant_bits={extreme_bits}"
            );
        }
    }

    #[test]
    fn negative_constraint_filter_constrains_genome_padding_beta_and_rejected_ids() {
        let failures = vec![
            FailedHypothesis {
                policy_id: "apk-synth-g001-transcontinentalmobile-0001".to_string(),
                target_cell: RegimeCell::TranscontinentalMobile,
                reason: AnchorRejectReason::CosineBelowAnchor {
                    measured: 0.910,
                    minimum: 0.965,
                },
                measured_cosine: Some(0.910),
                measured_tps: None,
                vm_steps: 8,
            },
            FailedHypothesis {
                policy_id: "apk-synth-g001-transcontinentalmobile-0002".to_string(),
                target_cell: RegimeCell::TranscontinentalMobile,
                reason: AnchorRejectReason::FuelExhausted {
                    executed_steps: 151,
                    limit: 150,
                },
                measured_cosine: None,
                measured_tps: None,
                vm_steps: 151,
            },
            FailedHypothesis {
                policy_id: "apk-synth-g001-transcontinentalmobile-0003".to_string(),
                target_cell: RegimeCell::TranscontinentalMobile,
                reason: AnchorRejectReason::DidNotBeatElite {
                    candidate_tps: 18.0,
                    current_elite_tps: 25.0,
                },
                measured_cosine: Some(0.992),
                measured_tps: Some(18.0),
                vm_steps: 22,
            },
            FailedHypothesis {
                policy_id: "apk-synth-g001-transcontinentalmobile-0004".to_string(),
                target_cell: RegimeCell::TranscontinentalMobile,
                reason: AnchorRejectReason::DidNotBeatElite {
                    candidate_tps: 19.0,
                    current_elite_tps: 25.0,
                },
                measured_cosine: Some(0.993),
                measured_tps: Some(19.0),
                vm_steps: 22,
            },
        ];

        let nf = NegativeConstraintFilter::from_failed_hypotheses(&failures);
        assert!(nf.forbid_2bit_quant);
        assert!(nf.restrict_aux_padding);
        assert_eq!(
            nf.stagnant_cell_failures[RegimeCell::TranscontinentalMobile as usize],
            2
        );
        assert_eq!(nf.rejected_policy_ids.len(), 4);
    }
}
