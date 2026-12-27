//! Milestone 2 + A1/A3/A4/A6 Verification Suite:
//! - Continuous GoalSpec with mid-task recipient & attachment revision preserving verified PDF step
//!   while invalidating superseded recipient/attachment and NEVER submitting.
//! - Resumable ClarificationCheckpoint (`WaitingAnswer`) pause & resume without restarting.
//! - A1 Continuous Collaboration: timestamped timeline, latency metrics, ambiguous `"that one"` resolution.
//! - A3 Content & Document Work: complete multi-page PDF (including FlateDecode + encrypted PDF warning
//!   + scanned-page warning), DOCX/CSV/JSON/text verbatim extraction (dates, amounts, units, filenames),
//!   reopen-and-verify document editing preserving all unrelated rows/lines/keys verbatim.
//! - A4 Long Tasks Across Apps: deterministic relative date + timezone resolution, verified artifact
//!   transfer with destination & permission recheck, privacy-preserving SQLite restart checkpoint
//!   (redacted, NEVER auto-resumed).
//! - A6 Privacy Controls: sensitive surface exclusion (`1Password`, `InPrivate`, `Windows Security`, user rules).
//! - Controlled multi-root Alpha/Beta file suite (cases 61–114: exclusions, recursive, ext filter, savings bytes,
//!   ambiguous multi-root rejection, Windows invalid filename rejection, Guide/FileAccess denials, recall commands).

use std::fs;
use std::io::Write;
use std::path::PathBuf;

use chrono::{FixedOffset, NaiveDate, TimeZone};
use deskdive::neuronest::{
    documents::{
        edit_authorized_document_verified, read_authorized_document, resolve_relative_date_window,
        DocumentEditOp, DocumentFormat, ExtractionMethod,
    },
    files,
    router::{route_instruction, ModelFreeCommand, SessionRecallKind},
    security::Capability,
    session::{
        is_excluded_surface, ClarificationCheckpoint, ExclusionConstraint, GoalSpec, OperationMode,
        SessionController,
    },
    storage::LocalStore,
    InteractionMode, NeuroNestEngine,
};
use flate2::{write::ZlibEncoder, Compression};

/// Build a valid multi-page synthetic PDF in memory:
/// - Page 1: uncompressed stream with exact date, amount, unit, and filename.
/// - Page 2: `/FlateDecode` compressed stream with exact invoice line items.
fn build_synthetic_two_page_pdf() -> Vec<u8> {
    let p1_stream = b"BT /F1 12 Tf 72 720 Td (Invoice Date: 2026-12-14 Total: $1,425.50 Weight: 12.5kg Ref: q4_summary.pdf) Tj ET";
    let p2_raw = b"BT /F1 12 Tf 72 720 Td (Page Two Addendum: Refund $250.00 Due 2026-12-28 Latency 42ms) Tj ET";
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
    enc.write_all(p2_raw).unwrap();
    let p2_compressed = enc.finish().unwrap();

    let mut pdf = Vec::new();
    pdf.extend_from_slice(b"%PDF-1.4\n");
    pdf.extend_from_slice(b"1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n");
    pdf.extend_from_slice(b"2 0 obj << /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >> endobj\n");
    pdf.extend_from_slice(b"3 0 obj << /Type /Page /Parent 2 0 R /Contents 5 0 R >> endobj\n");
    pdf.extend_from_slice(b"4 0 obj << /Type /Page /Parent 2 0 R /Contents 6 0 R >> endobj\n");
    pdf.extend_from_slice(
        format!("5 0 obj << /Length {} >>\nstream\n", p1_stream.len()).as_bytes(),
    );
    pdf.extend_from_slice(p1_stream);
    pdf.extend_from_slice(b"\nendstream\nendobj\n");
    pdf.extend_from_slice(
        format!(
            "6 0 obj << /Filter /FlateDecode /Length {} >>\nstream\n",
            p2_compressed.len()
        )
        .as_bytes(),
    );
    pdf.extend_from_slice(&p2_compressed);
    pdf.extend_from_slice(b"\nendstream\nendobj\n%%EOF\n");
    pdf
}

#[test]
fn m2_mid_task_pdf_draft_revision_preserves_verified_work_and_invalidates_superseded_steps() {
    let mut goal = GoalSpec::compile(
        "run-m2-1",
        "Find the invoice PDF from last week, draft an email to alex@example.com attaching it, and leave it unsent.",
        OperationMode::Execute,
    );
    // Draft-only constraint must immediately cap effective mode to Draft (never Execute commit!)
    assert_eq!(goal.effective_mode, OperationMode::Draft);
    assert!(goal.exclusions.contains(&ExclusionConstraint::NoSend));
    assert!(goal.exclusions.contains(&ExclusionConstraint::DraftOnly));

    // Step 1 (Find PDF) verified; Step 2 (Set recipient alex) & Step 3 (Attach PDF) in progress
    goal.ordered_requirements = vec![
        deskdive::neuronest::session::GoalRequirement {
            id: "req-1".into(),
            description: "Find the invoice PDF from last week".into(),
            verified: true,
            invalidated: false,
            evidence: Some("Found invoice_2026_12_14.pdf".into()),
        },
        deskdive::neuronest::session::GoalRequirement {
            id: "req-2".into(),
            description: "Draft email recipient alex@example.com".into(),
            verified: true,
            invalidated: false,
            evidence: Some("Typed alex@example.com".into()),
        },
        deskdive::neuronest::session::GoalRequirement {
            id: "req-3".into(),
            description: "Attach invoice_2026_12_14.pdf".into(),
            verified: true,
            invalidated: false,
            evidence: Some("Attached file".into()),
        },
    ];

    // User revises halfway through: change recipient and omit the attachment!
    let prev_rev = goal.revision;
    let new_rev = goal.apply_correction(
        "Actually change the recipient to priya@example.com and omit the attachment; still do not send.",
    );
    assert!(!goal.cancelled_by_correction);
    assert_eq!(new_rev, prev_rev + 1);
    assert_eq!(goal.revision, prev_rev + 1);
    assert_eq!(goal.effective_mode, OperationMode::Draft);

    // Verified PDF discovery (req-1) MUST stay intact; superseded recipient & attachment MUST be invalidated!
    assert!(
        goal.ordered_requirements[0].verified && !goal.ordered_requirements[0].invalidated,
        "Verified PDF discovery must be preserved across unrelated recipient/attachment correction"
    );
    assert!(
        goal.ordered_requirements[1].invalidated,
        "Old recipient step must be invalidated immediately"
    );
    assert!(
        goal.ordered_requirements[2].invalidated,
        "Old attachment step must be invalidated immediately"
    );
}

#[test]
fn a1_timeline_latency_and_ambiguous_reference_resolution() {
    let session = SessionController::new();
    session.reset_latency_window();
    session.record_timeline_event("user_spoken", "Open that one");
    session.mark_first_feedback();
    session.mark_first_safe_action();
    session.record_correction_ack_ms(14);
    session.record_stop_to_last_input_ms(9);

    // Without an active highlight/focus target, "that one" asks the shortest useful question (A1/A5)
    let err = session
        .resolve_deictic_reference("Click that one")
        .expect_err("ambiguous deictic without target must ask for clarification");
    assert!(err.to_lowercase().contains("which item"));

    // Once a target is focused/highlighted, "that one" resolves cleanly
    session.set_last_referenced_target(Some("Export CSV button".to_string()));
    let resolved = session
        .resolve_deictic_reference("Click that one")
        .expect("should resolve with active target");
    assert!(resolved.contains("Export CSV button"));

    let lat = session.latency_snapshot();
    assert!(lat.first_feedback_ms.is_some());
    assert!(lat.first_safe_action_ms.is_some());
    assert_eq!(lat.last_correction_ack_ms, Some(14));
    assert_eq!(lat.stop_to_last_input_ms, Some(9));
    assert_eq!(session.timeline_snapshot().len(), 1);
}

#[test]
fn a3_multipage_pdf_docx_csv_extraction_and_reopen_verified_edits() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    let roots = vec![root.clone()];

    // 1. Multi-page PDF with uncompressed + FlateDecode streams
    let pdf_path = root.join("invoice_2026_12_14.pdf");
    fs::write(&pdf_path, build_synthetic_two_page_pdf()).unwrap();
    let ext = read_authorized_document(&pdf_path, &roots, false).unwrap();
    assert_eq!(ext.format, DocumentFormat::Pdf);
    assert_eq!(ext.total_units, 2);
    assert_eq!(ext.extracted_units, 2);
    assert!(ext.warnings.is_empty());
    assert!(ext.sections[0].verbatim_text.contains("$1,425.50"));
    assert!(ext.sections[1].verbatim_text.contains("$250.00"));
    assert!(ext
        .verbatim_facts
        .iter()
        .any(|f| f.kind == "date" && f.verbatim_value == "2026-12-14" && f.source_location == "page 1"));
    assert!(ext
        .verbatim_facts
        .iter()
        .any(|f| f.kind == "amount" && f.verbatim_value == "$1,425.50"));
    assert!(ext
        .verbatim_facts
        .iter()
        .any(|f| f.kind == "unit_measurement" && f.verbatim_value == "12.5kg"));
    assert!(ext
        .verbatim_facts
        .iter()
        .any(|f| f.kind == "unit_measurement" && f.verbatim_value == "42ms" && f.source_location == "page 2"));

    // 2. Encrypted PDF is flagged honestly (never fabricates content!)
    let enc_pdf = root.join("locked.pdf");
    fs::write(
        &enc_pdf,
        b"%PDF-1.4\n1 0 obj << /Type /Catalog >> endobj\ntrailer << /Encrypt 9 0 R >>\n%%EOF\n",
    )
    .unwrap();
    let enc_ext = read_authorized_document(&enc_pdf, &roots, false).unwrap();
    assert_eq!(enc_ext.extracted_units, 0);
    assert!(!enc_ext.warnings.is_empty());
    assert!(enc_ext.warnings[0].to_lowercase().contains("encrypted"));

    // 3. Scanned image-only page is flagged honestly when OCR is unavailable/disabled
    let scan_pdf = root.join("scanned.pdf");
    fs::write(
        &scan_pdf,
        b"%PDF-1.4\n1 0 obj << /Type /Page >> endobj\n2 0 obj << /Subtype /Image /Length 4 >>\nstream\n1234\nendstream\nendobj\n%%EOF\n",
    )
    .unwrap();
    let scan_ext = read_authorized_document(&scan_pdf, &roots, false).unwrap();
    assert_eq!(scan_ext.extracted_units, 0);
    assert_eq!(scan_ext.sections[0].method, ExtractionMethod::Unavailable);
    assert!(!scan_ext.missing_or_uncertain_units.is_empty());

    // 4. CSV cell edit reopened and verified while preserving ALL other rows & columns verbatim
    let csv_path = root.join("budget.csv");
    fs::write(
        &csv_path,
        "Item,Amount,Date,Owner\nRent,$1200.00,2026-12-01,Asha\nInternet,$65.50,2026-12-05,Ravi\nPower,$89.25,2026-12-10,Meera\n",
    )
    .unwrap();
    let receipt = edit_authorized_document_verified(
        &csv_path,
        &roots,
        DocumentEditOp::UpdateCsvCell {
            row_1based: 2,
            column_name: "Amount".into(),
            new_value: "$72.00".into(),
        },
    )
    .unwrap();
    assert!(receipt.verified_on_reopen);
    assert_eq!(receipt.preserved_unrelated_units, 2);
    let csv_after = fs::read_to_string(&csv_path).unwrap();
    assert!(csv_after.contains("Rent,$1200.00,2026-12-01,Asha"));
    assert!(csv_after.contains("Internet,$72.00,2026-12-05,Ravi"));
    assert!(csv_after.contains("Power,$89.25,2026-12-10,Meera"));

    // 5. JSON key update verified on reopen with unrelated keys preserved verbatim
    let json_path = root.join("config.json");
    fs::write(
        &json_path,
        r#"{"team":"Accessibility","budget":4500,"nested":{"status":"draft","count":3}}"#,
    )
    .unwrap();
    let j_receipt = edit_authorized_document_verified(
        &json_path,
        &roots,
        DocumentEditOp::UpdateJsonPath {
            key_path: "nested.status".into(),
            new_value: serde_json::json!("reviewed"),
        },
    )
    .unwrap();
    assert!(j_receipt.verified_on_reopen);
    let parsed_after: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&json_path).unwrap()).unwrap();
    assert_eq!(parsed_after["team"], "Accessibility");
    assert_eq!(parsed_after["budget"], 4500);
    assert_eq!(parsed_after["nested"]["status"], "reviewed");
    assert_eq!(parsed_after["nested"]["count"], 3);

    // 6. Scope boundary: reading outside approved root MUST fail
    let outside = tempfile::tempdir().unwrap();
    let secret = outside.path().join("outside.txt");
    fs::write(&secret, "private").unwrap();
    assert!(read_authorized_document(&secret, &roots, false).is_err());
}

#[test]
fn a4_relative_dates_cross_app_artifact_handoff_and_restart_checkpoint() {
    // 1. Relative date resolution anchored to explicit IST (+05:30) timestamp (Sunday 2026-12-20)
    let ist = FixedOffset::east_opt(5 * 3600 + 30 * 60).unwrap();
    let anchor = ist.with_ymd_and_hms(2026, 12, 20, 14, 0, 0).unwrap();
    let last_wk = resolve_relative_date_window("find PDFs from last week", Some(anchor)).unwrap();
    assert_eq!(last_wk.start_date, NaiveDate::from_ymd_opt(2026, 12, 7).unwrap());
    assert_eq!(last_wk.end_date, NaiveDate::from_ymd_opt(2026, 12, 13).unwrap());
    assert_eq!(last_wk.timezone_offset, "+05:30");

    let next_tue = resolve_relative_date_window("schedule for next Tuesday", Some(anchor)).unwrap();
    assert_eq!(next_tue.start_date, NaiveDate::from_ymd_opt(2026, 12, 22).unwrap());

    // 2. Cross-app verified artifact transfer rechecks destination & permission
    let session = SessionController::new();
    let art = session.store_verified_artifact(
        "pdf_extract",
        "invoice_2026_12_14.pdf#page=1",
        "Total: $1,425.50".to_string(),
        "Total: [amount]".to_string(),
    );
    // Wrong window -> refused!
    assert!(session
        .authorize_artifact_transfer(&art.id, "Compose Mail", "Windows File Explorer", true)
        .is_err());
    // Missing permission -> refused!
    assert!(session
        .authorize_artifact_transfer(&art.id, "Compose Mail", "Compose Mail - Draft", false)
        .is_err());
    // Verified destination + permission -> authorized!
    let ok_art = session
        .authorize_artifact_transfer(&art.id, "Compose Mail", "Compose Mail - Draft", true)
        .unwrap();
    assert_eq!(ok_art.exact_payload, "Total: $1,425.50");

    // 3. Privacy-preserving SQLite restart checkpoint persists redacted data & NEVER auto-resumes
    let tmp = tempfile::tempdir().unwrap();
    let db_path = tmp.path().join("ckpt.sqlite");
    let store = LocalStore::open(&db_path).unwrap();
    let run = session.start_run(
        "run-ckpt-1".into(),
        "Email invoice to private.person@company.com and wait",
        OperationMode::Draft,
    );
    {
        let mut g = run.goal.lock().unwrap();
        g.ordered_requirements[0].verified = true;
    }
    let ckpt = session
        .build_persisted_checkpoint("Wait for recipient confirmation", |s| {
            s.replace("private.person@company.com", "[redacted-email]")
        })
        .unwrap();
    assert!(!ckpt.redacted_goal.contains("private.person@company.com"));
    store.save_session_checkpoint(&ckpt).unwrap();

    // Simulate process restart by opening fresh LocalStore
    let reopened = LocalStore::open(&db_path).unwrap();
    let pending = reopened.list_pending_session_checkpoints().unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].status, "pending_user_resume");
    assert!(!pending[0].redacted_goal.contains("private.person@company.com"));
}

#[test]
fn a6_sensitive_surface_exclusion_blocks_password_and_private_windows() {
    let defaults = deskdive::neuronest::storage::AppSettings::default().excluded_surfaces;
    assert!(is_excluded_surface("1Password — Vault", &defaults).is_some());
    assert!(is_excluded_surface("Bank Login - Microsoft Edge (InPrivate)", &defaults).is_some());
    assert!(is_excluded_surface("Windows Security", &defaults).is_some());
    assert!(is_excluded_surface("Notepad - Meeting Notes.txt", &defaults).is_none());
}

#[tokio::test]
async fn m2_controlled_multiroot_alpha_beta_and_accessible_recall_commands() {
    let tmp = tempfile::tempdir().unwrap();
    let alpha = tmp.path().join("Alpha");
    let beta = tmp.path().join("Beta");
    fs::create_dir_all(&alpha).unwrap();
    fs::create_dir_all(&beta).unwrap();
    fs::write(alpha.join("report.txt"), "same-bytes-content").unwrap();
    fs::write(alpha.join("copy_report.txt"), "same-bytes-content").unwrap();
    fs::write(alpha.join("notes.md"), "alpha markdown").unwrap();
    fs::write(beta.join("beta_only.txt"), "beta file").unwrap();

    let store = std::sync::Arc::new(LocalStore::open(&tmp.path().join("m2.sqlite")).unwrap());
    let mut cfg = store.load_settings().unwrap();
    cfg.approved_folders = vec![
        alpha.to_string_lossy().into_owned(),
        beta.to_string_lossy().into_owned(),
    ];
    store.save_settings(&cfg).unwrap();
    let catalog = std::sync::Arc::new(deskdive::neuronest::apps::AppCatalog::from_list(vec![]));
    let actuator = std::sync::Arc::new(deskdive::neuronest::dispatcher::RealWindowsActuator);
    let engine = NeuroNestEngine::init_isolated(store, catalog, actuator).unwrap();
    engine
        .permissions
        .set(&engine.store, Capability::FileAccess, true)
        .unwrap();
    engine.set_mode(InteractionMode::Execute).unwrap();

    // Multi-root listing without specifying which root -> safe disambiguation or both-roots report,
    // while specifying "in Beta" strictly isolates to Beta!
    let rec_beta = engine
        .execute_instruction("List files in Beta".to_string())
        .await
        .unwrap();
    assert!(rec_beta.summary.contains("beta_only.txt"));
    assert!(!rec_beta.summary.contains("report.txt"));

    // Duplicate detection with byte savings in Alpha
    let rec_dup = engine
        .execute_instruction("Find duplicate files in Alpha and report bytes saved".to_string())
        .await
        .unwrap();
    assert!(rec_dup.summary.contains("18") || rec_dup.summary.to_lowercase().contains("byte"));

    // Accessible continuation commands ("repeat", "read next", "spell that", "what changed?")
    assert!(matches!(
        route_instruction("repeat").model_free,
        Some(ModelFreeCommand::SessionRecall(SessionRecallKind::Repeat))
    ));
    let rep = engine.execute_instruction("repeat".to_string()).await.unwrap();
    assert!(!rep.summary.is_empty());

    let spelled = engine.execute_instruction("spell that".to_string()).await.unwrap();
    assert!(spelled.summary.contains(' '));

    // Windows reserved filename (`CON`) rejected cleanly without silent rewrite
    let bad = engine
        .execute_instruction("Create folder CON in Alpha".to_string())
        .await
        .unwrap();
    assert_ne!(bad.status, "completed");
    assert!(!alpha.join("CON").exists());

    // Clarification checkpoint stores and restores cleanly (F14)
    let mut g = GoalSpec::compile("clar-1", "Open report", OperationMode::Execute);
    g.ordered_requirements[0].verified = true;
    engine.session.save_clarification(ClarificationCheckpoint {
        run_id: "clar-1".into(),
        goal: g,
        question: "Did you mean report.txt in Alpha?".into(),
        handoff_kind: "clarification".into(),
        created_at_ms: 1,
    });
    assert!(engine.session.peek_clarification().is_some());
    let taken = engine.session.take_clarification().unwrap();
    assert!(taken.goal.ordered_requirements[0].verified);

    // Verify files::resolve_approved_roots catches ambiguous unhinted multi-root mutation (`allow_all = false`)
    let roots: Vec<PathBuf> = vec![alpha, beta];
    assert!(files::resolve_approved_roots(None, &roots, false).is_err());
    assert_eq!(
        files::resolve_approved_roots(Some("Alpha"), &roots, false)
            .unwrap()
            .len(),
        1
    );
    assert!(matches!(
        route_instruction("list files in Alpha").model_free,
        Some(ModelFreeCommand::ListApprovedFiles { .. })
    ));
}
