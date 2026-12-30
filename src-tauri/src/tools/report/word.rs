//! Word (.docx) writer: real styles (Title, Heading 1-6, Quote, code, hyperlinks), bullet and
//! numbered lists with restart, tables with a repeating header row, page numbers in the footer
//! and document properties.

use super::model::{plain, Align, Block, Doc, Inline, Inlines, ListItem};
use super::{attr_escape, escape};
use std::fmt::Write as _;
use std::io::Write as _;
use zip::{write::SimpleFileOptions, ZipWriter};

const MAX_DEPTH: usize = 40;
/// Text width of an A4 page with 2 cm margins, in twentieths of a point.
const TEXT_WIDTH: usize = 9638;

const STYLES: &str = r#"<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
<w:docDefaults><w:rPrDefault><w:rPr><w:rFonts w:ascii="Calibri" w:hAnsi="Calibri" w:eastAsia="Calibri" w:cs="Calibri"/><w:sz w:val="22"/><w:szCs w:val="22"/></w:rPr></w:rPrDefault>
<w:pPrDefault><w:pPr><w:spacing w:after="120" w:line="276" w:lineRule="auto"/></w:pPr></w:pPrDefault></w:docDefaults>
<w:style w:type="paragraph" w:default="1" w:styleId="Normal"><w:name w:val="Normal"/><w:qFormat/></w:style>
<w:style w:type="character" w:default="1" w:styleId="DefaultParagraphFont"><w:name w:val="Default Paragraph Font"/><w:uiPriority w:val="1"/><w:semiHidden/></w:style>
<w:style w:type="table" w:default="1" w:styleId="TableNormal"><w:name w:val="Normal Table"/><w:uiPriority w:val="99"/><w:semiHidden/><w:tblPr><w:tblInd w:w="0" w:type="dxa"/><w:tblCellMar><w:top w:w="0" w:type="dxa"/><w:left w:w="108" w:type="dxa"/><w:bottom w:w="0" w:type="dxa"/><w:right w:w="108" w:type="dxa"/></w:tblCellMar></w:tblPr></w:style>
<w:style w:type="paragraph" w:styleId="Title"><w:name w:val="Title"/><w:basedOn w:val="Normal"/><w:next w:val="Normal"/><w:qFormat/><w:pPr><w:keepNext/><w:spacing w:before="0" w:after="240"/></w:pPr><w:rPr><w:b/><w:color w:val="1F3A5F"/><w:sz w:val="52"/><w:szCs w:val="52"/></w:rPr></w:style>
<w:style w:type="paragraph" w:styleId="Heading1"><w:name w:val="heading 1"/><w:basedOn w:val="Normal"/><w:next w:val="Normal"/><w:qFormat/><w:pPr><w:keepNext/><w:keepLines/><w:spacing w:before="360" w:after="120"/><w:outlineLvl w:val="0"/></w:pPr><w:rPr><w:b/><w:color w:val="1F3A5F"/><w:sz w:val="36"/><w:szCs w:val="36"/></w:rPr></w:style>
<w:style w:type="paragraph" w:styleId="Heading2"><w:name w:val="heading 2"/><w:basedOn w:val="Normal"/><w:next w:val="Normal"/><w:qFormat/><w:pPr><w:keepNext/><w:keepLines/><w:spacing w:before="280" w:after="100"/><w:outlineLvl w:val="1"/></w:pPr><w:rPr><w:b/><w:color w:val="2B4C7E"/><w:sz w:val="30"/><w:szCs w:val="30"/></w:rPr></w:style>
<w:style w:type="paragraph" w:styleId="Heading3"><w:name w:val="heading 3"/><w:basedOn w:val="Normal"/><w:next w:val="Normal"/><w:qFormat/><w:pPr><w:keepNext/><w:keepLines/><w:spacing w:before="200" w:after="80"/><w:outlineLvl w:val="2"/></w:pPr><w:rPr><w:b/><w:color w:val="2B4C7E"/><w:sz w:val="26"/><w:szCs w:val="26"/></w:rPr></w:style>
<w:style w:type="paragraph" w:styleId="Heading4"><w:name w:val="heading 4"/><w:basedOn w:val="Normal"/><w:next w:val="Normal"/><w:qFormat/><w:pPr><w:keepNext/><w:keepLines/><w:spacing w:before="160" w:after="60"/><w:outlineLvl w:val="3"/></w:pPr><w:rPr><w:b/><w:sz w:val="24"/><w:szCs w:val="24"/></w:rPr></w:style>
<w:style w:type="paragraph" w:styleId="Heading5"><w:name w:val="heading 5"/><w:basedOn w:val="Normal"/><w:next w:val="Normal"/><w:qFormat/><w:pPr><w:keepNext/><w:keepLines/><w:spacing w:before="120" w:after="60"/><w:outlineLvl w:val="4"/></w:pPr><w:rPr><w:b/><w:i/></w:rPr></w:style>
<w:style w:type="paragraph" w:styleId="Heading6"><w:name w:val="heading 6"/><w:basedOn w:val="Normal"/><w:next w:val="Normal"/><w:qFormat/><w:pPr><w:keepNext/><w:keepLines/><w:spacing w:before="120" w:after="60"/><w:outlineLvl w:val="5"/></w:pPr><w:rPr><w:i/><w:color w:val="4A5568"/></w:rPr></w:style>
<w:style w:type="paragraph" w:styleId="ListParagraph"><w:name w:val="List Paragraph"/><w:basedOn w:val="Normal"/><w:qFormat/><w:pPr><w:spacing w:after="60"/><w:ind w:left="720"/></w:pPr></w:style>
<w:style w:type="paragraph" w:styleId="Quote"><w:name w:val="Quote"/><w:basedOn w:val="Normal"/><w:next w:val="Normal"/><w:qFormat/><w:pPr><w:pBdr><w:left w:val="single" w:sz="18" w:space="10" w:color="A0AEC0"/></w:pBdr><w:ind w:left="567"/></w:pPr><w:rPr><w:i/><w:color w:val="4A5568"/></w:rPr></w:style>
<w:style w:type="paragraph" w:styleId="CodeBlock"><w:name w:val="Code Block"/><w:basedOn w:val="Normal"/><w:qFormat/><w:pPr><w:shd w:val="clear" w:color="auto" w:fill="F1F5F9"/><w:spacing w:before="60" w:after="160" w:line="240" w:lineRule="auto"/><w:ind w:left="113" w:right="113"/></w:pPr><w:rPr><w:rFonts w:ascii="Consolas" w:hAnsi="Consolas" w:cs="Consolas"/><w:sz w:val="19"/><w:szCs w:val="19"/></w:rPr></w:style>
<w:style w:type="paragraph" w:styleId="Footer"><w:name w:val="footer"/><w:basedOn w:val="Normal"/><w:pPr><w:spacing w:after="0"/></w:pPr><w:rPr><w:color w:val="64748B"/><w:sz w:val="18"/></w:rPr></w:style>
<w:style w:type="character" w:styleId="Code"><w:name w:val="Code"/><w:basedOn w:val="DefaultParagraphFont"/><w:rPr><w:rFonts w:ascii="Consolas" w:hAnsi="Consolas" w:cs="Consolas"/><w:sz w:val="20"/><w:shd w:val="clear" w:color="auto" w:fill="F1F5F9"/></w:rPr></w:style>
<w:style w:type="character" w:styleId="Hyperlink"><w:name w:val="Hyperlink"/><w:basedOn w:val="DefaultParagraphFont"/><w:rPr><w:color w:val="0563C1"/><w:u w:val="single"/></w:rPr></w:style>
<w:style w:type="table" w:styleId="TableGrid"><w:name w:val="Table Grid"/><w:basedOn w:val="TableNormal"/><w:tblPr><w:tblBorders><w:top w:val="single" w:sz="4" w:space="0" w:color="CBD5E1"/><w:left w:val="single" w:sz="4" w:space="0" w:color="CBD5E1"/><w:bottom w:val="single" w:sz="4" w:space="0" w:color="CBD5E1"/><w:right w:val="single" w:sz="4" w:space="0" w:color="CBD5E1"/><w:insideH w:val="single" w:sz="4" w:space="0" w:color="CBD5E1"/><w:insideV w:val="single" w:sz="4" w:space="0" w:color="CBD5E1"/></w:tblBorders><w:tblCellMar><w:top w:w="40" w:type="dxa"/><w:left w:w="100" w:type="dxa"/><w:bottom w:w="40" w:type="dxa"/><w:right w:w="100" w:type="dxa"/></w:tblCellMar></w:tblPr><w:tblStylePr w:type="firstRow"><w:rPr><w:b/></w:rPr><w:tcPr><w:shd w:val="clear" w:color="auto" w:fill="E8EEF5"/></w:tcPr></w:tblStylePr></w:style>
</w:styles>"#;

const FOOTER: &str = r#"<w:ftr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:p><w:pPr><w:pStyle w:val="Footer"/><w:jc w:val="center"/></w:pPr><w:fldSimple w:instr=" PAGE "><w:r><w:t>1</w:t></w:r></w:fldSimple><w:r><w:t xml:space="preserve"> / </w:t></w:r><w:fldSimple w:instr=" NUMPAGES "><w:r><w:t>1</w:t></w:r></w:fldSimple></w:p></w:ftr>"#;

const CONTENT_TYPES: &str = r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/><Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/><Override PartName="/word/settings.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.settings+xml"/><Override PartName="/word/numbering.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.numbering+xml"/><Override PartName="/word/footer1.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.footer+xml"/><Override PartName="/docProps/core.xml" ContentType="application/vnd.openxmlformats-package.core-properties+xml"/><Override PartName="/docProps/app.xml" ContentType="application/vnd.openxmlformats-officedocument.extended-properties+xml"/></Types>"#;

/// Without it Word opens the document in compatibility mode, as one from Word 2007.
const SETTINGS: &str = r#"<w:settings xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:compat><w:compatSetting w:name="compatibilityMode" w:uri="http://schemas.microsoft.com/office/word" w:val="15"/></w:compat></w:settings>"#;

const PACKAGE_RELS: &str = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties" Target="docProps/core.xml"/><Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/extended-properties" Target="docProps/app.xml"/></Relationships>"#;

const APP_PROPS: &str = r#"<Properties xmlns="http://schemas.openxmlformats.org/officeDocument/2006/extended-properties"><Application>Loors</Application></Properties>"#;

/// Bullet list definition 0 and numbered list definition 1, nine levels each.
fn numbering(lists: &[(u64, usize)]) -> String {
    let mut xml = String::from(
        r#"<w:numbering xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">"#,
    );
    for (abstract_id, ordered) in [(0, false), (1, true)] {
        let _ = write!(
            xml,
            r#"<w:abstractNum w:abstractNumId="{abstract_id}"><w:multiLevelType w:val="hybridMultilevel"/>"#
        );
        for level in 0..9 {
            let left = 720 + level * 360;
            let (format, text, font) = if ordered {
                let text = format!("%{}.", level + 1);
                ("decimal".to_string(), text, "")
            } else {
                let glyph = ["\u{2022}", "\u{25E6}", "\u{25AA}"][level % 3];
                (
                    "bullet".to_string(),
                    glyph.to_string(),
                    r#"<w:rPr><w:rFonts w:ascii="Calibri" w:hAnsi="Calibri" w:cs="Calibri" w:hint="default"/></w:rPr>"#,
                )
            };
            let _ = write!(
                xml,
                r#"<w:lvl w:ilvl="{level}"><w:start w:val="1"/><w:numFmt w:val="{format}"/><w:lvlText w:val="{text}"/><w:lvlJc w:val="left"/><w:pPr><w:ind w:left="{left}" w:hanging="360"/></w:pPr>{font}</w:lvl>"#
            );
        }
        xml.push_str("</w:abstractNum>");
    }
    // numId 1 is the shared bullet list; every numbered list gets its own id so it restarts.
    xml.push_str(r#"<w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num>"#);
    for (index, (start, level)) in lists.iter().enumerate() {
        let _ = write!(
            xml,
            r#"<w:num w:numId="{}"><w:abstractNumId w:val="1"/><w:lvlOverride w:ilvl="{level}"><w:startOverride w:val="{start}"/></w:lvlOverride></w:num>"#,
            index + 2
        );
    }
    xml.push_str("</w:numbering>");
    xml
}

struct Writer {
    body: String,
    links: Vec<String>,
    /// (start, level) of each numbered list; numId = index + 2.
    ordered_lists: Vec<(u64, usize)>,
}

impl Writer {
    fn link_id(&mut self, url: &str) -> String {
        let index = match self.links.iter().position(|u| u == url) {
            Some(i) => i,
            None => {
                self.links.push(url.to_string());
                self.links.len() - 1
            }
        };
        format!("rId{}", 10 + index)
    }

    fn runs(&mut self, inlines: &[Inline], force_bold: bool) -> String {
        let mut xml = String::new();
        for inline in inlines {
            match inline {
                Inline::Break => xml.push_str("<w:r><w:br/></w:r>"),
                Inline::Text { text, style, link } => {
                    let mut rpr = String::new();
                    if style.code {
                        rpr.push_str(r#"<w:rStyle w:val="Code"/>"#);
                    } else if link.is_some() {
                        rpr.push_str(r#"<w:rStyle w:val="Hyperlink"/>"#);
                    }
                    if style.bold || force_bold {
                        rpr.push_str("<w:b/>");
                    }
                    if style.italic {
                        rpr.push_str("<w:i/>");
                    }
                    if style.strike {
                        rpr.push_str("<w:strike/>");
                    }
                    let mut run = String::new();
                    for (n, line) in text.split('\n').enumerate() {
                        if n > 0 {
                            run.push_str("<w:br/>");
                        }
                        let _ = write!(run, r#"<w:t xml:space="preserve">{}</w:t>"#, escape(line));
                    }
                    let run = format!("<w:r><w:rPr>{rpr}</w:rPr>{run}</w:r>");
                    match link {
                        Some(url) => {
                            let id = self.link_id(url);
                            let _ = write!(
                                xml,
                                r#"<w:hyperlink r:id="{id}" w:history="1">{run}</w:hyperlink>"#
                            );
                        }
                        None => xml.push_str(&run),
                    }
                }
            }
        }
        xml
    }

    fn paragraph(&mut self, ppr: &str, inlines: &[Inline], force_bold: bool) {
        let runs = self.runs(inlines, force_bold);
        let _ = write!(self.body, "<w:p><w:pPr>{ppr}</w:pPr>{runs}</w:p>");
    }

    fn blocks(&mut self, blocks: &[Block], depth: usize, quote: bool) {
        if depth > MAX_DEPTH {
            return;
        }
        for block in blocks {
            match block {
                Block::Title(inl) => self.paragraph(r#"<w:pStyle w:val="Title"/>"#, inl, false),
                Block::Heading(level, inl) => {
                    let level = (*level).clamp(1, 6);
                    self.paragraph(&format!(r#"<w:pStyle w:val="Heading{level}"/>"#), inl, false);
                }
                Block::Paragraph(inl) => {
                    let ppr = if quote { r#"<w:pStyle w:val="Quote"/>"# } else { "" };
                    self.paragraph(ppr, inl, false);
                }
                Block::Quote(inner) => self.blocks(inner, depth + 1, true),
                Block::Rule => self.body.push_str(
                    r#"<w:p><w:pPr><w:pBdr><w:bottom w:val="single" w:sz="6" w:space="1" w:color="CBD5E1"/></w:pBdr></w:pPr></w:p>"#,
                ),
                Block::Code(code) => {
                    let mut runs = String::new();
                    for (n, line) in code.split('\n').enumerate() {
                        if n > 0 {
                            runs.push_str("<w:r><w:br/></w:r>");
                        }
                        let _ = write!(
                            runs,
                            r#"<w:r><w:t xml:space="preserve">{}</w:t></w:r>"#,
                            escape(line.trim_end_matches('\r'))
                        );
                    }
                    let _ = write!(
                        self.body,
                        r#"<w:p><w:pPr><w:pStyle w:val="CodeBlock"/></w:pPr>{runs}</w:p>"#
                    );
                }
                Block::List { ordered, start, items } => self.list(*ordered, *start, items, depth, 0),
                Block::Table { aligns, header, rows } => self.table(aligns, header, rows),
            }
        }
    }

    fn list(&mut self, ordered: bool, start: u64, items: &[ListItem], depth: usize, level: usize) {
        if depth > MAX_DEPTH {
            return;
        }
        let level = level.min(8);
        let num_id = if ordered {
            self.ordered_lists.push((start, level));
            self.ordered_lists.len() + 1
        } else {
            1
        };
        for item in items {
            let mut first = true;
            for block in &item.blocks {
                match block {
                    Block::Paragraph(inl) if first => {
                        first = false;
                        let mut inl = inl.clone();
                        if let Some(done) = item.checked {
                            inl.insert(0, plain(if done { "\u{2611} " } else { "\u{2610} " }));
                        }
                        self.paragraph(
                            &format!(
                                r#"<w:pStyle w:val="ListParagraph"/><w:numPr><w:ilvl w:val="{level}"/><w:numId w:val="{num_id}"/></w:numPr>"#
                            ),
                            &inl,
                            false,
                        );
                    }
                    Block::List {
                        ordered,
                        start,
                        items,
                    } => {
                        first = false;
                        self.list(*ordered, *start, items, depth + 1, level + 1);
                    }
                    other => {
                        first = false;
                        self.blocks(std::slice::from_ref(other), depth + 1, false);
                    }
                }
            }
        }
    }

    fn table(&mut self, aligns: &[Align], header: &[Inlines], rows: &[Vec<Inlines>]) {
        let columns = header
            .len()
            .max(rows.iter().map(Vec::len).max().unwrap_or(0));
        if columns == 0 {
            return;
        }
        let width = TEXT_WIDTH / columns;
        let _ = write!(
            self.body,
            r#"<w:tbl><w:tblPr><w:tblStyle w:val="TableGrid"/><w:tblW w:w="5000" w:type="pct"/><w:tblLook w:val="04A0" w:firstRow="1" w:lastRow="0" w:firstColumn="0" w:lastColumn="0" w:noHBand="0" w:noVBand="1"/></w:tblPr><w:tblGrid>{}</w:tblGrid>"#,
            format!(r#"<w:gridCol w:w="{width}"/>"#).repeat(columns)
        );
        let row = |writer: &mut Writer, cells: &[Inlines], is_header: bool| {
            writer.body.push_str("<w:tr><w:trPr><w:cantSplit/>");
            if is_header {
                writer.body.push_str("<w:tblHeader/>");
            }
            writer.body.push_str("</w:trPr>");
            for column in 0..columns {
                let empty = Vec::new();
                let cell = cells.get(column).unwrap_or(&empty);
                let jc = match aligns.get(column).copied().unwrap_or(Align::None) {
                    Align::Center => r#"<w:jc w:val="center"/>"#,
                    Align::Right => r#"<w:jc w:val="right"/>"#,
                    _ => "",
                };

                let _ = write!(
                    writer.body,
                    r#"<w:tc><w:tcPr><w:tcW w:w="{width}" w:type="dxa"/></w:tcPr>"#
                );
                writer.paragraph(&format!(r#"<w:spacing w:after="0"/>{jc}"#), cell, false);
                writer.body.push_str("</w:tc>");
            }
            writer.body.push_str("</w:tr>");
        };
        row(self, header, true);
        for cells in rows {
            row(self, cells, false);
        }
        self.body.push_str("</w:tbl>");
        // Word requires a paragraph between a table and whatever follows.
        self.body
            .push_str(r#"<w:p><w:pPr><w:spacing w:after="0"/></w:pPr></w:p>"#);
    }
}

pub(super) fn write_word(file: &mut std::fs::File, doc: &Doc) -> std::io::Result<()> {
    let mut writer = Writer {
        body: String::new(),
        links: Vec::new(),
        ordered_lists: Vec::new(),
    };
    writer.blocks(&doc.blocks, 0, false);

    let document = format!(
        r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><w:body>{}<w:sectPr><w:footerReference w:type="default" r:id="rId3"/><w:pgSz w:w="11906" w:h="16838"/><w:pgMar w:top="1134" w:right="1134" w:bottom="1134" w:left="1134" w:header="567" w:footer="567" w:gutter="0"/></w:sectPr></w:body></w:document>"#,
        writer.body
    );
    let mut rels = String::from(
        r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering" Target="numbering.xml"/><Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/footer" Target="footer1.xml"/><Relationship Id="rId4" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/settings" Target="settings.xml"/>"#,
    );
    for (index, url) in writer.links.iter().enumerate() {
        let _ = write!(
            rels,
            r#"<Relationship Id="rId{}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="{}" TargetMode="External"/>"#,
            10 + index,
            attr_escape(url)
        );
    }
    rels.push_str("</Relationships>");

    let created = jiff::Timestamp::now()
        .strftime("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    let title = doc.title.as_deref().map(escape).unwrap_or_default();
    let core = format!(
        r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:dcterms="http://purl.org/dc/terms/" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"><dc:title>{title}</dc:title><dc:creator>Loors</dc:creator><dcterms:created xsi:type="dcterms:W3CDTF">{created}</dcterms:created><dcterms:modified xsi:type="dcterms:W3CDTF">{created}</dcterms:modified></cp:coreProperties>"#
    );
    let numbering_xml = numbering(&writer.ordered_lists);

    let mut zip = ZipWriter::new(file);
    let options = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    for (name, data) in [
        ("[Content_Types].xml", CONTENT_TYPES),
        ("_rels/.rels", PACKAGE_RELS),
        ("word/document.xml", document.as_str()),
        ("word/_rels/document.xml.rels", rels.as_str()),
        ("word/styles.xml", STYLES),
        ("word/settings.xml", SETTINGS),
        ("word/numbering.xml", numbering_xml.as_str()),
        ("word/footer1.xml", FOOTER),
        ("docProps/core.xml", core.as_str()),
        ("docProps/app.xml", APP_PROPS),
    ] {
        zip.start_file(name, options)?;
        zip.write_all(data.as_bytes())?;
    }
    zip.finish()?;
    Ok(())
}
