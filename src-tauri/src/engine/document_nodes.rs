//! The nodes that read, write and move files: documents, spreadsheets, reports and the cloud.
//! The executor owns graph traversal and checkpoints; this module, what each node does.

use super::executor::parse_json_output;
use super::types::{ExecutionContext, GraphNode};
use crate::engine::types::NodeKind;
use crate::tools;
use serde_json::Value;
use std::path::Path;

/// The formats Read Document opens.
const READABLE: [&str; 19] = [
    "docx", "doc", "odt", "xlsx", "xls", "pptx", "ppt", "epub", "pdf", "csv", "txt", "md", "png",
    "jpg", "jpeg", "webp", "bmp", "tiff", "tif",
];

pub(super) fn renders_pages(node: &GraphNode) -> bool {
    node.data.kind == NodeKind::ReadDocument && node.flag("renderPages", false)
}

/// Runs a document-family node after the executor has applied its dry-run/mock policy.
pub(crate) async fn execute(
    node: &GraphNode,
    workspace: &str,
    run_id: &str,
    ctx: &ExecutionContext,
) -> Result<String, String> {
    let step = DocumentStep {
        path: rendered(node, "path", "", run_id, ctx),
        node,
        workspace,
        run_id,
        ctx,
    };
    match node.data.kind {
        NodeKind::CloudFile => step.move_cloud_file().await,
        NodeKind::ReadDocument if renders_pages(node) => step.render_pages().await,
        NodeKind::ReadDocument => step.read().await,
        NodeKind::ExcelRows => step.write_rows().await,
        NodeKind::CreateWord | NodeKind::CreateExcel if step.template().is_some() => {
            step.fill_template().await
        }
        NodeKind::CreateExcel => {
            step.create_table(tools::spreadsheet::TableFormat::Excel)
                .await
        }
        NodeKind::CreateCsv => {
            let separator = tools::spreadsheet::Separator::parse(&node.trimmed("separator", ","))?;
            step.create_table(tools::spreadsheet::TableFormat::Csv(separator))
                .await
        }
        NodeKind::CreateWord => step.create_report("docx").await,
        _ => step.create_report("pdf").await,
    }
}

/// A setting with `{{run_id}}` and the run's variables filled in.
fn rendered(
    node: &GraphNode,
    key: &str,
    default: &str,
    run_id: &str,
    ctx: &ExecutionContext,
) -> String {
    ctx.render_template(&node.trimmed(key, default).replace("{{run_id}}", run_id))
}

struct DocumentStep<'a> {
    node: &'a GraphNode,
    workspace: &'a str,
    run_id: &'a str,
    ctx: &'a ExecutionContext,
    /// The file it works on; for one in the cloud, its link.
    path: String,
}

impl DocumentStep<'_> {
    fn setting(&self, key: &str, default: &str) -> String {
        rendered(self.node, key, default, self.run_id, self.ctx)
    }

    /// What goes into the file.
    fn source(&self) -> String {
        self.ctx
            .render_template(&self.node.trimmed("sourceTemplate", "{{agent_output}}"))
    }

    /// The Word or Excel file to fill in, if the node starts from one.
    fn template(&self) -> Option<String> {
        Some(self.setting("templatePath", "").trim().to_string()).filter(|path| !path.is_empty())
    }

    /// The first or the last page to read; 0 is no limit.
    fn page(&self, key: &str) -> Option<usize> {
        Some(self.node.number(key, 0) as usize).filter(|page| *page > 0)
    }

    async fn move_cloud_file(&self) -> Result<String, String> {
        tools::cloud_file::run(
            self.workspace,
            &self.node.trimmed("connection", ""),
            &self.node.trimmed("operation", "download"),
            &self.path,
            &self.setting("localPath", ""),
            &self.setting("fileName", ""),
        )
        .await
    }

    fn check_readable(&self) -> Result<(), String> {
        let readable = Path::new(&self.path).extension().is_some_and(|ext| {
            READABLE
                .iter()
                .any(|format| ext.eq_ignore_ascii_case(format))
        });
        if readable {
            Ok(())
        } else {
            Err("Unsupported format in Read Document (use .pdf, .docx, .doc, .odt, .xlsx, .xls, .pptx, .ppt, .epub, .csv, .txt, .md or an image).".into())
        }
    }

    async fn render_pages(&self) -> Result<String, String> {
        self.check_readable()?;
        tools::pdf_pages::render_pdf_pages(
            self.workspace,
            &self.path,
            self.setting("pagesDir", ".loors/pages/{{run_id}}").trim(),
            self.node.number("dpi", 150) as u32,
            self.page("startPage").unwrap_or(0),
            self.page("endPage").unwrap_or(0),
        )
        .await
        .map(|pages| serde_json::json!(pages).to_string())
    }

    async fn read(&self) -> Result<String, String> {
        self.check_readable()?;
        let file = tools::resolve_safe_path(self.workspace, &self.path)?;
        let text = tools::docs::read_document_or_text(&file).await?;
        Ok(tools::docs::slice_document_pages(
            &text,
            self.page("startPage"),
            self.page("endPage"),
        ))
    }

    async fn write_rows(&self) -> Result<String, String> {
        // A list of rows or one row, whichever comes first: a model often wraps either in a code
        // fence or a sentence.
        let rows = parse_json_output(&self.source(), "any")?;
        let sheet = self.node.trimmed("sheet", "");
        let key = self.node.trimmed("keyColumn", "");
        match self.node.optional("connection") {
            None => {
                tools::excel_rows::write_rows(self.workspace, &self.path, &sheet, &key, rows).await
            }
            // The path is the link to a workbook in OneDrive or SharePoint.
            Some(account) => {
                tools::excel_rows::write_remote_rows(&account, &self.path, &sheet, &key, rows).await
            }
        }
    }

    async fn fill_template(&self) -> Result<String, String> {
        tools::templates::fill_template(
            self.workspace,
            &self.template().unwrap_or_default(),
            &self.path,
            parse_json_output(&self.source(), "object")?,
            self.node.flag("allowMissing", false),
        )
        .await
    }

    async fn create_table(
        &self,
        format: tools::spreadsheet::TableFormat,
    ) -> Result<String, String> {
        let rows = parse_json_output(&self.source(), "array")?;
        let columns = self.node.trimmed("columnKeys", "");
        let columns: Vec<&str> = columns
            .lines()
            .map(str::trim)
            .filter(|column| !column.is_empty())
            .collect();
        tools::spreadsheet::create_table(
            self.workspace,
            &self.path,
            rows,
            Some(serde_json::json!(columns)),
            format,
        )
        .await
    }

    /// An upstream JSON object keeps the structured {title, sections} form; anything else is
    /// Markdown, which is what models write best.
    async fn create_report(&self, format: &str) -> Result<String, String> {
        let source = self.source();
        if !source.trim_start().starts_with('{') {
            return tools::report::create_report_from_markdown(
                self.workspace,
                &self.path,
                format,
                &source,
            )
            .await;
        }
        let content: Value = parse_json_output(&source, "object")?;
        tools::report::create_report(self.workspace, &self.path, format, content).await
    }
}
