//! Source data prepared by the file reader before a tab is published.
use crate::code_style;
use std::path::Path;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PreparedDocument {
    pub uses_crlf: bool,
    pub text: String,
    pub indent_spaces: usize,
    pub line_starts: Vec<usize>,
}

impl PreparedDocument {
    pub fn new(path: &Path, raw: &str) -> Self {
        let text = normalize_newlines(raw);
        Self {
            uses_crlf: raw.contains("\r\n"),
            indent_spaces: detect_indent_spaces_with_default(
                path,
                &text,
                usize::from(code_style::tab_size()),
            ),
            line_starts: compute_line_starts(&text),
            text,
        }
    }
}

pub fn normalize_newlines(s: &str) -> String {
    if s.contains('\r') {
        s.replace("\r\n", "\n").replace('\r', "\n")
    } else {
        s.to_owned()
    }
}

pub fn compute_line_starts(text: &str) -> Vec<usize> {
    let mut starts = vec![0usize];
    for (idx, b) in text.bytes().enumerate() {
        if b == b'\n' {
            starts.push(idx + 1);
        }
    }
    starts
}

pub fn detect_indent_spaces_with_default(path: &Path, text: &str, default_tab: usize) -> usize {
    let mut two_count = 0usize;
    let mut four_count = 0usize;
    for line in text.lines().take(80) {
        let trimmed = line.trim_start_matches(' ');
        let spaces = line.len() - trimmed.len();
        if spaces == 0 || trimmed.is_empty() {
            continue;
        }
        if spaces % 4 == 0 {
            four_count += 1;
        } else if spaces % 2 == 0 {
            two_count += 1;
        }
    }
    if two_count > 0 && two_count >= four_count {
        return 2;
    }
    if four_count > 0 {
        return 4;
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    match ext.as_str() {
        "html" | "htm" | "css" | "scss" | "less" | "js" | "jsx" | "ts" | "tsx" | "json"
        | "jsonc" | "yml" | "yaml" | "vue" | "svelte" | "xml" | "svg" | "md" => {
            if matches!(default_tab, 2 | 4 | 8) {
                default_tab
            } else {
                2
            }
        }
        _ => {
            if matches!(default_tab, 2 | 4 | 8) {
                default_tab
            } else {
                4
            }
        }
    }
}
