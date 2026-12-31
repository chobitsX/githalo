//! Read-only decoding for Git's byte-oriented patch format. Paths and metadata
//! use Git's encoding. Hunk payloads (including function names) come from blobs.
use crate::project_files::{TextEncoding, decode_text, detect_8bit_encoding};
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
    /// Never use the display string to construct or apply a patch.
    pub fn decode(self, patch: &[u8]) -> Cow<'_, str> {
        if self == Self::Utf8 || patch.contains(&0) {
            return String::from_utf8_lossy(patch);
        }
        if self == Self::Auto
            && let Ok(text) = std::str::from_utf8(patch)
        {
            return Cow::Borrowed(text);
        }

        let mut text = String::with_capacity(patch.len());
        let mut in_hunk = false;
        for line in patch.split_inclusive(|&b| b == b'\n') {
            let header = line.starts_with(b"@@ ") || line.starts_with(b"@@@");
            if header {
                in_hunk = true;
            } else if line.starts_with(b"diff ") {
                in_hunk = false;
            }
            // Keep Git paths, notices and other metadata intact, including
            // UTF-8 paths in an otherwise GBK patch. Inside hunks even "---"
            // and "+++" can be source lines.
            if header || (in_hunk && matches!(line.first(), Some(b' ' | b'-' | b'+'))) {
                text.push_str(&self.decode_line(line));
            } else {
                text.push_str(&String::from_utf8_lossy(line));
            }
        }
        Cow::Owned(text)
    }

    /// Only for a preview known to end before EOF. An incomplete final
    /// character must not change the encoding of the rest of a long line.
    pub(crate) fn complete_prefix(self, bytes: &[u8]) -> &[u8] {
        let line = bytes.rsplit(|&b| b == b'\n').next().unwrap_or_default();
        if matches!(self, Self::Auto | Self::Utf8) {
            match std::str::from_utf8(line) {
                Ok(_) => return bytes,
                Err(err) if err.error_len().is_none() => {
                    return &bytes[..bytes.len() - line.len() + err.valid_up_to()];
                }
                Err(_) if self == Self::Utf8 => return bytes,
                _ => {}
            }
        }

        // A GB18030 character can end in a digit or a byte which is also a
        // lead byte. Consult the decoder instead of guessing from the suffix.
        let mut decoder = encoding_rs::GB18030.new_decoder_without_bom_handling();
        let mut remaining = line;
        let mut scratch = [0; 4096];
        loop {
            let (status, read, _) =
                decoder.decode_to_utf8_without_replacement(remaining, &mut scratch, true);
            remaining = &remaining[read..];
            match status {
                encoding_rs::DecoderResult::OutputFull => continue,
                encoding_rs::DecoderResult::Malformed(n, 0) if remaining.is_empty() => {
                    return &bytes[..bytes.len() - usize::from(n)];
                }
                _ => return bytes,
            }
        }
    }

    pub(crate) fn decode_line(self, line: &[u8]) -> Cow<'_, str> {
        // A diff may span multiple files, or a change of encoding in one
        // file. Do not let a legacy deletion corrupt a UTF-8 addition.
        let encoding = match self {
            Self::Auto => detect_8bit_encoding(line),
            Self::Utf8 => TextEncoding::Utf8,
            Self::Gbk => TextEncoding::Gbk,
            Self::Gb18030 => TextEncoding::Gb18030,
        };
        decode_text(line, encoding)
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
        assert!(DiffEncoding::Utf8.decode(&bytes).contains('\u{fffd}'));
        let binary = b"@@ -0,0 +1 @@\n+\0\xd6\xd0\n";
        assert_eq!(
            DiffEncoding::Auto.decode(binary),
            String::from_utf8_lossy(binary)
        );
        assert_eq!(
            DiffEncoding::Auto.decode(b"@@ -0,0 +1 @@\n+\xff\n"),
            "@@ -0,0 +1 @@\n+�\n"
        );
    }
}
