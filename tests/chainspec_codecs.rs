#![cfg(feature = "rust-backend")]

use rs_abieos::{
    AbiHandle, Abieos, BlockTimestampConfig, CodecOptions, ExtendedKeyEncoding, ExtendedKeyType,
    KeyFormatConfig,
};

const SIMPLE_STRUCT_ABI: &str = r#"{
    "version": "eosio::abi/1.2",
    "types": [],
    "structs": [
        {
            "name": "pair",
            "base": "",
            "fields": [
                { "name": "a", "type": "uint32" },
                { "name": "b", "type": "uint32" }
            ]
        },
        {
            "name": "slot_record",
            "base": "",
            "fields": [
                { "name": "ts", "type": "block_timestamp" },
                { "name": "ts_alias", "type": "block_timestamp_type" },
                { "name": "signer", "type": "public_key" }
            ]
        },
        {
            "name": "strict_sample",
            "base": "",
            "fields": [
                { "name": "flag", "type": "bool" },
                { "name": "maybe", "type": "uint32?" },
                { "name": "items", "type": "uint8[]" }
            ]
        }
    ],
    "actions": [],
    "tables": [],
    "ricardian_clauses": [],
    "variants": [
        {
            "name": "num_or_str",
            "types": ["uint32", "string"]
        }
    ]
}"#;

#[test]
fn default_500ms_antelope_block_timestamp_preserves_parity() {
    let cfg = BlockTimestampConfig::default();
    assert_eq!(cfg, BlockTimestampConfig::ANTELOPE_DEFAULT);
    assert_eq!(cfg.block_interval_ms, 500);
    assert_eq!(cfg.epoch_ms, 946_684_800_000);

    assert_eq!(cfg.slot_to_timestamp_ms(0).unwrap(), 946_684_800_000);
    assert_eq!(cfg.slot_to_timestamp_ms(1).unwrap(), 946_684_800_500);
    assert_eq!(cfg.slot_to_timestamp_ms(2).unwrap(), 946_684_801_000);
    assert_eq!(cfg.timestamp_ms_to_slot(946_684_800_000).unwrap(), 0);
    assert_eq!(cfg.timestamp_ms_to_slot(946_684_800_499).unwrap(), 0);
    assert_eq!(cfg.timestamp_ms_to_slot(946_684_800_500).unwrap(), 1);
    assert_eq!(cfg.timestamp_ms_to_slot(946_684_800_999).unwrap(), 1);

    assert_eq!(cfg.format_slot(0).unwrap(), "2000-01-01T00:00:00.000");
    assert_eq!(cfg.format_slot(1).unwrap(), "2000-01-01T00:00:00.500");
    assert_eq!(cfg.parse_slot("2000-01-01T00:00:00.000").unwrap(), 0);
    assert_eq!(cfg.parse_slot("2000-01-01T00:00:00.499").unwrap(), 0);
    assert_eq!(cfg.parse_slot("2000-01-01T00:00:00.500").unwrap(), 1);

    let abieos = Abieos::new();
    let mut handle = AbiHandle::builtin_only();

    for ty in ["block_timestamp", "block_timestamp_type"] {
        let json = r#""2025-01-01T00:00:01.000""#;
        let legacy_bin = abieos.json_to_bin_native(0, ty, json).unwrap();
        let handle_bin = handle.json_to_bin(ty, json).unwrap();
        assert_eq!(handle_bin, legacy_bin);

        let expected_slot = ((1_735_689_601_000i64 - 946_684_800_000i64) / 500) as u32;
        assert_eq!(handle_bin, expected_slot.to_le_bytes());

        let legacy_json = abieos.bin_to_json_native(0, ty, &handle_bin).unwrap();
        let handle_json = handle.bin_to_json(ty, &handle_bin).unwrap();
        assert_eq!(handle_json, legacy_json);
        assert_eq!(handle_json, json);
    }
}

#[test]
fn alcor_200ms_and_wire_2025_block_timestamp_codecs() {
    let alcor = BlockTimestampConfig::ALCOR_200MS;
    assert_eq!(alcor.block_interval_ms, 200);
    assert_eq!(alcor.epoch_ms, 1_735_689_600_000);

    assert_eq!(alcor.format_slot(0).unwrap(), "2025-01-01T00:00:00.000");
    assert_eq!(alcor.format_slot(1).unwrap(), "2025-01-01T00:00:00.200");
    assert_eq!(alcor.format_slot(5).unwrap(), "2025-01-01T00:00:01.000");
    assert_eq!(alcor.parse_slot("2025-01-01T00:00:00.000").unwrap(), 0);
    assert_eq!(alcor.parse_slot("2025-01-01T00:00:00.199").unwrap(), 0);
    assert_eq!(alcor.parse_slot("2025-01-01T00:00:00.200").unwrap(), 1);
    assert_eq!(alcor.parse_slot("2025-01-01T00:00:00.999").unwrap(), 4);
    assert_eq!(alcor.parse_slot("2025-01-01T00:00:01.000").unwrap(), 5);

    let mut alcor_handle =
        AbiHandle::from_json_with_options(SIMPLE_STRUCT_ABI, CodecOptions::alcor_testnet())
            .unwrap();
    let mut default_handle = AbiHandle::from_json(SIMPLE_STRUCT_ABI).unwrap();

    // Synthetic K1 public key wire payload (variant 0 + 33 bytes).
    let mut k1_wire = vec![0u8];
    k1_wire.push(0x02);
    k1_wire.extend_from_slice(&[0x11; 32]);
    let pub_k1_json = default_handle.bin_to_json("public_key", &k1_wire).unwrap();

    let payload = format!(
        r#"{{"ts":"2025-01-01T00:00:01.000","ts_alias":"2025-01-01T00:00:00.200","signer":{pub_k1_json}}}"#
    );
    let alcor_bin = alcor_handle.json_to_bin("slot_record", &payload).unwrap();
    assert_eq!(&alcor_bin[0..4], &5u32.to_le_bytes());
    assert_eq!(&alcor_bin[4..8], &1u32.to_le_bytes());
    assert_eq!(&alcor_bin[8..], k1_wire.as_slice());

    let decoded = alcor_handle.bin_to_json("slot_record", &alcor_bin).unwrap();
    assert_eq!(decoded, payload);

    // Wire 2025-01-01 500ms timing.
    let mut wire_handle = AbiHandle::builtin_only_with_options(CodecOptions::wire_sysio()).unwrap();
    let wire_bin = wire_handle
        .json_to_bin("block_timestamp", r#""2025-01-01T00:00:01.000""#)
        .unwrap();
    assert_eq!(wire_bin, 2u32.to_le_bytes());
    assert_eq!(
        wire_handle
            .bin_to_json("block_timestamp", &wire_bin)
            .unwrap(),
        r#""2025-01-01T00:00:01.000""#
    );
}

#[test]
fn block_timestamp_validation_and_pre_epoch_strict_vs_lenient() {
    // Zero interval is rejected everywhere.
    let zero_cfg = BlockTimestampConfig::new(0, 0);
    assert!(zero_cfg.validate().is_err());
    assert!(zero_cfg.slot_to_timestamp_ms(0).is_err());
    assert!(zero_cfg.timestamp_ms_to_slot(0).is_err());
    assert!(
        AbiHandle::builtin_only_with_options(
            CodecOptions::default().with_block_timestamp(zero_cfg)
        )
        .is_err()
    );

    // Interval > i64::MAX is rejected.
    let huge_interval = BlockTimestampConfig::new(u64::MAX, 0);
    assert!(huge_interval.validate().is_err());

    // Overflowing slot arithmetic is rejected in strict helpers.
    let large_cfg = BlockTimestampConfig::new(1_000_000_000_000, 0);
    assert!(large_cfg.slot_to_timestamp_ms(u32::MAX).is_err());
    assert!(large_cfg.format_slot(u32::MAX).is_err());

    // Timestamp exceeding u32::MAX slots is rejected.
    let tiny_interval = BlockTimestampConfig::new(1, 0);
    assert!(
        tiny_interval
            .timestamp_ms_to_slot(i64::from(u32::MAX) + 1)
            .is_err()
    );

    // Pre-epoch timestamp for Alcor 2025-01-01 epoch:
    let pre_epoch = r#""2024-12-31T23:59:59.800""#;
    assert!(
        BlockTimestampConfig::ALCOR_200MS
            .parse_slot("2024-12-31T23:59:59.800")
            .is_err()
    );

    let mut strict_handle =
        AbiHandle::builtin_only_with_options(CodecOptions::alcor_testnet().with_strict_write(true))
            .unwrap();
    assert!(
        strict_handle
            .json_to_bin("block_timestamp", pre_epoch)
            .is_err()
    );

    let mut lenient_handle =
        AbiHandle::builtin_only_with_options(CodecOptions::alcor_testnet()).unwrap();
    // Lenient write wraps like C++ abieos (-1 as u32 == u32::MAX).
    let wrapped = lenient_handle
        .json_to_bin("block_timestamp", pre_epoch)
        .unwrap();
    assert_eq!(wrapped, u32::MAX.to_le_bytes());

    // json_to_bin_strict enforces strict write even on a lenient handle.
    assert!(
        lenient_handle
            .json_to_bin_strict("block_timestamp", pre_epoch)
            .is_err()
    );
}

#[test]
fn wire_sys_legacy_key_prefix_and_disabled_legacy_prefix() {
    let mut k1_wire = vec![0u8, 0x02];
    k1_wire.extend_from_slice(&[0x22; 32]);

    let mut eos_legacy = AbiHandle::builtin_only_with_options(
        CodecOptions::default()
            .with_keys(KeyFormatConfig::antelope_default().with_emit_legacy_k1(true)),
    )
    .unwrap();
    let mut sys_legacy = AbiHandle::builtin_only_with_options(
        CodecOptions::default().with_keys(KeyFormatConfig::wire_sysio().with_emit_legacy_k1(true)),
    )
    .unwrap();

    let eos_str_json = eos_legacy.bin_to_json("public_key", &k1_wire).unwrap();
    let sys_str_json = sys_legacy.bin_to_json("public_key", &k1_wire).unwrap();
    let eos_str = eos_str_json.trim_matches('"');
    let sys_str = sys_str_json.trim_matches('"');
    assert!(eos_str.starts_with("EOS"));
    assert!(sys_str.starts_with("SYS"));
    assert_eq!(&eos_str[3..], &sys_str[3..]);

    // Wire config parses SYS legacy keys, emits PUB_K1_ by default, and rejects EOS legacy keys.
    let mut wire = AbiHandle::builtin_only_with_options(CodecOptions::wire_sysio()).unwrap();
    let encoded_wire = wire.json_to_bin("public_key", &sys_str_json).unwrap();
    assert_eq!(encoded_wire, k1_wire);
    let modern_json = wire.bin_to_json("public_key", &encoded_wire).unwrap();
    assert!(modern_json.starts_with(r#""PUB_K1_"#));
    assert!(wire.json_to_bin("public_key", &eos_str_json).is_err());

    // Default config rejects SYS legacy keys.
    let mut default = AbiHandle::builtin_only();
    assert!(default.json_to_bin("public_key", &sys_str_json).is_err());

    // Disabled legacy prefix rejects both EOS and SYS, still accepts PUB_K1_.
    let mut no_legacy = AbiHandle::builtin_only_with_options(
        CodecOptions::default()
            .with_keys(KeyFormatConfig::antelope_default().with_legacy_public_prefix("")),
    )
    .unwrap();
    assert!(no_legacy.json_to_bin("public_key", &eos_str_json).is_err());
    assert!(no_legacy.json_to_bin("public_key", &sys_str_json).is_err());
    assert_eq!(
        no_legacy.json_to_bin("public_key", &modern_json).unwrap(),
        k1_wire
    );
}

#[test]
fn alcor_ed_and_em_extended_key_variants_roundtrip() {
    let mut alcor = AbiHandle::builtin_only_with_options(CodecOptions::alcor_testnet()).unwrap();
    let mut default = AbiHandle::builtin_only();

    // ED (variant 4, raw base58) — include leading 0x00 bytes to verify '1' preservation.
    let mut ed_pub_wire = vec![4u8, 0x00, 0x00];
    ed_pub_wire.extend(1u8..=30u8);
    assert_eq!(ed_pub_wire.len(), 1 + 32);

    let ed_pub_json = alcor.bin_to_json("public_key", &ed_pub_wire).unwrap();
    assert!(ed_pub_json.starts_with(r#""PUB_ED_11"#));
    assert_eq!(
        alcor.json_to_bin("public_key", &ed_pub_json).unwrap(),
        ed_pub_wire
    );
    assert!(default.bin_to_json("public_key", &ed_pub_wire).is_err());
    assert!(default.json_to_bin("public_key", &ed_pub_json).is_err());

    // ED private key (64 bytes) & signature (96 bytes).
    let mut ed_priv_wire = vec![4u8];
    ed_priv_wire.extend_from_slice(&[0x33; 64]);
    let ed_priv_json = alcor.bin_to_json("private_key", &ed_priv_wire).unwrap();
    assert!(ed_priv_json.starts_with(r#""PVT_ED_"#));
    assert_eq!(
        alcor.json_to_bin("private_key", &ed_priv_json).unwrap(),
        ed_priv_wire
    );

    let mut ed_sig_wire = vec![4u8];
    ed_sig_wire.extend_from_slice(&[0x44; 96]);
    let ed_sig_json = alcor.bin_to_json("signature", &ed_sig_wire).unwrap();
    assert!(ed_sig_json.starts_with(r#""SIG_ED_"#));
    assert_eq!(
        alcor.json_to_bin("signature", &ed_sig_json).unwrap(),
        ed_sig_wire
    );

    // Wrong length for ED public key (31 bytes instead of 32).
    assert!(
        alcor
            .json_to_bin("public_key", r#""PUB_ED_1111111111111111111111111111111""#)
            .is_err()
    );

    // EM (variant 3, hex with optional 0x prefix).
    let mut em_pub_wire = vec![3u8, 0x03];
    em_pub_wire.extend_from_slice(&[0xab; 32]);
    let em_pub_json = alcor.bin_to_json("public_key", &em_pub_wire).unwrap();
    assert!(em_pub_json.starts_with(r#""PUB_EM_0x03"#));
    assert_eq!(
        alcor.json_to_bin("public_key", &em_pub_json).unwrap(),
        em_pub_wire
    );
    // Also accepts EM without 0x and with uppercase 0X.
    let no_0x = em_pub_json.replacen("0x", "", 1);
    let upper_0x = em_pub_json.to_ascii_uppercase();
    assert_eq!(
        alcor.json_to_bin("public_key", &no_0x).unwrap(),
        em_pub_wire
    );
    assert_eq!(
        alcor.json_to_bin("public_key", &upper_0x).unwrap(),
        em_pub_wire
    );

    let mut em_priv_wire = vec![3u8];
    em_priv_wire.extend_from_slice(&[0x55; 32]);
    let em_priv_json = alcor.bin_to_json("private_key", &em_priv_wire).unwrap();
    assert!(em_priv_json.starts_with(r#""PVT_EM_0x"#));
    assert_eq!(
        alcor.json_to_bin("private_key", &em_priv_json).unwrap(),
        em_priv_wire
    );

    let mut em_sig_wire = vec![3u8];
    em_sig_wire.extend_from_slice(&[0x66; 65]);
    let em_sig_json = alcor.bin_to_json("signature", &em_sig_wire).unwrap();
    assert!(em_sig_json.starts_with(r#""SIG_EM_0x"#));
    assert_eq!(
        alcor.json_to_bin("signature", &em_sig_json).unwrap(),
        em_sig_wire
    );

    // Wrong length EM signature (64 bytes instead of 65).
    let bad_em_sig = format!(r#""SIG_EM_0x{}""#, "66".repeat(64));
    assert!(alcor.json_to_bin("signature", &bad_em_sig).is_err());
}

#[test]
fn custom_base58_ripemd160_extended_variant_and_validation() {
    let custom_ext = ExtendedKeyType {
        variant_index: 5,
        tag: "TST".into(),
        public_key_len: Some(33),
        private_key_len: None,
        signature_len: Some(65),
        encoding: ExtendedKeyEncoding::Base58Ripemd160,
    };
    let mut handle = AbiHandle::builtin_only_with_options(
        CodecOptions::default()
            .with_keys(KeyFormatConfig::antelope_default().with_extended_type(custom_ext.clone())),
    )
    .unwrap();

    let mut pub_wire = vec![5u8, 0x02];
    pub_wire.extend_from_slice(&[0x77; 32]);
    let pub_json = handle.bin_to_json("public_key", &pub_wire).unwrap();
    assert!(pub_json.starts_with(r#""PUB_TST_"#));
    assert_eq!(
        handle.json_to_bin("public_key", &pub_json).unwrap(),
        pub_wire
    );

    // Tampered checksum character fails RIPEMD-160 check.
    let mut tampered = pub_json.trim_matches('"').to_string();
    let replacement = if tampered.ends_with('1') { '2' } else { '1' };
    tampered.pop();
    tampered.push(replacement);
    assert!(
        handle
            .json_to_bin("public_key", &format!(r#""{tampered}""#))
            .is_err()
    );

    // private_key_len == None rejects variant 5 for private_key.
    let mut priv_wire = vec![5u8];
    priv_wire.extend_from_slice(&[0x88; 32]);
    assert!(handle.bin_to_json("private_key", &priv_wire).is_err());

    // KeyFormatConfig validation errors.
    let mut empty_base = KeyFormatConfig::antelope_default();
    empty_base.public_base_prefix.clear();
    assert!(empty_base.validate().is_err());

    let builtin_collision = ExtendedKeyType {
        variant_index: 2,
        ..custom_ext.clone()
    };
    assert!(
        KeyFormatConfig::antelope_default()
            .with_extended_type(builtin_collision)
            .validate()
            .is_err()
    );

    let underscore_tag = ExtendedKeyType {
        tag: "BAD_TAG".into(),
        ..custom_ext.clone()
    };
    assert!(
        KeyFormatConfig::antelope_default()
            .with_extended_type(underscore_tag)
            .validate()
            .is_err()
    );

    assert!(
        KeyFormatConfig::antelope_default()
            .with_extended_type(custom_ext.clone())
            .with_extended_type(custom_ext)
            .validate()
            .is_err()
    );
}

#[test]
fn strict_write_vs_lenient_write_rules() {
    let mut lenient = AbiHandle::from_json(SIMPLE_STRUCT_ABI).unwrap();
    let mut strict =
        AbiHandle::from_json_with_options(SIMPLE_STRUCT_ABI, CodecOptions::consensus_replay())
            .unwrap();

    // Default lenient reorderable mode matches C++ abieos.
    assert_eq!(
        lenient.json_to_bin("pair", r#"{"b":2,"a":1}"#).unwrap(),
        [1, 0, 0, 0, 2, 0, 0, 0]
    );
    assert_eq!(
        lenient
            .json_to_bin("pair", r#"{"a":1,"b":2,"extra":99}"#)
            .unwrap(),
        [1, 0, 0, 0, 2, 0, 0, 0]
    );
    assert_eq!(
        lenient
            .json_to_bin("pair", r#"{"a":1,"a":7,"b":2}"#)
            .unwrap(),
        [7, 0, 0, 0, 2, 0, 0, 0]
    );

    // strict_write rejects unknown extra fields and duplicate keys even in reorderable mode.
    assert_eq!(
        strict.json_to_bin("pair", r#"{"b":2,"a":1}"#).unwrap(),
        [1, 0, 0, 0, 2, 0, 0, 0]
    );
    assert!(
        strict
            .json_to_bin("pair", r#"{"a":1,"b":2,"extra":99}"#)
            .is_err()
    );
    assert!(
        strict
            .json_to_bin("pair", r#"{"a":1,"a":7,"b":2}"#)
            .is_err()
    );

    // json_to_bin_strict enforces field order, no extra fields, and no duplicates even on lenient handle.
    assert_eq!(
        lenient
            .json_to_bin_strict("pair", r#"{"a":1,"b":2}"#)
            .unwrap(),
        [1, 0, 0, 0, 2, 0, 0, 0]
    );
    assert!(
        lenient
            .json_to_bin_strict("pair", r#"{"b":2,"a":1}"#)
            .is_err()
    );
    assert!(
        lenient
            .json_to_bin_strict("pair", r#"{"a":1,"b":2,"extra":99}"#)
            .is_err()
    );
    assert!(
        lenient
            .json_to_bin_strict("pair", r#"{"a":1,"a":7,"b":2}"#)
            .is_err()
    );
}

#[test]
fn strict_read_vs_lenient_read_rules() {
    let mut replay =
        AbiHandle::from_json_with_options(SIMPLE_STRUCT_ABI, CodecOptions::consensus_replay())
            .unwrap();
    let mut strict =
        AbiHandle::from_json_with_options(SIMPLE_STRUCT_ABI, CodecOptions::consensus_strict())
            .unwrap();

    // Non-0/1 bool byte (0x02).
    assert_eq!(replay.bin_to_json("bool", &[0x02]).unwrap(), "true");
    assert!(strict.bin_to_json("bool", &[0x02]).is_err());
    assert!(replay.bin_to_json_strict("bool", &[0x02]).is_err());
    assert_eq!(strict.bin_to_json("bool", &[0x00]).unwrap(), "false");
    assert_eq!(strict.bin_to_json("bool", &[0x01]).unwrap(), "true");

    // Non-0/1 optional tag (0x02).
    let non_canonical_opt = [0x02, 0x05, 0x00, 0x00, 0x00];
    assert_eq!(
        replay.bin_to_json("uint32?", &non_canonical_opt).unwrap(),
        "5"
    );
    assert!(strict.bin_to_json("uint32?", &non_canonical_opt).is_err());

    // Trailing bytes.
    let trailing = [0x01, 0x00, 0x00, 0x00, 0xff];
    assert_eq!(replay.bin_to_json("uint32", &trailing).unwrap(), "1");
    assert!(strict.bin_to_json("uint32", &trailing).is_err());
    assert!(replay.bin_to_json_strict("uint32", &trailing).is_err());

    // Overlong non-canonical varuint32 ([0x80, 0x00] -> 0, [0x81, 0x00] -> 1).
    assert_eq!(replay.bin_to_json("varuint32", &[0x80, 0x00]).unwrap(), "0");
    assert!(strict.bin_to_json("varuint32", &[0x80, 0x00]).is_err());
    assert_eq!(replay.bin_to_json("varuint32", &[0x81, 0x00]).unwrap(), "1");
    assert!(strict.bin_to_json("varuint32", &[0x81, 0x00]).is_err());

    // Overlong varuint32 in string, bytes, array length, and variant index.
    let overlong_empty_str = [0x80, 0x00];
    assert_eq!(
        replay.bin_to_json("string", &overlong_empty_str).unwrap(),
        r#""""#
    );
    assert!(strict.bin_to_json("string", &overlong_empty_str).is_err());
    assert!(strict.bin_to_json("bytes", &overlong_empty_str).is_err());

    // Struct with overlong array length: flag=1, maybe=None(0), items len = [0x80, 0x00].
    let overlong_struct = [0x01, 0x00, 0x80, 0x00];
    assert_eq!(
        replay
            .bin_to_json("strict_sample", &overlong_struct)
            .unwrap(),
        r#"{"flag":true,"maybe":null,"items":[]}"#
    );
    assert!(
        strict
            .bin_to_json("strict_sample", &overlong_struct)
            .is_err()
    );

    // Overlong variant index ([0x80, 0x00] -> variant 0 = uint32).
    let overlong_variant = [0x80, 0x00, 0x2a, 0x00, 0x00, 0x00];
    assert_eq!(
        replay.bin_to_json("num_or_str", &overlong_variant).unwrap(),
        r#"["uint32",42]"#
    );
    assert!(strict.bin_to_json("num_or_str", &overlong_variant).is_err());

    // 5th-byte u32 overflow in varuint32 ([0x80, 0x80, 0x80, 0x80, 0x10]).
    let overflow_varuint = [0x80, 0x80, 0x80, 0x80, 0x10];
    assert_eq!(
        replay.bin_to_json("varuint32", &overflow_varuint).unwrap(),
        "0"
    );
    assert!(strict.bin_to_json("varuint32", &overflow_varuint).is_err());

    // Canonical u32::MAX ([0xff, 0xff, 0xff, 0xff, 0x0f]) succeeds in strict mode.
    let max_varuint = [0xff, 0xff, 0xff, 0xff, 0x0f];
    assert_eq!(
        strict.bin_to_json("varuint32", &max_varuint).unwrap(),
        "4294967295"
    );
}

#[test]
fn abi_handle_constructors_and_set_options() {
    let abieos = Abieos::new();
    let abi_bin = abieos.abi_json_to_bin(SIMPLE_STRUCT_ABI).unwrap();
    let abi_hex = abi_bin
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<String>();

    let mut from_bin =
        AbiHandle::from_bin_with_options(&abi_bin, CodecOptions::alcor_testnet()).unwrap();
    let mut from_hex =
        AbiHandle::from_hex_with_options(&abi_hex, CodecOptions::alcor_testnet()).unwrap();
    assert_eq!(from_bin.options(), &CodecOptions::alcor_testnet());
    assert_eq!(from_hex.options(), &CodecOptions::alcor_testnet());

    let encoded_bin = from_bin
        .json_to_bin("block_timestamp", r#""2025-01-01T00:00:01.000""#)
        .unwrap();
    let encoded_hex = from_hex
        .json_to_bin("block_timestamp", r#""2025-01-01T00:00:01.000""#)
        .unwrap();
    assert_eq!(encoded_bin, 5u32.to_le_bytes());
    assert_eq!(encoded_hex, 5u32.to_le_bytes());

    // Reconfiguring options dynamically takes effect immediately.
    from_bin.set_options(CodecOptions::wire_sysio()).unwrap();
    assert_eq!(from_bin.options(), &CodecOptions::wire_sysio());
    assert_eq!(
        from_bin
            .json_to_bin("block_timestamp", r#""2025-01-01T00:00:01.000""#)
            .unwrap(),
        2u32.to_le_bytes()
    );
}
