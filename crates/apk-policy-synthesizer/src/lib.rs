// /crates/apk-policy-synthesizer/src/lib.rs
pub mod evolutionary_dsl;
pub mod forge_client;

#[cfg(test)]
mod tests {
    use crate::evolutionary_dsl::{
        evaluate_local_anchor_guard, AnchorRejectReason, CellEliteEntry,
        CollaborativePolicySynthesizer, FailedHypothesis, PolicyProgram, RegimeCell, VmOp,
        IMMUTABLE_ANCHOR_MIN_COSINE, RING_BENCHMARK_SEED,
    };
    use crate::forge_client::{
        mask_worker_token, normalize_forge_base_url, parse_forge_endpoint, ForgeHttpClient,
        NegotiatedForgeSchema, COMPUTE_TOKEN_SYMBOL, DEFAULT_FORGE_TIMEOUT_MS,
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

        // Bare private/localhost IPs and custom ports normalize to http://
        assert_eq!(
            ForgeHttpClient::new("127.0.0.1").base_url(),
            "http://127.0.0.1"
        );
        assert_eq!(
            ForgeHttpClient::new("127.0.0.1:8080/").base_url(),
            "http://127.0.0.1:8080"
        );
        assert_eq!(
            ForgeHttpClient::new("192.168.1.100").base_url(),
            "http://192.168.1.100"
        );
        assert_eq!(
            ForgeHttpClient::new("10.0.0.42").base_url(),
            "http://10.0.0.42"
        );
        assert_eq!(
            ForgeHttpClient::new("172.20.1.5").base_url(),
            "http://172.20.1.5"
        );
        assert_eq!(
            ForgeHttpClient::new("localhost").base_url(),
            "http://localhost"
        );
        assert_eq!(
            ForgeHttpClient::new("cocursive.com:8080").base_url(),
            "http://cocursive.com:8080"
        );
        assert_eq!(
            ForgeHttpClient::new("http://cocursive.com").base_url(),
            "http://cocursive.com"
        );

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
}
