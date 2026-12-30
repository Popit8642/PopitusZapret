use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const SAVED_STRATEGY_FILE: &str = "popitus_strategy.txt";

// Default ws-disorder mode from service.bat
const YOUTUBE_WS_OPTIONS: &str =
    r#"--wf-tcp-empty=1 --ipcache-hostname=1 --lua-init=@"..\lua\wssize-retry.lua""#;
const YOUTUBE_WS_PROFILE: &str = concat!(
    "--name=GooglevideoWS --filter-tcp=443 --hostlist-domains=googlevideo.com ",
    "--payload=all --lua-desync=wssize_first_retry --lua-desync=wssize_fixer:wsize=1:scale=1 ",
    "--payload=tls_client_hello --lua-desync=multidisorder:pos=1,midsld-1:ip_id=zero --new"
);

#[derive(Debug, Clone)]
pub struct Strategy {
    pub name: String,
    pub args: Vec<String>,
}

/// Locate the zapret root directory containing `bin/winws2.exe` and `general*.bat`.
pub fn find_base_dir() -> Option<PathBuf> {
    let mut candidates = Vec::new();

    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.to_path_buf());
            if let Some(p1) = dir.parent() {
                candidates.push(p1.to_path_buf());
                if let Some(p2) = p1.parent() {
                    candidates.push(p2.to_path_buf());
                    if let Some(p3) = p2.parent() {
                        candidates.push(p3.to_path_buf());
                    }
                }
            }
        }
    }

    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.clone());
        if let Some(p1) = cwd.parent() {
            candidates.push(p1.to_path_buf());
        }
    }

    for dir in candidates {
        if dir.join("bin").join("winws2.exe").exists() && dir.join("lists").exists() {
            return Some(dir);
        }
    }
    None
}

/// Ensure user list files exist just like `service.bat load_user_lists`.
pub fn ensure_user_lists(base_dir: &Path) {
    let lists_dir = base_dir.join("lists");
    let _ = fs::create_dir_all(&lists_dir);

    let ipset_exclude_user = lists_dir.join("ipset-exclude-user.txt");
    if !ipset_exclude_user.exists() {
        let _ = fs::write(&ipset_exclude_user, "203.0.113.113/32\r\n");
    }

    let list_general_user = lists_dir.join("list-general-user.txt");
    if !list_general_user.exists() {
        let _ = fs::write(
            &list_general_user,
            "# Never leave this file empty\r\ndomain.example.abc\r\n",
        );
    }

    let list_exclude_user = lists_dir.join("list-exclude-user.txt");
    if !list_exclude_user.exists() {
        let _ = fs::write(&list_exclude_user, "domain.example.abc\r\n");
    }
}

/// Enable TCP timestamps on Windows (same as `service.bat :tcp_enable`).
#[cfg(target_os = "windows")]
pub fn enable_tcp_timestamps() {
    let _ = Command::new("netsh")
        .args(["interface", "tcp", "set", "global", "timestamps=enabled"])
        .creation_flags(CREATE_NO_WINDOW)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

#[cfg(not(target_os = "windows"))]
pub fn enable_tcp_timestamps() {}

/// Load previously saved working strategy name, if present.
pub fn load_saved_strategy(base_dir: &Path) -> Option<String> {
    let content = fs::read_to_string(base_dir.join(SAVED_STRATEGY_FILE)).ok()?;
    let trimmed = content.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Save the working strategy name so subsequent launches connect faster.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub fn save_strategy(base_dir: &Path, name: &str) {
    let _ = fs::write(base_dir.join(SAVED_STRATEGY_FILE), name);
}

/// Discover and parse all `general*.bat` strategy files in priority order.
pub fn load_strategies(base_dir: &Path, skip_name: Option<&str>) -> Vec<Strategy> {
    let saved = load_saved_strategy(base_dir);
    let mut strategies = Vec::new();

    if let Ok(entries) = fs::read_dir(base_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let Some(file_name) = path.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            let lower = file_name.to_ascii_lowercase();
            if lower.starts_with("general") && lower.ends_with(".bat") {
                if let Ok(args) = parse_bat_file(&path) {
                    if !args.is_empty() {
                        let name = file_name
                            .strip_suffix(".bat")
                            .or_else(|| file_name.strip_suffix(".BAT"))
                            .unwrap_or(file_name)
                            .to_string();
                        strategies.push(Strategy { name, args });
                    }
                }
            }
        }
    }

    strategies.sort_by(|a, b| strategy_sort_key(&a.name).cmp(&strategy_sort_key(&b.name)));

    // Put saved strategy first unless we're explicitly skipping it to pick another
    if let Some(ref saved_name) = saved {
        if skip_name != Some(saved_name.as_str()) {
            if let Some(pos) = strategies.iter().position(|s| &s.name == saved_name) {
                let item = strategies.remove(pos);
                strategies.insert(0, item);
            }
        }
    }

    // If user requested "pick another", rotate the skipped strategy to the end
    if let Some(skip) = skip_name {
        if let Some(pos) = strategies.iter().position(|s| s.name == skip) {
            let item = strategies.remove(pos);
            strategies.push(item);
        }
    }

    strategies
}

fn strategy_sort_key(name: &str) -> (u8, u32, String) {
    let upper = name.to_ascii_uppercase();
    if upper == "GENERAL" {
        return (0, 0, upper);
    }
    if upper == "GENERAL (ALT)" {
        return (1, 1, upper);
    }
    if let Some(rest) = upper
        .strip_prefix("GENERAL (ALT")
        .and_then(|s| s.strip_suffix(')'))
    {
        if let Ok(num) = rest.parse::<u32>() {
            return (1, num, upper);
        }
    }
    if upper.contains("FAKE TLS AUTO") {
        let num = extract_trailing_number(&upper).unwrap_or(0);
        return (2, num, upper);
    }
    if upper.contains("SIMPLE FAKE") {
        let num = extract_trailing_number(&upper).unwrap_or(0);
        return (3, num, upper);
    }
    (4, 0, upper)
}

fn extract_trailing_number(s: &str) -> Option<u32> {
    let digits: String = s
        .trim_end_matches(')')
        .chars()
        .rev()
        .take_while(|c| c.is_ascii_digit())
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    if digits.is_empty() {
        None
    } else {
        digits.parse().ok()
    }
}

/// Parse `general*.bat` into `winws2.exe` CLI arguments (mirrors `service.bat`).
pub fn parse_bat_file(path: &Path) -> std::io::Result<Vec<String>> {
    let content = fs::read_to_string(path)?;
    let mut capture = 0u8;
    let mut raw_args = String::new();

    for raw_line in content.lines() {
        let mut line = raw_line.trim().to_string();
        if line.is_empty() {
            continue;
        }

        if capture == 0 && line.len() >= 6 && line[..6].eq_ignore_ascii_case("start ") {
            if let Some(idx) = line.to_ascii_lowercase().find("winws2.exe\"") {
                line = line[idx + "winws2.exe\"".len()..].trim().to_string();
                capture = 1;
            }
        }

        if capture == 1 {
            if line.ends_with('^') {
                line.pop();
            } else {
                capture = 2;
            }
            let line = line.trim();
            if line.is_empty() {
                continue;
            }

            let expanded = line
                .replace("%BIN%", r".\")
                .replace("%LISTS%", r"..\lists\")
                .replace("%LUA%", r"..\lua\")
                .replace("%GameFilterTCP%", "12")
                .replace("%GameFilterUDP%", "12")
                .replace("%GameFilter%", "12")
                .replace("%YoutubeWSOptions%", YOUTUBE_WS_OPTIONS)
                .replace("%YoutubeWSProfile%", YOUTUBE_WS_PROFILE);

            if !raw_args.is_empty() {
                raw_args.push(' ');
            }
            raw_args.push_str(expanded.trim());
        }
    }

    Ok(split_windows_args(&raw_args))
}

/// Split a command line string into individual arguments, respecting double quotes.
fn split_windows_args(input: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;

    for ch in input.chars() {
        match ch {
            '"' => {
                in_quotes = !in_quotes;
            }
            c if c.is_whitespace() && !in_quotes => {
                if !current.is_empty() {
                    args.push(std::mem::take(&mut current));
                }
            }
            c => current.push(c),
        }
    }
    if !current.is_empty() {
        args.push(current);
    }
    args
}

/// Spawn `bin/winws2.exe` with the given strategy arguments.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub fn spawn_winws(base_dir: &Path, strategy: &Strategy) -> std::io::Result<Child> {
    let bin_dir = base_dir.join("bin");
    let exe_path = bin_dir.join("winws2.exe");

    let mut cmd = Command::new(&exe_path);
    cmd.args(&strategy.args)
        .current_dir(&bin_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    #[cfg(target_os = "windows")]
    cmd.creation_flags(CREATE_NO_WINDOW);

    cmd.spawn()
}

/// Kill any running child process stored in the shared mutex.
pub fn stop_process(proc_slot: &Arc<Mutex<Option<Child>>>) {
    if let Ok(mut guard) = proc_slot.lock() {
        if let Some(mut child) = guard.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// Check whether YouTube is reachable via HTTPS (TLS handshake + HTTP response).
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub fn test_youtube_connectivity(cancel: &AtomicBool) -> bool {
    let endpoints = [
        "https://www.youtube.com/generate_204",
        "https://i.ytimg.com/generate_204",
    ];

    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_millis(2500))
        .timeout_read(Duration::from_millis(2500))
        .timeout(Duration::from_millis(3500))
        .build();

    let mut ok_count = 0;
    for url in endpoints {
        if cancel.load(Ordering::Relaxed) {
            return false;
        }
        match agent.head(url).call() {
            Ok(_) => ok_count += 1,
            Err(ureq::Error::Status(code, _)) if code < 500 => ok_count += 1,
            Err(_) => {}
        }
    }

    ok_count >= 1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_all_repo_general_bats() {
        let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .to_path_buf();
        let strategies = load_strategies(&repo_root, None);
        assert!(
            strategies.len() >= 20,
            "Expected at least 20 strategies, found {}",
            strategies.len()
        );
        for s in &strategies {
            assert!(
                s.args.iter().any(|a| a.contains("list-google.txt")),
                "Strategy {} missing list-google.txt",
                s.name
            );
            assert!(
                !s.args.iter().any(|a| a.contains('%')),
                "Strategy {} has unexpanded variable: {:?}",
                s.name,
                s.args
            );
        }
    }
}
