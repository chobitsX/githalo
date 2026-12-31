//! Read-only decoding for Git's byte-oriented patch format. Paths and metadata
//! use Git's encoding. Hunk payloads (including function names) come from blobs.
use crate::{
    diff_encoding::{self, EncodingInfo},
    project_files::TextEncoding,
};
use std::borrow::Cow;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum DiffEncoding {
    #[default]
    Auto,
    Utf8,
    Gbk,
    Gb18030,
}

impl DiffEncoding {
    pub(crate) fn choice(self) -> Option<TextEncoding> {
        match self {
            Self::Auto => None,
            Self::Utf8 => Some(TextEncoding::Utf8),
            Self::Gbk => Some(TextEncoding::Gbk),
            Self::Gb18030 => Some(TextEncoding::Gb18030),
        }
    }

    /// Borrow valid UTF-8. This view never authorizes applying the displayed text.
    pub fn decode(self, patch: &[u8]) -> Cow<'_, str> {
        self.preview(patch, false, false).0
    }

    /// Callers that already have a borrowed patch (import, Shelf, gutter)
    /// share the streaming decoder without allocating a second raw snapshot.
    pub(crate) fn preview(
        self,
        raw: &[u8],
        truncated: bool,
        full: bool,
    ) -> (Cow<'_, str>, EncodingInfo) {
        if matches!(self, Self::Auto | Self::Utf8) && !raw.contains(&0) {
            let utf8 = match std::str::from_utf8(raw) {
                Ok(s) => Some(s),
                Err(e) if truncated && e.error_len().is_none() => {
                    std::str::from_utf8(&raw[..e.valid_up_to()]).ok()
                }
                Err(_) => None,
            };
            if let Some(s) = utf8 {
                if !truncated {
                    return (Cow::Borrowed(s), EncodingInfo::default());
                }
                let mut text = s.to_owned();
                text.extend(crate::diff_apply::truncation_notice(full));
                return (Cow::Owned(text), EncodingInfo::default());
            }
        }
        let (text, info) = diff_encoding::decode(raw, truncated, full, self.choice(), &|| true)
            .expect("unconditional preview");
        (Cow::Owned(text), info)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_git_metadata_and_mixed_encodings_in_either_direction() {
        let meta = "diff --git a/中文 b/中文\n--- a/中文\n+++ b/中文\n";
        let legacy = "@@ -1,2 +1,2 @@ 函数名\n 上下文\n--- 中文注释\n";
        let utf8 = "+++ 修改后的中文注释\n\\ No newline at end of file\n";
        let (gbk, _, errors) = encoding_rs::GBK.encode(legacy);
        assert!(!errors);
        let second = "diff --git a/b b/b\n@@ -1 +1 @@\n-正常\n";
        let data = [
            meta.as_bytes(),
            &gbk,
            utf8.as_bytes(),
            second.as_bytes(),
            b"+\xd6\xd0\xce\xc4\n",
        ]
        .concat();
        assert_eq!(
            DiffEncoding::Auto.decode(&data),
            format!("{meta}{legacy}{utf8}{second}+中文\n")
        );
        assert_eq!(
            DiffEncoding::Gbk.decode(&data[..meta.len() + gbk.len()]),
            format!("{meta}{legacy}")
        );
    }

    #[test]
    fn valid_utf8_is_borrowed_and_ambiguous_bytes_allow_display_override() {
        // C2 A1 is "¡" in UTF-8 and "隆" in GBK.
        let raw = "@@ -0,0 +1 @@\n+¡\n".as_bytes();
        assert!(matches!(DiffEncoding::Auto.decode(raw), Cow::Borrowed(_)));
        assert_eq!(DiffEncoding::Utf8.decode(raw), "@@ -0,0 +1 @@\n+¡\n");
        for encoding in [DiffEncoding::Gbk, DiffEncoding::Gb18030] {
            assert_eq!(encoding.decode(raw), "@@ -0,0 +1 @@\n+隆\n");
        }
    }

    #[test]
    fn supports_four_byte_gb18030_and_keeps_binary_and_invalid_text_bounded() {
        let text = "@@ -0,0 +1 @@\n+扩展字符𠀀\n";
        let (bytes, _, errors) = encoding_rs::GB18030.encode(text);
        assert!(!errors);
        assert_eq!(DiffEncoding::Auto.decode(&bytes), text);
        assert_eq!(DiffEncoding::Gb18030.decode(&bytes), text);
        let (escaped, info) = DiffEncoding::Utf8.preview(&bytes, false, false);
        assert!(info.invalid && escaped.contains("\\x"));
        let binary = b"@@ -0,0 +1 @@\n+\0\xd6\xd0\n";
        let (display, info) = DiffEncoding::Auto.preview(binary, false, false);
        assert!(info.invalid && display.contains("\\x00"));
        assert_eq!(
            DiffEncoding::Auto.decode(b"@@ -0,0 +1 @@\n+\xff\n"),
            "@@ -0,0 +1 @@\n+\\xFF\n"
        );
    }
}

#[cfg(test)]
mod mixed_tests {
    use super::*;

    #[test]
    fn mixed_lines_on_one_side_do_not_reinterpret_each_other() {
        let raw = [
            b"@@ -0,0 +1,2 @@\n+".as_slice(),
            &encoding_rs::GBK.encode("中文注释").0,
            "\n+修改后的中文注释\n".as_bytes(),
        ]
        .concat();
        let (text, info) = DiffEncoding::Auto.preview(&raw, false, false);
        assert!(text.contains("+中文注释\n+修改后的中文注释"));
        assert!(info.mixed && !info.invalid);
        assert!(DiffEncoding::Utf8.preview(&raw, false, false).1.invalid);
    }

    #[test]
    fn combined_diff_remains_readable_without_block_authority() {
        let source = "diff --cc demo.cpp\n@@@ -1,1 -1,1 +1,1 @@@ 函数\n++中文注释\n";
        let data = encoding_rs::GBK.encode(source).0;
        assert_eq!(DiffEncoding::Auto.decode(&data), source);
        assert!(!crate::diff_apply::is_diff_applicable(&data));
    }
}
