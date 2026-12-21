//! A non-executable HTML reader. Tokens go straight to the native rich text
//! primitives. No DOM, CSS, resource loader, form controls or script engine.
use super::*;
use html5ever::tokenizer::{
    BufferQueue, EndTag, Tag as HtmlTag, Token, TokenSink, TokenSinkResult, Tokenizer,
    states::RawKind,
};
use std::cell::RefCell;
use std::ffi::OsStr;

const MAX_TAGS: usize = 24_000;
const MAX_LINE: usize = 8192;
const MAX_DEPTH: usize = 64;
const MAX_TABLE_CELLS: usize = 160;

pub fn supported(path: &Path) -> bool {
    path.extension()
        .and_then(OsStr::to_str)
        .is_some_and(|ext| ext.eq_ignore_ascii_case("html") || ext.eq_ignore_ascii_case("htm"))
}

#[derive(Default)]
struct Table {
    headers: Vec<RichText>,
    row: Vec<RichText>,
    rows: Vec<Vec<RichText>>,
    columns: usize,
    in_cell: bool,
    heading: bool,
    omitted: usize,
}

#[derive(Default)]
struct Reader {
    doc: MarkdownDocument,
    text: RichTextBuilder,
    space: bool,
    hidden: Vec<String>,
    heading: Option<(u8, String)>,
    quote: bool,
    code: bool,
    pre: bool,
    lists: Vec<Option<u64>>,
    item: bool,
    table: Option<Table>,
    tags: usize,
    capped: bool,
    stopped: bool,
}

impl Reader {
    fn push(&mut self, block: MarkdownBlock) {
        if self.doc.blocks.len() < MAX_BLOCKS {
            self.doc.blocks.push(block);
        } else {
            self.stopped = true;
        }
    }

    fn chars(&mut self, text: &str) {
        let cap = if self.table.is_some() { 512 } else { MAX_LINE };
        if self.text.text.len().saturating_add(text.len()) > cap {
            self.capped = true;
        }
        let text = truncate_utf8_prefix(text, cap.saturating_sub(self.text.text.len()));
        if self.pre {
            self.text.push_text(text);
            return;
        }
        let mut start = 0;
        for (i, c) in text.char_indices() {
            if c.is_ascii_whitespace() {
                if start < i {
                    self.inline(&text[start..i]);
                }
                self.space = true;
                start = i + 1;
            }
        }
        if start < text.len() {
            self.inline(&text[start..]);
        }
    }

    fn inline(&mut self, text: &str) {
        if std::mem::take(&mut self.space)
            && !self.text.text.is_empty()
            && !self.text.text.ends_with('\n')
        {
            self.text.push_text(" ");
        }
        let style = self.text.current_style(self.code);
        self.text.push_styled(text, style);
    }

    fn take(&mut self) -> RichText {
        self.space = false;
        self.code = false;
        std::mem::take(&mut self.text).finish()
    }

    fn flush(&mut self) {
        if self.table.is_some() {
            return;
        }
        let text = self.take();
        if text.is_empty() {
            return;
        }
        let block = if let Some((level, explicit)) = self.heading.take() {
            let title = text.plain_text();
            let anchor = if explicit.is_empty() {
                slugify_heading(&title)
            } else {
                explicit
            };
            let block_index = self.doc.blocks.len();
            self.doc
                .anchor_to_block
                .entry(anchor.clone())
                .or_insert(block_index);
            self.doc.toc.push(TocEntry {
                level,
                title,
                anchor: anchor.clone(),
                block_index,
            });
            MarkdownBlock::Heading {
                level,
                text,
                anchor,
            }
        } else if self.pre {
            let lines = text
                .text
                .lines()
                .take(120)
                .map(|s| HighlightedCodeLine {
                    text: s.to_owned(),
                    spans: vec![],
                })
                .collect::<Vec<_>>();
            if text.text.lines().count() > lines.len() {
                self.capped = true;
            }
            MarkdownBlock::CodeBlock {
                language: String::new(),
                raw_code: text.text,
                lines,
            }
        } else if self.item {
            self.item = false;
            let ordered_number = self.lists.last_mut().and_then(|n| n.as_mut()).map(|n| {
                let v = *n;
                *n = n.saturating_add(1);
                v
            });
            MarkdownBlock::ListItem {
                depth: self.lists.len().saturating_sub(1).min(MAX_LIST_DEPTH),
                ordered_number,
                task: None,
                text,
                extra_paragraphs: Vec::new(),
            }
        } else if self.quote {
            MarkdownBlock::BlockQuote {
                callout: None,
                paragraphs: vec![text],
            }
        } else {
            MarkdownBlock::Paragraph { text }
        };
        self.push(block);
    }

    fn cell_end(&mut self) {
        let text = self.take();
        if let Some(t) = self.table.as_mut()
            && std::mem::take(&mut t.in_cell)
        {
            if t.row.len() < MAX_TABLE_COLS {
                t.row.push(text);
            } else {
                self.capped = true;
            }
        }
    }

    fn row_end(&mut self) {
        self.cell_end();
        if let Some(t) = self.table.as_mut()
            && !t.row.is_empty()
        {
            let row = std::mem::take(&mut t.row);
            // The native table renderer lays out the whole rectangular block.
            let cols = t.columns.max(row.len());
            if cols * (1 + t.rows.len() + usize::from(!t.headers.is_empty())) > MAX_TABLE_CELLS
                || t.rows.len() >= 60
                || t.omitted > 0
            {
                t.omitted += 1;
            } else {
                t.columns = cols;
                if t.heading && t.rows.is_empty() && t.headers.is_empty() {
                    t.headers = row;
                } else {
                    t.rows.push(row);
                }
            }
            t.heading = false;
        }
    }

    fn table_end(&mut self) {
        self.row_end();
        if let Some(t) = self.table.take()
            && t.columns > 0
        {
            self.push(MarkdownBlock::Table {
                alignments: vec![TableAlign::Left; t.columns],
                headers: t.headers,
                rows: t.rows,
                truncated_rows: t.omitted,
            });
        }
    }

    fn tag(&mut self, tag: HtmlTag) -> TokenSinkResult<()> {
        use TokenSinkResult::Continue;
        self.tags += 1;
        if self.tags > MAX_TAGS || self.hidden.len() >= MAX_DEPTH || self.lists.len() >= MAX_DEPTH {
            self.stopped = true;
            return Continue;
        }
        let name: &str = tag.name.as_ref();
        let end = tag.kind == EndTag;
        let attr = |key: &str| {
            tag.attrs
                .iter()
                .find(|a| &*a.name.local == key)
                .map(|a| a.value.as_ref())
        };
        if end && let Some(i) = self.hidden.iter().rposition(|v| v == name) {
            self.hidden.truncate(i);
            return Continue;
        }
        if !end
            && matches!(
                name,
                "script"
                    | "style"
                    | "template"
                    | "title"
                    | "iframe"
                    | "object"
                    | "svg"
                    | "canvas"
                    | "noscript"
                    | "textarea"
                    | "select"
                    | "button"
                    | "audio"
                    | "video"
            )
        {
            if !tag.self_closing {
                self.hidden.push(name.to_owned());
                match name {
                    "script" => return TokenSinkResult::RawData(RawKind::ScriptData),
                    "style" | "iframe" | "textarea" | "title" => {
                        return TokenSinkResult::RawData(RawKind::Rawtext);
                    }
                    _ => {}
                }
            }
            return Continue;
        }
        if !self.hidden.is_empty() {
            return Continue;
        }
        if name == "table" {
            if self.table.is_some() {
                self.table_end();
            }
            if !end {
                self.flush();
                self.table = Some(Table::default());
            }
            return Continue;
        }
        if self.table.is_some() {
            match name {
                "tr" => self.row_end(),
                "td" | "th" => {
                    self.cell_end();
                    if let Some(t) = self.table.as_mut()
                        && !end
                    {
                        t.in_cell = true;
                        t.heading |= name == "th";
                    }
                }
                "br" | "p" | "div" => self.space = true,
                _ => {}
            }
            return Continue;
        }
        if self.pre && name != "pre" {
            return Continue;
        }
        match name {
            "p" | "section" | "article" | "main" | "aside" | "div" | "figure" | "figcaption"
            | "footer" | "header" | "nav" | "dl" | "dd" | "dt" | "summary" | "address" => {
                self.flush()
            }
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                self.flush();
                self.heading = (!end).then(|| {
                    (
                        name.as_bytes()[1] - b'0',
                        attr("id").unwrap_or_default().to_owned(),
                    )
                });
            }
            "pre" => {
                self.flush();
                self.pre = !end;
            }
            "blockquote" => {
                self.flush();
                self.quote = !end;
            }
            "ul" | "ol" => {
                self.flush();
                if end {
                    self.lists.pop();
                } else {
                    self.lists.push(
                        (name == "ol")
                            .then(|| attr("start").and_then(|s| s.parse().ok()).unwrap_or(1)),
                    );
                }
            }
            "li" => {
                self.flush();
                self.item = !end;
            }
            "br" if !end => {
                self.space = false;
                if self.text.text.len() < MAX_LINE {
                    self.text.push_text("\n");
                }
            }
            "hr" if !end => {
                self.flush();
                self.push(MarkdownBlock::ThematicBreak);
            }
            "img" if !end => {
                if let Some(alt) = attr("alt") {
                    self.chars(alt);
                }
            }
            "strong" | "b" => toggle(&mut self.text.bold_depth, end),
            "em" | "i" => toggle(&mut self.text.italic_depth, end),
            "del" | "s" | "strike" => toggle(&mut self.text.strike_depth, end),
            "code" | "kbd" | "samp" => self.code = !end,
            // Only document-local jumps are actionable. No native dispatch for
            // URLs, including file:, javascript: and remote image addresses.
            "a" if end => self.text.pop_link(),
            "a" => {
                if let Some(anchor) = attr("href").filter(|v| v.starts_with('#') && v.len() <= 512)
                {
                    self.text.push_link(anchor.to_owned(), String::new());
                }
            }
            _ => {}
        }
        Continue
    }
}

fn toggle(depth: &mut usize, end: bool) {
    if end {
        *depth = depth.saturating_sub(1);
    } else {
        *depth += 1;
    }
}

struct Sink(RefCell<Reader>);

impl TokenSink for Sink {
    type Handle = ();
    fn process_token(&self, token: Token, _: u64) -> TokenSinkResult<()> {
        let mut reader = self.0.borrow_mut();
        if reader.stopped {
            return TokenSinkResult::Script(());
        }
        match token {
            Token::TagToken(tag) => return reader.tag(tag),
            Token::CharacterTokens(s) if reader.hidden.is_empty() => reader.chars(&s),
            _ => {}
        }
        TokenSinkResult::Continue
    }
}

pub fn parse(source: &str, light_theme: bool) -> MarkdownDocument {
    let start = Instant::now();
    let input = BufferQueue::default();
    let tok = Tokenizer::new(Sink(RefCell::new(Reader::default())), Default::default());
    let mut remaining = truncate_utf8_prefix(source, MAX_MARKDOWN_BYTES);
    // Limit single tags as well as total bytes. A huge attribute list can
    // otherwise make duplicate-attribute checks disproportionately expensive.
    let mut tag_bytes = 0;
    let mut quote = None;
    while !remaining.is_empty() {
        let chunk = truncate_utf8_prefix(remaining, 4096);
        for byte in chunk.bytes() {
            if tag_bytes > 0 {
                tag_bytes += 1;
                match (quote, byte) {
                    (Some(q), b) if q == b => quote = None,
                    (None, b'>') => tag_bytes = 0,
                    (None, b'\'' | b'"') => quote = Some(byte),
                    _ => {}
                }
            } else if byte == b'<' {
                tag_bytes = 1;
            }
            if tag_bytes > MAX_LINE {
                tok.sink.0.borrow_mut().stopped = true;
                break;
            }
        }
        if tok.sink.0.borrow().stopped {
            break;
        }
        input.push_back(chunk.into());
        let _ = tok.feed(&input);
        remaining = &remaining[chunk.len()..];
        if start.elapsed() > Duration::from_millis(300) {
            tok.sink.0.borrow_mut().stopped = true;
            break;
        }
    }
    if !tok.sink.0.borrow().stopped {
        tok.end();
    }
    let mut r = tok.sink.0.into_inner();
    if r.table.is_some() {
        r.table_end();
    }
    r.flush();
    r.doc.light_theme = light_theme;
    if r.capped || r.stopped || source.len() > MAX_MARKDOWN_BYTES {
        r.doc.blocks.push(MarkdownBlock::TruncatedNotice {
            original_bytes: source.len(),
        });
    }
    r.doc
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn html_static_blocks_never_create_external_actions() {
        let d = parse(
            r##"<head><title>Hidden</title><style>body{}</style></head><h1 id="top">A &amp; B</h1><script>document.write("<b>bad</b>")</script><p>Hello <b>世界</b> <a href="file:///tmp/data">file</a> <a href="#top">up</a><img src="https://local.invalid/a" alt="pic"></p><ol start="3"><li>Item</li></ol><table><tr><th>Name</th></tr><tr><td>Cell</td></tr></table>"##,
            true,
        );
        assert_eq!(d.toc[0].title, "A & B");
        assert_eq!(d.find_anchor("#top"), Some(0));
        assert!(
            matches!(&d.blocks[1],MarkdownBlock::Paragraph{text} if text.links.len()==1 && text.links[0].url=="#top" && text.text.contains("世界") && !text.spans.is_empty())
        );
        assert!(matches!(
            &d.blocks[2],
            MarkdownBlock::ListItem {
                ordered_number: Some(3),
                ..
            }
        ));
        assert!(
            matches!(&d.blocks[3],MarkdownBlock::Table{headers,rows,..} if headers.len()==1 && rows[0][0].text=="Cell")
        );
        assert_eq!(d.blocks.len(), 4);
    }
    #[test]
    fn html_limits_deep_or_large_inputs() {
        for s in [
            "<ol>".repeat(500),
            "<br>".repeat(30000),
            "汉".repeat(200000),
        ] {
            let doc = parse(&s, false);
            assert!(matches!(
                doc.blocks.last(),
                Some(MarkdownBlock::TruncatedNotice { .. })
            ));
        }
        assert!(
            parse("<script>1</script><style>p{}</style>", false)
                .blocks
                .is_empty()
        );
    }
}
