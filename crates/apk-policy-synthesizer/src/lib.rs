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
        normalize_forge_base_url, parse_forge_endpoint, ForgeHttpClient, NegotiatedForgeSchema,
        DEFAULT_FORGE_TIMEOUT_MS,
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
