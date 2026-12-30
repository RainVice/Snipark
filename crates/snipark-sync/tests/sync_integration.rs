use std::io::Cursor;
use std::net::{SocketAddr, TcpListener};
use std::sync::{Arc, Mutex};

use chrono::{Duration, Utc};
use snipark_domain::{
    Category, CategoryFilter, ContentKind, Entry, EntryId, Occurrence, Representation, SourceApp,
    SourceConfidence, SourceMethod, build_summary, compute_payload_hash,
};
use snipark_storage::{EntryQuery, MemorySecretStore, NewCapturedEntry, PeerStatus, Storage};
use snipark_sync::{
    ApplyOutcome, EntryFlagField, GroupKey, PairingSession, SyncEngine, SyncError, SyncOp,
    SyncedImageMeta, WireFrame, connect_authenticated, export_recovery_bundle, format_pair_uri,
    generate_recovery_key, handle_pair_request, import_recovery_bundle, parse_pair_uri,
    recv_file_from_channel, request_attachment_from_channel, save_verified_file_atomic,
    send_attachment_over_channel, send_file_over_channel, sha256_file_hex, sha256_hex,
    start_lan_server, validate_safe_filename,
};

fn insert_text_entry(
    storage: &mut Storage,
    text: &str,
    sensitive: bool,
    app: Option<&SourceApp>,
) -> Result<EntryId, snipark_storage::StorageError> {
    let reps = vec![Representation::plain_text(text)];
    let hash = compute_payload_hash(ContentKind::Text, &reps);
    let (summary, chars, lines) = build_summary(text, 80);
    let (id, _) = storage.store_captured_entry(NewCapturedEntry {
        kind: ContentKind::Text,
        payload_hash: &hash,
        summary: &summary,
        char_count: chars,
        line_count: lines,
        byte_size: text.len() as u64,
        is_sensitive: sensitive,
        captured_at: Utc::now(),
        representations: reps,
        source_app: app,
        source_method: SourceMethod::ClipboardOwner,
        source_confidence: SourceConfidence::Exact,
        deduplicate: true,
    })?;
    Ok(id)
}

#[test]
fn envelope_aead_tamper_wrong_key_and_protocol_version_rejected() {
    let key1 = GroupKey::generate(1).unwrap();
    let key2 = GroupKey::generate(1).unwrap();
    let env = key1
        .seal_event_envelope(
            snipark_sync::EnvelopeHeader {
                event_id: "evt-1",
                origin_device_id: "dev-a",
                entity_id: "ent-1",
                op_kind: "upsert_entry",
                hlc_ts_ms: 100,
                hlc_counter: 0,
            },
            b"secret-payload",
        )
        .unwrap();

    assert_eq!(key1.open_event_envelope(&env).unwrap(), b"secret-payload");
    assert!(key2.open_event_envelope(&env).is_err());

    let mut bad_aad = env.clone();
    bad_aad.origin_device_id = "dev-spoof".into();
    assert!(key1.open_event_envelope(&bad_aad).is_err());

    let mut bad_ver = env;
    bad_ver.protocol_version = 99;
    assert!(matches!(
        key1.open_event_envelope(&bad_ver),
        Err(SyncError::UnsupportedProtocolVersion {
            found: 99,
            expected: 1
        })
    ));
}

#[test]
fn recovery_key_bundle_round_trip_and_wrong_key_fails() {
    let rk = generate_recovery_key().unwrap();
    let rk_wrong = generate_recovery_key().unwrap();
    let k1 = GroupKey::generate(1).unwrap();
    let k2 = GroupKey::generate(2).unwrap();
    let bundle = export_recovery_bundle(&rk, &[k1.clone(), k2.clone()]).unwrap();

    let recovered = import_recovery_bundle(&rk, &bundle).unwrap();
    assert_eq!(recovered.len(), 2);
    assert_eq!(recovered[0].epoch, 1);
    assert_eq!(recovered[1].epoch, 2);
    assert_eq!(recovered[0].to_b64(), k1.to_b64());
    assert_eq!(recovered[1].to_b64(), k2.to_b64());
    assert!(import_recovery_bundle(&rk_wrong, &bundle).is_err());
}

#[test]
fn pairing_code_single_use_and_attempt_lockout() {
    let mut s1 = PairingSession::generate().unwrap();
    let code = s1.code().to_string();
    assert!(s1.verify_and_consume(&code).is_ok());
    // Single-use: second attempt fails even with correct code.
    assert!(s1.verify_and_consume(&code).is_err());

    let mut s2 = PairingSession::generate().unwrap();
    for _ in 0..5 {
        assert!(s2.verify_and_consume("999999").is_err() || !s2.is_active());
    }
    assert!(!s2.is_active());

    let uri = format_pair_uri(
        "192.168.1.5:41234",
        "dev-1",
        "ABCD-EF01-2345-6789",
        "012345",
    );
    let parsed = parse_pair_uri(&uri).unwrap();
    assert_eq!(parsed.addr, "192.168.1.5:41234");
    assert_eq!(parsed.code, "012345");
    assert!(parse_pair_uri("https://example.com").is_err());
}

#[test]
fn lan_pair_sync_idempotency_delete_wins_lww_revoke_rotate_and_port_release() {
    let dir_a = tempfile::tempdir().unwrap();
    let dir_b = tempfile::tempdir().unwrap();
    let mut st_a = Storage::open(dir_a.path()).unwrap();
    let mut st_b = Storage::open(dir_b.path()).unwrap();
    let sec_a = MemorySecretStore::default();
    let sec_b = MemorySecretStore::default();

    let mut eng_a = SyncEngine::load_or_init(&mut st_a, &sec_a, "Device A".into()).unwrap();
    let mut eng_b = SyncEngine::load_or_init(&mut st_b, &sec_b, "Device B".into()).unwrap();

    // Clone identity for listener thread
    let id_a_clone = Arc::new(
        snipark_sync::DeviceIdentity::from_keyring_json(
            &eng_a.identity().to_keyring_json().unwrap(),
        )
        .unwrap(),
    );
    let session = Arc::new(Mutex::new(PairingSession::generate().unwrap()));
    let pair_code = session.lock().unwrap().code().to_string();
    let group_key_a = eng_a.active_group_key().unwrap().clone();
    let id_a_host = Arc::clone(&id_a_clone);
    let sess_srv = Arc::clone(&session);

    let server = start_lan_server(
        SocketAddr::from(([127, 0, 0, 1], 0)),
        id_a_clone,
        "Device A".into(),
        false,
        Arc::new(move |mut ch, _addr| {
            if let Ok(WireFrame::PairRequest { code, .. }) = ch.recv_frame() {
                let mut sess = sess_srv.lock().unwrap();
                let resp = handle_pair_request(
                    &mut sess,
                    &ch,
                    &code,
                    &id_a_host,
                    "Device A",
                    &group_key_a,
                );
                let _ = ch.send_frame(&resp);
            }
        }),
    )
    .unwrap();
    let bound_addr = server.bound_addr;

    // Device B connects over mutually authenticated encrypted TCP and pairs.
    let mut ch_b = connect_authenticated(bound_addr, eng_b.identity(), "Device B").unwrap();
    ch_b.send_frame(&WireFrame::PairRequest {
        code: pair_code,
        sender_device_id: eng_b.identity().device_id.clone(),
        sender_display_name: "Device B".into(),
        sender_signing_pubkey_hex: eng_b.identity().signing_pubkey_hex(),
        sender_dh_pubkey_hex: eng_b.identity().dh_pubkey_hex(),
    })
    .unwrap();
    let WireFrame::PairAccept {
        host_device_id,
        host_display_name,
        host_signing_pubkey_hex,
        host_dh_pubkey_hex,
        wrapped_group_key,
    } = ch_b.recv_frame().unwrap()
    else {
        panic!("expected PairAccept");
    };
    let unwrapped = snipark_sync::crypto::unwrap_group_key_from_peer(
        eng_b.identity(),
        &host_device_id,
        &wrapped_group_key,
    )
    .unwrap();
    eng_b
        .install_group_key(&mut st_b, &sec_b, unwrapped, true)
        .unwrap();
    let peer_a = SyncEngine::build_peer_record(
        host_device_id,
        host_display_name,
        host_signing_pubkey_hex,
        host_dh_pubkey_hex,
        ch_b.peer_fingerprint.clone(),
        Some(bound_addr.to_string()),
    );
    st_b.upsert_sync_peer(&peer_a).unwrap();

    // Stop server and immediately verify port is released and re-bindable.
    server.stop();
    let rebound = TcpListener::bind(bound_addr);
    assert!(
        rebound.is_ok(),
        "LAN port must be released immediately after stop()"
    );
    drop(rebound);

    // Record peer B in A's DB so revocation & rotation exclude B.
    let peer_b = SyncEngine::build_peer_record(
        eng_b.identity().device_id.clone(),
        "Device B".into(),
        eng_b.identity().signing_pubkey_hex(),
        eng_b.identity().dh_pubkey_hex(),
        eng_b.identity().fingerprint.clone(),
        None,
    );
    st_a.upsert_sync_peer(&peer_b).unwrap();

    // 1. Sync text entry A -> B, verify dual-channel idempotency & zero echo.
    let app = SourceApp {
        app_key: "com.vscode".into(),
        display_name: "VS Code".into(),
        icon_key: None,
    };
    let eid = insert_text_entry(&mut st_a, "hello synced world", false, Some(&app)).unwrap();
    let entry = st_a.get_entry(&eid).unwrap().unwrap();
    let payload = eng_a.build_entry_payload(&st_a, &entry, false).unwrap();
    let env = eng_a
        .encrypt_and_enqueue_op(&mut st_a, &eid.0, &SyncOp::UpsertEntry(Box::new(payload)))
        .unwrap();
    let first_apply = eng_b
        .apply_incoming_envelope(&mut st_b, &sec_b, &env, "lan", true, false)
        .unwrap();
    assert!(matches!(first_apply, ApplyOutcome::Applied { .. }));
    let dup_apply = eng_b
        .apply_incoming_envelope(&mut st_b, &sec_b, &env, "lan-replay", false, false)
        .unwrap();
    assert_eq!(dup_apply, ApplyOutcome::Duplicate);
    assert_eq!(st_b.count_pending_outbox().unwrap(), 0);
    assert_eq!(
        st_b.get_entry(&eid).unwrap().unwrap().plain_text(),
        Some("hello synced world")
    );

    // 2. Sensitive item is blocked by default when allow_sensitive_receive = false.
    let sens_id = insert_text_entry(&mut st_a, "super-secret-password", true, None).unwrap();
    let sens_entry = st_a.get_entry(&sens_id).unwrap().unwrap();
    let sens_payload = eng_a
        .build_entry_payload(&st_a, &sens_entry, false)
        .unwrap();
    let sens_env = eng_a
        .encrypt_and_enqueue_op(
            &mut st_a,
            &sens_id.0,
            &SyncOp::UpsertEntry(Box::new(sens_payload)),
        )
        .unwrap();
    assert_eq!(
        eng_b
            .apply_incoming_envelope(&mut st_b, &sec_b, &sens_env, "lan", false, false)
            .unwrap(),
        ApplyOutcome::IgnoredTombstoned
    );
    assert!(st_b.get_entry(&sens_id).unwrap().is_none());

    // 3. Delete-wins tombstone blocks stale edits/upserts from resurrecting entry.
    let del_env = eng_a
        .encrypt_and_enqueue_op(
            &mut st_a,
            &eid.0,
            &SyncOp::DeleteEntryGlobal {
                entry_id: eid.0.clone(),
            },
        )
        .unwrap();
    eng_b
        .apply_incoming_envelope(&mut st_b, &sec_b, &del_env, "lan", false, false)
        .unwrap();
    assert!(st_b.get_entry(&eid).unwrap().is_none());

    // Stale flag update after tombstone is ignored.
    let flag_env = eng_a
        .encrypt_and_enqueue_op(
            &mut st_a,
            &eid.0,
            &SyncOp::SetEntryFlag {
                entry_id: eid.0.clone(),
                field: EntryFlagField::Pinned,
                value: true,
            },
        )
        .unwrap();
    assert_eq!(
        eng_b
            .apply_incoming_envelope(&mut st_b, &sec_b, &flag_env, "lan", false, false)
            .unwrap(),
        ApplyOutcome::IgnoredTombstoned
    );

    // 4. Revoke B -> rotates A to epoch 2; B cannot decrypt new epoch 2 events!
    let new_epoch = eng_a
        .rotate_group_key_after_revoke(&mut st_a, &sec_a, &eng_b.identity().device_id)
        .unwrap();
    assert_eq!(new_epoch, 2);
    assert_eq!(
        st_a.get_sync_peer(&eng_b.identity().device_id)
            .unwrap()
            .unwrap()
            .status,
        PeerStatus::Revoked
    );
    let post_id = insert_text_entry(&mut st_a, "post-revoke-secret", false, None).unwrap();
    let post_entry = st_a.get_entry(&post_id).unwrap().unwrap();
    let post_payload = eng_a
        .build_entry_payload(&st_a, &post_entry, false)
        .unwrap();
    let post_env = eng_a
        .encrypt_and_enqueue_op(
            &mut st_a,
            &post_id.0,
            &SyncOp::UpsertEntry(Box::new(post_payload)),
        )
        .unwrap();
    assert_eq!(post_env.key_epoch, 2);
    assert!(matches!(
        eng_b.apply_incoming_envelope(&mut st_b, &sec_b, &post_env, "lan", false, false),
        Err(SyncError::UnknownKeyEpoch(2))
    ));
}

#[test]
fn file_transfer_blocks_traversal_reserved_names_overwrite_size_and_bad_sha() {
    for bad in [
        "",
        ".",
        "..",
        "../evil.txt",
        "dir/file.txt",
        "dir\\file.txt",
        "C:evil.txt",
        "CON",
        "nul.txt",
        "COM1.log",
        "trailing.",
        "trailing ",
        " leading",
    ] {
        assert!(
            validate_safe_filename(bad).is_err(),
            "should reject {bad:?}"
        );
    }
    assert_eq!(
        validate_safe_filename("report-2026.pdf").unwrap(),
        "report-2026.pdf"
    );

    let dir = tempfile::tempdir().unwrap();
    let data = b"verified file transfer payload";
    let sha = sha256_hex(data);

    // Bad SHA cleans up .part file.
    assert!(
        save_verified_file_atomic(
            dir.path(),
            "bad.bin",
            1024,
            "0000000000000000000000000000000000000000000000000000000000000000",
            data.len() as u64,
            Cursor::new(data),
        )
        .is_err()
    );
    assert!(!dir.path().join("bad.bin").exists());

    // Size limit exceeded rejected.
    assert!(
        save_verified_file_atomic(
            dir.path(),
            "big.bin",
            4,
            &sha,
            data.len() as u64,
            Cursor::new(data),
        )
        .is_err()
    );

    // Valid write succeeds.
    let saved = save_verified_file_atomic(
        dir.path(),
        "good.bin",
        1024,
        &sha,
        data.len() as u64,
        Cursor::new(data),
    )
    .unwrap();
    assert_eq!(std::fs::read(&saved).unwrap(), data);

    // Overwrite refused.
    assert!(
        save_verified_file_atomic(
            dir.path(),
            "good.bin",
            1024,
            &sha,
            data.len() as u64,
            Cursor::new(data),
        )
        .is_err()
    );
}

#[test]
fn storage_device_and_app_filter_must_match_same_occurrence() {
    let dir = tempfile::tempdir().unwrap();
    let mut st = Storage::open(dir.path()).unwrap();
    let now = Utc::now();
    let app_chrome = SourceApp {
        app_key: "com.chrome".into(),
        display_name: "Chrome".into(),
        icon_key: None,
    };
    let app_vscode = SourceApp {
        app_key: "com.vscode".into(),
        display_name: "VS Code".into(),
        icon_key: None,
    };
    // Single entry copied in Chrome on device-A and in VS Code on device-B.
    let entry = Entry {
        id: EntryId("e-multi-dev".into()),
        kind: ContentKind::Text,
        content_version: 1,
        payload_hash: "h-multi".into(),
        summary: "shared text".into(),
        char_count: 11,
        line_count: 1,
        byte_size: 11,
        pinned: false,
        favorited: false,
        locked: false,
        is_sensitive: false,
        created_at: now,
        last_copied_at: now,
        representations: vec![Representation::plain_text("shared text")],
        occurrences: vec![
            Occurrence {
                id: "occ-1".into(),
                entry_id: EntryId("e-multi-dev".into()),
                app: Some(app_chrome),
                method: SourceMethod::ClipboardOwner,
                confidence: SourceConfidence::Exact,
                captured_at: now,
                origin_device_id: Some("dev-A".into()),
                origin_device_name: Some("Laptop A".into()),
            },
            Occurrence {
                id: "occ-2".into(),
                entry_id: EntryId("e-multi-dev".into()),
                app: Some(app_vscode),
                method: SourceMethod::ClipboardOwner,
                confidence: SourceConfidence::Exact,
                captured_at: now + Duration::seconds(2),
                origin_device_id: Some("dev-B".into()),
                origin_device_name: Some("Desktop B".into()),
            },
        ],
        category_ids: vec![],
        ocr_text: None,
    };
    st.restore_entry(&entry).unwrap();

    // Matching pair on same occurrence hits.
    let hit = st
        .query_entries(&EntryQuery {
            source: snipark_domain::SourceFilter::Apps(vec!["com.chrome".into()]),
            device_id: Some("dev-A".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(hit.len(), 1);

    // Cross-occurrence mismatch MUST NOT hit!
    let miss = st
        .query_entries(&EntryQuery {
            source: snipark_domain::SourceFilter::Apps(vec!["com.vscode".into()]),
            device_id: Some("dev-A".into()),
            ..Default::default()
        })
        .unwrap();
    assert!(miss.is_empty());
}

#[test]
fn lan_chunked_file_transfer_and_sealed_attachment_loopback() {
    let dir_a = tempfile::tempdir().unwrap();
    let dir_b = tempfile::tempdir().unwrap();
    let save_dir = tempfile::tempdir().unwrap();

    let mut st_a = Storage::open(dir_a.path()).unwrap();
    let mut st_b = Storage::open(dir_b.path()).unwrap();
    let sec_a = MemorySecretStore::default();
    let sec_b = MemorySecretStore::default();

    let eng_a = Arc::new(Mutex::new(
        SyncEngine::load_or_init(&mut st_a, &sec_a, "Host A".into()).unwrap(),
    ));
    let mut eng_b = SyncEngine::load_or_init(&mut st_b, &sec_b, "Client B".into()).unwrap();
    let group_key_raw = eng_a.lock().unwrap().active_group_key().unwrap().to_b64();
    let shared_gk = GroupKey::from_b64(1, &group_key_raw).unwrap();
    eng_b
        .install_group_key(&mut st_b, &sec_b, shared_gk, true)
        .unwrap();

    // Prepare a multi-chunk file (> 256 KiB) and a synthetic image attachment on Host A.
    let src_file = dir_a.path().join("payload.bin");
    let mut big_data = vec![0xABu8; 300 * 1024 + 17];
    for (i, b) in big_data.iter_mut().enumerate().take(1024) {
        *b = (i & 0xFF) as u8;
    }
    std::fs::write(&src_file, &big_data).unwrap();
    let file_sha = sha256_file_hex(&src_file).unwrap();
    assert_eq!(file_sha, sha256_hex(&big_data));

    let img_bytes = b"\x89PNG\r\n\x1a\nfake-png-body-for-seal-test".to_vec();
    let img_reps = vec![Representation::image_bytes(
        img_bytes.clone(),
        16,
        16,
        "image/png",
    )];
    let img_hash = compute_payload_hash(ContentKind::Image, &img_reps);
    let (img_entry_id, _) = st_a
        .store_captured_entry(NewCapturedEntry {
            kind: ContentKind::Image,
            payload_hash: &img_hash,
            summary: "test img",
            char_count: 0,
            line_count: 0,
            byte_size: img_bytes.len() as u64,
            is_sensitive: false,
            captured_at: Utc::now(),
            representations: img_reps,
            source_app: None,
            source_method: SourceMethod::Unknown,
            source_confidence: SourceConfidence::Unknown,
            deduplicate: true,
        })
        .unwrap();
    let att_a = st_a
        .get_entry(&img_entry_id)
        .unwrap()
        .unwrap()
        .image_attachment()
        .unwrap()
        .clone();
    let (att_epoch, sealed_att) = eng_a
        .lock()
        .unwrap()
        .seal_attachment_for_peer(&st_a, &att_a.sha256, 1024 * 1024)
        .unwrap();

    let id_a_json = eng_a.lock().unwrap().identity().to_keyring_json().unwrap();
    let id_a = Arc::new(snipark_sync::DeviceIdentity::from_keyring_json(&id_a_json).unwrap());
    let src_file_srv = src_file.clone();
    let file_sha_srv = file_sha.clone();
    let att_sha_srv = att_a.sha256.clone();
    let sealed_att_srv = sealed_att.clone();

    let srv = start_lan_server(
        SocketAddr::from(([127, 0, 0, 1], 0)),
        id_a,
        "Host A".into(),
        false,
        Arc::new(move |mut ch, _| {
            if let Ok(frame) = ch.recv_frame() {
                match frame {
                    WireFrame::FileRequest { transfer_id } => {
                        let _ = send_file_over_channel(
                            &mut ch,
                            &transfer_id,
                            "payload.bin",
                            &src_file_srv,
                            &file_sha_srv,
                            1024 * 1024,
                        );
                    }
                    WireFrame::AttachmentRequest {
                        attachment_id,
                        sha256,
                    } if sha256 == att_sha_srv => {
                        let _ = send_attachment_over_channel(
                            &mut ch,
                            attachment_id,
                            sha256,
                            att_epoch,
                            &sealed_att_srv,
                        );
                    }
                    _ => {}
                }
            }
        }),
    )
    .unwrap();
    let addr = srv.bound_addr;
    let id_b_json = eng_b.identity().to_keyring_json().unwrap();
    let id_b = snipark_sync::DeviceIdentity::from_keyring_json(&id_b_json).unwrap();

    // 1) Multi-chunk encrypted file transfer succeeds and verifies exact bytes.
    let mut ch1 = connect_authenticated(addr, &id_b, "Client B").unwrap();
    let saved = recv_file_from_channel(
        &mut ch1,
        "tr-1",
        &file_sha,
        big_data.len() as u64,
        save_dir.path(),
        1024 * 1024,
    )
    .unwrap();
    assert_eq!(std::fs::read(&saved).unwrap(), big_data);

    // 2) Re-receiving same file refuses overwrite.
    let mut ch2 = connect_authenticated(addr, &id_b, "Client B").unwrap();
    assert!(
        recv_file_from_channel(
            &mut ch2,
            "tr-2",
            &file_sha,
            big_data.len() as u64,
            save_dir.path(),
            1024 * 1024,
        )
        .is_err()
    );

    // 3) Sealed attachment fetch decrypts and verifies SHA-256 on Client B.
    let mut ch3 = connect_authenticated(addr, &id_b, "Client B").unwrap();
    let (epoch_rx, blob_rx) =
        request_attachment_from_channel(&mut ch3, &att_a.attachment_id, &att_a.sha256).unwrap();
    let meta = SyncedImageMeta {
        attachment_id: att_a.attachment_id.clone(),
        sha256: att_a.sha256.clone(),
        byte_size: att_a.byte_size,
        width: 16,
        height: 16,
        mime: "image/png".into(),
        thumbnail_png_b64: None,
    };
    let stored_b = eng_b
        .verify_and_store_attachment(&mut st_b, &meta, epoch_rx, &blob_rx)
        .unwrap();
    assert_eq!(
        st_b.attachments().read_bytes(&stored_b.rel_path).unwrap(),
        img_bytes
    );

    srv.stop();
}

#[test]
fn lan_category_upsert_membership_and_delete_sync() {
    let dir_a = tempfile::tempdir().unwrap();
    let dir_b = tempfile::tempdir().unwrap();
    let mut st_a = Storage::open(dir_a.path()).unwrap();
    let mut st_b = Storage::open(dir_b.path()).unwrap();
    let sec_a = MemorySecretStore::default();
    let sec_b = MemorySecretStore::default();

    let eng_a = SyncEngine::load_or_init(&mut st_a, &sec_a, "Desk A".into()).unwrap();
    let mut eng_b = SyncEngine::load_or_init(&mut st_b, &sec_b, "Desk B".into()).unwrap();
    let gk = eng_a.active_group_key().unwrap().clone();
    eng_b
        .install_group_key(&mut st_b, &sec_b, gk, true)
        .unwrap();

    // Create entry + custom category on A and sync both + membership to B.
    let eid = insert_text_entry(&mut st_a, "category synced payload", false, None).unwrap();
    let entry = st_a.get_entry(&eid).unwrap().unwrap();
    let cat = Category {
        id: "cat-lan-work".into(),
        name: "Work".into(),
        color_hex: "#2563EB".into(),
        icon_name: "tag".into(),
        sort_order: 1,
        hidden: false,
        is_system: false,
    };
    st_a.upsert_category_direct(&cat).unwrap();
    st_a.add_entry_to_category(&eid, &cat.id).unwrap();

    let payload = eng_a.build_entry_payload(&st_a, &entry, false).unwrap();
    let env_entry = eng_a
        .encrypt_and_enqueue_op(&mut st_a, &eid.0, &SyncOp::UpsertEntry(Box::new(payload)))
        .unwrap();
    let env_cat = eng_a
        .encrypt_and_enqueue_op(&mut st_a, &cat.id, &SyncOp::UpsertCategory(cat.clone()))
        .unwrap();
    let env_rel = eng_a
        .encrypt_and_enqueue_op(
            &mut st_a,
            &eid.0,
            &SyncOp::SetEntryCategory {
                entry_id: eid.0.clone(),
                category_id: cat.id.clone(),
                present: true,
            },
        )
        .unwrap();

    for env in [env_entry, env_cat, env_rel] {
        let outcome = eng_b
            .apply_incoming_envelope(&mut st_b, &sec_b, &env, "lan", false, false)
            .unwrap();
        assert!(matches!(outcome, ApplyOutcome::Applied { .. }));
    }

    let cats_b = st_b.list_custom_categories().unwrap();
    assert!(cats_b.iter().any(|c| c.id == cat.id && c.name == "Work"));
    let filtered_b = st_b
        .query_entries(&EntryQuery {
            category: CategoryFilter::Custom(cat.id.clone()),
            ..EntryQuery::default()
        })
        .unwrap();
    assert_eq!(filtered_b.len(), 1);
    assert_eq!(filtered_b[0].id, eid);

    // Rename category on A -> updates on B.
    let mut renamed = cat.clone();
    renamed.name = "Work Projects".into();
    let env_rename = eng_a
        .encrypt_and_enqueue_op(&mut st_a, &cat.id, &SyncOp::UpsertCategory(renamed))
        .unwrap();
    assert!(matches!(
        eng_b
            .apply_incoming_envelope(&mut st_b, &sec_b, &env_rename, "lan", false, false)
            .unwrap(),
        ApplyOutcome::Applied { .. }
    ));
    assert!(
        st_b.list_custom_categories()
            .unwrap()
            .iter()
            .any(|c| c.id == cat.id && c.name == "Work Projects")
    );

    // Delete category on A -> removed on B, while the entry itself stays intact.
    let env_del = eng_a
        .encrypt_and_enqueue_op(
            &mut st_a,
            &cat.id,
            &SyncOp::DeleteCategory {
                category_id: cat.id.clone(),
            },
        )
        .unwrap();
    assert!(matches!(
        eng_b
            .apply_incoming_envelope(&mut st_b, &sec_b, &env_del, "lan", false, false)
            .unwrap(),
        ApplyOutcome::Applied { .. }
    ));
    assert!(
        st_b.list_custom_categories()
            .unwrap()
            .iter()
            .all(|c| c.id != cat.id)
    );
    assert_eq!(st_b.query_entries(&EntryQuery::default()).unwrap().len(), 1);
}
