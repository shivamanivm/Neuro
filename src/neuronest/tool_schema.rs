//! Structured Tool Schema Registry, Input Validation, Parameter Coercion & Hallucinated-Tool Guard.
//!
//! Ensures every model-proposed JSON action passes strict typed validation BEFORE reaching
//! `ActionDispatcher`, preventing malformed outputs, invented tool names, out-of-range coordinates,
//! and unsupported actions from ever reaching OS dispatch.

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Serialize)]
pub struct ToolSchemaSpec {
    pub name: &'static str,
    pub required_fields: &'static [&'static str],
    pub optional_fields: &'static [&'static str],
    pub mutating: bool,
    pub requires_permission: &'static str,
    pub verification_kind: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolValidationResult {
    pub valid: bool,
    pub canonical_action: String,
    pub repaired_fields: Vec<String>,
    pub rejection_reason: Option<String>,
}

/// Complete typed specification of Neuro's production desktop/browser/file tool surface.
pub fn tool_registry() -> &'static [ToolSchemaSpec] {
    &[
        ToolSchemaSpec { name: "answer", required_fields: &["text"], optional_fields: &["evidence"], mutating: false, requires_permission: "none", verification_kind: "evidence_grounded" },
        ToolSchemaSpec { name: "done", required_fields: &["summary"], optional_fields: &[], mutating: false, requires_permission: "none", verification_kind: "independent_outcome_gate" },
        ToolSchemaSpec { name: "ask_user", required_fields: &["question"], optional_fields: &[], mutating: false, requires_permission: "none", verification_kind: "user_checkpoint" },
        ToolSchemaSpec { name: "observe_screen", required_fields: &[], optional_fields: &["reason"], mutating: false, requires_permission: "screen_capture", verification_kind: "live_frame" },
        ToolSchemaSpec { name: "launch_app", required_fields: &["name"], optional_fields: &[], mutating: true, requires_permission: "computer_control", verification_kind: "foreground_hwnd_process" },
        ToolSchemaSpec { name: "open_url", required_fields: &["url"], optional_fields: &["browser", "finish"], mutating: true, requires_permission: "computer_control", verification_kind: "tab_url_title" },
        ToolSchemaSpec { name: "focus_window", required_fields: &["title_or_app"], optional_fields: &[], mutating: true, requires_permission: "computer_control", verification_kind: "foreground_hwnd" },
        ToolSchemaSpec { name: "window_control", required_fields: &["op"], optional_fields: &[], mutating: true, requires_permission: "computer_control", verification_kind: "window_placement" },
        ToolSchemaSpec { name: "click_element", required_fields: &["id"], optional_fields: &[], mutating: true, requires_permission: "computer_control", verification_kind: "uia_or_visual_delta" },
        ToolSchemaSpec { name: "click_dom", required_fields: &["id"], optional_fields: &[], mutating: true, requires_permission: "computer_control", verification_kind: "dom_delta" },
        ToolSchemaSpec { name: "type_dom", required_fields: &["id", "text"], optional_fields: &["replace", "submit"], mutating: true, requires_permission: "computer_control", verification_kind: "dom_value_readback" },
        ToolSchemaSpec { name: "select_dom", required_fields: &["id", "option"], optional_fields: &[], mutating: true, requires_permission: "computer_control", verification_kind: "dom_selected_value" },
        ToolSchemaSpec { name: "hover_dom", required_fields: &["id"], optional_fields: &[], mutating: false, requires_permission: "computer_control", verification_kind: "dom_delta" },
        ToolSchemaSpec { name: "set_dom_slider", required_fields: &["id", "percent"], optional_fields: &[], mutating: true, requires_permission: "computer_control", verification_kind: "dom_value_readback" },
        ToolSchemaSpec { name: "drag_dom", required_fields: &["from_id", "to_id"], optional_fields: &[], mutating: true, requires_permission: "computer_control", verification_kind: "dom_delta" },
        ToolSchemaSpec { name: "click", required_fields: &["x", "y"], optional_fields: &[], mutating: true, requires_permission: "computer_control", verification_kind: "visual_delta" },
        ToolSchemaSpec { name: "double_click", required_fields: &["x", "y"], optional_fields: &[], mutating: true, requires_permission: "computer_control", verification_kind: "visual_delta" },
        ToolSchemaSpec { name: "right_click", required_fields: &["x", "y"], optional_fields: &[], mutating: true, requires_permission: "computer_control", verification_kind: "visual_delta" },
        ToolSchemaSpec { name: "move", required_fields: &["x", "y"], optional_fields: &[], mutating: false, requires_permission: "computer_control", verification_kind: "cursor_position" },
        ToolSchemaSpec { name: "drag", required_fields: &["x1", "y1", "x2", "y2"], optional_fields: &[], mutating: true, requires_permission: "computer_control", verification_kind: "canvas_or_visual_delta" },
        ToolSchemaSpec { name: "type", required_fields: &["text"], optional_fields: &["replace", "submit"], mutating: true, requires_permission: "computer_control", verification_kind: "editor_or_visual_delta" },
        ToolSchemaSpec { name: "press", required_fields: &["keys"], optional_fields: &[], mutating: true, requires_permission: "computer_control", verification_kind: "state_delta" },
        ToolSchemaSpec { name: "scroll", required_fields: &["direction"], optional_fields: &["x", "y", "amount"], mutating: true, requires_permission: "computer_control", verification_kind: "viewport_delta" },
        ToolSchemaSpec { name: "wait", required_fields: &["ms"], optional_fields: &[], mutating: false, requires_permission: "none", verification_kind: "elapsed_time" },
        ToolSchemaSpec { name: "annotate", required_fields: &["x", "y", "shape", "label"], optional_fields: &[], mutating: false, requires_permission: "screen_capture", verification_kind: "overlay_render_ack" },
        ToolSchemaSpec { name: "save_approved_file", required_fields: &["filename", "content"], optional_fields: &[], mutating: true, requires_permission: "file_access", verification_kind: "reopen_sha256" },
        ToolSchemaSpec { name: "open_approved_file", required_fields: &["query"], optional_fields: &[], mutating: false, requires_permission: "file_access", verification_kind: "path_verified" },
        ToolSchemaSpec { name: "read_approved_document", required_fields: &["path"], optional_fields: &[], mutating: false, requires_permission: "file_access", verification_kind: "verbatim_extraction" },
        ToolSchemaSpec { name: "open_system_setting", required_fields: &["setting"], optional_fields: &[], mutating: true, requires_permission: "computer_control", verification_kind: "foreground_settings_window" },
        ToolSchemaSpec { name: "set_system_theme", required_fields: &["dark"], optional_fields: &[], mutating: true, requires_permission: "system_changes", verification_kind: "registry_readback" },
    ]
}

/// Normalize harmless model tool-name aliases & validate required fields + numeric ranges before dispatch.
pub fn validate_and_repair_tool_json(raw: &mut Value) -> ToolValidationResult {
    let Some(obj) = raw.as_object_mut() else {
        return ToolValidationResult {
            valid: false,
            canonical_action: String::new(),
            repaired_fields: Vec::new(),
            rejection_reason: Some("Proposal must be a JSON object".into()),
        };
    };

    let mut repaired = Vec::new();
    let raw_action = obj
        .get("action")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();

    // Common harmless model alias normalization (never invents missing targets!)
    let canonical = match raw_action.as_str() {
        "open_app" | "start_app" | "run_app" => {
            repaired.push(format!("action:{raw_action}->launch_app"));
            "launch_app"
        }
        "navigate" | "open_website" | "goto_url" => {
            repaired.push(format!("action:{raw_action}->open_url"));
            "open_url"
        }
        "click_uia" | "invoke_element" => {
            repaired.push(format!("action:{raw_action}->click_element"));
            "click_element"
        }
        "press_key" | "hotkey" | "shortcut" => {
            repaired.push(format!("action:{raw_action}->press"));
            "press"
        }
        "type_text" | "enter_text" => {
            repaired.push(format!("action:{raw_action}->type"));
            "type"
        }
        "switch_window" | "activate_window" => {
            repaired.push(format!("action:{raw_action}->focus_window"));
            "focus_window"
        }
        other => other,
    }
    .to_string();

    if canonical.is_empty() {
        return ToolValidationResult {
            valid: false,
            canonical_action: String::new(),
            repaired_fields: repaired,
            rejection_reason: Some("Missing 'action' field".into()),
        };
    }

    let Some(spec) = tool_registry().iter().find(|s| s.name == canonical) else {
        return ToolValidationResult {
            valid: false,
            canonical_action: canonical.clone(),
            repaired_fields: repaired,
            rejection_reason: Some(format!("Unknown or unsupported tool '{canonical}'")),
        };
    };

    if canonical != raw_action {
        obj.insert("action".to_string(), Value::String(canonical.clone()));
    }

    // Coerce stringified numeric IDs/coords safely (`"12"` -> `12`)
    for num_field in ["id", "from_id", "to_id", "x", "y", "x1", "y1", "x2", "y2", "percent", "ms", "amount"] {
        if let Some(val) = obj.get(num_field).and_then(|v| v.as_str()) {
            if let Ok(parsed) = val.trim().parse::<i64>() {
                obj.insert(num_field.to_string(), Value::Number(parsed.into()));
                repaired.push(format!("coerced:{num_field}->int"));
            }
        }
    }

    // Verify required fields exist and are non-empty
    for &req in spec.required_fields {
        match obj.get(req) {
            None | Some(Value::Null) => {
                return ToolValidationResult {
                    valid: false,
                    canonical_action: canonical,
                    repaired_fields: repaired,
                    rejection_reason: Some(format!("Missing required parameter '{req}' for tool '{spec_name}'", spec_name = spec.name)),
                };
            }
            Some(Value::String(s)) if s.trim().is_empty() && spec.name != "type" && spec.name != "type_dom" => {
                return ToolValidationResult {
                    valid: false,
                    canonical_action: canonical,
                    repaired_fields: repaired,
                    rejection_reason: Some(format!("Parameter '{req}' cannot be empty for tool '{}'", spec.name)),
                };
            }
            _ => {}
        }
    }

    // Bounds validation for normalized screen coordinates (0..=1000) and slider percent (0..=100)
    for coord in ["x", "y", "x1", "y1", "x2", "y2"] {
        if let Some(n) = obj.get(coord).and_then(|v| v.as_i64()) {
            if !(0..=1000).contains(&n) {
                return ToolValidationResult {
                    valid: false,
                    canonical_action: canonical,
                    repaired_fields: repaired,
                    rejection_reason: Some(format!("Coordinate '{coord}'={n} outside normalized bounds 0..=1000")),
                };
            }
        }
    }
    if let Some(pct) = obj.get("percent").and_then(|v| v.as_i64()) {
        if !(0..=100).contains(&pct) {
            return ToolValidationResult {
                valid: false,
                canonical_action: canonical,
                repaired_fields: repaired,
                rejection_reason: Some(format!("Slider percent={pct} outside 0..=100")),
            };
        }
    }

    ToolValidationResult {
        valid: true,
        canonical_action: canonical,
        repaired_fields: repaired,
        rejection_reason: None,
    }
}
