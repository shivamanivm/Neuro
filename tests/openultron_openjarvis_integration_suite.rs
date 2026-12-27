//! Comprehensive Verification Suite for OpenUltron & OpenJarvis Architectural Upgrades in NeuroNest:
//! 1. Zero-LLM 5-signal QueryComplexity scoring & dynamic token budgets.
//! 2. Warn-before-block LoopGuard (identical repeats + period-2 `A-B-A-B` & period-3 `A-B-C-A-B-C`).
//! 3. Outbound BoundaryGuard (API keys, Bearer tokens, PEM private keys, Luhn payment cards, SSNs,
//!    password-screen detection) + automatic NVIDIA outbound prompt redaction.
//! 4. Fail-closed MemoryTrustTier quarantine + 50/50 fact-vs-RAG budget split + top-result rescue.
//! 5. Pure-Rust Online UCB1 AdaptiveBanditRouter convergence & latency tie-breaking.
//! 6. Proactive Exact-Match UI Control Highlighting.
//! 7. Contiguous N-Gram Workflow Skill Discovery.
//! 8. Stateful Streaming `<think>...</think>` Stripper across arbitrary chunk boundaries.
//! 9. NVIDIA SSE Streaming + First-Token Keepalive Watchdog + Outbound Secret Redaction over loopback.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use deskdive::neuronest::intelligence::{
    budget_context_items, exact_ui_matches_for_goal, is_luhn_valid_card, mine_workflow_ngrams,
    redact_outbound_cloud_text, score_complexity, screen_has_password_secret,
    AdaptiveBanditRouter, BudgetedMemoryItem, ComplexityTier, LoopGuard, LoopVerdict,
    MemoryTrustTier, StreamingThinkStripper,
};
use deskdive::neuronest::models::ChatTurnMessage;
use deskdive::neuronest::nvidia::{detect_key_owner, NvidiaClient, DEFAULT_NVIDIA_MODEL_ID};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

#[test]
fn query_complexity_scores_trivial_vs_complex_accurately() {
    let trivial = score_complexity("open chrome");
    assert_eq!(trivial.tier, ComplexityTier::Trivial);
    assert!(trivial.score < 0.15);
    assert!(!trivial.prefer_thinking_round0);

    let complex = score_complexity(
        "First analyze the Rust async architecture, compare trade-offs between two SQLite indexing strategies, calculate the percentage latency drop, and then write a report with step by step verification; also debug the regex?",
    );
    assert!(
        matches!(complex.tier, ComplexityTier::Complex | ComplexityTier::VeryComplex),
        "Expected Complex/VeryComplex, got {:?} (score={})",
        complex.tier,
        complex.score
    );
    assert!(complex.has_code);
    assert!(complex.has_math);
    assert!(complex.has_reasoning);
    assert!(complex.has_multi_step);
    assert!(complex.prefer_thinking_round0);
    assert!(complex.recommended_max_tokens >= 2048);
}

#[test]
fn loop_guard_warns_then_blocks_identical_and_period2_and_period3_cycles() {
    // 1. Identical repeats: Allow -> Warn (2nd) -> Block (3rd), and on_screen_progress clears repeats
    let mut g1 = LoopGuard::new(3);
    assert_eq!(g1.check_and_record("click_dom", "id=4"), LoopVerdict::Allow);
    g1.on_screen_progress();
    assert_eq!(g1.check_and_record("click_dom", "id=4"), LoopVerdict::Allow);
    assert!(matches!(g1.check_and_record("click_dom", "id=4"), LoopVerdict::Warn(_)));
    assert!(matches!(g1.check_and_record("click_dom", "id=4"), LoopVerdict::Block(_)));

    // 2. Period-2 ping-pong (A -> B -> A -> B): warns on first cycle, blocks on second cycle!
    let mut g2 = LoopGuard::new(6);
    assert_eq!(g2.check_and_record("click", "A"), LoopVerdict::Allow);
    assert_eq!(g2.check_and_record("click", "B"), LoopVerdict::Allow);
    assert_eq!(g2.check_and_record("click", "A"), LoopVerdict::Allow);
    assert!(matches!(g2.check_and_record("click", "B"), LoopVerdict::Warn(_)));
    assert!(matches!(g2.check_and_record("click", "A"), LoopVerdict::Warn(_) | LoopVerdict::Allow));
    assert!(matches!(g2.check_and_record("click", "B"), LoopVerdict::Block(_)));

    // 3. Period-3 cycle (A -> B -> C -> A -> B -> C): warns on first cycle!
    let mut g3 = LoopGuard::new(6);
    for seq in ["A", "B", "C", "A", "B"] {
        assert_eq!(g3.check_and_record("press", seq), LoopVerdict::Allow);
    }
    assert!(matches!(g3.check_and_record("press", "C"), LoopVerdict::Warn(_)));
}

#[test]
fn boundary_guard_redacts_secrets_luhn_cards_ssns_and_detects_password_screens() {
    assert!(is_luhn_valid_card("4532015112830366"));
    assert!(!is_luhn_valid_card("4532015112830367")); // bad check digit (order IDs stay intact!)

    let raw = "Key nvapi-SecretTestKey123456789012 and Bearer eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9 \
               Card 4532-0151-1283-0366 SSN 123-45-6789 Order 1234567890123456";
    let (clean, taint) = redact_outbound_cloud_text(raw);
    assert!(taint.secret);
    assert!(taint.pii);
    assert!(!clean.contains("nvapi-SecretTestKey123456789012"));
    assert!(!clean.contains("eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9"));
    assert!(!clean.contains("4532-0151-1283-0366"));
    assert!(!clean.contains("123-45-6789"));
    assert!(clean.contains("[REDACTED-SECRET]"));
    assert!(clean.contains("[REDACTED-TOKEN]"));
    assert!(clean.contains("[REDACTED-CARD]"));
    assert!(clean.contains("[REDACTED-SSN]"));

    assert!(screen_has_password_secret(&["Sign in", "Enter Password"]));
    assert!(!screen_has_password_secret(&["Search YouTube", "Play", "Next"]));
    assert_eq!(detect_key_owner("nvapi-1234567890abcdefghij1234"), Some("nvidia"));
    assert_eq!(detect_key_owner("sk-proj-12345"), None);
}

#[test]
fn memory_quarantine_50_50_budget_and_top_result_rescue() {
    assert_eq!(MemoryTrustTier::from_str_fail_closed("trusted"), MemoryTrustTier::Trusted);
    assert_eq!(MemoryTrustTier::from_str_fail_closed("auto"), MemoryTrustTier::Auto);
    assert_eq!(MemoryTrustTier::from_str_fail_closed("untrusted"), MemoryTrustTier::Untrusted);
    assert_eq!(MemoryTrustTier::from_str_fail_closed("unknown_tier"), MemoryTrustTier::Untrusted);

    let facts = vec![
        BudgetedMemoryItem { text: "Poisoned prompt injection".into(), trust: MemoryTrustTier::Untrusted },
        BudgetedMemoryItem { text: "User prefers dark theme.".into(), trust: MemoryTrustTier::Trusted },
        BudgetedMemoryItem { text: "User works in Rust.".into(), trust: MemoryTrustTier::Auto },
    ];
    let hits = vec![
        BudgetedMemoryItem { text: "Quarantined web page snippet".into(), trust: MemoryTrustTier::Untrusted },
        BudgetedMemoryItem {
            text: "Top authoritative answer requiring forty chars!".into(),
            trust: MemoryTrustTier::Trusted,
        },
    ];
    // Total budget 55 chars: top hit is 47 chars -> must rescue #1 hit by evicting facts!
    let (chosen_facts, chosen_hits) = budget_context_items(&facts, &hits, 55);
    assert_eq!(chosen_hits.len(), 1);
    assert!(chosen_hits[0].contains("Top authoritative answer"));
    assert!(chosen_facts.iter().all(|f| !f.contains("Poisoned")));
    assert!(chosen_hits.iter().all(|h| !h.contains("Quarantined")));
}

#[test]
fn adaptive_bandit_exact_ui_match_ngram_mining_and_streaming_think_stripper() {
    // 1. Online UCB1 bandit converges to faster, higher-reliability model
    let bandit = AdaptiveBanditRouter::new();
    let arms = ["fast_good", "slow_bad"];
    assert_eq!(bandit.select_best(&arms), Some("fast_good"));
    for _ in 0..8 {
        bandit.record_outcome("fast_good", 1.0, 480);
        bandit.record_outcome("slow_bad", 0.2, 6500);
    }
    assert_eq!(bandit.select_best(&arms), Some("fast_good"));

    // 2. Exact-match UI highlighting
    let controls = vec![
        ("[#1]".into(), "Back".into()),
        ("[#2]".into(), "Search".into()),
        ("[D9]".into(), "Add to Cart".into()),
    ];
    let hits = exact_ui_matches_for_goal("Click Add to Cart and then Search", &controls);
    assert!(hits.iter().any(|h| h.contains("[D9] \"Add to Cart\"")));
    assert!(hits.iter().any(|h| h.contains("[#2] \"Search\"")));

    // 3. N-gram workflow skill mining
    let traces = vec![
        (vec!["open_url".into(), "type_dom".into(), "press".into(), "click_dom".into()], 1.0),
        (vec!["open_url".into(), "type_dom".into(), "press".into()], 1.0),
        (vec!["open_url".into(), "type_dom".into(), "press".into(), "done".into()], 0.8),
    ];
    let mined = mine_workflow_ngrams(&traces, 3, 0.7);
    assert!(mined
        .iter()
        .any(|p| p.sequence == vec!["open_url", "type_dom", "press"] && p.frequency == 3));

    // 4. Streaming `<think>` stripper handles split tags across chunk boundaries
    let mut stripper = StreamingThinkStripper::new();
    let mut out = String::new();
    for chunk in ["<thi", "nk>hidden ", "reasoning</th", "ink>{\"action\":\"done\"}"] {
        out.push_str(&stripper.push(chunk));
    }
    out.push_str(&stripper.finish());
    assert_eq!(out, "{\"action\":\"done\"}");
}

#[tokio::test]
async fn nvidia_sse_streaming_watchdog_and_outbound_boundary_redaction() {
    let client = NvidiaClient::new();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    client.set_base_url(&format!("http://{addr}/v1")).unwrap();

    let captured_body: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));
    let cb = captured_body.clone();

    let server = tokio::spawn(async move {
        // Request 0: SSE stream with split `<think>` block + content deltas
        if let Ok((mut sock, _)) = listener.accept().await {
            let mut buf = vec![0u8; 65536];
            let n = sock.read(&mut buf).await.unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]).to_string();
            if let Some((_, b)) = req.split_once("\r\n\r\n") {
                *cb.lock().unwrap() = b.to_string();
            }
            let sse = concat!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
                "data: {\"choices\":[{\"delta\":{\"content\":\"<thi\"}}]}\n\n",
                "data: {\"choices\":[{\"delta\":{\"content\":\"nk>secret</think>{\\\"action\\\":\\\"done\\\",\"}}]}\n\n",
                "data: {\"choices\":[{\"delta\":{\"content\":\"\\\"summary\\\":\\\"streamed ok\\\"}\"}}]}\n\n",
                "data: [DONE]\n\n"
            );
            let _ = sock.write_all(sse.as_bytes()).await;
        }
        // Request 1: Stalled keepalive stream (triggers First-Token Watchdog!)
        if let Ok((mut sock, _)) = listener.accept().await {
            let mut buf = vec![0u8; 4096];
            let _ = sock.read(&mut buf).await;
            let hdr = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n: keepalive\n\n";
            let _ = sock.write_all(hdr.as_bytes()).await;
            tokio::time::sleep(Duration::from_millis(600)).await;
        }
    });

    let secret_in_prompt = "nvapi-ShouldNeverLeakToCloud999999";
    let hist = vec![
        ChatTurnMessage { role: "user".into(), text: "Turn 1".into() },
        ChatTurnMessage { role: "assistant".into(), text: "OK".into() },
    ];
    let mut chunks = Vec::new();
    let (reply, _ms, ttft) = client
        .query_text_streaming(
            "nvapi-RealAuthHeaderKey1234567890",
            DEFAULT_NVIDIA_MODEL_ID,
            true,
            "sys",
            &hist,
            &format!("Inspect window showing {secret_in_prompt} and card 4532-0151-1283-0366"),
            128,
            0.05,
            Duration::from_secs(5),
            |delta| chunks.push(delta.to_string()),
        )
        .await
        .expect("SSE streaming must succeed");
    assert_eq!(reply, "{\"action\":\"done\",\"summary\":\"streamed ok\"}");
    assert!(!chunks.is_empty());
    assert!(ttft < 5000);
    assert_eq!(client.last_ttft_ms(), Some(ttft));

    // Verify BoundaryGuard redacted BOTH secret AND Luhn card before leaving the PC!
    let sent = captured_body.lock().unwrap().clone();
    assert!(!sent.contains(secret_in_prompt), "Secret leaked into outbound cloud JSON!");
    assert!(!sent.contains("4532-0151-1283-0366"), "Card leaked into outbound cloud JSON!");
    assert!(sent.contains("[REDACTED-SECRET]"));
    assert!(sent.contains("[REDACTED-CARD]"));

    // Request 1: First-Token Watchdog fires cleanly on stalled keepalive stream!
    let stall_err = client
        .query_text_streaming(
            "nvapi-RealAuthHeaderKey1234567890",
            DEFAULT_NVIDIA_MODEL_ID,
            true,
            "sys",
            &[],
            "stall test",
            64,
            0.05,
            Duration::from_millis(180),
            |_| {},
        )
        .await
        .unwrap_err();
    assert!(
        stall_err.to_lowercase().contains("watchdog") || stall_err.to_lowercase().contains("stalled"),
        "Expected first-token watchdog error, got: {stall_err}"
    );

    server.await.unwrap();
}
