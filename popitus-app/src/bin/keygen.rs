#[allow(dead_code)]
#[path = "../license.rs"]
mod license;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use ed25519_dalek::{Signer, SigningKey};
use license::{xor_mask, LicensePayload, ProxyConfig, ProxyScheme};
use rand::rngs::OsRng;
use std::env;
use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;

const SECRET_FILE: &str = "popitus-keygen-secret.key";

fn secret_path() -> PathBuf {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .parent()
        .unwrap_or(&manifest_dir)
        .join(SECRET_FILE)
}

fn load_or_create_signing_key() -> SigningKey {
    let path = secret_path();
    if let Ok(content) = fs::read_to_string(&path) {
        if let Ok(bytes) = URL_SAFE_NO_PAD.decode(content.trim()) {
            if let Ok(arr) = <[u8; 32]>::try_from(bytes) {
                return SigningKey::from_bytes(&arr);
            }
        }
    }

    let key = SigningKey::generate(&mut OsRng);
    let encoded = URL_SAFE_NO_PAD.encode(key.to_bytes());
    let _ = fs::write(&path, format!("{encoded}\n"));
    eprintln!("Создан новый приватный ключ подписи: {}", path.display());
    eprintln!("НЕ ПЕРЕДАВАЙТЕ этот файл никому!");
    key
}

fn print_public_key_rust(key: &SigningKey) {
    let pub_bytes = key.verifying_key().to_bytes();
    println!("pub const PUBLIC_KEY_BYTES: [u8; 32] = [");
    for chunk in pub_bytes.chunks(8) {
        print!("   ");
        for b in chunk {
            print!(" 0x{b:02x},");
        }
        println!();
    }
    println!("];");
}

fn parse_proxy_url(input: &str) -> Result<ProxyConfig, String> {
    let trimmed = input.trim();
    let (scheme, rest) = if let Some(r) = trimmed.strip_prefix("socks5://") {
        (ProxyScheme::Socks5, r)
    } else if let Some(r) = trimmed.strip_prefix("http://") {
        (ProxyScheme::Http, r)
    } else {
        return Err("Адрес прокси должен начинаться с socks5:// или http://".to_string());
    };

    let (auth_part, host_port) = match rest.rsplit_once('@') {
        Some((a, h)) => (Some(a), h),
        None => (None, rest),
    };

    let (username, password) = match auth_part {
        Some(a) => match a.split_once(':') {
            Some((u, p)) => (Some(u.to_string()), Some(p.to_string())),
            None => (Some(a.to_string()), None),
        },
        None => (None, None),
    };

    let (host, port_str) = host_port
        .rsplit_once(':')
        .ok_or_else(|| "Укажите порт прокси, например 1.2.3.4:1080".to_string())?;
    let port = port_str
        .trim_end_matches('/')
        .parse::<u16>()
        .map_err(|_| "Некорректный порт прокси.".to_string())?;

    Ok(ProxyConfig {
        scheme,
        host: host.to_string(),
        port,
        username,
        password,
    })
}

fn prompt(label: &str) -> String {
    print!("{label}");
    let _ = io::stdout().flush();
    let mut s = String::new();
    let _ = io::stdin().read_line(&mut s);
    s.trim().to_string()
}

fn main() {
    let args: Vec<String> = env::args().collect();
    let signing_key = load_or_create_signing_key();

    if args.iter().any(|a| a == "--print-pubkey") {
        print_public_key_rust(&signing_key);
        return;
    }

    let mut proxy_url = None;
    let mut days: u64 = 30;
    let mut note: Option<String> = None;

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--proxy" if i + 1 < args.len() => {
                proxy_url = Some(args[i + 1].clone());
                i += 2;
            }
            "--days" if i + 1 < args.len() => {
                days = args[i + 1].parse().unwrap_or(30);
                i += 2;
            }
            "--note" if i + 1 < args.len() => {
                note = Some(args[i + 1].clone());
                i += 2;
            }
            _ => i += 1,
        }
    }

    let proxy_str = proxy_url.unwrap_or_else(|| {
        println!("=== Генератор ключей PopitusZapret Pro (40 руб./мес) ===");
        println!("Формат прокси: socks5://user:pass@ip:port или http://user:pass@ip:port");
        let url = prompt("Введите адрес прокси: ");
        let d = prompt("Срок действия в днях [30]: ");
        if let Ok(parsed) = d.parse::<u64>() {
            days = parsed;
        }
        let n = prompt("Комментарий (например, имя, можно пусто): ");
        if !n.is_empty() {
            note = Some(n);
        }
        url
    });

    let proxy = match parse_proxy_url(&proxy_str) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("Ошибка: {e}");
            std::process::exit(1);
        }
    };

    let expires_at = LicensePayload::now_unix() + days * 86_400;
    let payload = LicensePayload {
        proxy,
        expires_at,
        note,
    };

    let pub_bytes = signing_key.verifying_key().to_bytes();
    let json = serde_json::to_vec(&payload).expect("serialize payload");
    let masked = xor_mask(&json, &pub_bytes);
    let sig = signing_key.sign(&masked);

    let key_str = format!(
        "POPITUS-{}.{}",
        URL_SAFE_NO_PAD.encode(&masked),
        URL_SAFE_NO_PAD.encode(sig.to_bytes())
    );

    println!("\nГотовый ключ доступа (срок: {days} дн.):\n");
    println!("{key_str}\n");

    if pub_bytes != license::PUBLIC_KEY_BYTES {
        eprintln!(
            "ВНИМАНИЕ: публичный ключ в src/license.rs отличается от вашего popitus-keygen-secret.key!"
        );
        eprintln!("Запустите с флагом --print-pubkey и обновите PUBLIC_KEY_BYTES в src/license.rs.");
    }
}
