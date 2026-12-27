//! Dynamic Windows Application Discovery (`Get-StartApps`), UWP/Win32 Launcher & New-Tab Browser Opener.
//!
//! Zero hardcoded app tables or website lists: discovers all installed Win32 Start Menu and
//! Microsoft Store (UWP) apps dynamically from Windows once at startup, launches any resolved
//! app cleanly via `shell:AppsFolder\<AppUserModelID>`, and opens validated `http(s)://` URLs
//! in a brand-new browser tab without ever clobbering an existing tab.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledApp {
    pub name: String,
    pub app_id: String,
}

/// Disambiguation-aware result for dynamic Windows application resolution (F24, A5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppResolution {
    Exact(InstalledApp),
    Ambiguous(Vec<InstalledApp>),
    NotFound,
}

/// Shell and privileged administration tools that NeuroNest strictly refuses to launch via AI tools.
const BLOCKED_APP_TOKENS: &[&str] = &[
    "cmd.exe",
    "command prompt",
    "powershell",
    "pwsh",
    "windows terminal",
    "git bash",
    "bash.exe",
    "wsl.exe",
    "regedit",
    "registry editor",
    "diskpart",
    "taskkill",
    "format.com",
    "bcdedit",
    "netsh",
    "runas",
];

pub fn is_blocked_app(name: &str, app_id: &str) -> bool {
    let n = name.trim().to_lowercase();
    let id = app_id.trim().to_lowercase();
    if n == "cmd" || n == "bash" || n == "wsl" || n == "sh" {
        return true;
    }
    BLOCKED_APP_TOKENS
        .iter()
        .any(|tok| n.contains(tok) || id.contains(tok))
}

/// Dynamically discovered catalog of installed applications on this machine.
pub struct AppCatalog {
    apps: Arc<RwLock<Vec<InstalledApp>>>,
    loaded: Arc<AtomicBool>,
}

impl AppCatalog {
    /// Create a new catalog and kick off non-blocking background discovery once at startup.
    pub fn new_background() -> Self {
        let apps = Arc::new(RwLock::new(Vec::new()));
        let loaded = Arc::new(AtomicBool::new(false));
        let apps_bg = apps.clone();
        let loaded_bg = loaded.clone();

        std::thread::spawn(move || {
            let discovered = discover_installed_apps();
            if let Ok(mut guard) = apps_bg.write() {
                *guard = discovered;
            }
            loaded_bg.store(true, Ordering::SeqCst);
        });

        Self { apps, loaded }
    }

    /// Construct a deterministic catalog for unit tests without querying the OS.
    pub fn from_list(entries: Vec<InstalledApp>) -> Self {
        let filtered: Vec<InstalledApp> = entries
            .into_iter()
            .filter(|a| !is_blocked_app(&a.name, &a.app_id))
            .collect();
        Self {
            apps: Arc::new(RwLock::new(filtered)),
            loaded: Arc::new(AtomicBool::new(true)),
        }
    }

    fn ensure_loaded(&self) {
        if self.loaded.load(Ordering::SeqCst) {
            return;
        }
        let discovered = discover_installed_apps();
        if let Ok(mut guard) = self.apps.write() {
            if guard.is_empty() {
                *guard = discovered;
            }
        }
        self.loaded.store(true, Ordering::SeqCst);
    }

    pub fn list(&self) -> Vec<InstalledApp> {
        self.ensure_loaded();
        self.apps
            .read()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    /// Dynamically resolve a natural-language app name (including typo tolerance via
    /// Damerau-Levenshtein edit distance — F24) and return `Ambiguous` when top candidates
    /// are too close to guess safely (A5). Zero hardcoded app lists.
    pub fn resolve_with_confidence(&self, query: &str) -> AppResolution {
        let q = query.trim().to_lowercase();
        if q.is_empty() || is_blocked_app(&q, "") {
            return AppResolution::NotFound;
        }
        self.ensure_loaded();
        let Ok(guard) = self.apps.read() else {
            return AppResolution::NotFound;
        };
        let ranked = rank_apps(&guard, &q);
        let Some((best, best_score)) = ranked.first().cloned() else {
            return AppResolution::NotFound;
        };
        // Reject weak partial-token fuzzy guesses (< 360) so web service names like "YouTube"
        // never resolve as `AppResolution::Exact("GitHub Desktop")`!
        if best_score < 360 {
            return AppResolution::NotFound;
        }
        if best_score >= 900 {
            return AppResolution::Exact(best);
        }
        if let Some((_, second_score)) = ranked.get(1) {
            if best_score - second_score < 60 && *second_score >= 240 {
                let cands: Vec<InstalledApp> = ranked
                    .into_iter()
                    .take(3)
                    .filter(|(_, s)| best_score - *s < 90)
                    .map(|(a, _)| a)
                    .collect();
                if cands.len() > 1 {
                    return AppResolution::Ambiguous(cands);
                }
            }
        }
        AppResolution::Exact(best)
    }

    /// Dynamically resolve a natural-language app name against Windows' live StartApps catalog.
    pub fn resolve(&self, query: &str) -> Option<InstalledApp> {
        match self.resolve_with_confidence(query) {
            AppResolution::Exact(app) => Some(app),
            AppResolution::Ambiguous(mut list) => list.drain(..1).next(),
            AppResolution::NotFound => None,
        }
    }

    /// Return a compact list of dynamically discovered app names relevant to `goal`
    /// (keeps the fast Turn-1 text prompt tiny & grounded in real installed apps).
    pub fn relevant_names_for_prompt(&self, goal: &str, limit: usize) -> Vec<String> {
        self.ensure_loaded();
        let Ok(guard) = self.apps.read() else {
            return Vec::new();
        };
        if guard.is_empty() {
            return Vec::new();
        }

        const STOP_WORDS: &[&str] = &[
            "open", "start", "launch", "run", "close", "switch", "the", "and", "for", "with",
            "from", "into", "that", "this", "play", "watch", "search", "find", "write", "type",
            "short", "long", "new", "tab", "page", "site", "website", "app", "application",
            "window", "please", "can", "you", "want", "need",
        ];

        let goal_tokens: Vec<String> = goal
            .to_lowercase()
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| w.len() >= 3 && !STOP_WORDS.contains(w))
            .map(|s| s.to_string())
            .collect();

        let mut scored: Vec<(i32, &InstalledApp)> = guard
            .iter()
            .filter_map(|app| {
                let low = app.name.to_lowercase();
                let mut hit_score = 0i32;
                for tok in &goal_tokens {
                    if low == *tok {
                        hit_score += 120;
                    } else if low.split_whitespace().any(|w| w == tok) {
                        hit_score += 70;
                    } else if low.contains(tok.as_str()) {
                        hit_score += 35;
                    }
                }
                if hit_score <= 0 {
                    return None;
                }
                // Slight preference for concise, primary app names over long sub-tools
                let score = hit_score - (app.name.len() as i32) / 10;
                Some((score, app))
            })
            .collect();

        scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.name.cmp(&b.1.name)));

        let mut out = Vec::with_capacity(limit);
        for (_, app) in scored.into_iter().take(limit) {
            if !out.contains(&app.name) {
                out.push(app.name.clone());
            }
        }
        out
    }
}

fn rank_apps(apps: &[InstalledApp], q: &str) -> Vec<(InstalledApp, i32)> {
    let q_tokens: Vec<&str> = q
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();

    let mut matches: Vec<(InstalledApp, i32)> = Vec::new();
    for app in apps {
        if is_blocked_app(&app.name, &app.app_id) {
            continue;
        }
        let n = app.name.trim().to_lowercase();
        let id = app.app_id.trim().to_lowercase();
        // Never fuzzy-match generic "editor" / "text editor" requests to specialized media editors
        // unless the user explicitly mentions video/photo/audio editing or the app's own name!
        if (n.contains("video editor") || n.contains("photo editor") || n.contains("audio editor"))
            && !(q.contains("video")
                || q.contains("photo")
                || q.contains("audio")
                || q.contains("movie")
                || n.split_whitespace().next().is_some_and(|first| first.len() >= 4 && q.contains(first)))
        {
            continue;
        }
        let mut score = 0i32;

        if n == q {
            score = 1000;
        } else if n.starts_with(q) {
            score = 780 - (n.len() as i32 - q.len() as i32).min(120);
        } else if n.split_whitespace().any(|w| w == q) {
            score = 650 - (n.len() as i32).min(120);
        } else if n.contains(q) {
            score = 520 - (n.len() as i32).min(120);
        } else if !q_tokens.is_empty() {
            let n_tokens: Vec<&str> = n
                .split(|c: char| !c.is_alphanumeric())
                .filter(|w| !w.is_empty())
                .collect();
            let hit_count = q_tokens
                .iter()
                .filter(|qt| n_tokens.iter().any(|nt| nt == *qt || nt.starts_with(**qt)))
                .count();
            if hit_count == q_tokens.len() {
                score = 620 - (n.len() as i32).min(120);
            } else if hit_count > 0 {
                score = (hit_count as i32 * 300) / (q_tokens.len().max(n_tokens.len()) as i32);
            } else if id.contains(q) && q.len() >= 4 {
                score = 260;
            }
        }

        // Typo-tolerant Damerau-Levenshtein matching (F24: e.g. "calculater" -> "Calculator", "Paitn" -> "Paint")
        if score < 350 && q.len() >= 4 {
            let max_edits = if q.len() >= 7 { 2 } else { 1 };
            let full_dist = damerau_levenshtein(&n, q);
            if full_dist <= max_edits {
                score = score.max(760 - (full_dist as i32) * 110);
            } else {
                // Compare each token in query vs each token in app name
                let n_tokens: Vec<&str> = n
                    .split(|c: char| !c.is_alphanumeric())
                    .filter(|w| w.len() >= 3)
                    .collect();
                let mut fuzzy_hits = 0i32;
                for qt in &q_tokens {
                    if qt.len() < 4 {
                        continue;
                    }
                    let q_max = if qt.len() >= 7 { 2 } else { 1 };
                    if n_tokens.iter().any(|nt| damerau_levenshtein(nt, qt) <= q_max) {
                        fuzzy_hits += 1;
                    }
                }
                if fuzzy_hits > 0 && !q_tokens.is_empty() {
                    let fuzzy_score = (fuzzy_hits * 540) / (q_tokens.len().max(n_tokens.len()) as i32);
                    score = score.max(fuzzy_score);
                }
            }
        }

        if score >= 180 {
            matches.push((app.clone(), score));
        }
    }

    matches.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.name.len().cmp(&b.0.name.len())));
    matches
}

/// Optimal String Alignment (Damerau-Levenshtein) distance supporting adjacent transpositions (`Paitn` -> `Paint`).
pub fn damerau_levenshtein(a: &str, b: &str) -> usize {
    let ac: Vec<char> = a.chars().collect();
    let bc: Vec<char> = b.chars().collect();
    let m = ac.len();
    let n = bc.len();
    if m == 0 {
        return n;
    }
    if n == 0 {
        return m;
    }
    let mut dp = vec![vec![0usize; n + 1]; m + 1];
    for i in 0..=m {
        dp[i][0] = i;
    }
    for j in 0..=n {
        dp[0][j] = j;
    }
    for i in 1..=m {
        for j in 1..=n {
            let cost = usize::from(ac[i - 1] != bc[j - 1]);
            let mut best = (dp[i - 1][j] + 1)
                .min(dp[i][j - 1] + 1)
                .min(dp[i - 1][j - 1] + cost);
            if i > 1
                && j > 1
                && ac[i - 1] == bc[j - 2]
                && ac[i - 2] == bc[j - 1]
            {
                best = best.min(dp[i - 2][j - 2] + 1);
            }
            dp[i][j] = best;
        }
    }
    dp[m][n]
}

/// Discover all installed Start Menu + Microsoft Store (UWP) apps dynamically from Windows.
fn discover_installed_apps() -> Vec<InstalledApp> {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;

        let output = std::process::Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-WindowStyle",
                "Hidden",
                "-Command",
                "[Console]::OutputEncoding=[System.Text.Encoding]::UTF8; Get-StartApps | ConvertTo-Json -Compress",
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .output();

        if let Ok(out) = output {
            if out.status.success() {
                let raw = String::from_utf8_lossy(&out.stdout);
                if let Ok(val) = serde_json::from_str::<serde_json::Value>(raw.trim()) {
                    let mut list = Vec::new();
                    let items = match val {
                        serde_json::Value::Array(arr) => arr,
                        obj @ serde_json::Value::Object(_) => vec![obj],
                        _ => Vec::new(),
                    };
                    for item in items {
                        let name = item
                            .get("Name")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .trim()
                            .to_string();
                        let app_id = item
                            .get("AppID")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .trim()
                            .to_string();
                        if !name.is_empty() && !app_id.is_empty() && !is_blocked_app(&name, &app_id)
                        {
                            list.push(InstalledApp { name, app_id });
                        }
                    }
                    return list;
                }
            }
        }
    }
    Vec::new()
}

/// Launch any dynamically resolved UWP or Win32 Windows application via `shell:AppsFolder\<AppID>`.
/// Never spawns a shell and strictly enforces the blocked-executable security list.
pub fn launch_installed_app(app: &InstalledApp) -> Result<String, String> {
    if is_blocked_app(&app.name, &app.app_id) {
        return Err(format!(
            "Security policy blocked launching shell/system tool '{}'",
            app.name
        ));
    }

    #[cfg(target_os = "windows")]
    {
        let target = format!("shell:AppsFolder\\{}", app.app_id);
        std::process::Command::new("explorer.exe")
            .arg(&target)
            .spawn()
            .map_err(|e| format!("Failed to launch '{}' via AppsFolder: {e}", app.name))?;
        return Ok(format!("Launched '{}'", app.name));
    }

    #[cfg(not(target_os = "windows"))]
    {
        Err(format!(
            "Direct AppsFolder launch for '{}' is currently implemented for Windows",
            app.name
        ))
    }
}

/// Strictly validate an `http://` or `https://` URL before opening in a browser.
pub fn validate_web_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("URL cannot be empty".to_string());
    }
    if trimmed.chars().any(|c| c.is_control() || matches!(c, '"' | '\'' | '`' | '|' | ';')) {
        return Err(format!("Rejected unsafe characters in URL: {trimmed}"));
    }
    let candidate = if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        trimmed.to_string()
    } else if !trimmed.contains("://") && trimmed.contains('.') && !trimmed.contains(' ') {
        format!("https://{trimmed}")
    } else {
        return Err(format!(
            "Only http:// and https:// URLs are permitted (got '{trimmed}')"
        ));
    };

    let parsed = url::Url::parse(&candidate).map_err(|e| format!("Invalid URL '{candidate}': {e}"))?;
    match parsed.scheme() {
        "http" | "https" => {}
        other => {
            return Err(format!(
                "Disallowed URL scheme '{other}://' — only http:// and https:// are permitted"
            ));
        }
    }
    if parsed.host_str().is_none() {
        return Err(format!("URL '{candidate}' is missing a valid host"));
    }
    let path_and_query = format!(
        "{}?{}",
        parsed.path().to_lowercase(),
        parsed.query().unwrap_or("").to_lowercase()
    );
    for placeholder in [
        "example_video_id",
        "example_id",
        "video_id_here",
        "placeholder",
        "your_video",
        "your_id",
        "dQw4w9WgXcQ",
    ] {
        if path_and_query.contains(&placeholder.to_lowercase()) {
            return Err(format!(
                "Refused placeholder/invented URL '{candidate}' — open the site's real homepage or search URL with finish:false and visually click a real item"
            ));
        }
    }
    Ok(parsed.to_string())
}

/// Open a strictly validated `http(s)://` URL in a **brand-new browser tab** (never overwriting
/// an existing tab) and return `(clean_url, browser_label)` so the caller can verify that the
/// exact launched browser came to the foreground.
pub fn open_url_in_new_tab(raw_url: &str) -> Result<(String, String), String> {
    open_url_in_browser(raw_url, None)
}

/// Open a validated `http(s)://` URL in a specific requested browser (`chrome`, `edge`, `brave`,
/// `firefox`) or the user's default Windows browser if `browser_hint` is `None`.
pub fn open_url_in_browser(
    raw_url: &str,
    browser_hint: Option<&str>,
) -> Result<(String, String), String> {
    open_url_in_browser_with_cdp(raw_url, browser_hint, None)
}

/// Open a validated `http(s)://` URL in a browser, optionally passing loopback-only
/// `--remote-debugging-port=<port>` for Chromium-family browsers (Chrome/Edge/Brave) so instant
/// CDP DOM control attaches automatically whenever Chrome starts fresh.
pub fn open_url_in_browser_with_cdp(
    raw_url: &str,
    browser_hint: Option<&str>,
    cdp_port: Option<u16>,
) -> Result<(String, String), String> {
    let clean_url = validate_web_url(raw_url)?;

    #[cfg(target_os = "windows")]
    {
        if let Some((browser_exe, new_tab_flag, label)) = find_installed_browser(browser_hint) {
            let mut cmd = std::process::Command::new(&browser_exe);
            if let Some(port) = cdp_port.filter(|&p| p > 0) {
                if matches!(label, "Chrome" | "Edge" | "Brave") {
                    cmd.arg(format!("--remote-debugging-port={port}"));
                    cmd.arg("--remote-debugging-address=127.0.0.1");
                }
            }
            if !new_tab_flag.is_empty() {
                cmd.arg(new_tab_flag);
            }
            cmd.arg(&clean_url);
            if cmd.spawn().is_ok() {
                return Ok((clean_url, label.to_string()));
            }
        }

        // Fallback: Windows ShellExecuteW("open", clean_url) uses the OS default browser
        let opened = shell_execute_open(&clean_url);
        if opened {
            return Ok((clean_url, "Browser".to_string()));
        }
        return Err(format!("Failed to open browser for {clean_url}"));
    }

    #[cfg(not(target_os = "windows"))]
    {
        let _ = (browser_hint, cdp_port);
        Err(format!("open_url({clean_url}) not yet implemented on this OS"))
    }
}

#[cfg(target_os = "windows")]
fn find_installed_browser(browser_hint: Option<&str>) -> Option<(PathBuf, &'static str, &'static str)> {
    // Honor explicit browser hint (e.g. "chrome" vs "edge" for dual-browser tasks),
    // otherwise check user's Windows default HTTPS ProgId via registry.
    let prog_id = browser_hint
        .map(|b| b.trim().to_lowercase())
        .filter(|b| !b.is_empty())
        .unwrap_or_else(|| read_default_https_progid().unwrap_or_default().to_lowercase());

    let local_app = std::env::var("LOCALAPPDATA").unwrap_or_default();
    let pf = std::env::var("ProgramFiles").unwrap_or_else(|_| "C:\\Program Files".to_string());
    let pf86 = std::env::var("ProgramFiles(x86)")
        .unwrap_or_else(|_| "C:\\Program Files (x86)".to_string());

    let chrome_paths = [
        PathBuf::from(format!("{pf}\\Google\\Chrome\\Application\\chrome.exe")),
        PathBuf::from(format!("{pf86}\\Google\\Chrome\\Application\\chrome.exe")),
        PathBuf::from(format!("{local_app}\\Google\\Chrome\\Application\\chrome.exe")),
    ];
    let edge_paths = [
        PathBuf::from(format!("{pf86}\\Microsoft\\Edge\\Application\\msedge.exe")),
        PathBuf::from(format!("{pf}\\Microsoft\\Edge\\Application\\msedge.exe")),
    ];
    let brave_paths = [
        PathBuf::from(format!("{pf}\\BraveSoftware\\Brave-Browser\\Application\\brave.exe")),
        PathBuf::from(format!("{local_app}\\BraveSoftware\\Brave-Browser\\Application\\brave.exe")),
    ];
    let firefox_paths = [
        PathBuf::from(format!("{pf}\\Mozilla Firefox\\firefox.exe")),
        PathBuf::from(format!("{pf86}\\Mozilla Firefox\\firefox.exe")),
    ];

    let mut groups: Vec<(&[PathBuf], &'static str, &'static str)> = Vec::new();
    if prog_id.contains("chrome") {
        groups.push((&chrome_paths, "--new-tab", "Chrome"));
        groups.push((&edge_paths, "--new-tab", "Edge"));
        groups.push((&brave_paths, "--new-tab", "Brave"));
        groups.push((&firefox_paths, "-new-tab", "Firefox"));
    } else if prog_id.contains("brave") {
        groups.push((&brave_paths, "--new-tab", "Brave"));
        groups.push((&chrome_paths, "--new-tab", "Chrome"));
        groups.push((&edge_paths, "--new-tab", "Edge"));
        groups.push((&firefox_paths, "-new-tab", "Firefox"));
    } else if prog_id.contains("firefox") {
        groups.push((&firefox_paths, "-new-tab", "Firefox"));
        groups.push((&chrome_paths, "--new-tab", "Chrome"));
        groups.push((&edge_paths, "--new-tab", "Edge"));
        groups.push((&brave_paths, "--new-tab", "Brave"));
    } else {
        // Default: Edge / Chrome
        groups.push((&edge_paths, "--new-tab", "Edge"));
        groups.push((&chrome_paths, "--new-tab", "Chrome"));
        groups.push((&brave_paths, "--new-tab", "Brave"));
        groups.push((&firefox_paths, "-new-tab", "Firefox"));
    }

    for (paths, flag, label) in groups {
        for p in paths {
            if p.is_file() {
                return Some((p.clone(), flag, label));
            }
        }
    }
    None
}

#[cfg(target_os = "windows")]
fn read_default_https_progid() -> Option<String> {
    use std::ffi::c_void;
    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn RegGetValueW(
            hive: *mut c_void,
            key: *const u16,
            value: *const u16,
            flags: u32,
            reg_type: *mut u32,
            data: *mut c_void,
            bytes: *mut u32,
        ) -> i32;
    }
    const HKEY_CURRENT_USER: *mut c_void = (-2147483647i32 as isize) as *mut c_void;
    const RRF_RT_REG_SZ: u32 = 0x0000_0002;
    let subkey: Vec<u16> =
        "Software\\Microsoft\\Windows\\Shell\\Associations\\UrlAssociations\\https\\UserChoice\0"
            .encode_utf16()
            .collect();
    let val_name: Vec<u16> = "ProgId\0".encode_utf16().collect();
    let mut buf = [0u16; 256];
    let mut cb_data = (buf.len() * 2) as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            val_name.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buf.as_mut_ptr() as *mut c_void,
            &mut cb_data,
        )
    };
    if status != 0 || cb_data < 2 {
        return None;
    }
    let len_u16 = ((cb_data as usize) / 2).saturating_sub(1);
    Some(String::from_utf16_lossy(&buf[..len_u16]))
}

#[cfg(target_os = "windows")]
fn shell_execute_open(target: &str) -> bool {
    #[link(name = "shell32")]
    unsafe extern "system" {
        fn ShellExecuteW(
            hwnd: isize,
            lp_operation: *const u16,
            lp_file: *const u16,
            lp_parameters: *const u16,
            lp_directory: *const u16,
            n_show_cmd: i32,
        ) -> isize;
    }
    const SW_SHOWNORMAL: i32 = 1;
    let op: Vec<u16> = "open\0".encode_utf16().collect();
    let file: Vec<u16> = format!("{target}\0").encode_utf16().collect();
    let rc = unsafe {
        ShellExecuteW(
            0,
            op.as_ptr(),
            file.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    rc > 32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_dynamic_uwp_and_win32_apps_and_blocks_shells() {
        let cat = AppCatalog::from_list(vec![
            InstalledApp {
                name: "Microsoft Store".into(),
                app_id: "Microsoft.WindowsStore_8wekyb3d8bbwe!App".into(),
            },
            InstalledApp {
                name: "Notepad".into(),
                app_id: "Microsoft.WindowsNotepad_8wekyb3d8bbwe!App".into(),
            },
            InstalledApp {
                name: "Command Prompt".into(),
                app_id: "cmd.exe".into(),
            },
            InstalledApp {
                name: "Windows PowerShell".into(),
                app_id: "powershell.exe".into(),
            },
            InstalledApp {
                name: "Registry Editor".into(),
                app_id: "regedit.exe".into(),
            },
        ]);

        let store = cat.resolve("microsoft store").unwrap();
        assert_eq!(store.app_id, "Microsoft.WindowsStore_8wekyb3d8bbwe!App");

        let np = cat.resolve("notepad").unwrap();
        assert_eq!(np.name, "Notepad");

        // Shells and regedit strictly filtered out & refused
        assert!(cat.resolve("cmd").is_none());
        assert!(cat.resolve("powershell").is_none());
        assert!(cat.resolve("regedit").is_none());
        assert!(launch_installed_app(&InstalledApp {
            name: "cmd".into(),
            app_id: "cmd.exe".into(),
        })
        .is_err());
    }

    #[test]
    fn url_validator_allows_http_https_and_rejects_unsafe_schemes() {
        assert_eq!(
            validate_web_url("https://www.youtube.com/results?search_query=relaxing+music").unwrap(),
            "https://www.youtube.com/results?search_query=relaxing+music"
        );
        assert_eq!(
            validate_web_url("youtube.com").unwrap(),
            "https://youtube.com/"
        );
        assert!(validate_web_url("file:///C:/Windows/System32/cmd.exe").is_err());
        assert!(validate_web_url("javascript:alert(1)").is_err());
        assert!(validate_web_url("https://example.com;rm -rf /").is_err());
    }
}
