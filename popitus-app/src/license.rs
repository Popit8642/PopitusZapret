use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

const KEY_PREFIX: &str = "POPITUS-";
const SAVED_KEY_FILE: &str = "popitus_pro.key";

/// Public Ed25519 key embedded in PopitusZapret.
/// Private signing key stays only on the owner's machine (`popitus-keygen-secret.key`).
pub const PUBLIC_KEY_BYTES: [u8; 32] = [
    0xc3, 0xce, 0x94, 0xdc, 0xb5, 0xa9, 0x7b, 0x00,
    0xd7, 0xc5, 0xdb, 0x24, 0x95, 0xd9, 0xcb, 0x2d,
    0x2a, 0x65, 0x23, 0xc1, 0x03, 0x87, 0xe9, 0xc6,
    0xcb, 0x52, 0xb4, 0x91, 0x7c, 0x48, 0xcd, 0x67,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProxyScheme {
    Http,
    Socks5,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProxyConfig {
    pub scheme: ProxyScheme,
    pub host: String,
    pub port: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LicensePayload {
    pub proxy: ProxyConfig,
    /// Unix timestamp (UTC seconds) when access expires
    pub expires_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

impl LicensePayload {
    pub fn now_unix() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    }

    pub fn is_expired(&self) -> bool {
        Self::now_unix() >= self.expires_at
    }

    pub fn remaining_days(&self) -> u64 {
        let now = Self::now_unix();
        if now >= self.expires_at {
            0
        } else {
            let secs = self.expires_at - now;
            (secs + 86_399) / 86_400
        }
    }
}

/// Mask/unmask payload bytes using a deterministic SHA-256 keystream derived from the public key.
pub fn xor_mask(data: &[u8], pub_key: &[u8; 32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    let mut counter: u32 = 0;
    let mut offset = 0;
    while offset < data.len() {
        let mut hasher = Sha256::new();
        hasher.update(pub_key);
        hasher.update(b"popitus-mask-v1");
        hasher.update(counter.to_le_bytes());
        let block = hasher.finalize();
        for &b in block.iter() {
            if offset >= data.len() {
                break;
            }
            out.push(data[offset] ^ b);
            offset += 1;
        }
        counter += 1;
    }
    out
}

/// Verify an access key against a specific Ed25519 public key.
pub fn verify_key_with_pubkey(
    raw_key: &str,
    pub_key_bytes: &[u8; 32],
) -> Result<LicensePayload, String> {
    let trimmed = raw_key.trim();
    let body = trimmed
        .strip_prefix(KEY_PREFIX)
        .ok_or_else(|| "Ключ должен начинаться с POPITUS-".to_string())?;

    let (payload_b64, sig_b64) = body
        .split_once('.')
        .ok_or_else(|| "Неверный формат ключа доступа.".to_string())?;

    let masked = URL_SAFE_NO_PAD
        .decode(payload_b64)
        .map_err(|_| "Ключ повреждён (ошибка декодирования).".to_string())?;

    let sig_bytes = URL_SAFE_NO_PAD
        .decode(sig_b64)
        .map_err(|_| "Подпись ключа повреждена.".to_string())?;

    let sig_arr: [u8; 64] = sig_bytes
        .try_into()
        .map_err(|_| "Неверная длина подписи ключа.".to_string())?;
    let signature = Signature::from_bytes(&sig_arr);

    let verifying_key = VerifyingKey::from_bytes(pub_key_bytes)
        .map_err(|_| "Внутренняя ошибка проверки ключа.".to_string())?;

    verifying_key
        .verify(&masked, &signature)
        .map_err(|_| "Ключ недействителен (ошибка подписи).".to_string())?;

    let json_bytes = xor_mask(&masked, pub_key_bytes);
    let payload: LicensePayload = serde_json::from_slice(&json_bytes)
        .map_err(|_| "Не удалось прочитать данные ключа.".to_string())?;

    if payload.is_expired() {
        return Err(
            "Срок действия ключа истёк. Напишите @Pop_it016 в Telegram для продления (40 руб./мес)."
                .to_string(),
        );
    }

    Ok(payload)
}

/// Verify an access key using the embedded PopitusZapret public key.
pub fn verify_key(raw_key: &str) -> Result<LicensePayload, String> {
    verify_key_with_pubkey(raw_key, &PUBLIC_KEY_BYTES)
}

pub fn load_saved_key(base_dir: &Path) -> Option<String> {
    let raw = fs::read_to_string(base_dir.join(SAVED_KEY_FILE)).ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

pub fn save_key(base_dir: &Path, key: &str) -> std::io::Result<()> {
    fs::write(base_dir.join(SAVED_KEY_FILE), key.trim())
}

pub fn delete_saved_key(base_dir: &Path) {
    let _ = fs::remove_file(base_dir.join(SAVED_KEY_FILE));
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};

    #[test]
    fn sign_and_verify_roundtrip() {
        let signing_key = SigningKey::from_bytes(&[7u8; 32]);
        let pub_bytes = signing_key.verifying_key().to_bytes();

        let payload = LicensePayload {
            proxy: ProxyConfig {
                scheme: ProxyScheme::Socks5,
                host: "1.2.3.4".to_string(),
                port: 1080,
                username: Some("friend".to_string()),
                password: Some("secret123".to_string()),
            },
            expires_at: LicensePayload::now_unix() + 30 * 86_400,
            note: Some("30 days".to_string()),
        };

        let json = serde_json::to_vec(&payload).unwrap();
        let masked = xor_mask(&json, &pub_bytes);
        let sig = signing_key.sign(&masked);
        let key_str = format!(
            "{}{}.{}",
            KEY_PREFIX,
            URL_SAFE_NO_PAD.encode(&masked),
            URL_SAFE_NO_PAD.encode(sig.to_bytes())
        );

        let verified = verify_key_with_pubkey(&key_str, &pub_bytes).unwrap();
        assert_eq!(verified.proxy.host, "1.2.3.4");
        assert_eq!(verified.proxy.port, 1080);
        assert_eq!(verified.remaining_days(), 30);

        // Tampered key must fail
        let mut tampered = key_str.clone();
        tampered.push('A');
        assert!(verify_key_with_pubkey(&tampered, &pub_bytes).is_err());
    }
}
