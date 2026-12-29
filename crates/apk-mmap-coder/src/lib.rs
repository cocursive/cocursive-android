// /crates/apk-mmap-coder/src/lib.rs
pub mod lan_ring;
pub mod mmap_gguf;

#[cfg(test)]
mod tests {
    use crate::lan_ring::{
        build_asymmetric_ring_plan, discover_lan_peers_udp_with_fallback, CanarySandboxPayload,
        CollaborativeLanRing, RingNodeRole, VirtualPhoneNode,
    };
    use crate::mmap_gguf::{
        GgufFlashVault, ResidentMemoryMeter, Top8LogitPacket, QWEN25_VOCAB_SIZE, TOP8_WIRE_BYTES,
        VOCAB_SPLIT_WAYS,
    };
    use apk_hardware_guard::thermal_ram::{
        compute_lmkd_ram_budget, ProcMemInfo, LEGACY_1GB_SPEC_MAX_MB,
    };
    use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
    use std::time::Duration;

    #[test]
    fn gguf_flash_vault_151936_vocab_6way_split_and_32bit_above_2gb_offsets() {
        let tmp_dir = std::env::temp_dir().join("aethermesh_apk_test_m2_gguf");
        let _ = std::fs::create_dir_all(&tmp_dir);
        let vault_path = tmp_dir.join("qwen25_coder_151k_test.gguf");

        // Test full 151,936-token Qwen2.5-Coder vocabulary with hidden_dim=64 (36 bytes/row Q4_0 -> ~11 MB flash file).
        let vault = GgufFlashVault::build_or_open(&vault_path, 12, 64, QWEN25_VOCAB_SIZE, 0, 0xA9C0)
            .expect("build 151,936-token GGUF v3 vault");
        assert_eq!(vault.layout().vocab_size, 151_936);

        let budget_1gb_32bit = compute_lmkd_ram_budget(
            ProcMemInfo {
                mem_total_kib: 1024 * 1024,
                mem_available_kib: 240 * 1024,
            },
            32,
        );
        let meter = ResidentMemoryMeter::for_budget(&budget_1gb_32bit);

        // On-demand embedding lookup for boundary token 151,935 without loading table into RAM.
        let mut hidden = vault
            .read_token_embedding_on_demand(151_935, &budget_1gb_32bit, &meter)
            .expect("read last Qwen token embedding");
        assert_eq!(hidden.len(), 64);

        vault
            .execute_layer_slice(0, 2, &mut hidden, &budget_1gb_32bit, &meter)
            .expect("execute 2 flash-mmap layers on 1GB 32-bit node");

        // Verify 6-way split vocab scoring equals monolithic 0..6 scoring and uses 64-byte wire packets!
        let full_ref = vault
            .score_vocab_partitions_top8(&[0, 1, 2, 3, 4, 5], &hidden, None, &budget_1gb_32bit, &meter)
            .expect("reference 6-partition score");

        let mut distributed_merged = Top8LogitPacket::empty();
        let mut covered_tokens = 0usize;
        for part in 0..VOCAB_SPLIT_WAYS {
            let (s, e) = vault.layout().vocab_partition_bounds(part);
            covered_tokens += e - s;
            let partial = vault
                .score_vocab_partitions_top8(&[part], &hidden, None, &budget_1gb_32bit, &meter)
                .expect("single partition score");
            let wire_64 = partial.to_bytes_64();
            assert_eq!(wire_64.len(), TOP8_WIRE_BYTES);
            distributed_merged.merge_from(&Top8LogitPacket::from_bytes_64(&wire_64));
        }
        assert_eq!(covered_tokens, QWEN25_VOCAB_SIZE);
        assert_eq!(distributed_merged.entries, full_ref.entries);
        assert!(
            meter.peak_resident_mb() < 75.0,
            "1GB node peak resident RAM {:.2} MB must stay < 75 MB",
            meter.peak_resident_mb()
        );

        let _ = std::fs::remove_file(&vault_path);
    }

    #[test]
    fn four_phone_asymmetric_lan_ring_tcp_loopback_and_canary_judge() {
        let tmp_dir = std::env::temp_dir().join("aethermesh_apk_test_m2_ring");
        let _ = std::fs::create_dir_all(&tmp_dir);
        let vault_path = tmp_dir.join("qwen25_ring_28l.gguf");

        let total_layers = 28usize;
        let hidden_dim = 64usize;
        // Use 151,936 full Qwen vocab size across the 4 virtual phones!
        let vocab_size = QWEN25_VOCAB_SIZE;
        let seed = 0xA9C0_2026;

        let mut phone_1gb = VirtualPhoneNode::spawn(
            "phone-1gb-armv7",
            1024,
            240,
            32,
            "MediaTek MT6737M",
            &vault_path,
            total_layers,
            hidden_dim,
            vocab_size,
            seed,
        )
        .expect("spawn 1GB phone");

        let mut phone_2gb = VirtualPhoneNode::spawn(
            "phone-2gb-edge",
            2048,
            620,
            64,
            "Qualcomm MSM8937",
            &vault_path,
            total_layers,
            hidden_dim,
            vocab_size,
            seed,
        )
        .expect("spawn 2GB phone");

        let mut phone_4gb = VirtualPhoneNode::spawn(
            "phone-4gb-anchor",
            4096,
            1950,
            64,
            "Qualcomm Snapdragon 778G",
            &vault_path,
            total_layers,
            hidden_dim,
            vocab_size,
            seed,
        )
        .expect("spawn 4GB phone");

        let mut phone_8gb = VirtualPhoneNode::spawn(
            "phone-8gb-prime",
            8192,
            4800,
            64,
            "Qualcomm Snapdragon 8 Gen 2",
            &vault_path,
            total_layers,
            hidden_dim,
            vocab_size,
            seed,
        )
        .expect("spawn 8GB phone");

        // Test UDP discovery + manual IP fallback across the 4 virtual phones.
        let fallback_ips = vec![
            phone_1gb.beacon.tcp_pipeline_addr,
            phone_2gb.beacon.tcp_pipeline_addr,
            phone_4gb.beacon.tcp_pipeline_addr,
        ];
        let bind_udp = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0));
        let peers = discover_lan_peers_udp_with_fallback(
            &phone_8gb.beacon,
            bind_udp,
            bind_udp,
            &fallback_ips,
            Duration::from_millis(25),
        )
        .expect("discover 4 LAN phones");
        assert_eq!(peers.len(), 4);

        // Verify asymmetric role & layer slice invariants.
        let plan = build_asymmetric_ring_plan(&peers, total_layers).expect("ring plan");
        assert!(
            (60.0..=85.0).contains(&plan.heavy_anchor_layer_share_pct),
            "4-8 GB anchors must host 60-85% of layers (got {:.1}%)",
            plan.heavy_anchor_layer_share_pct
        );
        assert_eq!(plan.canary_judge_node_id, "phone-1gb-armv7");
        assert_eq!(plan.primary_anchor_node_id, "phone-8gb-prime");

        for stage in &plan.stages {
            match stage.role {
                RingNodeRole::EdgeSliceCanaryJudge => {
                    assert!(
                        (1..=4).contains(&stage.layer_count()),
                        "1-2GB phone {} must host 1..=4 layers (got {})",
                        stage.node_id,
                        stage.layer_count()
                    );
                }
                RingNodeRole::HeavyCoderAnchor => {
                    assert!(stage.layer_count() >= 6);
                }
            }
        }

        // Run live TCP collaborative forward pass + 6-way 64-byte Top-8 vocab scoring across all 4 phones!
        let ring = CollaborativeLanRing::connect(
            &peers,
            &vault_path,
            total_layers,
            hidden_dim,
            vocab_size,
            seed,
        )
        .expect("connect CollaborativeLanRing");

        let top8 = ring
            .forward_collaborative_token(4096, Some((4, 1)))
            .expect("collaborative token forward pass");
        for &(tok_id, logit) in &top8.entries {
            assert!(logit.is_finite());
            assert_eq!(tok_id % 4, 1, "grammar mask must constrain distributed lm_head");
        }

        // Verify mandatory Canary Judge passes valid <=150-step policy and blocks >64 MB rogue policy!
        let good_verdict = ring
            .verify_candidate_on_canary_phone(CanarySandboxPayload {
                policy_id: "valid-policy-01".to_string(),
                declared_vm_steps: 24,
                estimated_state_bytes: 2 * 1024 * 1024,
                register_probes: vec![[550.0, 95.0, 18.0, 512.0, 0.72]],
                expected_outputs_preview: [6.0, 0.85, 165.0, 8.0, 0.978],
            })
            .expect("Canary RPC good");
        assert!(good_verdict.passed);
        assert_eq!(good_verdict.judge_node_id, "phone-1gb-armv7");

        let bad_verdict = ring
            .verify_candidate_on_canary_phone(CanarySandboxPayload {
                policy_id: "bloated-policy-99".to_string(),
                declared_vm_steps: 24,
                estimated_state_bytes: 56 * 1024 * 1024, // 16MB base + 56MB = 72MB > 64MB Canary cap!
                register_probes: vec![[550.0, 95.0, 18.0, 512.0, 0.72]],
                expected_outputs_preview: [6.0, 0.85, 165.0, 8.0, 0.978],
            })
            .expect("Canary RPC bloated");
        assert!(!bad_verdict.passed);

        // Verify 1 GB phone peak resident RAM stayed strictly under 85.0 MB (and < 75 MB)!
        let peak_1gb = phone_1gb.meter.peak_resident_mb();
        assert!(
            peak_1gb <= LEGACY_1GB_SPEC_MAX_MB && peak_1gb < 75.0,
            "1GB node peak resident RAM {:.2} MB exceeded ceiling!",
            peak_1gb
        );

        phone_1gb.shutdown();
        phone_2gb.shutdown();
        phone_4gb.shutdown();
        phone_8gb.shutdown();
        let _ = std::fs::remove_file(&vault_path);
    }
}
