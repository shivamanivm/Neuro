//! Authorized Content, Multi-Page PDF/DOCX/Table Document Reading, Reopen-Verified Editing,
//! and Deterministic Relative Date / Timezone Resolution (Acceptance Criteria A3 & A4).
//!
//! Design guarantees:
//! - Strict scope enforcement via `files::validate_in_scope` (never reads/writes outside approved roots).
//! - Complete multi-page PDF parsing (uncompressed + `/FlateDecode` streams, `Tj`/`TJ`/hex text ops,
//!   `/Encrypt` detection, scanned-page detection with optional Windows `Windows.Media.Ocr` fallback).
//! - Structured DOCX (`zip` + `word/document.xml`), CSV/TSV, JSON, Markdown, and plain text extraction.
//! - Verbatim preservation of dates, amounts, units, filenames, and source locations (`page N`, `row N`, `line N`).
//! - Explicit separation between **Verbatim Extraction** and **Inference**; missing/unreadable/uncertain OCR
//!   sections are flagged honestly in `warnings` and never fabricated.
//! - Reopen-and-verify document editing: every edit reopens the written file from disk and verifies
//!   both the intended mutation AND preservation of all unrelated lines/rows/fields.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Datelike, Duration, FixedOffset, Local, NaiveDate, TimeZone, Weekday};
use flate2::read::ZlibDecoder;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::files;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DocumentFormat {
    Pdf,
    Docx,
    Xlsx,
    Pptx,
    Csv,
    Tsv,
    Json,
    Markdown,
    PlainText,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExtractionMethod {
    NativeText,
    StructuredTable,
    WindowsOcr,
    Unavailable,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourceGroundedSection {
    /// Human-readable source location (`"page 1"`, `"row 4"`, `"lines 1-50"`, `"paragraph 3"`).
    pub location: String,
    pub verbatim_text: String,
    pub method: ExtractionMethod,
    /// `1.0` for exact native text/table extraction; `< 1.0` for OCR; `0.0` if unreadable.
    pub confidence: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GroundedFact {
    /// `"date"`, `"amount"`, `"unit_measurement"`, or `"filename"`.
    pub kind: String,
    pub verbatim_value: String,
    pub source_location: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DocumentExtraction {
    pub path: String,
    pub filename: String,
    pub format: DocumentFormat,
    pub total_units: usize,
    pub extracted_units: usize,
    pub missing_or_uncertain_units: Vec<String>,
    pub sections: Vec<SourceGroundedSection>,
    pub verbatim_facts: Vec<GroundedFact>,
    pub warnings: Vec<String>,
    pub sha256: String,
}

impl DocumentExtraction {
    /// Render a strictly grounded report clearly separating **Extracted Facts** from any AI inference.
    pub fn render_grounded_summary(&self) -> String {
        let mut out = format!(
            "[EXTRACTION — VERBATIM SOURCE DATA]\nFile: {} ({:?}, {}/{} units extracted, SHA-256: {}…)\n",
            self.filename,
            self.format,
            self.extracted_units,
            self.total_units,
            &self.sha256[..self.sha256.len().min(12)]
        );
        if !self.warnings.is_empty() {
            out.push_str("Warnings / Uncertainties:\n");
            for w in &self.warnings {
                out.push_str(&format!("  - {w}\n"));
            }
        }
        if !self.verbatim_facts.is_empty() {
            out.push_str("Verbatim Dates / Amounts / Units:\n");
            for f in self.verbatim_facts.iter().take(40) {
                out.push_str(&format!(
                    "  - [{}] {} ({})\n",
                    f.kind, f.verbatim_value, f.source_location
                ));
            }
        }
        for sec in &self.sections {
            out.push_str(&format!(
                "\n--- {} ({:?}, conf {:.2}) ---\n{}\n",
                sec.location, sec.method, sec.confidence, sec.verbatim_text
            ));
        }
        out
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum DocumentEditOp {
    /// Replace an exact substring once (fails cleanly if 0 or >1 ambiguous occurrences).
    ReplaceExactOnce { find: String, replace: String },
    /// Append a line at the end while preserving all existing lines verbatim.
    AppendLine { line: String },
    /// Update a single CSV cell by 1-based data row and column header name, preserving all other cells.
    UpdateCsvCell {
        row_1based: usize,
        column_name: String,
        new_value: String,
    },
    /// Update a top-level or dot-separated JSON object key while preserving all unrelated keys.
    UpdateJsonPath {
        key_path: String,
        new_value: serde_json::Value,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DocumentEditReceipt {
    pub path: String,
    pub verified_on_reopen: bool,
    pub before_sha256: String,
    pub after_sha256: String,
    pub changed_location: String,
    pub preserved_unrelated_units: usize,
    pub summary: String,
}

/// Deterministic relative date window anchored to an explicit local timestamp & UTC offset (A4).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ResolvedDateWindow {
    pub phrase: String,
    pub start_date: NaiveDate,
    pub end_date: NaiveDate,
    pub start_rfc3339: String,
    pub end_rfc3339: String,
    pub timezone_offset: String,
    pub explanation: String,
}

fn sha256_bytes(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    format!("{:x}", h.finalize())
}

pub fn detect_format(path: &Path) -> DocumentFormat {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("pdf") => DocumentFormat::Pdf,
        Some("docx") => DocumentFormat::Docx,
        Some("xlsx") => DocumentFormat::Xlsx,
        Some("pptx") => DocumentFormat::Pptx,
        Some("csv") => DocumentFormat::Csv,
        Some("tsv") => DocumentFormat::Tsv,
        Some("json") => DocumentFormat::Json,
        Some("md" | "markdown") => DocumentFormat::Markdown,
        _ => DocumentFormat::PlainText,
    }
}

/// Read an entire authorized document inside `approved_roots`, preserving verbatim values and
/// source locations, and flagging any missing pages, encryption, or uncertain OCR.
pub fn read_authorized_document(
    path: &Path,
    approved_roots: &[PathBuf],
    allow_ocr_fallback: bool,
) -> Result<DocumentExtraction, String> {
    let canonical = files::validate_scoped_path(path, approved_roots).map_err(|e| e.to_string())?;
    if !canonical.is_file() {
        return Err(format!("Path is not a readable file: {}", canonical.display()));
    }
    let bytes = fs::read(&canonical).map_err(|e| format!("Failed to read file: {e}"))?;
    let sha = sha256_bytes(&bytes);
    let filename = canonical
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("document")
        .to_string();
    let format = detect_format(&canonical);

    let mut extraction = match format {
        DocumentFormat::Pdf => extract_pdf(&canonical, &bytes, &filename, &sha, allow_ocr_fallback),
        DocumentFormat::Docx => extract_docx(&canonical, &bytes, &filename, &sha)?,
        DocumentFormat::Xlsx => extract_xlsx(&canonical, &bytes, &filename, &sha)?,
        DocumentFormat::Pptx => extract_pptx(&canonical, &bytes, &filename, &sha)?,
        DocumentFormat::Csv => extract_delimited(&canonical, &bytes, b',', format, &filename, &sha)?,
        DocumentFormat::Tsv => extract_delimited(&canonical, &bytes, b'\t', format, &filename, &sha)?,
        DocumentFormat::Json => extract_json(&canonical, &bytes, &filename, &sha)?,
        DocumentFormat::Markdown | DocumentFormat::PlainText => {
            extract_plain_text(&canonical, &bytes, format, &filename, &sha)?
        }
    };

    // Extract verbatim grounded dates, amounts, units, and filenames from every section
    let mut facts = Vec::new();
    for sec in &extraction.sections {
        if !sec.verbatim_text.trim().is_empty() {
            extract_verbatim_facts(&sec.verbatim_text, &sec.location, &mut facts);
        }
    }
    extraction.verbatim_facts = facts;
    Ok(extraction)
}

fn extract_plain_text(
    path: &Path,
    bytes: &[u8],
    format: DocumentFormat,
    filename: &str,
    sha: &str,
) -> Result<DocumentExtraction, String> {
    let mut warnings = Vec::new();
    let text = match std::str::from_utf8(bytes) {
        Ok(s) => s.to_string(),
        Err(_) => {
            warnings.push("File contained non-UTF-8 bytes; decoded lossily (check encoding).".to_string());
            String::from_utf8_lossy(bytes).into_owned()
        }
    };
    let lines: Vec<&str> = text.lines().collect();
    let mut sections = Vec::new();
    let chunk_size = 50usize;
    if lines.is_empty() {
        sections.push(SourceGroundedSection {
            location: "lines 0-0".to_string(),
            verbatim_text: String::new(),
            method: ExtractionMethod::NativeText,
            confidence: 1.0,
        });
    } else {
        for (idx, chunk) in lines.chunks(chunk_size).enumerate() {
            let start = idx * chunk_size + 1;
            let end = start + chunk.len() - 1;
            sections.push(SourceGroundedSection {
                location: format!("lines {start}-{end}"),
                verbatim_text: chunk.join("\n"),
                method: ExtractionMethod::NativeText,
                confidence: 1.0,
            });
        }
    }
    Ok(DocumentExtraction {
        path: path.to_string_lossy().into_owned(),
        filename: filename.to_string(),
        format,
        total_units: sections.len(),
        extracted_units: sections.len(),
        missing_or_uncertain_units: Vec::new(),
        sections,
        verbatim_facts: Vec::new(),
        warnings,
        sha256: sha.to_string(),
    })
}

fn extract_json(
    path: &Path,
    bytes: &[u8],
    filename: &str,
    sha: &str,
) -> Result<DocumentExtraction, String> {
    let text = std::str::from_utf8(bytes).map_err(|e| format!("Invalid UTF-8 in JSON: {e}"))?;
    let parsed: serde_json::Value =
        serde_json::from_str(text).map_err(|e| format!("Malformed JSON: {e}"))?;
    let mut sections = Vec::new();
    if let Some(obj) = parsed.as_object() {
        for (k, v) in obj {
            sections.push(SourceGroundedSection {
                location: format!("json.{k}"),
                verbatim_text: format!("{k}: {}", serde_json::to_string(v).unwrap_or_default()),
                method: ExtractionMethod::StructuredTable,
                confidence: 1.0,
            });
        }
    } else {
        sections.push(SourceGroundedSection {
            location: "json.root".to_string(),
            verbatim_text: serde_json::to_string_pretty(&parsed).unwrap_or_else(|_| text.to_string()),
            method: ExtractionMethod::StructuredTable,
            confidence: 1.0,
        });
    }
    Ok(DocumentExtraction {
        path: path.to_string_lossy().into_owned(),
        filename: filename.to_string(),
        format: DocumentFormat::Json,
        total_units: sections.len(),
        extracted_units: sections.len(),
        missing_or_uncertain_units: Vec::new(),
        sections,
        verbatim_facts: Vec::new(),
        warnings: Vec::new(),
        sha256: sha.to_string(),
    })
}

fn extract_delimited(
    path: &Path,
    bytes: &[u8],
    delimiter: u8,
    format: DocumentFormat,
    filename: &str,
    sha: &str,
) -> Result<DocumentExtraction, String> {
    let mut rdr = csv::ReaderBuilder::new()
        .delimiter(delimiter)
        .flexible(true)
        .from_reader(bytes);
    let headers: Vec<String> = rdr
        .headers()
        .map_err(|e| format!("Failed to read table headers: {e}"))?
        .iter()
        .map(|s| s.to_string())
        .collect();

    let mut sections = Vec::new();
    sections.push(SourceGroundedSection {
        location: "header".to_string(),
        verbatim_text: headers.join(" | "),
        method: ExtractionMethod::StructuredTable,
        confidence: 1.0,
    });
    let mut warnings = Vec::new();
    for (idx, rec) in rdr.records().enumerate() {
        match rec {
            Ok(row) => {
                let row_num = idx + 1;
                let paired: Vec<String> = row
                    .iter()
                    .enumerate()
                    .map(|(c, val)| {
                        let col = headers.get(c).map(|s| s.as_str()).unwrap_or("col");
                        format!("{col}={val}")
                    })
                    .collect();
                sections.push(SourceGroundedSection {
                    location: format!("row {row_num}"),
                    verbatim_text: paired.join(" | "),
                    method: ExtractionMethod::StructuredTable,
                    confidence: 1.0,
                });
            }
            Err(e) => warnings.push(format!("Row {} failed to parse: {e}", idx + 1)),
        }
    }
    Ok(DocumentExtraction {
        path: path.to_string_lossy().into_owned(),
        filename: filename.to_string(),
        format,
        total_units: sections.len(),
        extracted_units: sections.len(),
        missing_or_uncertain_units: Vec::new(),
        sections,
        verbatim_facts: Vec::new(),
        warnings,
        sha256: sha.to_string(),
    })
}

fn extract_docx(
    path: &Path,
    bytes: &[u8],
    filename: &str,
    sha: &str,
) -> Result<DocumentExtraction, String> {
    let cursor = std::io::Cursor::new(bytes);
    let mut archive = zip::ZipArchive::new(cursor)
        .map_err(|e| format!("Invalid DOCX zip container: {e}"))?;
    let mut xml = String::new();
    {
        let mut doc = archive
            .by_name("word/document.xml")
            .map_err(|e| format!("Missing word/document.xml inside DOCX: {e}"))?;
        doc.read_to_string(&mut xml)
            .map_err(|e| format!("Failed reading DOCX XML: {e}"))?;
    }

    let mut sections = Vec::new();
    let mut para_idx = 0usize;
    for chunk in xml.split("<w:p").skip(1) {
        let end = chunk.find("</w:p>").unwrap_or(chunk.len());
        let p_body = &chunk[..end];
        let mut runs = Vec::new();
        let mut cursor_pos = 0usize;
        while let Some(rel) = p_body[cursor_pos..].find("<w:t") {
            let tag_start = cursor_pos + rel;
            if let Some(gt) = p_body[tag_start..].find('>') {
                let text_start = tag_start + gt + 1;
                if let Some(close) = p_body[text_start..].find("</w:t>") {
                    let raw = &p_body[text_start..text_start + close];
                    runs.push(unescape_xml(raw));
                    cursor_pos = text_start + close + 6;
                    continue;
                }
            }
            break;
        }
        let line = runs.concat();
        if !line.trim().is_empty() {
            para_idx += 1;
            sections.push(SourceGroundedSection {
                location: format!("paragraph {para_idx}"),
                verbatim_text: line,
                method: ExtractionMethod::NativeText,
                confidence: 1.0,
            });
        }
    }

    let mut warnings = Vec::new();
    if sections.is_empty() {
        warnings.push("DOCX contained no extractable text paragraphs (may contain only embedded images).".to_string());
    }

    Ok(DocumentExtraction {
        path: path.to_string_lossy().into_owned(),
        filename: filename.to_string(),
        format: DocumentFormat::Docx,
        total_units: sections.len().max(1),
        extracted_units: sections.len(),
        missing_or_uncertain_units: if sections.is_empty() {
            vec!["document body".to_string()]
        } else {
            Vec::new()
        },
        sections,
        verbatim_facts: Vec::new(),
        warnings,
        sha256: sha.to_string(),
    })
}

// Excel stores sparse cells by A1 reference. Dropping gaps would associate
// a number with the wrong heading in a downstream summary.
fn xlsx_column(attrs: &str) -> Result<Option<usize>, String> {
    let Some(reference) = attrs.split_whitespace().find_map(|a| a.strip_prefix("r=")) else {
        return Ok(None);
    };
    let reference = reference.trim_end_matches('/').trim_matches(['\'', '"']);
    let letters = reference.trim_end_matches(|c: char| c.is_ascii_digit());
    if letters.len() == reference.len() || letters.is_empty() || letters.len() > 3 {
        return Err("Invalid XLSX cell reference".into());
    }
    let mut column = 0usize;
    for c in letters.bytes() {
        if !c.is_ascii_alphabetic() {
            return Err("Invalid XLSX column".into());
        }
        column = column * 26 + usize::from(c.to_ascii_uppercase() - b'A') + 1;
    }
    if column > 16_384 {
        return Err("XLSX column exceeds XFD".into());
    }
    Ok(Some(column - 1))
}

fn extract_xlsx(
    path: &Path,
    bytes: &[u8],
    filename: &str,
    sha: &str,
) -> Result<DocumentExtraction, String> {
    let cursor = std::io::Cursor::new(bytes);
    let mut archive = zip::ZipArchive::new(cursor)
        .map_err(|e| format!("Invalid XLSX zip container: {e}"))?;

    // Load shared strings table if present (`xl/sharedStrings.xml`)
    let mut shared_strings: Vec<String> = Vec::new();
    if let Ok(mut sst_file) = archive.by_name("xl/sharedStrings.xml") {
        let mut sst_xml = String::new();
        if sst_file.read_to_string(&mut sst_xml).is_ok() {
            for si in sst_xml.split("<si").skip(1) {
                let end = si.find("</si>").unwrap_or(si.len());
                let body = &si[..end];
                shared_strings.push(extract_xml_tag_texts(body, "<t", "</t>").concat());
            }
        }
    }

    let mut sheet_names: Vec<String> = (0..archive.len())
        .filter_map(|i| {
            let nm = archive.by_index(i).ok()?.name().to_string();
            (nm.starts_with("xl/worksheets/sheet") && nm.ends_with(".xml")).then_some(nm)
        })
        .collect();
    sheet_names.sort_by_key(|name| {
        name.trim_start_matches("xl/worksheets/sheet")
            .trim_end_matches(".xml").parse::<usize>().unwrap_or(usize::MAX)
    });

    let mut sections = Vec::new();
    let mut missing = Vec::new();
    let mut remaining_cells = 2_000_000usize;
    for sheet_entry in &sheet_names {
        let mut xml = String::new();
        let mut f = archive.by_name(sheet_entry).map_err(|e| e.to_string())?;
        f.read_to_string(&mut xml).map_err(|e| format!("Cannot read {sheet_entry}: {e}"))?;
        let mut rows_out = Vec::new();
        for row_chunk in xml.split("<row").skip(1) {
            let row_end = row_chunk.find("</row>").unwrap_or(row_chunk.len());
            let row_body = &row_chunk[..row_end];
            let mut vals = Vec::new();
            for cell_chunk in row_body.split("<c ").skip(1) {
                let cell_end = cell_chunk.find("</c>").unwrap_or(cell_chunk.len());
                let header_end = cell_chunk.find('>').unwrap_or(cell_end);
                let attrs = &cell_chunk[..header_end.min(cell_end)];
                let cell_body = &cell_chunk[..cell_end];
                let column = xlsx_column(attrs)?.unwrap_or(vals.len());
                if column < vals.len() {
                    return Err("Duplicate or out-of-order XLSX cell reference".into());
                }
                remaining_cells = remaining_cells.checked_sub(column + 1 - vals.len())
                    .ok_or("XLSX exceeds the expanded cell budget")?;
                vals.resize(column, String::new());
                let value = if attrs.contains("t=\"inlineStr\"") || attrs.contains("t='inlineStr'") {
                    extract_xml_tag_texts(cell_body, "<t", "</t>").concat()
                } else {
                    let raw = extract_xml_tag_texts(cell_body, "<v", "</v>")
                        .into_iter().next().unwrap_or_default();
                    if attrs.contains("t=\"s\"") || attrs.contains("t='s'") {
                        raw.trim().parse::<usize>().ok().and_then(|idx| shared_strings.get(idx))
                            .ok_or("Invalid XLSX shared string reference")?.clone()
                    } else {
                        raw.trim().to_string()
                    }
                };
                vals.push(value);
            }
            if vals.iter().any(|value| !value.is_empty()) {
                rows_out.push(vals.join(" | "));
            }
        }
        if rows_out.is_empty() {
            missing.push(sheet_entry.clone());
        } else {
            sections.push(SourceGroundedSection {
                location: sheet_entry.clone(),
                verbatim_text: rows_out.join("\n"),
                method: ExtractionMethod::StructuredTable,
                confidence: 1.0,
            });
        }
    }

    let mut warnings = Vec::new();
    if sections.is_empty() {
        warnings.push("XLSX workbook contained no extractable worksheet cell values.".to_string());
    }
    let total = sheet_names.len().max(sections.len()).max(1);
    Ok(DocumentExtraction {
        path: path.to_string_lossy().into_owned(),
        filename: filename.to_string(),
        format: DocumentFormat::Xlsx,
        total_units: total,
        extracted_units: sections.len(),
        missing_or_uncertain_units: if sheet_names.is_empty() {
            vec!["worksheets".to_string()]
        } else {
            missing
        },
        sections,
        verbatim_facts: Vec::new(),
        warnings,
        sha256: sha.to_string(),
    })
}

fn extract_pptx(
    path: &Path,
    bytes: &[u8],
    filename: &str,
    sha: &str,
) -> Result<DocumentExtraction, String> {
    let cursor = std::io::Cursor::new(bytes);
    let mut archive = zip::ZipArchive::new(cursor)
        .map_err(|e| format!("Invalid PPTX zip container: {e}"))?;

    let mut slide_names: Vec<(usize, String)> = (0..archive.len())
        .filter_map(|i| {
            let nm = archive.by_index(i).ok()?.name().to_string();
            let rest = nm.strip_prefix("ppt/slides/slide")?.strip_suffix(".xml")?;
            let num = rest.parse::<usize>().ok()?;
            Some((num, nm))
        })
        .collect();
    slide_names.sort_by_key(|(num, _)| *num);

    let mut sections = Vec::new();
    for (num, entry) in &slide_names {
        let mut xml = String::new();
        if let Ok(mut f) = archive.by_name(entry) {
            if f.read_to_string(&mut xml).is_err() {
                continue;
            }
        }
        let texts = extract_xml_tag_texts(&xml, "<a:t", "</a:t>");
        let joined = texts
            .into_iter()
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
            .collect::<Vec<_>>()
            .join("\n");
        if !joined.is_empty() {
            sections.push(SourceGroundedSection {
                location: format!("slide {num}"),
                verbatim_text: joined,
                method: ExtractionMethod::NativeText,
                confidence: 1.0,
            });
        }
    }

    let mut warnings = Vec::new();
    if sections.is_empty() {
        warnings.push("PPTX presentation contained no extractable slide text.".to_string());
    }
    let total = slide_names.len().max(sections.len()).max(1);
    Ok(DocumentExtraction {
        path: path.to_string_lossy().into_owned(),
        filename: filename.to_string(),
        format: DocumentFormat::Pptx,
        total_units: total,
        extracted_units: sections.len(),
        missing_or_uncertain_units: if sections.is_empty() {
            vec!["slides".to_string()]
        } else {
            Vec::new()
        },
        sections,
        verbatim_facts: Vec::new(),
        warnings,
        sha256: sha.to_string(),
    })
}

fn extract_xml_tag_texts(xml: &str, open_prefix: &str, close_tag: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while let Some(rel) = xml[pos..].find(open_prefix) {
        let start = pos + rel;
        let next_ch = xml[start + open_prefix.len()..].chars().next();
        if !matches!(next_ch, Some('>') | Some(' ') | Some('\t') | Some('\n') | Some('\r') | Some('/')) {
            pos = start + open_prefix.len();
            continue;
        }
        let Some(gt) = xml[start..].find('>') else { break };
        if xml[start..start + gt].ends_with('/') {
            pos = start + gt + 1;
            continue;
        }
        let content_start = start + gt + 1;
        let Some(close_rel) = xml[content_start..].find(close_tag) else { break };
        out.push(unescape_xml(&xml[content_start..content_start + close_rel]));
        pos = content_start + close_rel + close_tag.len();
    }
    out
}

fn unescape_xml(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
}

/// Complete multi-page PDF extractor supporting uncompressed and `/FlateDecode` content streams,
/// encryption detection, page counting, and Windows native OCR fallback for scanned pages.
fn extract_pdf(
    path: &Path,
    bytes: &[u8],
    filename: &str,
    sha: &str,
    allow_ocr_fallback: bool,
) -> DocumentExtraction {
    let mut warnings = Vec::new();
    let mut missing = Vec::new();
    let mut sections = Vec::new();

    if !bytes.starts_with(b"%PDF-") {
        warnings.push("File does not start with %PDF- header; cannot extract reliably.".to_string());
        return DocumentExtraction {
            path: path.to_string_lossy().into_owned(),
            filename: filename.to_string(),
            format: DocumentFormat::Pdf,
            total_units: 0,
            extracted_units: 0,
            missing_or_uncertain_units: vec!["invalid PDF header".to_string()],
            sections,
            verbatim_facts: Vec::new(),
            warnings,
            sha256: sha.to_string(),
        };
    }

    // Detect encryption dictionary honestly
    if find_subslice(bytes, b"/Encrypt").is_some() {
        warnings.push("PDF is encrypted (/Encrypt dictionary present); cannot extract text without authorized decryption.".to_string());
        return DocumentExtraction {
            path: path.to_string_lossy().into_owned(),
            filename: filename.to_string(),
            format: DocumentFormat::Pdf,
            total_units: 1,
            extracted_units: 0,
            missing_or_uncertain_units: vec!["encrypted PDF".to_string()],
            sections,
            verbatim_facts: Vec::new(),
            warnings,
            sha256: sha.to_string(),
        };
    }

    // Count declared page objects (`/Type /Page` excluding `/Type /Pages`)
    let declared_pages = count_pdf_pages(bytes).max(1);

    // Extract text from every stream object (both raw and FlateDecode)
    let streams = extract_all_pdf_streams(bytes);
    let mut page_texts: Vec<String> = Vec::new();
    let mut has_image_xobject = false;
    for (dict_slice, stream_bytes) in streams {
        if find_subslice(dict_slice, b"/Subtype /Image").is_some()
            || find_subslice(dict_slice, b"/Subtype/Image").is_some()
        {
            has_image_xobject = true;
            continue;
        }
        let decoded = if find_subslice(dict_slice, b"/FlateDecode").is_some() {
            let mut dec = ZlibDecoder::new(stream_bytes);
            let mut out = Vec::new();
            if dec.read_to_end(&mut out).is_ok() {
                out
            } else {
                // Some PDFs omit the 2-byte zlib header; try raw deflate fallback
                let mut raw = flate2::read::DeflateDecoder::new(stream_bytes);
                let mut out2 = Vec::new();
                if raw.read_to_end(&mut out2).is_ok() {
                    out2
                } else {
                    continue;
                }
            }
        } else {
            stream_bytes.to_vec()
        };
        let extracted = parse_pdf_content_stream_text(&decoded);
        if !extracted.trim().is_empty() {
            page_texts.push(extracted);
        }
    }

    for (idx, txt) in page_texts.iter().enumerate() {
        sections.push(SourceGroundedSection {
            location: format!("page {}", idx + 1),
            verbatim_text: txt.clone(),
            method: ExtractionMethod::NativeText,
            confidence: 1.0,
        });
    }

    // Flag missing/scanned pages and optionally attempt Windows native OCR
    if sections.len() < declared_pages {
        for p in (sections.len() + 1)..=declared_pages {
            let mut ocr_done = false;
            if allow_ocr_fallback {
                if let Some((ocr_txt, conf)) = try_windows_pdf_page_ocr(path, p - 1) {
                    if !ocr_txt.trim().is_empty() {
                        sections.push(SourceGroundedSection {
                            location: format!("page {p} (OCR)"),
                            verbatim_text: ocr_txt,
                            method: ExtractionMethod::WindowsOcr,
                            confidence: conf,
                        });
                        if conf < 0.85 {
                            missing.push(format!("page {p} (uncertain OCR confidence {conf:.2})"));
                            warnings.push(format!(
                                "Page {p} was extracted via OCR with uncertain confidence ({conf:.2}); verify critical numbers."
                            ));
                        }
                        ocr_done = true;
                    }
                }
            }
            if !ocr_done {
                let loc = format!("page {p}");
                missing.push(loc.clone());
                sections.push(SourceGroundedSection {
                    location: loc,
                    verbatim_text: String::new(),
                    method: ExtractionMethod::Unavailable,
                    confidence: 0.0,
                });
                let reason = if has_image_xobject {
                    "appears to be a scanned/image page and OCR did not produce verified text"
                } else {
                    "contained no extractable text stream (may use unsupported font encoding or scanned image)"
                };
                warnings.push(format!("Page {p} {reason}."));
            }
        }
    }

    let extracted_units = sections
        .iter()
        .filter(|s| s.method != ExtractionMethod::Unavailable && !s.verbatim_text.trim().is_empty())
        .count();

    DocumentExtraction {
        path: path.to_string_lossy().into_owned(),
        filename: filename.to_string(),
        format: DocumentFormat::Pdf,
        total_units: declared_pages.max(sections.len()),
        extracted_units,
        missing_or_uncertain_units: missing,
        sections,
        verbatim_facts: Vec::new(),
        warnings,
        sha256: sha.to_string(),
    }
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn count_pdf_pages(bytes: &[u8]) -> usize {
    let mut count = 0usize;
    let mut i = 0usize;
    while i + 10 < bytes.len() {
        if bytes[i..].starts_with(b"/Type") {
            let mut j = i + 5;
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if bytes[j..].starts_with(b"/Page") {
                let after = j + 5;
                let next_is_s = bytes.get(after).copied() == Some(b's');
                let next_is_alpha = bytes
                    .get(after)
                    .map(|b| b.is_ascii_alphabetic())
                    .unwrap_or(false);
                if !next_is_s && !next_is_alpha {
                    count += 1;
                }
            }
            i = j;
        } else {
            i += 1;
        }
    }
    count
}

fn extract_all_pdf_streams(bytes: &[u8]) -> Vec<(&[u8], &[u8])> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while let Some(rel) = find_subslice(&bytes[pos..], b"stream") {
        let s_idx = pos + rel;
        // Verify "stream" isn't part of "endstream"
        if s_idx >= 3 && &bytes[s_idx - 3..s_idx] == b"end" {
            pos = s_idx + 6;
            continue;
        }
        // Dictionary precedes "stream" (look back up to 512 bytes for ">>")
        let dict_start = s_idx.saturating_sub(512);
        let dict_slice = &bytes[dict_start..s_idx];
        let mut data_start = s_idx + 6;
        if bytes.get(data_start) == Some(&b'\r') && bytes.get(data_start + 1) == Some(&b'\n') {
            data_start += 2;
        } else if bytes.get(data_start) == Some(&b'\n') || bytes.get(data_start) == Some(&b'\r') {
            data_start += 1;
        } else {
            pos = s_idx + 6;
            continue;
        }
        if let Some(end_rel) = find_subslice(&bytes[data_start..], b"endstream") {
            let mut data_end = data_start + end_rel;
            while data_end > data_start
                && matches!(bytes[data_end - 1], b'\n' | b'\r')
            {
                data_end -= 1;
            }
            out.push((dict_slice, &bytes[data_start..data_end]));
            pos = data_start + end_rel + 9;
        } else {
            break;
        }
    }
    out
}

/// Extract text strings from PDF content stream operators (`(...) Tj`, `[...] TJ`, `<hex> Tj`, `T*`).
fn parse_pdf_content_stream_text(stream: &[u8]) -> String {
    let mut out = String::new();
    let mut in_bt = false;
    let mut i = 0usize;
    let n = stream.len();

    while i < n {
        // Track BT .. ET text blocks
        if !in_bt {
            if stream[i..].starts_with(b"BT")
                && (i == 0 || stream[i - 1].is_ascii_whitespace())
                && stream.get(i + 2).map(|b| b.is_ascii_whitespace()).unwrap_or(true)
            {
                in_bt = true;
                i += 2;
                continue;
            }
            i += 1;
            continue;
        }

        if stream[i..].starts_with(b"ET")
            && (i == 0 || stream[i - 1].is_ascii_whitespace())
            && stream.get(i + 2).map(|b| b.is_ascii_whitespace()).unwrap_or(true)
        {
            in_bt = false;
            if !out.ends_with('\n') && !out.is_empty() {
                out.push('\n');
            }
            i += 2;
            continue;
        }

        if stream[i] == b'(' {
            let (decoded, next_i) = read_pdf_literal_string(stream, i);
            i = next_i;
            // Only emit if followed soon by Tj / ' / " or inside TJ array
            out.push_str(&decoded);
            continue;
        }

        if stream[i] == b'[' {
            // TJ array: collect strings and add spaces for large negative kerning offsets
            i += 1;
            while i < n && stream[i] != b']' {
                if stream[i] == b'(' {
                    let (decoded, next_i) = read_pdf_literal_string(stream, i);
                    out.push_str(&decoded);
                    i = next_i;
                } else if stream[i] == b'<' && stream.get(i + 1) != Some(&b'<') {
                    let (decoded, next_i) = read_pdf_hex_string(stream, i);
                    out.push_str(&decoded);
                    i = next_i;
                } else if stream[i] == b'-' || stream[i].is_ascii_digit() {
                    let start = i;
                    i += 1;
                    while i < n && (stream[i].is_ascii_digit() || stream[i] == b'.') {
                        i += 1;
                    }
                    if let Ok(num) = std::str::from_utf8(&stream[start..i])
                        .unwrap_or("")
                        .parse::<f32>()
                    {
                        if num <= -140.0 && !out.ends_with(' ') && !out.ends_with('\n') {
                            out.push(' ');
                        }
                    }
                } else {
                    i += 1;
                }
            }
            if i < n {
                i += 1;
            }
            continue;
        }

        if stream[i] == b'<' && stream.get(i + 1) != Some(&b'<') {
            let (decoded, next_i) = read_pdf_hex_string(stream, i);
            out.push_str(&decoded);
            i = next_i;
            continue;
        }

        if (stream[i..].starts_with(b"T*") || stream[i..].starts_with(b"Td") || stream[i..].starts_with(b"TD"))
            && !out.is_empty()
            && !out.ends_with('\n')
        {
            out.push('\n');
            i += 2;
            continue;
        }

        i += 1;
    }

    // Normalize redundant blank lines while preserving verbatim tokens
    out.lines()
        .map(|l| l.trim_end())
        .filter(|l| !l.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn read_pdf_literal_string(stream: &[u8], start: usize) -> (String, usize) {
    let mut out = Vec::new();
    let mut i = start + 1;
    let mut depth = 1usize;
    while i < stream.len() && depth > 0 {
        let b = stream[i];
        if b == b'\\' && i + 1 < stream.len() {
            i += 1;
            match stream[i] {
                b'n' => out.push(b'\n'),
                b'r' => out.push(b'\r'),
                b't' => out.push(b'\t'),
                b'b' => out.push(0x08),
                b'f' => out.push(0x0C),
                b'(' => out.push(b'('),
                b')' => out.push(b')'),
                b'\\' => out.push(b'\\'),
                b'\n' | b'\r' => {}
                d if (b'0'..=b'7').contains(&d) => {
                    let mut val = (d - b'0') as u32;
                    for _ in 0..2 {
                        if let Some(&nd) = stream.get(i + 1) {
                            if (b'0'..=b'7').contains(&nd) {
                                val = val * 8 + (nd - b'0') as u32;
                                i += 1;
                            } else {
                                break;
                            }
                        }
                    }
                    out.push((val & 0xFF) as u8);
                }
                other => out.push(other),
            }
            i += 1;
            continue;
        }
        if b == b'(' {
            depth += 1;
            out.push(b);
        } else if b == b')' {
            depth -= 1;
            if depth > 0 {
                out.push(b);
            }
        } else {
            out.push(b);
        }
        i += 1;
    }
    (String::from_utf8_lossy(&out).into_owned(), i)
}

fn read_pdf_hex_string(stream: &[u8], start: usize) -> (String, usize) {
    let mut hex = Vec::new();
    let mut i = start + 1;
    while i < stream.len() && stream[i] != b'>' {
        if !stream[i].is_ascii_whitespace() {
            hex.push(stream[i]);
        }
        i += 1;
    }
    if i < stream.len() {
        i += 1;
    }
    if hex.len() % 2 == 1 {
        hex.push(b'0');
    }
    let mut bytes = Vec::with_capacity(hex.len() / 2);
    for pair in hex.chunks(2) {
        if let Ok(s) = std::str::from_utf8(pair) {
            if let Ok(v) = u8::from_str_radix(s, 16) {
                bytes.push(v);
            }
        }
    }
    // Handle UTF-16BE BOM (FE FF)
    if bytes.starts_with(&[0xFE, 0xFF]) && bytes.len() >= 4 {
        let u16s: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect();
        return (String::from_utf16_lossy(&u16s), i);
    }
    (String::from_utf8_lossy(&bytes).into_owned(), i)
}

/// Optional Windows WinRT `Windows.Data.Pdf` + `Windows.Media.Ocr` fallback for scanned PDF pages.
/// Strictly passes path via env var (zero command injection) and never fabricates text on failure.
#[cfg(target_os = "windows")]
fn try_windows_pdf_page_ocr(path: &Path, page_index_0based: usize) -> Option<(String, f32)> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let script = r#"
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Runtime.WindowsRuntime
[void][Windows.Storage.StorageFile, Windows.Storage, ContentType=WindowsRuntime]
[void][Windows.Data.Pdf.PdfDocument, Windows.Data.Pdf, ContentType=WindowsRuntime]
[void][Windows.Graphics.Imaging.BitmapDecoder, Windows.Graphics.Imaging, ContentType=WindowsRuntime]
[void][Windows.Media.Ocr.OcrEngine, Windows.Media.Ocr, ContentType=WindowsRuntime]
$asTaskGeneric = ([System.WindowsRuntimeSystemExtensions].GetMethods() | Where-Object { $_.Name -eq 'AsTask' -and $_.GetParameters().Count -eq 1 -and $_.GetParameters()[0].ParameterType.Name -eq 'IAsyncOperation`1' })[0]
function Await($WinRtTask, $ResultType) {
  $asTask = $asTaskGeneric.MakeGenericMethod($ResultType)
  $netTask = $asTask.Invoke($null, @($WinRtTask))
  $netTask.Wait(-1) | Out-Null
  $netTask.Result
}
$file = Await ([Windows.Storage.StorageFile]::GetFileFromPathAsync($env:NN_PDF_PATH)) ([Windows.Storage.StorageFile])
$pdf = Await ([Windows.Data.Pdf.PdfDocument]::LoadFromFileAsync($file)) ([Windows.Data.Pdf.PdfDocument])
$idx = [uint32]$env:NN_PDF_PAGE
if ($idx -ge $pdf.PageCount) { exit 0 }
$page = $pdf.GetPage($idx)
$stream = New-Object Windows.Storage.Streams.InMemoryRandomAccessStream
$renderTask = [System.WindowsRuntimeSystemExtensions]::AsTask($page.RenderToStreamAsync($stream))
$renderTask.Wait(-1) | Out-Null
$decoder = Await ([Windows.Graphics.Imaging.BitmapDecoder]::CreateAsync($stream)) ([Windows.Graphics.Imaging.BitmapDecoder])
$bitmap = Await ($decoder.GetSoftwareBitmapAsync()) ([Windows.Graphics.Imaging.SoftwareBitmap])
$engine = [Windows.Media.Ocr.OcrEngine]::TryCreateFromUserProfileLanguages()
if ($null -eq $engine) { exit 0 }
$res = Await ($engine.RecognizeAsync($bitmap)) ([Windows.Media.Ocr.OcrResult])
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
Write-Output $res.Text
"#;

    let out = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", script])
        .env("NN_PDF_PATH", path.to_string_lossy().as_ref())
        .env("NN_PDF_PAGE", page_index_0based.to_string())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if text.is_empty() {
        None
    } else {
        // V6 W05: Windows.Media.Ocr does not expose calibrated token probabilities.
        // Mark raw uncalibrated OCR with conservative 0.0 (uncalibrated) rather than a fabricated 0.80,
        // and require dual-source agreement via `verify_exact_value_reading()` for exact codes/amounts!
        Some((text, 0.0))
    }
}

#[cfg(not(target_os = "windows"))]
fn try_windows_pdf_page_ocr(_path: &Path, _page_index_0based: usize) -> Option<(String, f32)> {
    None
}

/// V6 W05 (`READ-01`): Structured calibration & abstention verdict for exact screen/document values
/// (alphanumeric codes, decimal currency amounts, units, dates, proper names).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "verdict", rename_all = "snake_case")]
pub enum ExactReadVerdict {
    /// Two independent readers (e.g. native accessibility + OCR, or OCR + VLM crop) agreed verbatim.
    VerifiedExact { value: String, sources: Vec<String> },
    /// Only one visual reader observed the value; NEVER labeled "verified" for short codes/amounts.
    UnverifiedSingleSource {
        candidate: String,
        source: String,
        needs_second_reading: bool,
    },
    /// Independent readers disagreed on characters, decimals, currency, or units -> abstain & ask!
    ConflictNeedsClarification {
        reading_a: String,
        source_a: String,
        reading_b: String,
        source_b: String,
    },
    /// Insufficient readable evidence -> abstain cleanly without guessing or inventing values.
    AbstainedAmbiguous { reason: String },
}

/// Compare two independent readings verbatim (preserving digits, decimals, currency symbols, units,
/// and exact code characters with ZERO silent autocorrection).
pub fn verify_exact_value_reading(
    reading_a: Option<&str>,
    source_a: &str,
    reading_b: Option<&str>,
    source_b: &str,
) -> ExactReadVerdict {
    let norm = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    match (
        reading_a.map(str::trim).filter(|s| !s.is_empty()),
        reading_b.map(str::trim).filter(|s| !s.is_empty()),
    ) {
        (Some(a), Some(b)) => {
            let na = norm(a);
            let nb = norm(b);
            if na == nb {
                ExactReadVerdict::VerifiedExact {
                    value: na,
                    sources: vec![source_a.to_string(), source_b.to_string()],
                }
            } else {
                ExactReadVerdict::ConflictNeedsClarification {
                    reading_a: na,
                    source_a: source_a.to_string(),
                    reading_b: nb,
                    source_b: source_b.to_string(),
                }
            }
        }
        (Some(a), None) => {
            let na = norm(a);
            // Short alphanumeric codes / exact currency/numeric strings need dual agreement
            let looks_exact_token = na.len() <= 32
                && na.chars().any(|c| c.is_ascii_digit());
            ExactReadVerdict::UnverifiedSingleSource {
                candidate: na,
                source: source_a.to_string(),
                needs_second_reading: looks_exact_token,
            }
        }
        (None, Some(b)) => {
            let nb = norm(b);
            let looks_exact_token = nb.len() <= 32
                && nb.chars().any(|c| c.is_ascii_digit());
            ExactReadVerdict::UnverifiedSingleSource {
                candidate: nb,
                source: source_b.to_string(),
                needs_second_reading: looks_exact_token,
            }
        }
        (None, None) => ExactReadVerdict::AbstainedAmbiguous {
            reason: "Neither reader extracted readable text from the target region.".to_string(),
        },
    }
}

/// V6 W05: Read a native-resolution PNG/JPEG image crop via `Windows.Media.Ocr` for independent
/// cross-verification against VLM readings (`READ-01`).
#[cfg(target_os = "windows")]
pub fn ocr_image_file_windows(image_path: &Path) -> Option<String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x08000000;
    let script = r#"
Add-Type -AssemblyName System.Runtime.WindowsRuntime
$null = [Windows.Storage.StorageFile, Windows.Storage, ContentType = WindowsRuntime]
$null = [Windows.Graphics.Imaging.BitmapDecoder, Windows.Graphics.Imaging, ContentType = WindowsRuntime]
$null = [Windows.Media.Ocr.OcrEngine, Windows.Media.Ocr, ContentType = WindowsRuntime]
$asTaskGeneric = ([System.WindowsRuntimeSystemExtensions].GetMethods() | Where-Object {
  $_.Name -eq 'AsTask' -and $_.GetParameters().Count -eq 1 -and $_.GetParameters()[0].ParameterType.Name -eq 'IAsyncOperation`1'
})[0]
Function Await($WinRtTask, $ResultType) {
  $asTask = $asTaskGeneric.MakeGenericMethod($ResultType)
  $netTask = $asTask.Invoke($null, @($WinRtTask))
  $netTask.Wait(-1) | Out-Null
  $netTask.Result
}
$file = Await ([Windows.Storage.StorageFile]::GetFileFromPathAsync($env:NN_IMG_PATH)) ([Windows.Storage.StorageFile])
$stream = Await ($file.OpenAsync([Windows.Storage.FileAccessMode]::Read)) ([Windows.Storage.Streams.IRandomAccessStream])
$decoder = Await ([Windows.Graphics.Imaging.BitmapDecoder]::CreateAsync($stream)) ([Windows.Graphics.Imaging.BitmapDecoder])
$bitmap = Await ($decoder.GetSoftwareBitmapAsync()) ([Windows.Graphics.Imaging.SoftwareBitmap])
$engine = [Windows.Media.Ocr.OcrEngine]::TryCreateFromUserProfileLanguages()
if ($null -eq $engine) { exit 0 }
$res = Await ($engine.RecognizeAsync($bitmap)) ([Windows.Media.Ocr.OcrResult])
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
Write-Output $res.Text
"#;
    let out = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", script])
        .env("NN_IMG_PATH", image_path.to_string_lossy().as_ref())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if text.is_empty() { None } else { Some(text) }
}

#[cfg(not(target_os = "windows"))]
pub fn ocr_image_file_windows(_image_path: &Path) -> Option<String> {
    None
}

/// Extract exact dates (ISO / US / EU), currency amounts, unit measurements, and filenames verbatim.
fn extract_verbatim_facts(text: &str, location: &str, out: &mut Vec<GroundedFact>) {
    for token in text.split_whitespace() {
        let clean = token.trim_matches(|c: char| matches!(c, ',' | ';' | '(' | ')' | '[' | ']' | '"'));
        if clean.is_empty() {
            continue;
        }
        // ISO date YYYY-MM-DD
        if clean.len() == 10
            && clean.as_bytes()[4] == b'-'
            && clean.as_bytes()[7] == b'-'
            && clean[0..4].chars().all(|c| c.is_ascii_digit())
            && clean[5..7].chars().all(|c| c.is_ascii_digit())
            && clean[8..10].chars().all(|c| c.is_ascii_digit())
        {
            out.push(GroundedFact {
                kind: "date".to_string(),
                verbatim_value: clean.to_string(),
                source_location: location.to_string(),
            });
            continue;
        }
        // Currency amount ($1,234.50, ₹500, €99.00, £40)
        if let Some(first) = clean.chars().next() {
            if matches!(first, '$' | '€' | '£' | '₹')
                && clean[first.len_utf8()..].chars().any(|c| c.is_ascii_digit())
            {
                out.push(GroundedFact {
                    kind: "amount".to_string(),
                    verbatim_value: clean.trim_end_matches('.').to_string(),
                    source_location: location.to_string(),
                });
                continue;
            }
        }
        // Unit measurement (e.g. 42km, 15.5GB, 250ms, 12%, 100kg)
        let digit_prefix = clean
            .chars()
            .take_while(|c| c.is_ascii_digit() || *c == '.' || *c == ',')
            .count();
        if digit_prefix > 0 && digit_prefix < clean.len() {
            let suffix = clean[digit_prefix..].trim_end_matches('.');
            let suffix_low = suffix.to_ascii_lowercase();
            if matches!(
                suffix_low.as_str(),
                "%" | "ms" | "s" | "min" | "hr" | "h" | "kb" | "mb" | "gb" | "tb" | "kg" | "g"
                    | "mg" | "ml" | "l" | "km" | "m" | "cm" | "mm" | "usd" | "eur" | "inr" | "gbp"
            ) {
                out.push(GroundedFact {
                    kind: "unit_measurement".to_string(),
                    verbatim_value: clean.trim_end_matches('.').to_string(),
                    source_location: location.to_string(),
                });
                continue;
            }
        }
        // Filename with common document extension
        if let Some(dot) = clean.rfind('.') {
            let ext = clean[dot + 1..].to_ascii_lowercase();
            if dot > 0
                && matches!(
                    ext.as_str(),
                    "pdf" | "docx" | "xlsx" | "csv" | "tsv" | "txt" | "md" | "json" | "png" | "jpg"
                )
            {
                out.push(GroundedFact {
                    kind: "filename".to_string(),
                    verbatim_value: clean.to_string(),
                    source_location: location.to_string(),
                });
            }
        }
    }
}

/// Perform a safe edit on an authorized document, write atomically, then REOPEN from disk and
/// verify BOTH that the intended change persisted verbatim AND that all unrelated data remained intact (A3).
pub fn edit_authorized_document_verified(
    path: &Path,
    approved_roots: &[PathBuf],
    op: DocumentEditOp,
) -> Result<DocumentEditReceipt, String> {
    let canonical = files::validate_scoped_path(path, approved_roots).map_err(|e| e.to_string())?;
    if !canonical.is_file() {
        return Err(format!("Cannot edit non-existent file: {}", canonical.display()));
    }
    let before_bytes = fs::read(&canonical).map_err(|e| format!("Read failed: {e}"))?;
    let before_sha = sha256_bytes(&before_bytes);
    let before_text =
        String::from_utf8(before_bytes).map_err(|_| "Refusing to text-edit non-UTF-8 binary file".to_string())?;

    let (after_text, changed_location, preserved_unrelated_units, verify_fn): (
        String,
        String,
        usize,
        Box<dyn Fn(&str) -> Result<(), String>>,
    ) = match op {
        DocumentEditOp::ReplaceExactOnce { find, replace } => {
            if find.is_empty() {
                return Err("ReplaceExactOnce requires a non-empty target string.".to_string());
            }
            let count = before_text.matches(&find).count();
            if count == 0 {
                return Err(format!("Target text '{find}' not found in {}", canonical.display()));
            }
            if count > 1 {
                return Err(format!(
                    "Ambiguous edit: target text '{find}' appears {count} times; specify a more unique range."
                ));
            }
            let updated = before_text.replacen(&find, &replace, 1);
            let unchanged_lines = before_text
                .lines()
                .zip(updated.lines())
                .filter(|(a, b)| a == b)
                .count();
            let expected = updated.clone();
            (
                updated,
                format!("exact replace ('{find}' -> '{replace}')"),
                unchanged_lines,
                Box::new(move |reopened: &str| {
                    if reopened == expected {
                        Ok(())
                    } else {
                        Err("Reopened file content did not match verified replacement.".to_string())
                    }
                }),
            )
        }
        DocumentEditOp::AppendLine { line } => {
            let mut updated = before_text.clone();
            if !updated.is_empty() && !updated.ends_with('\n') {
                updated.push('\n');
            }
            updated.push_str(&line);
            updated.push('\n');
            let orig_lines = before_text.lines().count();
            let expected_prefix = before_text.clone();
            let expected_line = line.clone();
            (
                updated,
                format!("appended line {}", orig_lines + 1),
                orig_lines,
                Box::new(move |reopened: &str| {
                    if !reopened.starts_with(&expected_prefix) {
                        return Err("Original file prefix was altered during append.".to_string());
                    }
                    if !reopened.lines().last().map(|l| l == expected_line).unwrap_or(false) {
                        return Err("Appended line missing on reopen.".to_string());
                    }
                    Ok(())
                }),
            )
        }
        DocumentEditOp::UpdateCsvCell {
            row_1based,
            column_name,
            new_value,
        } => {
            if row_1based == 0 {
                return Err("CSV row_1based must be >= 1.".to_string());
            }
            let mut rdr = csv::ReaderBuilder::new()
                .flexible(true)
                .from_reader(before_text.as_bytes());
            let headers: Vec<String> = rdr
                .headers()
                .map_err(|e| format!("CSV header error: {e}"))?
                .iter()
                .map(|s| s.to_string())
                .collect();
            let col_idx = headers
                .iter()
                .position(|h| h == &column_name)
                .ok_or_else(|| format!("CSV column '{column_name}' not found."))?;
            let mut rows: Vec<Vec<String>> = Vec::new();
            for rec in rdr.records() {
                let r = rec.map_err(|e| format!("CSV row error: {e}"))?;
                rows.push(r.iter().map(|s| s.to_string()).collect());
            }
            if row_1based > rows.len() {
                return Err(format!(
                    "CSV row {row_1based} out of range (table has {} data rows).",
                    rows.len()
                ));
            }
            let orig_rows = rows.clone();
            while rows[row_1based - 1].len() <= col_idx {
                rows[row_1based - 1].push(String::new());
            }
            rows[row_1based - 1][col_idx] = new_value.clone();

            let mut wtr = csv::Writer::from_writer(Vec::new());
            wtr.write_record(&headers).map_err(|e| e.to_string())?;
            for r in &rows {
                wtr.write_record(r).map_err(|e| e.to_string())?;
            }
            let out_bytes = wtr.into_inner().map_err(|e| e.to_string())?;
            let updated = String::from_utf8(out_bytes).map_err(|e| e.to_string())?;
            let preserved = orig_rows.len().saturating_sub(1);
            let exp_val = new_value.clone();
            let exp_headers = headers.clone();
            (
                updated,
                format!("CSV row {row_1based}, column '{column_name}'"),
                preserved,
                Box::new(move |reopened: &str| {
                    let mut rr = csv::ReaderBuilder::new()
                        .flexible(true)
                        .from_reader(reopened.as_bytes());
                    let rh: Vec<String> = rr
                        .headers()
                        .map_err(|e| e.to_string())?
                        .iter()
                        .map(|s| s.to_string())
                        .collect();
                    if rh != exp_headers {
                        return Err("CSV headers changed unexpectedly on reopen.".to_string());
                    }
                    let mut rrows = Vec::new();
                    for r in rr.records() {
                        rrows.push(
                            r.map_err(|e| e.to_string())?
                                .iter()
                                .map(|s| s.to_string())
                                .collect::<Vec<_>>(),
                        );
                    }
                    if rrows.len() != orig_rows.len() {
                        return Err("CSV row count changed unexpectedly on reopen.".to_string());
                    }
                    for (idx, (before_r, after_r)) in orig_rows.iter().zip(rrows.iter()).enumerate()
                    {
                        if idx == row_1based - 1 {
                            if after_r.get(col_idx).map(|s| s.as_str()) != Some(exp_val.as_str()) {
                                return Err("Updated CSV cell did not match expected value on reopen.".to_string());
                            }
                            for (c, v) in before_r.iter().enumerate() {
                                if c != col_idx && after_r.get(c) != Some(v) {
                                    return Err(format!(
                                        "Unrelated CSV cell (row {}, col {c}) changed on reopen.",
                                        idx + 1
                                    ));
                                }
                            }
                        } else if before_r != after_r {
                            return Err(format!("Unrelated CSV row {} changed on reopen.", idx + 1));
                        }
                    }
                    Ok(())
                }),
            )
        }
        DocumentEditOp::UpdateJsonPath {
            key_path,
            new_value,
        } => {
            let mut val: serde_json::Value =
                serde_json::from_str(&before_text).map_err(|e| format!("Invalid JSON: {e}"))?;
            let parts: Vec<&str> = key_path.split('.').filter(|p| !p.is_empty()).collect();
            if parts.is_empty() {
                return Err("JSON key_path cannot be empty.".to_string());
            }
            let unrelated_keys = val
                .as_object()
                .map(|m| m.keys().filter(|k| k.as_str() != parts[0]).count())
                .unwrap_or(0);
            let mut cur = &mut val;
            for (i, part) in parts.iter().enumerate() {
                if i + 1 == parts.len() {
                    let obj = cur
                        .as_object_mut()
                        .ok_or_else(|| format!("Parent of '{part}' is not a JSON object."))?;
                    obj.insert((*part).to_string(), new_value.clone());
                } else {
                    let obj = cur
                        .as_object_mut()
                        .ok_or_else(|| format!("Segment '{part}' is not a JSON object."))?;
                    cur = obj
                        .get_mut(*part)
                        .ok_or_else(|| format!("JSON path segment '{part}' not found."))?;
                }
            }
            let updated = serde_json::to_string_pretty(&val).map_err(|e| e.to_string())?;
            let expected_val = val.clone();
            (
                updated,
                format!("JSON path '{key_path}'"),
                unrelated_keys,
                Box::new(move |reopened: &str| {
                    let reparsed: serde_json::Value =
                        serde_json::from_str(reopened).map_err(|e| e.to_string())?;
                    if reparsed == expected_val {
                        Ok(())
                    } else {
                        Err("Reopened JSON did not match expected structure.".to_string())
                    }
                }),
            )
        }
    };

    // Write via temp file in same directory so partial crashes cannot corrupt original
    let parent = canonical
        .parent()
        .ok_or_else(|| "File has no parent directory".to_string())?;
    let tmp_name = format!(
        ".nn_edit_{}_{}.tmp",
        canonical.file_name().and_then(|n| n.to_str()).unwrap_or("doc"),
        uuid::Uuid::new_v4()
    );
    let tmp_path = parent.join(tmp_name);
    fs::write(&tmp_path, after_text.as_bytes()).map_err(|e| format!("Temp write failed: {e}"))?;
    if let Err(e) = replace_file_atomic(&tmp_path, &canonical) {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!("Atomic replace failed: {e}"));
    }

    // Reopen fresh from disk and verify BOTH target change and preserved unrelated data!
    let reopened_bytes = fs::read(&canonical).map_err(|e| format!("Reopen failed: {e}"))?;
    let after_sha = sha256_bytes(&reopened_bytes);
    let reopened_text = String::from_utf8(reopened_bytes)
        .map_err(|_| "Reopened file is no longer valid UTF-8".to_string())?;
    verify_fn(&reopened_text)?;

    Ok(DocumentEditReceipt {
        path: canonical.to_string_lossy().into_owned(),
        verified_on_reopen: true,
        before_sha256: before_sha,
        after_sha256: after_sha,
        changed_location: changed_location.clone(),
        preserved_unrelated_units,
        summary: format!(
            "Verified on reopen: updated {changed_location} in {} ({preserved_unrelated_units} unrelated unit(s) preserved verbatim).",
            canonical.file_name().and_then(|n| n.to_str()).unwrap_or("file")
        ),
    })
}

fn replace_file_atomic(tmp: &Path, dst: &Path) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::ffi::OsStrExt;
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn MoveFileExW(src: *const u16, dst: *const u16, flags: u32) -> i32;
        }
        const MOVEFILE_REPLACE_EXISTING: u32 = 0x1;
        const MOVEFILE_WRITE_THROUGH: u32 = 0x8;
        let s: Vec<u16> = tmp.as_os_str().encode_wide().chain(Some(0)).collect();
        let d: Vec<u16> = dst.as_os_str().encode_wide().chain(Some(0)).collect();
        let ok = unsafe {
            MoveFileExW(
                s.as_ptr(),
                d.as_ptr(),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        };
        if ok != 0 {
            Ok(())
        } else {
            Err(format!("MoveFileExW error: {}", std::io::Error::last_os_error()))
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        fs::rename(tmp, dst).map_err(|e| e.to_string())
    }
}

/// Resolve relative date phrases deterministically against `now` (preserving exact timezone offset — A4).
pub fn resolve_relative_date_window(
    phrase: &str,
    now_opt: Option<DateTime<FixedOffset>>,
) -> Option<ResolvedDateWindow> {
    let now: DateTime<FixedOffset> = now_opt.unwrap_or_else(|| {
        let local = Local::now();
        local.with_timezone(local.offset())
    });
    let offset = *now.offset();
    let tz_str = offset.to_string();
    let today = now.date_naive();
    let low = phrase.trim().to_lowercase();

    let (start_date, end_date, label): (NaiveDate, NaiveDate, String) = if low.contains("yesterday")
    {
        let d = today - Duration::days(1);
        (d, d, "yesterday".to_string())
    } else if low.contains("tomorrow") {
        let d = today + Duration::days(1);
        (d, d, "tomorrow".to_string())
    } else if low == "today" || low.contains("today") {
        (today, today, "today".to_string())
    } else if low.contains("last week") {
        // Previous ISO week (Monday..Sunday)
        let days_since_mon = today.weekday().num_days_from_monday() as i64;
        let this_mon = today - Duration::days(days_since_mon);
        let prev_mon = this_mon - Duration::days(7);
        let prev_sun = this_mon - Duration::days(1);
        (prev_mon, prev_sun, "last calendar week (Mon–Sun)".to_string())
    } else if low.contains("this week") {
        let days_since_mon = today.weekday().num_days_from_monday() as i64;
        let this_mon = today - Duration::days(days_since_mon);
        let this_sun = this_mon + Duration::days(6);
        (this_mon, this_sun, "this calendar week (Mon–Sun)".to_string())
    } else if low.contains("next week") {
        let days_since_mon = today.weekday().num_days_from_monday() as i64;
        let next_mon = today - Duration::days(days_since_mon) + Duration::days(7);
        let next_sun = next_mon + Duration::days(6);
        (next_mon, next_sun, "next calendar week (Mon–Sun)".to_string())
    } else if let Some(days) = extract_relative_days(&low, "last ")
        .or_else(|| extract_relative_days(&low, "past "))
    {
        (
            today - Duration::days(days),
            today,
            format!("past {days} day(s)"),
        )
    } else if let Some(days) = extract_relative_days(&low, "in ")
        .or_else(|| extract_relative_days(&low, "next "))
    {
        let target = today + Duration::days(days);
        (target, target, format!("in {days} day(s)"))
    } else if let Some((is_next, wd)) = parse_relative_weekday(&low) {
        let cur = today.weekday().num_days_from_monday() as i64;
        let tgt = wd.num_days_from_monday() as i64;
        let delta = if is_next {
            let d = (tgt - cur).rem_euclid(7);
            if d == 0 { 7 } else { d }
        } else {
            let d = (cur - tgt).rem_euclid(7);
            -if d == 0 { 7 } else { d }
        };
        let target = today + Duration::days(delta);
        (
            target,
            target,
            format!("{} {:?}", if is_next { "next" } else { "last" }, wd),
        )
    } else {
        return None;
    };

    let start_dt = offset
        .from_local_datetime(&start_date.and_hms_opt(0, 0, 0)?)
        .single()?;
    let end_dt = offset
        .from_local_datetime(&end_date.and_hms_opt(23, 59, 59)?)
        .single()?;

    Some(ResolvedDateWindow {
        phrase: phrase.trim().to_string(),
        start_date,
        end_date,
        start_rfc3339: start_dt.to_rfc3339(),
        end_rfc3339: end_dt.to_rfc3339(),
        timezone_offset: tz_str.clone(),
        explanation: format!(
            "Resolved '{}' ({label}) relative to {} ({tz_str}) -> {} to {}",
            phrase.trim(),
            now.to_rfc3339(),
            start_date,
            end_date
        ),
    })
}

fn extract_relative_days(low: &str, prefix: &str) -> Option<i64> {
    let idx = low.find(prefix)?;
    let rest = low[idx + prefix.len()..].trim_start();
    let num_str: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    if num_str.is_empty() {
        return None;
    }
    let after = rest[num_str.len()..].trim_start();
    if after.starts_with("day") {
        num_str.parse::<i64>().ok().filter(|&d| d > 0 && d <= 3650)
    } else {
        None
    }
}

fn parse_relative_weekday(low: &str) -> Option<(bool, Weekday)> {
    let is_next = if low.contains("next ") {
        true
    } else if low.contains("last ") {
        false
    } else {
        return None;
    };
    let map = [
        ("monday", Weekday::Mon),
        ("tuesday", Weekday::Tue),
        ("wednesday", Weekday::Wed),
        ("thursday", Weekday::Thu),
        ("friday", Weekday::Fri),
        ("saturday", Weekday::Sat),
        ("sunday", Weekday::Sun),
    ];
    for (name, wd) in map {
        if low.contains(name) {
            return Some((is_next, wd));
        }
    }
    None
}
