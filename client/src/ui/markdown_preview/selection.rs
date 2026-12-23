//! Off-thread document coordinates for preview selection. Soft wraps and
//! virtual table continuations never become part of copied text.
use super::*;
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct TextIndex {
    pub text: String,
    starts: Vec<Vec<usize>>,
    links: Vec<(Range<usize>, Arc<str>)>,
    padding: Vec<usize>,
    pub images: HashMap<usize, PathBuf>,
}

impl TextIndex {
    pub fn new(
        doc: &MarkdownDocument,
        root: Option<&std::path::Path>,
        path: &std::path::Path,
    ) -> Self {
        let mut index = Self::default();
        for (block, data) in doc.blocks.iter().enumerate() {
            let mut starts = Vec::new();
            if !index.text.is_empty()
                && !matches!(
                    data,
                    MarkdownBlock::ThematicBreak | MarkdownBlock::TruncatedNotice { .. }
                )
            {
                index.text.push('\n');
            }
            match data {
                MarkdownBlock::Heading { text, .. } | MarkdownBlock::Paragraph { text } => {
                    index.rich(&mut starts, text);
                }
                MarkdownBlock::ListItem {
                    text,
                    extra_paragraphs,
                    ..
                } => {
                    index.rich(&mut starts, text);
                    for p in extra_paragraphs {
                        index.text.push('\n');
                        index.rich(&mut starts, p);
                    }
                }
                MarkdownBlock::BlockQuote { paragraphs, .. } => {
                    for (i, p) in paragraphs.iter().enumerate() {
                        if i > 0 {
                            index.text.push('\n');
                        }
                        index.rich(&mut starts, p);
                    }
                }
                MarkdownBlock::Table {
                    headers,
                    rows,
                    alignments,
                    ..
                } => {
                    for (r, row) in std::iter::once(headers)
                        .filter(|h| !h.is_empty())
                        .chain(rows)
                        .enumerate()
                    {
                        if r > 0 {
                            index.text.push('\n');
                        }
                        for col in 0..alignments.len() {
                            if col > 0 {
                                index.text.push('\t');
                            }
                            if let Some(cell) = row.get(col) {
                                index.rich(&mut starts, cell);
                            } else {
                                starts.push(index.text.len());
                            }
                        }
                    }
                }
                MarkdownBlock::CodeBlock { lines, .. } => {
                    for (i, line) in lines.iter().enumerate() {
                        if i > 0 {
                            index.text.push('\n');
                        }
                        starts.push(index.text.len());
                        index.text.push_str(&line.text);
                    }
                }
                MarkdownBlock::Image {
                    url, alt, title, ..
                } => {
                    if let Some(root) = root
                        && let Some(local) = markdown::resolve_local_image_path(root, path, url)
                    {
                        index.images.insert(block, local);
                    }
                    starts.push(index.text.len());
                    index
                        .text
                        .push_str(if alt.is_empty() { title } else { alt });
                }
                MarkdownBlock::ThematicBreak | MarkdownBlock::TruncatedNotice { .. } => {}
            }
            index.starts.push(starts);
        }
        index
    }

    fn rich(&mut self, starts: &mut Vec<usize>, rich: &RichText) {
        let base = self.text.len();
        starts.push(base);
        self.text.push_str(&rich.text);
        let mut prev_link = None;
        for span in &rich.spans {
            let start = base + span.start;
            let end = base + span.end;
            // The inline-code renderer adds a non-breaking space on each side.
            if span.style.code {
                let code = &rich.text[span.start..span.end];
                if code.starts_with('\u{a0}') && code.ends_with('\u{a0}') && code.len() >= 4 {
                    self.padding.extend([start, end - 2]);
                }
            }
            if let Some(i) = span.style.link_idx
                && let Some(link) = rich.links.get(i)
            {
                if prev_link == Some(i)
                    && let Some((range, _)) = self.links.last_mut()
                    && range.end == start
                {
                    range.end = end;
                } else {
                    self.links.push((start..end, Arc::from(link.url.as_str())));
                }
            }
            prev_link = span.style.link_idx;
        }
    }

    pub fn start(&self, block: usize, part: usize) -> usize {
        self.starts[block][part]
    }

    pub fn has_links(&self) -> bool {
        !self.links.is_empty()
    }

    pub fn intersects_link(&self, bytes: Range<usize>) -> bool {
        let i = self.links.partition_point(|(r, _)| r.end <= bytes.start);
        self.links.get(i).is_some_and(|(r, _)| r.start < bytes.end)
    }

    pub fn link_at(&self, pos: usize) -> Option<usize> {
        let i = self.links.partition_point(|(r, _)| r.end <= pos);
        self.links.get(i)?.0.contains(&pos).then_some(i)
    }

    pub fn url(&self, i: usize) -> &str {
        &self.links[i].1
    }

    pub fn copy(&self, range: Range<usize>) -> String {
        let mut start = range.start;
        let mut out = String::with_capacity(range.len());
        let first = self.padding.partition_point(|p| *p < start);
        for &pad in &self.padding[first..] {
            if pad >= range.end {
                break;
            }
            out.push_str(&self.text[start..pad]);
            start = pad + 2;
        }
        out.push_str(&self.text[start..range.end]);
        out
    }

    pub fn unit(&self, pos: usize, paragraph: bool) -> Range<usize> {
        let ch = self.text[pos..].chars().next().unwrap_or('\n');
        let class = |c: char| (c.is_alphanumeric() || c == '_', c.is_whitespace());
        let boundary = |c: char| matches!(c, '\n' | '\t') || !paragraph && class(c) != class(ch);
        let start = self.text[..pos]
            .rfind(boundary)
            .map_or(0, |i| i + self.text[i..].chars().next().unwrap().len_utf8());
        let end = self.text[pos..]
            .find(boundary)
            .map_or(self.text.len(), |i| pos + i);
        start..end
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Selection {
    pub anchor: usize,
    pub head: usize,
}

impl Selection {
    pub fn range(self) -> Range<usize> {
        self.anchor.min(self.head)..self.anchor.max(self.head)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn index(md: &str) -> TextIndex {
        TextIndex::new(
            &markdown::parse_markdown(md, true),
            None,
            std::path::Path::new("doc.md"),
        )
    }

    #[test]
    fn copy_preserves_soft_wrapped_content_code_and_tabular_data() {
        let text = index(
            "# 标题\n\n| A | B |\n|---|---|\n| [**点击**查看](#目标) | `a.b()` |\n| | 第二行 |\n\n~~~txt\nabc\n\nxyz\n~~~\n\n> 最后",
        );
        let expected = "标题\nA\tB\n点击查看\ta.b()\n\t第二行\nabc\n\nxyz\n最后";
        assert_eq!(text.copy(0..text.text.len()), expected);
        let reversed = Selection {
            anchor: text.start(2, 2) + 3,
            head: text.start(1, 2),
        };
        assert_eq!(
            text.copy(reversed.range()),
            "点击查看\ta.b()\n\t第二行\nabc\n\nxyz"
        );
        assert_eq!(text.copy(text.start(1, 3)..text.start(1, 3) + 2), "");
        assert_eq!(&text.text[text.start(3, 0)..], "最后");
    }

    #[test]
    fn wrapped_and_styled_links_share_one_target_and_exclude_neighboring_text() {
        let title = "中🦀".repeat(2100);
        let text = index(&format!(
            "| 名称 | 动作 |\n|---|---|\n| [**{title}** 后续](#详情) | [下一条](next.md) |"
        ));
        let start = text.start(0, 2);
        let end = text.start(0, 3) - 1;
        assert_eq!(text.link_at(start - 1), None);
        for pos in [start, start + 4095, start + 8192, end - 1] {
            assert_eq!(text.link_at(pos), Some(0));
        }
        assert_eq!(text.url(0), "#详情");
        assert!(!text.intersects_link(end..end + 1));
        assert_eq!(text.link_at(end), None);
        assert_eq!(text.link_at(end + 1), Some(1));
        assert_eq!(text.copy(start..end), format!("{title} 后续"));
    }

    #[test]
    fn word_and_paragraph_selection_respect_utf8_and_cell_boundaries() {
        let text = index("中 文 **snake_case**。\n\n| 第一列 | 第二列 |\n|---|---|");
        let pos = text.text.find("case").unwrap();
        assert_eq!(text.copy(text.unit(pos, false)), "snake_case");
        assert_eq!(text.copy(text.unit(pos, true)), "中 文 snake_case。");
        assert_eq!(text.copy(text.unit(text.start(1, 1), true)), "第二列");
        assert_eq!(text.copy(text.unit(0, false)), "中");
    }

    #[test]
    fn select_all_includes_offscreen_rows_but_excludes_omitted_data() {
        let md = format!(
            "| ID | 值 |\n|---|---|\n{}| last | 可见 |\n| hidden | 省略 |",
            "| 1 | a |\n".repeat(markdown::MAX_TABLE_ROWS - 1)
        );
        let index = index(&md);
        let all = index.copy(0..index.text.len());
        assert_eq!(all.lines().count(), markdown::MAX_TABLE_ROWS + 1);
        assert!(all.ends_with("last\t可见"));
        assert!(!all.contains("hidden"));
    }
}
