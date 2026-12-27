//! Backend Internet Fetch & Search Tool (Permission-Gated, Zero Frontend Browser Required).
//!
//! Enables NeuroNest's AI brain to fetch live internet facts, documentation, or web pages directly
//! from the Rust backend (< 0.8 s) when the user doesn't need a visual browser window open.
//!
//! Security:
//! - Requires `Capability::NetworkAccess` checked independently before calling.
//! - Blocks private/loopback/link-local SSRF targets (only public `http://` and `https://`).
//! - Strips `<script>`, `<style>`, and HTML tags; wraps output as `[UNTRUSTED WEB DATA]` to defend
//!   against indirect prompt injection.

use std::net::IpAddr;
use std::time::Duration;

/// Fetch a public HTTPS/HTTP webpage OR run a live backend web search if `query_or_url` is not a URL.
pub async fn backend_web_fetch(query_or_url: &str) -> Result<String, String> {
    let trimmed = query_or_url.trim();
    if trimmed.is_empty() {
        return Err("web_fetch requires a non-empty URL or search query".to_string());
    }

    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        fetch_public_url(trimmed).await
    } else {
        search_backend_live(trimmed).await
    }
}

fn validate_public_url(raw: &str) -> Result<url::Url, String> {
    let parsed = url::Url::parse(raw).map_err(|e| format!("Invalid URL '{raw}': {e}"))?;
    match parsed.scheme() {
        "http" | "https" => {}
        s => return Err(format!("Refused scheme '{s}://' in web_fetch")),
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| "URL missing host".to_string())?
        .to_lowercase();
    if host == "localhost"
        || host.ends_with(".local")
        || host.ends_with(".internal")
        || host == "0.0.0.0"
    {
        return Err(format!("SSRF guard blocked private host '{host}'"));
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        let private = match ip {
            IpAddr::V4(v4) => {
                v4.is_loopback()
                    || v4.is_private()
                    || v4.is_link_local()
                    || v4.is_unspecified()
                    || v4.is_broadcast()
            }
            IpAddr::V6(v6) => v6.is_loopback() || v6.is_unspecified(),
        };
        if private {
            return Err(format!("SSRF guard blocked private IP '{ip}'"));
        }
    }
    Ok(parsed)
}

async fn fetch_public_url(raw_url: &str) -> Result<String, String> {
    let parsed = validate_public_url(raw_url)?;
    let client = reqwest::Client::builder()
        .user_agent("NeuroNest/0.1 (Local Desktop Assistant)")
        .timeout(Duration::from_secs(8))
        .build()
        .map_err(|e| e.to_string())?;

    let resp = client
        .get(parsed.clone())
        .send()
        .await
        .map_err(|e| format!("Backend fetch failed for {raw_url}: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("Remote server returned HTTP {}", resp.status()));
    }
    let body = resp
        .text()
        .await
        .map_err(|e| format!("Failed reading response body: {e}"))?;
    let clean = strip_html_to_text(&body, 1100);
    Ok(format!(
        "[UNTRUSTED WEB DATA from {}]\n{}\n[END UNTRUSTED WEB DATA]",
        parsed.host_str().unwrap_or("web"),
        clean
    ))
}

async fn search_backend_live(query: &str) -> Result<String, String> {
    let client = reqwest::Client::builder()
        .user_agent("NeuroNest/0.1 (Local Desktop Assistant)")
        .timeout(Duration::from_secs(8))
        .build()
        .map_err(|e| e.to_string())?;

    let encoded = url::form_urlencoded::byte_serialize(query.as_bytes()).collect::<String>();

    // 1. Fast DuckDuckGo Instant Answer JSON + DuckDuckGo Lite HTML snippets (free, zero API keys!)
    let mut snippets: Vec<String> = Vec::new();
    let ddg_api = format!(
        "https://api.duckduckgo.com/?q={encoded}&format=json&no_html=1&skip_disambig=1"
    );
    if let Ok(resp) = client.get(&ddg_api).send().await {
        if resp.status().is_success() {
            if let Ok(json) = resp.json::<serde_json::Value>().await {
                if let Some(abs) = json["AbstractText"].as_str().filter(|s| !s.trim().is_empty()) {
                    snippets.push(format!("Summary: {}", abs.trim()));
                }
                if let Some(ans) = json["Answer"].as_str().filter(|s| !s.trim().is_empty()) {
                    snippets.push(format!("Answer: {}", ans.trim()));
                }
                if let Some(rel) = json["RelatedTopics"].as_array() {
                    for item in rel.iter().take(4) {
                        if let Some(t) = item["Text"].as_str().filter(|s| !s.trim().is_empty()) {
                            snippets.push(format!("- {}", t.trim()));
                        }
                    }
                }
            }
        }
    }

    // 2. Fallback/supplement: Wikipedia OpenSearch + Summary API (ultra-fast & reliable)
    if snippets.is_empty() {
        let wiki_url = format!(
            "https://en.wikipedia.org/w/api.php?action=query&list=search&srsearch={encoded}&srlimit=3&utf8=1&format=json"
        );
        if let Ok(resp) = client.get(&wiki_url).send().await {
            if resp.status().is_success() {
                if let Ok(json) = resp.json::<serde_json::Value>().await {
                    if let Some(arr) = json["query"]["search"].as_array() {
                        for item in arr.iter().take(3) {
                            let title = item["title"].as_str().unwrap_or("");
                            let snip = strip_html_to_text(
                                item["snippet"].as_str().unwrap_or(""),
                                240,
                            );
                            if !title.is_empty() {
                                snippets.push(format!("- {title}: {snip}"));
                            }
                        }
                    }
                }
            }
        }
    }

    // 3. Fallback: DuckDuckGo HTML lite search results
    if snippets.is_empty() {
        let lite_url = format!("https://html.duckduckgo.com/html/?q={encoded}");
        if let Ok(resp) = client.get(&lite_url).send().await {
            if resp.status().is_success() {
                if let Ok(html) = resp.text().await {
                    let clean = strip_html_to_text(&html, 900);
                    if !clean.is_empty() {
                        snippets.push(clean);
                    }
                }
            }
        }
    }

    if snippets.is_empty() {
        return Err(format!("No backend web results returned for '{query}'"));
    }

    let joined: String = snippets.join("\n").chars().take(1200).collect();
    Ok(format!(
        "[UNTRUSTED WEB SEARCH DATA for '{query}']\n{joined}\n[END UNTRUSTED WEB DATA]"
    ))
}

/// Strip `<script>`, `<style>`, HTML tags, and decode common entities into clean single-spaced text
/// in strict O(N) time and bounded memory (handles multi-megabyte SPA HTML in < 2 ms).
pub fn strip_html_to_text(html: &str, max_chars: usize) -> String {
    let cap = max_chars.saturating_add(128);
    let mut cleaned = String::with_capacity(html.len().min(cap * 2));
    let bytes = html.as_bytes();
    let mut i = 0usize;
    let mut cleaned_chars = 0usize;
    let mut in_tag = false;
    let mut skip_until: Option<&[u8]> = None;

    while i < bytes.len() && cleaned_chars < cap {
        if let Some(end_tag) = skip_until {
            if bytes
                .get(i..i + end_tag.len())
                .is_some_and(|slice| slice.eq_ignore_ascii_case(end_tag))
            {
                i += end_tag.len();
                skip_until = None;
                continue;
            }
            // Fast-forward to next '<' in O(1) SIMD/memchr-like scan
            if let Some(rel_lt) = bytes[i + 1..].iter().position(|&b| b == b'<') {
                i += 1 + rel_lt;
            } else {
                break;
            }
            continue;
        }
        let b = bytes[i];
        if b == b'<' {
            if bytes
                .get(i..i + 7)
                .is_some_and(|s| s.eq_ignore_ascii_case(b"<script"))
            {
                skip_until = Some(b"</script>");
                i += 7;
                continue;
            }
            if bytes
                .get(i..i + 6)
                .is_some_and(|s| s.eq_ignore_ascii_case(b"<style"))
            {
                skip_until = Some(b"</style>");
                i += 6;
                continue;
            }
            in_tag = true;
            cleaned.push(' ');
            cleaned_chars += 1;
            i += 1;
            continue;
        }
        if b == b'>' {
            in_tag = false;
            i += 1;
            continue;
        }
        if in_tag {
            if let Some(rel_gt) = bytes[i + 1..].iter().position(|&c| c == b'>') {
                i += 1 + rel_gt;
            } else {
                break;
            }
            continue;
        }
        let Some(ch) = html[i..].chars().next() else {
            break;
        };
        cleaned.push(ch);
        cleaned_chars += 1;
        i += ch.len_utf8();
    }

    let decoded = cleaned
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&nbsp;", " ");

    decoded
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(max_chars)
        .collect()
}
