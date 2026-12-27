//! Comprehensive engineering & policy invariants for all 20 Skydive Laptop Capabilities.

use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use tokio_util::sync::CancellationToken;

use deskdive::neuronest::agent::{parse_vlm_step, HumanAction};
use deskdive::neuronest::dispatcher::{
    ActionDispatcher, ActionEnvelope, DesktopActuator, DispatchOutcome, ExpectedOutcome,
    OutcomeStatus, RejectionCode, TargetIdentity, TypedAction,
};
use deskdive::neuronest::files::{
    compress_to_zip_safe, extract_zip_safe, inspect_file_properties, resolve_scoped_item_path,
    undo_operation, FileError,
};
use deskdive::neuronest::router::{route_instruction, ModelFreeCommand, RouteLevel};
use deskdive::neuronest::security::{Capability, PermissionEngine};
use deskdive::neuronest::session::{IntentClass, OperationMode, SessionController};
use deskdive::neuronest::storage::LocalStore;
use deskdive::neuronest::{parse_simultaneous_clause, SimultaneousIntent};

struct MockDesktopActuator {
    dispatched: Mutex<Vec<TypedAction>>,
}

impl MockDesktopActuator {
    fn new() -> Self {
        Self {
            dispatched: Mutex::new(Vec::new()),
        }
    }
}

impl DesktopActuator for MockDesktopActuator {
    fn is_real_desktop(&self) -> bool {
        false
    }

    fn current_target(&self) -> TargetIdentity {
        TargetIdentity {
            process_name: "chrome.exe".to_string(),
            pid: 4242,
            hwnd: 1001,
            window_title: "Test Tab - Google Chrome".to_string(),
            frame_w: 1920,
            frame_h: 1080,
            editable: true,
            ..Default::default()
        }
    }

    fn release_held_modifiers(&self) {}

    fn dispatch_desktop_action(
        &self,
        action: &TypedAction,
        _bound_target: &TargetIdentity,
    ) -> Result<String, String> {
        self.dispatched
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(action.clone());
        Ok(format!("mock_ok:{:?}", action))
    }
}

fn temp_test_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "nn_skydive20_{tag}_{}",
        uuid::Uuid::new_v4().simple()
    ));
    fs::create_dir_all(&dir).expect("create temp test dir");
    dir
}

#[test]
fn area05_zip_compress_extract_undo_and_zip_slip_blocked() {
    let root = temp_test_dir("zip");
    let db_path = root.join("test.sqlite");
    let store = LocalStore::open(&db_path).expect("open sqlite");
    let approved_dir = root.join("Approved");
    fs::create_dir_all(&approved_dir).unwrap();
    let approved_roots = vec![approved_dir.clone()];

    // 1. Create source folder with nested files
    let src_folder = approved_dir.join("ProjectAlpha");
    fs::create_dir_all(src_folder.join("sub")).unwrap();
    fs::write(src_folder.join("readme.txt"), "Skydive 20 capability ZIP test").unwrap();
    fs::write(src_folder.join("sub").join("metrics.csv"), "step,ms\nopen,18\n").unwrap();

    // 2. Compress folder to ProjectAlpha.zip
    let zip_out = approved_dir.join("ProjectAlpha.zip");
    let (count, bytes, _zip_undo) =
        compress_to_zip_safe(&src_folder, &zip_out, &approved_roots, &store)
            .expect("compress_to_zip_safe should succeed");
    assert_eq!(count, 2);
    assert!(bytes > 40);
    assert!(zip_out.is_file());

    // 3. Extract ProjectAlpha.zip into Unpacked/
    let unpack_dir = approved_dir.join("Unpacked");
    let (ext_count, final_dest, ext_undo) =
        extract_zip_safe(&zip_out, &unpack_dir, &approved_roots, &store)
            .expect("extract_zip_safe should succeed");
    assert_eq!(ext_count, 2);
    assert_eq!(
        fs::read_to_string(final_dest.join("readme.txt")).unwrap(),
        "Skydive 20 capability ZIP test"
    );
    assert_eq!(
        fs::read_to_string(final_dest.join("sub").join("metrics.csv")).unwrap(),
        "step,ms\nopen,18\n"
    );

    // 4. Undo extraction moves unchanged extracted files to Recycle Bin and removes empty created dirs
    let undo_msg = undo_operation(&ext_undo, &approved_roots, &store).expect("undo extract_zip");
    assert!(undo_msg.contains("Moved 2 extracted file(s)"));
    assert!(!unpack_dir.exists());

    // 5. Reject Zip-Slip (`../escaped.txt`) BEFORE writing a single byte!
    let evil_zip = approved_dir.join("evil.zip");
    {
        let f = fs::File::create(&evil_zip).unwrap();
        let mut zw = zip::ZipWriter::new(f);
        let opts = zip::write::SimpleFileOptions::default();
        zw.start_file("../escaped.txt", opts).unwrap();
        zw.write_all(b"pwned").unwrap();
        zw.finish().unwrap();
    }
    let slip_target = approved_dir.join("SlipOut");
    let err = extract_zip_safe(&evil_zip, &slip_target, &approved_roots, &store)
        .expect_err("Zip-Slip archive MUST be rejected");
    assert!(matches!(err, FileError::UnsafePath(_)));
    assert!(!approved_dir.join("escaped.txt").exists());
    assert!(!root.join("escaped.txt").exists());

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn area05_properties_documents_and_recycle_bin_confirmation_gate() {
    let root = temp_test_dir("props_docs");
    let db_path = root.join("test.sqlite");
    let store = LocalStore::open(&db_path).expect("open sqlite");
    let perms = PermissionEngine::new();
    let session = SessionController::new();
    let actuator = Arc::new(MockDesktopActuator::new());
    let dispatcher = ActionDispatcher::new(actuator);

    let approved_dir = root.join("ApprovedDocs");
    fs::create_dir_all(&approved_dir).unwrap();
    let approved_roots = vec![approved_dir.clone()];

    let csv_file = approved_dir.join("budget.csv");
    fs::write(&csv_file, "department,q1_usd\nEngineering,48500\nResearch,31200\n").unwrap();

    // 1. Without FileAccess permission, FileProperties & FileDeleteTrash are strictly rejected!
    let run = session.start_run("run_f1".into(), "Inspect and delete".into(), OperationMode::Execute);
    let prop_env = ActionEnvelope {
        operation_id: "op_prop_denied".into(),
        run_id: "run_f1".into(),
        goal_revision: 1,
        mode: OperationMode::Execute,
        intent_class: IntentClass::FileQuery,
        constraints: vec![],
        target: TargetIdentity::default(),
        action: TypedAction::FileProperties {
            path: csv_file.clone(),
        },
        expected: ExpectedOutcome::NoMutation,
        cancellation: CancellationToken::new(),
        user_confirmed_token: None,
    };
    let denied = dispatcher.dispatch(&prop_env, &session, &store, &perms, &approved_roots);
    assert!(matches!(
        denied,
        DispatchOutcome::Rejected {
            code: RejectionCode::PermissionDenied,
            ..
        }
    ));

    // 2. Grant FileAccess -> FileProperties & FileReadDocument verify cleanly!
    perms.set(&store, Capability::FileAccess, true).unwrap();
    let props = inspect_file_properties(&csv_file, &approved_roots).expect("inspect properties");
    assert_eq!(props.name, "budget.csv");
    assert_eq!(props.extension, "csv");
    assert!(props.sha256.is_some());

    let doc_env = ActionEnvelope {
        operation_id: "op_read_doc".into(),
        action: TypedAction::FileReadDocument {
            path: csv_file.clone(),
        },
        ..prop_env.clone()
    };
    match dispatcher.dispatch(&doc_env, &session, &store, &perms, &approved_roots) {
        DispatchOutcome::Executed { evidence, .. } => {
            assert_eq!(evidence.status, OutcomeStatus::Verified);
            assert!(evidence.summary.contains("48500"));
        }
        other => panic!("Expected FileReadDocument Verified, got {:?}", other),
    }

    // 3. FileDeleteTrash MUST issue NeedsConfirmation (NEVER unconfirmed deletion!)
    let del_env = ActionEnvelope {
        operation_id: "op_trash_gate".into(),
        intent_class: IntentClass::FileMutation,
        action: TypedAction::FileDeleteTrash {
            path: csv_file.clone(),
        },
        ..prop_env
    };
    match dispatcher.dispatch(&del_env, &session, &store, &perms, &approved_roots) {
        DispatchOutcome::NeedsConfirmation { confirmation, .. } => {
            assert!(csv_file.exists(), "File MUST remain untouched before confirmation!");
            let ui = confirmation.to_pending_ui();
            assert!(ui.action_summary.contains("Recycle Bin"));
        }
        other => panic!("Expected NeedsConfirmation for FileDeleteTrash, got {:?}", other),
    }

    // 4. Outside-scope file resolution MUST fail closed
    let outside = root.join("secret_outside.txt");
    fs::write(&outside, "secret").unwrap();
    assert!(resolve_scoped_item_path(
        &outside.to_string_lossy(),
        None,
        &approved_roots,
        true
    )
    .is_err());

    session.finish_run(&run.run_id);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn area02_04_06_agent_parser_router_and_system_theme_policy() {
    // 1. Horizontal scroll without explicit x/y defaults to (500, 500) cleanly
    let step = parse_vlm_step(r#"{"action":"scroll","direction":"right","amount":6}"#)
        .expect("parse horizontal scroll");
    assert_eq!(
        step.action,
        HumanAction::Scroll {
            x: 500,
            y: 500,
            direction: "right".to_string(),
            amount: 6,
        }
    );

    // 2. New HumanAction variants parse cleanly
    let tab_step = parse_vlm_step(r#"{"action":"browser_tab","op":"switch_tab","target":"2"}"#)
        .expect("parse browser_tab");
    assert_eq!(
        tab_step.action,
        HumanAction::BrowserTab {
            op: "switch_tab".to_string(),
            target: Some("2".to_string()),
        }
    );

    let up_step =
        parse_vlm_step(r#"{"action":"upload_approved_file","filename":"resume.pdf","dom_id":"D4"}"#)
            .expect("parse upload_approved_file");
    assert_eq!(
        up_step.action,
        HumanAction::UploadApprovedFile {
            filename: "resume.pdf".to_string(),
            dom_id: Some(4),
        }
    );

    let zip_step = parse_vlm_step(
        r#"{"action":"compress_approved_zip","source":"Notes","zip_name":"Notes.zip"}"#,
    )
    .expect("parse compress_approved_zip");
    assert_eq!(
        zip_step.action,
        HumanAction::CompressApprovedZip {
            source: "Notes".to_string(),
            zip_name: Some("Notes.zip".to_string()),
        }
    );

    // 3. Simultaneous fast-path clauses cover horizontal scroll, browser tabs, window geometry & settings
    assert_eq!(
        parse_simultaneous_clause("scroll left"),
        Some(SimultaneousIntent::InstantControl { op: "scroll_left" })
    );
    assert_eq!(
        parse_simultaneous_clause("open a new tab"),
        Some(SimultaneousIntent::InstantControl { op: "new_tab" })
    );
    assert_eq!(
        parse_simultaneous_clause("open display settings"),
        Some(SimultaneousIntent::OpenSystemSetting { setting: "display" })
    );
    assert_eq!(
        parse_simultaneous_clause("turn on dark mode"),
        Some(SimultaneousIntent::SetSystemTheme { dark: true })
    );
    assert_eq!(
        parse_simultaneous_clause("resize Notepad to 960x640"),
        Some(SimultaneousIntent::WindowAppControl {
            op: "resize_dims:960x640".to_string(),
            app_query: "notepad".to_string(),
        })
    );

    // 4. Router maps Level-0 TopProcesses, ReadDocument, InspectFileProperties, Copy/Rename/Zip/Trash
    let r_top = route_instruction("show running processes");
    assert_eq!(r_top.level, RouteLevel::Level0ModelFree);
    assert_eq!(r_top.model_free, Some(ModelFreeCommand::TopProcesses));

    let r_doc = route_instruction("read pdf quarterly_report.pdf");
    assert_eq!(r_doc.level, RouteLevel::Level0ModelFree);
    assert!(matches!(r_doc.model_free, Some(ModelFreeCommand::ReadDocument { .. })));

    let r_ren = route_instruction("rename file draft.txt to final.txt");
    assert_eq!(r_ren.level, RouteLevel::Level0ModelFree);
    assert!(matches!(
        r_ren.model_free,
        Some(ModelFreeCommand::MoveOrRenameFile { .. })
    ));

    // Word-boundary guard: "compress" must never trip the "press " desktop verb substring check!
    let r_zip = route_instruction("Compress folder Reports2026 to Reports2026.zip");
    assert_eq!(r_zip.level, RouteLevel::Level0ModelFree);
    assert!(matches!(
        r_zip.model_free,
        Some(ModelFreeCommand::CompressZip { .. })
    ));

    let r_unzip = route_instruction("Extract zip Reports2026.zip to ExtractedReports");
    assert_eq!(r_unzip.level, RouteLevel::Level0ModelFree);
    assert!(matches!(
        r_unzip.model_free,
        Some(ModelFreeCommand::ExtractZip { .. })
    ));

    // 5. SetSystemTheme requires BOTH SystemChanges AND ComputerControl in ActionDispatcher!
    let root = temp_test_dir("theme_policy");
    let store = LocalStore::open(&root.join("t.sqlite")).unwrap();
    let perms = PermissionEngine::new();
    perms.set(&store, Capability::ComputerControl, true).unwrap();
    perms.set(&store, Capability::SystemChanges, false).unwrap();
    let session = SessionController::new();
    let run = session.start_run("run_th".into(), "Turn on dark mode".into(), OperationMode::Execute);
    let actuator = Arc::new(MockDesktopActuator::new());
    let dispatcher = ActionDispatcher::new(actuator.clone());

    let theme_env = ActionEnvelope {
        operation_id: "op_theme_1".into(),
        run_id: "run_th".into(),
        goal_revision: 1,
        mode: OperationMode::Execute,
        intent_class: IntentClass::Composite,
        constraints: vec![],
        target: actuator.current_target(),
        action: TypedAction::SetSystemTheme { dark: true },
        expected: ExpectedOutcome::NoMutation,
        cancellation: CancellationToken::new(),
        user_confirmed_token: None,
    };
    let denied = dispatcher.dispatch(&theme_env, &session, &store, &perms, &[]);
    assert!(matches!(
        denied,
        DispatchOutcome::Rejected {
            code: RejectionCode::PermissionDenied,
            ..
        }
    ));

    perms.set(&store, Capability::SystemChanges, true).unwrap();
    let allowed = dispatcher.dispatch(&theme_env, &session, &store, &perms, &[]);
    assert!(matches!(allowed, DispatchOutcome::Executed { .. }));

    session.finish_run(&run.run_id);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn area10_xlsx_and_pptx_verbatim_extraction_and_routing() {
    use deskdive::neuronest::documents::{read_authorized_document, DocumentFormat};

    let root = temp_test_dir("office_docs");
    let approved_roots = vec![root.clone()];

    // 1. Minimal real XLSX workbook with shared strings + inline numeric cell
    let xlsx_path = root.join("sales_q4.xlsx");
    {
        let f = fs::File::create(&xlsx_path).unwrap();
        let mut zw = zip::ZipWriter::new(f);
        let opts = zip::write::SimpleFileOptions::default();
        zw.start_file("xl/sharedStrings.xml", opts).unwrap();
        zw.write_all(br#"<sst><si><t>Region</t></si><si><t>Revenue</t></si><si><t>North</t></si></sst>"#).unwrap();
        zw.start_file("xl/worksheets/sheet1.xml", opts).unwrap();
        zw.write_all(br#"<worksheet><sheetData><row r="1"><c r="A1" t="s"><v>0</v></c><c r="B1" t="s"><v>1</v></c></row><row r="2"><c r="A2" t="s"><v>2</v></c><c r="B2"><v>48250</v></c></row></sheetData></worksheet>"#).unwrap();
        zw.finish().unwrap();
    }
    let xlsx_doc = read_authorized_document(&xlsx_path, &approved_roots, false)
        .expect("read_authorized_document should extract real XLSX");
    assert_eq!(xlsx_doc.format, DocumentFormat::Xlsx);
    let xlsx_text = xlsx_doc.sections[0].verbatim_text.as_str();
    assert!(xlsx_text.contains("Region | Revenue"), "got: {xlsx_text}");
    assert!(xlsx_text.contains("North | 48250"), "got: {xlsx_text}");

    // 2. Minimal real PPTX deck with 2 slides
    let pptx_path = root.join("roadmap.pptx");
    {
        let f = fs::File::create(&pptx_path).unwrap();
        let mut zw = zip::ZipWriter::new(f);
        let opts = zip::write::SimpleFileOptions::default();
        zw.start_file("ppt/slides/slide1.xml", opts).unwrap();
        zw.write_all(br#"<p:sld><a:t>Neuro Roadmap Q1</a:t><a:t>Sub-500ms voice</a:t></p:sld>"#).unwrap();
        zw.start_file("ppt/slides/slide2.xml", opts).unwrap();
        zw.write_all(br#"<p:sld><a:t>Target Parity &amp; Safety</a:t></p:sld>"#).unwrap();
        zw.finish().unwrap();
    }
    let pptx_doc = read_authorized_document(&pptx_path, &approved_roots, false)
        .expect("read_authorized_document should extract real PPTX");
    assert_eq!(pptx_doc.format, DocumentFormat::Pptx);
    assert_eq!(pptx_doc.sections.len(), 2);
    assert!(pptx_doc.sections[0].verbatim_text.contains("Neuro Roadmap Q1"));
    assert!(pptx_doc.sections[1].verbatim_text.contains("Target Parity & Safety"));

    // 3. Router maps Excel, PowerPoint, and Wallpaper natural-language commands cleanly to Level-0
    for cmd in [
        "Read excel sales_q4.xlsx",
        "Read xlsx sales_q4.xlsx",
        "Read pptx roadmap.pptx",
        "Read powerpoint roadmap.pptx",
    ] {
        let r = route_instruction(cmd);
        assert_eq!(r.level, RouteLevel::Level0ModelFree, "failed for {cmd}");
        assert!(matches!(r.model_free, Some(ModelFreeCommand::ReadDocument { .. })), "failed for {cmd}");
    }
    let rw = route_instruction("Set wallpaper to cover.png");
    assert_eq!(rw.level, RouteLevel::Level0ModelFree);
    assert!(matches!(rw.model_free, Some(ModelFreeCommand::SetWallpaper { .. })));

    // 4. ActionDispatcher enforces SystemChanges + FileAccess + approved_roots on SetWallpaper
    let wp_path = root.join("cover.png");
    fs::write(&wp_path, [0x89u8, 0x50, 0x4E, 0x47]).unwrap();
    let outside = std::env::temp_dir().join("outside_wallpaper.png");
    let store = LocalStore::open(&root.join("wp.sqlite")).unwrap();
    let perms = PermissionEngine::new();
    let session = SessionController::new();
    let run = session.start_run("run_wp".into(), "Set wallpaper".into(), OperationMode::Execute);
    let actuator = Arc::new(MockDesktopActuator::new());
    let dispatcher = ActionDispatcher::new(actuator);

    perms.set(&store, Capability::ComputerControl, true).unwrap();
    perms.set(&store, Capability::FileAccess, true).unwrap();
    perms.set(&store, Capability::SystemChanges, false).unwrap();
    let wp_env = ActionEnvelope {
        operation_id: "op_wp_1".into(),
        run_id: "run_wp".into(),
        goal_revision: 1,
        mode: OperationMode::Execute,
        intent_class: IntentClass::Composite,
        constraints: vec![],
        target: TargetIdentity::default(),
        action: TypedAction::SetWallpaper { path: wp_path.clone() },
        expected: ExpectedOutcome::NoMutation,
        cancellation: CancellationToken::new(),
        user_confirmed_token: None,
    };
    assert!(matches!(
        dispatcher.dispatch(&wp_env, &session, &store, &perms, &approved_roots),
        DispatchOutcome::Rejected { code: RejectionCode::PermissionDenied, .. }
    ));

    perms.set(&store, Capability::SystemChanges, true).unwrap();
    let wp_escape = ActionEnvelope {
        operation_id: "op_wp_2".into(),
        action: TypedAction::SetWallpaper { path: outside },
        ..wp_env.clone()
    };
    assert!(matches!(
        dispatcher.dispatch(&wp_escape, &session, &store, &perms, &approved_roots),
        DispatchOutcome::Rejected { code: RejectionCode::InvalidFileOrScope, .. }
    ));

    assert!(matches!(
        dispatcher.dispatch(&wp_env, &session, &store, &perms, &approved_roots),
        DispatchOutcome::Executed { .. }
    ));
    session.finish_run(&run.run_id);

    let _ = fs::remove_dir_all(&root);
}
