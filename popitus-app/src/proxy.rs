use crate::license::{ProxyConfig, ProxyScheme};
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use std::io::{self, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[cfg(target_os = "windows")]
#[link(name = "wininet")]
extern "system" {
    fn InternetSetOptionW(
        h_internet: *mut std::ffi::c_void,
        dw_option: u32,
        lp_buffer: *mut std::ffi::c_void,
        dw_buffer_length: u32,
    ) -> i32;
}

pub struct ProxyBridge {
    pub local_port: u16,
    stop_flag: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl ProxyBridge {
    /// Start a local unauthenticated HTTP CONNECT proxy on `127.0.0.1:<ephemeral>`
    /// that forwards traffic through the upstream HTTP or SOCKS5 proxy (with auth).
    pub fn start(upstream: ProxyConfig) -> io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let local_port = listener.local_addr()?.port();
        listener.set_nonblocking(true)?;

        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_clone = Arc::clone(&stop_flag);
        let upstream = Arc::new(upstream);

        let handle = thread::spawn(move || {
            while !stop_clone.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((client, _)) => {
                        let up = Arc::clone(&upstream);
                        thread::spawn(move || {
                            let _ = handle_client(client, &up);
                        });
                    }
                    Err(ref e) if e.kind() == io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(25));
                    }
                    Err(_) => break,
                }
            }
        });

        Ok(Self {
            local_port,
            stop_flag,
            handle: Some(handle),
        })
    }

    pub fn stop(&mut self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for ProxyBridge {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Apply local proxy to Windows system Internet Settings so browsers pick it up immediately.
#[cfg(target_os = "windows")]
pub fn enable_system_proxy(local_port: u16) -> io::Result<()> {
    let key = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Internet Settings";
    let server = format!("127.0.0.1:{local_port}");
    let overrides = "localhost;127.*;10.*;192.168.*;<local>";

    run_reg(&["add", key, "/v", "ProxyEnable", "/t", "REG_DWORD", "/d", "1", "/f"])?;
    run_reg(&["add", key, "/v", "ProxyServer", "/t", "REG_SZ", "/d", &server, "/f"])?;
    run_reg(&["add", key, "/v", "ProxyOverride", "/t", "REG_SZ", "/d", overrides, "/f"])?;

    refresh_windows_proxy();
    Ok(())
}

/// Disable Windows system proxy cleanly when stopping or closing PopitusZapret.
#[cfg(target_os = "windows")]
pub fn disable_system_proxy() {
    let key = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Internet Settings";
    let _ = run_reg(&["add", key, "/v", "ProxyEnable", "/t", "REG_DWORD", "/d", "0", "/f"]);
    refresh_windows_proxy();
}

#[cfg(target_os = "windows")]
fn run_reg(args: &[&str]) -> io::Result<()> {
    let status = std::process::Command::new("reg")
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::Other,
            "Не удалось обновить настройки системного прокси Windows",
        ))
    }
}

#[cfg(target_os = "windows")]
fn refresh_windows_proxy() {
    const INTERNET_OPTION_SETTINGS_CHANGED: u32 = 39;
    const INTERNET_OPTION_REFRESH: u32 = 37;
    unsafe {
        InternetSetOptionW(
            std::ptr::null_mut(),
            INTERNET_OPTION_SETTINGS_CHANGED,
            std::ptr::null_mut(),
            0,
        );
        InternetSetOptionW(
            std::ptr::null_mut(),
            INTERNET_OPTION_REFRESH,
            std::ptr::null_mut(),
            0,
        );
    }
}

#[cfg(not(target_os = "windows"))]
pub fn enable_system_proxy(_local_port: u16) -> io::Result<()> {
    Ok(())
}

#[cfg(not(target_os = "windows"))]
pub fn disable_system_proxy() {}

#[derive(Debug, Clone, Copy)]
pub struct ProxyCheck {
    pub chatgpt: bool,
    pub youtube: bool,
}

fn probe(agent: &ureq::Agent, url: &str) -> bool {
    for _ in 0..2 {
        match agent.head(url).call() {
            Ok(_) => return true,
            // Any HTTP answer (even 403 from Cloudflare) means the tunnel works
            Err(ureq::Error::Status(code, _)) if code < 500 => return true,
            Err(_) => thread::sleep(Duration::from_millis(300)),
        }
    }
    false
}

/// Test connectivity through the local proxy bridge (ChatGPT and YouTube separately).
pub fn test_proxy_connectivity(local_port: u16) -> Result<ProxyCheck, String> {
    let proxy = ureq::Proxy::new(format!("http://127.0.0.1:{local_port}"))
        .map_err(|e| format!("Ошибка конфигурации прокси: {e}"))?;

    let agent = ureq::AgentBuilder::new()
        .proxy(proxy)
        .timeout_connect(Duration::from_secs(6))
        .timeout_read(Duration::from_secs(6))
        .timeout(Duration::from_secs(8))
        .build();

    let check = ProxyCheck {
        chatgpt: probe(&agent, "https://chatgpt.com/"),
        youtube: probe(&agent, "https://www.youtube.com/generate_204"),
    };

    if check.chatgpt || check.youtube {
        return Ok(check);
    }

    // Neither worked — find out whether the proxy server itself is reachable
    let addr_ok = probe(&agent, "https://www.cloudflare.com/cdn-cgi/trace");
    if addr_ok {
        Err("Прокси работает, но YouTube и ChatGPT через него не открываются. Напишите @Pop_it016."
            .to_string())
    } else {
        Err("Не удалось подключиться к прокси-серверу. Проверьте интернет и нажмите «Повторить». Если не помогло — напишите @Pop_it016."
            .to_string())
    }
}

fn handle_client(mut client: TcpStream, upstream: &ProxyConfig) -> io::Result<()> {
    let _ = client.set_read_timeout(Some(Duration::from_secs(15)));
    let _ = client.set_write_timeout(Some(Duration::from_secs(15)));

    let header_bytes = read_http_headers(&mut client)?;
    if header_bytes.is_empty() {
        return Ok(());
    }

    let header_str = String::from_utf8_lossy(&header_bytes);
    let mut lines = header_str.lines();
    let request_line = lines.next().unwrap_or_default();
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or_default();
    let target = parts.next().unwrap_or_default();

    if method.eq_ignore_ascii_case("CONNECT") {
        let (host, port) = split_host_port(target, 443)?;
        let remote = match upstream.scheme {
            ProxyScheme::Socks5 => connect_via_socks5(upstream, &host, port)?,
            ProxyScheme::Http => connect_via_http_proxy(upstream, &host, port)?,
        };
        client.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")?;
        relay_tunnel_with_tls_split(client, remote, &host);
    } else {
        // Plain HTTP request
        match upstream.scheme {
            ProxyScheme::Http => {
                let mut remote = connect_upstream_tcp(upstream)?;
                let forwarded = inject_proxy_auth(&header_bytes, upstream);
                remote.write_all(&forwarded)?;
                relay_bidirectional(client, remote);
            }
            ProxyScheme::Socks5 => {
                let (host, port, path) = parse_http_target(target, &header_str)?;
                let mut remote = connect_via_socks5(upstream, &host, port)?;
                let rewritten = rewrite_request_line(&header_bytes, method, &path);
                remote.write_all(&rewritten)?;
                relay_bidirectional(client, remote);
            }
        }
    }

    Ok(())
}

fn read_http_headers(stream: &mut TcpStream) -> io::Result<Vec<u8>> {
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 1024];
    loop {
        let n = stream.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        if buf.windows(4).any(|w| w == b"\r\n\r\n") || buf.len() > 32_768 {
            break;
        }
    }
    Ok(buf)
}

fn connect_upstream_tcp(upstream: &ProxyConfig) -> io::Result<TcpStream> {
    let addr = format!("{}:{}", upstream.host, upstream.port);
    let stream = TcpStream::connect(&addr)?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(15)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(15)));
    Ok(stream)
}

fn basic_auth_header(upstream: &ProxyConfig) -> Option<String> {
    let user = upstream.username.as_deref()?;
    let pass = upstream.password.as_deref().unwrap_or("");
    let encoded = STANDARD.encode(format!("{user}:{pass}"));
    Some(format!("Proxy-Authorization: Basic {encoded}\r\n"))
}

fn connect_via_http_proxy(
    upstream: &ProxyConfig,
    target_host: &str,
    target_port: u16,
) -> io::Result<TcpStream> {
    let mut remote = connect_upstream_tcp(upstream)?;
    let mut req = format!(
        "CONNECT {target_host}:{target_port} HTTP/1.1\r\nHost: {target_host}:{target_port}\r\n"
    );
    if let Some(auth) = basic_auth_header(upstream) {
        req.push_str(&auth);
    }
    req.push_str("\r\n");
    remote.write_all(req.as_bytes())?;

    let resp = read_http_headers(&mut remote)?;
    let first_line = String::from_utf8_lossy(&resp)
        .lines()
        .next()
        .unwrap_or_default()
        .to_string();
    if !first_line.contains(" 200") {
        return Err(io::Error::new(
            io::ErrorKind::ConnectionRefused,
            format!("HTTP proxy rejected CONNECT: {first_line}"),
        ));
    }
    Ok(remote)
}

fn connect_via_socks5(
    upstream: &ProxyConfig,
    target_host: &str,
    target_port: u16,
) -> io::Result<TcpStream> {
    let mut remote = connect_upstream_tcp(upstream)?;
    let has_auth = upstream.username.is_some();

    // 1. Greeting
    if has_auth {
        remote.write_all(&[0x05, 0x02, 0x00, 0x02])?;
    } else {
        remote.write_all(&[0x05, 0x01, 0x00])?;
    }

    let mut greeting_resp = [0u8; 2];
    remote.read_exact(&mut greeting_resp)?;
    if greeting_resp[0] != 0x05 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Invalid SOCKS5 version",
        ));
    }

    // 2. Optional RFC 1929 username/password auth
    match greeting_resp[1] {
        0x00 => {}
        0x02 => {
            let user = upstream.username.as_deref().unwrap_or("").as_bytes();
            let pass = upstream.password.as_deref().unwrap_or("").as_bytes();
            if user.len() > 255 || pass.len() > 255 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "SOCKS5 credentials too long",
                ));
            }
            let mut auth_req = Vec::with_capacity(3 + user.len() + pass.len());
            auth_req.push(0x01);
            auth_req.push(user.len() as u8);
            auth_req.extend_from_slice(user);
            auth_req.push(pass.len() as u8);
            auth_req.extend_from_slice(pass);
            remote.write_all(&auth_req)?;

            let mut auth_resp = [0u8; 2];
            remote.read_exact(&mut auth_resp)?;
            if auth_resp[1] != 0x00 {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "SOCKS5 authentication failed",
                ));
            }
        }
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "SOCKS5 no acceptable auth method",
            ));
        }
    }

    // 3. CONNECT request using domain name (ATYP = 0x03) so DNS resolves remotely
    let host_bytes = target_host.as_bytes();
    if host_bytes.len() > 255 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Target hostname too long",
        ));
    }
    let mut connect_req = Vec::with_capacity(7 + host_bytes.len());
    connect_req.extend_from_slice(&[0x05, 0x01, 0x00, 0x03, host_bytes.len() as u8]);
    connect_req.extend_from_slice(host_bytes);
    connect_req.extend_from_slice(&target_port.to_be_bytes());
    remote.write_all(&connect_req)?;

    let mut resp_head = [0u8; 4];
    remote.read_exact(&mut resp_head)?;
    if resp_head[0] != 0x05 || resp_head[1] != 0x00 {
        return Err(io::Error::new(
            io::ErrorKind::ConnectionRefused,
            format!("SOCKS5 connect failed (code {})", resp_head[1]),
        ));
    }

    // Consume bound address + port
    match resp_head[3] {
        0x01 => {
            let mut skip = [0u8; 6];
            remote.read_exact(&mut skip)?;
        }
        0x03 => {
            let mut len = [0u8; 1];
            remote.read_exact(&mut len)?;
            let mut skip = vec![0u8; len[0] as usize + 2];
            remote.read_exact(&mut skip)?;
        }
        0x04 => {
            let mut skip = [0u8; 18];
            remote.read_exact(&mut skip)?;
        }
        _ => {}
    }

    Ok(remote)
}

/// Relay a CONNECT tunnel; the first TLS ClientHello is fragmented so that
/// provider DPI cannot read the site name (SNI) in the unencrypted SOCKS5 stream.
fn relay_tunnel_with_tls_split(client: TcpStream, remote: TcpStream, host: &str) {
    let _ = client.set_read_timeout(None);
    let _ = client.set_write_timeout(None);
    let _ = remote.set_read_timeout(None);
    let _ = remote.set_write_timeout(None);
    let _ = remote.set_nodelay(true);

    let (Ok(mut c_read), Ok(mut c_write)) = (client.try_clone(), client.try_clone()) else {
        return;
    };
    let (Ok(mut r_read), Ok(mut r_write)) = (remote.try_clone(), remote.try_clone()) else {
        return;
    };
    let host = host.to_string();

    let t1 = thread::spawn(move || {
        if let Ok(first) = read_first_tls_record(&mut c_read) {
            if first.is_empty() {
                let _ = r_write.shutdown(std::net::Shutdown::Write);
                return;
            }
            for piece in fragment_tls_client_hello(&first, Some(&host)) {
                if r_write.write_all(&piece).is_err() {
                    return;
                }
                let _ = r_write.flush();
                thread::sleep(Duration::from_millis(2));
            }
        }
        let _ = io::copy(&mut c_read, &mut r_write);
        let _ = r_write.shutdown(std::net::Shutdown::Write);
    });
    let t2 = thread::spawn(move || {
        let _ = io::copy(&mut r_read, &mut c_write);
        let _ = c_write.shutdown(std::net::Shutdown::Write);
    });

    let _ = t1.join();
    let _ = t2.join();
}

/// Read the client's first chunk; if it is a TLS record, keep reading until the whole record arrives.
fn read_first_tls_record(stream: &mut TcpStream) -> io::Result<Vec<u8>> {
    let mut buf = vec![0u8; 16 * 1024];
    let n = stream.read(&mut buf)?;
    buf.truncate(n);
    if n >= 5 && buf[0] == 0x16 {
        let need = 5 + u16::from_be_bytes([buf[3], buf[4]]) as usize;
        let mut chunk = [0u8; 4096];
        while buf.len() < need && buf.len() < 64 * 1024 {
            let m = stream.read(&mut chunk)?;
            if m == 0 {
                break;
            }
            buf.extend_from_slice(&chunk[..m]);
        }
    }
    Ok(buf)
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// Split a TLS ClientHello into two TLS records (cut in the middle of the SNI hostname)
/// and send the first record header in a separate TCP segment. Non-TLS data is returned as is.
pub fn fragment_tls_client_hello(data: &[u8], host: Option<&str>) -> Vec<Vec<u8>> {
    if data.len() < 6 || data[0] != 0x16 || data[1] != 0x03 || data[5] != 0x01 {
        return vec![data.to_vec()];
    }
    let rec_len = u16::from_be_bytes([data[3], data[4]]) as usize;
    if rec_len < 2 || data.len() < 5 + rec_len {
        return vec![data.to_vec()];
    }

    let payload = &data[5..5 + rec_len];
    let rest = &data[5 + rec_len..];

    let split = host
        .and_then(|h| find_subslice(payload, h.as_bytes()).map(|i| i + (h.len() / 2).max(1)))
        .filter(|&s| s > 0 && s < payload.len())
        .unwrap_or(payload.len() / 2);

    let make_record = |part: &[u8]| -> Vec<u8> {
        let mut r = Vec::with_capacity(5 + part.len());
        r.extend_from_slice(&[0x16, data[1], data[2]]);
        r.extend_from_slice(&(part.len() as u16).to_be_bytes());
        r.extend_from_slice(part);
        r
    };

    let rec1 = make_record(&payload[..split]);
    let mut rec2 = make_record(&payload[split..]);
    rec2.extend_from_slice(rest);

    vec![rec1[..3].to_vec(), rec1[3..].to_vec(), rec2]
}

fn relay_bidirectional(client: TcpStream, remote: TcpStream) {
    let _ = client.set_read_timeout(None);
    let _ = client.set_write_timeout(None);
    let _ = remote.set_read_timeout(None);
    let _ = remote.set_write_timeout(None);

    let (Ok(mut c_read), Ok(mut c_write)) = (client.try_clone(), client.try_clone()) else {
        return;
    };
    let (Ok(mut r_read), Ok(mut r_write)) = (remote.try_clone(), remote.try_clone()) else {
        return;
    };

    let t1 = thread::spawn(move || {
        let _ = io::copy(&mut c_read, &mut r_write);
        let _ = r_write.shutdown(std::net::Shutdown::Write);
    });
    let t2 = thread::spawn(move || {
        let _ = io::copy(&mut r_read, &mut c_write);
        let _ = c_write.shutdown(std::net::Shutdown::Write);
    });

    let _ = t1.join();
    let _ = t2.join();
}

fn split_host_port(target: &str, default_port: u16) -> io::Result<(String, u16)> {
    if let Some((h, p)) = target.rsplit_once(':') {
        let port = p
            .parse::<u16>()
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "Invalid port"))?;
        Ok((h.trim_matches(['[', ']']).to_string(), port))
    } else {
        Ok((target.to_string(), default_port))
    }
}

fn parse_http_target(target: &str, headers: &str) -> io::Result<(String, u16, String)> {
    if let Some(rest) = target.strip_prefix("http://") {
        let (host_port, path) = match rest.find('/') {
            Some(i) => (&rest[..i], &rest[i..]),
            None => (rest, "/"),
        };
        let (host, port) = split_host_port(host_port, 80)?;
        return Ok((host, port, path.to_string()));
    }
    for line in headers.lines().skip(1) {
        if let Some((k, v)) = line.split_once(':') {
            if k.eq_ignore_ascii_case("host") {
                let (host, port) = split_host_port(v.trim(), 80)?;
                return Ok((host, port, target.to_string()));
            }
        }
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidInput,
        "Missing Host header",
    ))
}

fn inject_proxy_auth(raw: &[u8], upstream: &ProxyConfig) -> Vec<u8> {
    let Some(auth) = basic_auth_header(upstream) else {
        return raw.to_vec();
    };
    if let Some(pos) = raw.windows(2).position(|w| w == b"\r\n") {
        let mut out = Vec::with_capacity(raw.len() + auth.len());
        out.extend_from_slice(&raw[..pos + 2]);
        out.extend_from_slice(auth.as_bytes());
        out.extend_from_slice(&raw[pos + 2..]);
        out
    } else {
        raw.to_vec()
    }
}

fn rewrite_request_line(raw: &[u8], method: &str, new_path: &str) -> Vec<u8> {
    if let Some(pos) = raw.windows(2).position(|w| w == b"\r\n") {
        let new_line = format!("{method} {new_path} HTTP/1.1\r\n");
        let mut out = Vec::with_capacity(new_line.len() + raw.len() - pos - 2);
        out.extend_from_slice(new_line.as_bytes());
        out.extend_from_slice(&raw[pos + 2..]);
        out
    } else {
        raw.to_vec()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::license;

    #[test]
    fn tls_fragmentation_preserves_handshake() {
        let host = "www.youtube.com";
        let mut body = vec![0x01, 0x00, 0x00, 0x40];
        body.extend_from_slice(&[0xAA; 20]);
        body.extend_from_slice(host.as_bytes());
        body.extend_from_slice(&[0xBB; 20]);
        let mut rec = vec![0x16, 0x03, 0x01];
        rec.extend_from_slice(&(body.len() as u16).to_be_bytes());
        rec.extend_from_slice(&body);
        rec.extend_from_slice(b"tail");

        let pieces = fragment_tls_client_hello(&rec, Some(host));
        assert_eq!(pieces.len(), 3);
        let joined: Vec<u8> = pieces.concat();

        // Reassemble TLS record payloads and verify the handshake bytes are intact
        let mut payload = Vec::new();
        let mut i = 0;
        while i + 5 <= joined.len() && joined[i] == 0x16 {
            let len = u16::from_be_bytes([joined[i + 3], joined[i + 4]]) as usize;
            payload.extend_from_slice(&joined[i + 5..i + 5 + len]);
            i += 5 + len;
        }
        assert_eq!(payload, body);
        assert_eq!(&joined[i..], b"tail");
        // Hostname must not appear whole in any single record
        assert!(find_subslice(&pieces[1], host.as_bytes()).is_none());
        assert!(find_subslice(&pieces[2], host.as_bytes()).is_none());
    }

    #[test]
    #[ignore]
    fn live_proxy_bridge_end_to_end() {
        let key = std::env::var("TEST_POPITUS_KEY").expect("Set TEST_POPITUS_KEY");
        let payload = license::verify_key(&key).expect("Key verification failed");
        let mut bridge = ProxyBridge::start(payload.proxy).expect("Failed to start ProxyBridge");

        let proxy = ureq::Proxy::new(format!("http://127.0.0.1:{}", bridge.local_port)).unwrap();
        let agent = ureq::AgentBuilder::new()
            .proxy(proxy)
            .timeout(Duration::from_secs(10))
            .build();

        let yt = agent.head("https://www.youtube.com/generate_204").call();
        assert!(yt.is_ok(), "YouTube via ProxyBridge failed: {yt:?}");

        let gpt = agent.head("https://chatgpt.com").call();
        let gpt_ok = match &gpt {
            Ok(r) => r.status() < 500,
            Err(ureq::Error::Status(code, _)) => *code < 500,
            Err(_) => false,
        };
        assert!(gpt_ok, "ChatGPT via ProxyBridge failed: {gpt:?}");

        bridge.stop();
    }
}
