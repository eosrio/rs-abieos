//! Chain-parameterized codec configuration for the pure-Rust backend.
//!
//! All defaults preserve 100% parity with C++ `abieos` and standard Antelope
//! mainnets (`500 ms` slots from `2000-01-01T00:00:00.000Z`, legacy `"EOS"`
//! key prefix, `K1`/`R1`/`WA` key variants, and lenient binary decoding).
//!
//! Chains with custom block timing (e.g., Alcor's `200 ms` / `2025-01-01` epoch),
//! custom legacy key prefixes (e.g., Wire's `"SYS"`), extended key variants
//! (e.g., Alcor's `ED`/`EM`), or consensus-strict encoding/decoding can configure
//! [`CodecOptions`] and attach it to [`AbiHandle`](super::AbiHandle).

use super::time::{format_time_microseconds, parse_time_microseconds};

/// Timing parameters controlling `block_timestamp` / `block_timestamp_type` slot encoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BlockTimestampConfig {
    /// Duration of one block slot in milliseconds (must be `> 0`).
    pub block_interval_ms: u64,
    /// Chain block-timestamp epoch in milliseconds since Unix epoch.
    pub epoch_ms: i64,
}

impl BlockTimestampConfig {
    /// Standard Antelope / EOSIO timing (`500 ms` slots, epoch `2000-01-01T00:00:00.000Z`).
    pub const ANTELOPE_DEFAULT: Self = Self {
        block_interval_ms: 500,
        epoch_ms: 946_684_800_000,
    };

    /// Alcor Testnet fork timing (`200 ms` slots, epoch `2025-01-01T00:00:00.000Z`).
    pub const ALCOR_200MS: Self = Self {
        block_interval_ms: 200,
        epoch_ms: 1_735_689_600_000,
    };

    /// Wire Network `wire-sysio` timing (`500 ms` slots, epoch `2025-01-01T00:00:00.000Z`).
    pub const WIRE_2025_500MS: Self = Self {
        block_interval_ms: 500,
        epoch_ms: 1_735_689_600_000,
    };

    /// Creates a custom [`BlockTimestampConfig`].
    #[must_use]
    pub const fn new(block_interval_ms: u64, epoch_ms: i64) -> Self {
        Self {
            block_interval_ms,
            epoch_ms,
        }
    }

    /// Validates that `block_interval_ms > 0` and fits in signed millisecond arithmetic.
    pub fn validate(&self) -> Result<(), String> {
        if self.block_interval_ms == 0 {
            return Err("block_interval_ms must be greater than 0".into());
        }
        if i64::try_from(self.block_interval_ms).is_err() {
            return Err("block_interval_ms exceeds i64::MAX".into());
        }
        Ok(())
    }

    /// Converts a `u32` wire slot into Unix timestamp milliseconds using checked arithmetic.
    pub fn slot_to_timestamp_ms(&self, slot: u32) -> Result<i64, String> {
        self.validate()?;
        let interval = i64::try_from(self.block_interval_ms)
            .map_err(|_| "block_interval_ms exceeds i64::MAX".to_string())?;
        let delta = i64::from(slot)
            .checked_mul(interval)
            .ok_or_else(|| "block_timestamp arithmetic overflow".to_string())?;
        self.epoch_ms
            .checked_add(delta)
            .ok_or_else(|| "block_timestamp arithmetic overflow".to_string())
    }

    /// Floors a Unix timestamp in milliseconds to a `u32` wire slot using strict checked arithmetic.
    ///
    /// Rejects timestamps preceding `epoch_ms` or slots exceeding `u32::MAX`.
    pub fn timestamp_ms_to_slot(&self, timestamp_ms: i64) -> Result<u32, String> {
        self.validate()?;
        if timestamp_ms < self.epoch_ms {
            return Err(format!(
                "block_timestamp {timestamp_ms}ms precedes chain epoch {}ms",
                self.epoch_ms
            ));
        }
        let delta = timestamp_ms
            .checked_sub(self.epoch_ms)
            .ok_or_else(|| "block_timestamp arithmetic overflow".to_string())?;
        let delta_u64 =
            u64::try_from(delta).map_err(|_| "block_timestamp precedes chain epoch".to_string())?;
        let slot_u64 = delta_u64 / self.block_interval_ms;
        u32::try_from(slot_u64).map_err(|_| "block_timestamp slot out of u32 range".to_string())
    }

    /// Formats a `u32` wire slot into an ISO-8601 timestamp string (`YYYY-MM-DDTHH:MM:SS.mmm`).
    pub fn format_slot(&self, slot: u32) -> Result<String, String> {
        self.format_slot_with_mode(slot, true)
    }

    /// Parses an ISO-8601 timestamp string into a `u32` wire slot using strict bounds checks.
    pub fn parse_slot(&self, iso: &str) -> Result<u32, String> {
        self.parse_slot_with_mode(iso, true)
    }

    pub(crate) fn parse_slot_with_mode(&self, iso: &str, strict: bool) -> Result<u32, String> {
        self.validate()?;
        let us = parse_time_microseconds(iso)? as i64;
        let ms = us / 1000;
        if strict {
            self.timestamp_ms_to_slot(ms)
        } else {
            let interval = self.block_interval_ms as i64;
            Ok((ms.wrapping_sub(self.epoch_ms) / interval) as u32)
        }
    }

    pub(crate) fn format_slot_with_mode(&self, slot: u32, strict: bool) -> Result<String, String> {
        self.validate()?;
        if strict {
            let ms = self.slot_to_timestamp_ms(slot)?;
            let us = u64::try_from(ms)
                .ok()
                .and_then(|m| m.checked_mul(1000))
                .ok_or_else(|| "block_timestamp out of representable UTC range".to_string())?;
            Ok(format_time_microseconds(us))
        } else {
            let ms = (u64::from(slot))
                .wrapping_mul(self.block_interval_ms)
                .wrapping_add(self.epoch_ms as u64);
            Ok(format_time_microseconds(ms.wrapping_mul(1000)))
        }
    }
}

impl Default for BlockTimestampConfig {
    fn default() -> Self {
        Self::ANTELOPE_DEFAULT
    }
}

/// String encoding scheme for an extended key or signature variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ExtendedKeyEncoding {
    /// Standard Antelope Base58Check with a 4-byte RIPEMD-160 checksum suffixed by the type tag.
    Base58Ripemd160,
    /// Raw Base58 without a checksum (e.g., Alcor `ED` / Solana Ed25519 keys & signatures).
    Base58Raw,
    /// Lowercase/uppercase hex encoding accepting an optional `0x` prefix on parse.
    Hex {
        /// When `true`, binary-to-string formatting prefixes the hex payload with `"0x"`.
        emit_0x_prefix: bool,
    },
}

/// Wire and display specification for a non-standard key or signature variant (`idx >= 3`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ExtendedKeyType {
    /// Wire `varuint32` variant discriminant (e.g., `3` for Alcor `EM`, `4` for Alcor `ED`).
    pub variant_index: u32,
    /// Short type tag appearing between `<BASE>_` and `_<payload>` (e.g., `"ED"`, `"EM"`).
    pub tag: String,
    /// Exact binary byte length for `public_key` (`None` if not supported for `public_key`).
    pub public_key_len: Option<usize>,
    /// Exact binary byte length for `private_key` (`None` if not supported for `private_key`).
    pub private_key_len: Option<usize>,
    /// Exact binary byte length for `signature` (`None` if not supported for `signature`).
    pub signature_len: Option<usize>,
    /// String encoding used for the payload.
    pub encoding: ExtendedKeyEncoding,
}

impl ExtendedKeyType {
    /// Alcor `ED` (Solana / RFC 8032 Ed25519) key and signature variant (`index = 4`):
    /// - `PUB_ED_` + raw base58 (32 bytes)
    /// - `PVT_ED_` + raw base58 (64 bytes: seed || pubkey)
    /// - `SIG_ED_` + raw base58 (96 bytes: pubkey || detached sig)
    #[must_use]
    pub fn alcor_ed() -> Self {
        Self {
            variant_index: 4,
            tag: "ED".into(),
            public_key_len: Some(32),
            private_key_len: Some(64),
            signature_len: Some(96),
            encoding: ExtendedKeyEncoding::Base58Raw,
        }
    }

    /// Alcor `EM` (Ethereum / MetaMask secp256k1) raw hex variant (`index = 3`):
    /// - `PUB_EM_0x` / `PUB_EM_` + hex (33-byte compressed wire representation; accepts optional
    ///   `0x` on parse and emits `0x`; uncompressed point expansion requires curve arithmetic
    ///   outside `rs_abieos`'s zero-dependency codec)
    /// - `PVT_EM_0x` + hex (32-byte secret)
    /// - `SIG_EM_0x` + hex (65-byte `r || s || v`)
    #[must_use]
    pub fn alcor_em_raw() -> Self {
        Self {
            variant_index: 3,
            tag: "EM".into(),
            public_key_len: Some(33),
            private_key_len: Some(32),
            signature_len: Some(65),
            encoding: ExtendedKeyEncoding::Hex {
                emit_0x_prefix: true,
            },
        }
    }
}

/// Configurable key and signature string prefixes and extended variants.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct KeyFormatConfig {
    /// Legacy K1 public key prefix (default `"EOS"`; e.g., `"SYS"` on Wire Network).
    /// Set to an empty string `""` to disable legacy prefix parsing.
    pub legacy_public_prefix: String,
    /// Modern typed public key prefix before `_<TAG>_` (default `"PUB"`).
    pub public_base_prefix: String,
    /// Modern typed private key prefix before `_<TAG>_` (default `"PVT"`).
    pub private_base_prefix: String,
    /// Modern typed signature prefix before `_<TAG>_` (default `"SIG"`).
    pub signature_base_prefix: String,
    /// When `true` and `legacy_public_prefix` is non-empty, binary-to-JSON emits K1 public
    /// keys using the legacy `<legacy_public_prefix><base58>` format instead of `PUB_K1_`.
    /// Default is `false` (matches C++ `abieos`).
    pub emit_legacy_k1: bool,
    /// Optional fork-specific extended key/signature variants beyond built-in `K1`/`R1`/`WA`.
    pub extended_types: Vec<ExtendedKeyType>,
}

impl KeyFormatConfig {
    /// Standard Antelope key format (`legacy_public_prefix = "EOS"`, `PUB`/`PVT`/`SIG`, `K1`/`R1`/`WA`).
    #[must_use]
    pub fn antelope_default() -> Self {
        Self {
            legacy_public_prefix: "EOS".into(),
            public_base_prefix: "PUB".into(),
            private_base_prefix: "PVT".into(),
            signature_base_prefix: "SIG".into(),
            emit_legacy_k1: false,
            extended_types: Vec::new(),
        }
    }

    /// Wire Network `wire-sysio` key format (`legacy_public_prefix = "SYS"`).
    #[must_use]
    pub fn wire_sysio() -> Self {
        Self::antelope_default().with_legacy_public_prefix("SYS")
    }

    /// Alcor Testnet key format (`legacy_public_prefix = "EOS"` plus `EM` and `ED` variants).
    #[must_use]
    pub fn alcor_testnet() -> Self {
        Self::antelope_default()
            .with_extended_type(ExtendedKeyType::alcor_em_raw())
            .with_extended_type(ExtendedKeyType::alcor_ed())
    }

    /// Sets the legacy K1 public key prefix (e.g., `"EOS"`, `"SYS"`, or `""` to disable).
    #[must_use]
    pub fn with_legacy_public_prefix(mut self, prefix: impl Into<String>) -> Self {
        self.legacy_public_prefix = prefix.into();
        self
    }

    /// Controls whether binary-to-JSON emits K1 public keys with the legacy prefix.
    #[must_use]
    pub const fn with_emit_legacy_k1(mut self, emit_legacy_k1: bool) -> Self {
        self.emit_legacy_k1 = emit_legacy_k1;
        self
    }

    /// Registers an additional fork-specific [`ExtendedKeyType`].
    #[must_use]
    pub fn with_extended_type(mut self, ext: ExtendedKeyType) -> Self {
        self.extended_types.push(ext);
        self
    }

    /// Validates configuration invariants (non-empty base prefixes, unique extended tags/indices).
    pub fn validate(&self) -> Result<(), String> {
        if self.public_base_prefix.is_empty()
            || self.private_base_prefix.is_empty()
            || self.signature_base_prefix.is_empty()
        {
            return Err("key base prefixes must not be empty".into());
        }
        for (i, ext) in self.extended_types.iter().enumerate() {
            if ext.variant_index < 3 {
                return Err(format!(
                    "extended key variant index {} conflicts with built-in K1/R1/WA (0..=2)",
                    ext.variant_index
                ));
            }
            if ext.tag.is_empty() || ext.tag.contains('_') {
                return Err(format!("invalid extended key tag \"{}\"", ext.tag));
            }
            for other in &self.extended_types[..i] {
                if other.variant_index == ext.variant_index || other.tag == ext.tag {
                    return Err(format!(
                        "duplicate extended key definition for tag \"{}\" / index {}",
                        ext.tag, ext.variant_index
                    ));
                }
            }
        }
        Ok(())
    }
}

impl Default for KeyFormatConfig {
    fn default() -> Self {
        Self::antelope_default()
    }
}

/// Complete codec configuration for [`AbiHandle`](super::AbiHandle).
///
/// [`CodecOptions::default()`] preserves 100% parity with C++ `abieos` and `rs_abieos 0.7.0`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct CodecOptions {
    /// Block slot interval and epoch for `block_timestamp` / `block_timestamp_type`.
    pub block_timestamp: BlockTimestampConfig,
    /// Legacy/modern key prefixes and optional fork key variants.
    pub keys: KeyFormatConfig,
    /// Consensus-strict binary writing:
    /// - Rejects unexpected extra JSON fields even in reorderable mode.
    /// - Rejects pre-epoch or `u32`-overflowing `block_timestamp` values instead of wrapping.
    pub strict_write: bool,
    /// Consensus-strict binary reading:
    /// - Rejects non-`0`/`1` bytes for `bool` and `optional` discriminants.
    /// - Rejects non-canonical overlong or `u32`-overflowing `varuint32` encodings.
    /// - Rejects unconsumed trailing bytes after top-level binary decoding.
    pub strict_read: bool,
}

impl CodecOptions {
    /// Consensus-strict configuration for both encoding and decoding.
    #[must_use]
    pub fn consensus_strict() -> Self {
        Self {
            strict_write: true,
            strict_read: true,
            ..Self::default()
        }
    }

    /// Consensus replay configuration: strict canonical writes paired with lenient reads
    /// for historical chain blobs.
    #[must_use]
    pub fn consensus_replay() -> Self {
        Self {
            strict_write: true,
            strict_read: false,
            ..Self::default()
        }
    }

    /// Preconfigured options matching Alcor Testnet (`200 ms` / `2025-01-01` + `EM`/`ED` keys).
    #[must_use]
    pub fn alcor_testnet() -> Self {
        Self {
            block_timestamp: BlockTimestampConfig::ALCOR_200MS,
            keys: KeyFormatConfig::alcor_testnet(),
            strict_write: false,
            strict_read: false,
        }
    }

    /// Preconfigured options matching Wire Network (`500 ms` / `2025-01-01` + `"SYS"` legacy keys).
    #[must_use]
    pub fn wire_sysio() -> Self {
        Self {
            block_timestamp: BlockTimestampConfig::WIRE_2025_500MS,
            keys: KeyFormatConfig::wire_sysio(),
            strict_write: false,
            strict_read: false,
        }
    }

    /// Sets [`BlockTimestampConfig`].
    #[must_use]
    pub const fn with_block_timestamp(mut self, block_timestamp: BlockTimestampConfig) -> Self {
        self.block_timestamp = block_timestamp;
        self
    }

    /// Sets [`KeyFormatConfig`].
    #[must_use]
    pub fn with_keys(mut self, keys: KeyFormatConfig) -> Self {
        self.keys = keys;
        self
    }

    /// Enables or disables consensus-strict binary writing.
    #[must_use]
    pub const fn with_strict_write(mut self, strict_write: bool) -> Self {
        self.strict_write = strict_write;
        self
    }

    /// Enables or disables consensus-strict binary reading.
    #[must_use]
    pub const fn with_strict_read(mut self, strict_read: bool) -> Self {
        self.strict_read = strict_read;
        self
    }

    /// Validates all nested configuration fields.
    pub fn validate(&self) -> Result<(), String> {
        self.block_timestamp.validate()?;
        self.keys.validate()?;
        Ok(())
    }
}
