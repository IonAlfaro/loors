//! File-backed workflow node handlers. The executor owns graph traversal/checkpoints;
//! this module owns document reads, rendering and generated-file output.
use super::types::{ExecutionContext, GraphNode};
use serde_json::Value;
use std::path::Path;

fn config_str(node: &GraphNode, key: &str, default: &str) -> String {
    node.data
        .config
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or(default)
        .trim()
        .to_string()
}

fn config_u64(node: &GraphNode, key: &str, default: u64) -> u64 {
    node.data
        .config
        .get(key)
        .and_then(Value::as_u64)
        .unwrap_or(default)
}

pub(super) fn renders_pages(node: &GraphNode) -> bool {
    node.data.kind == "read_document"
        && node.data.config.get("renderPages").and_then(Value::as_bool) == Some(true)
}

/// Runs a document-family node after the executor has applied its dry-run/mock policy.
pub(crate) async fn execute(
    node: &GraphNode,
    workspace: &str,
    run_id: &str,
    ctx: &mut ExecutionContext,
) -> Result<String, String> {
    let kind = node.data.kind.as_str();
    let path_template = config_str(node, "path", "").replace("{{run_id}}", run_id);
    let path = ctx.render_template(&path_template);
    if kind == "cloud_file" {
        // `path` is the link to the file or folder in OneDrive or SharePoint.
        return crate::tools::cloud_file::run(
            workspace,
            config_str(node, "connection", "").trim(),
            config_str(node, "operation", "download").trim(),
            &path,
            &ctx.render_template(&config_str(node, "localPath", "").replace("{{run_id}}", run_id)),
            &ctx.render_template(&config_str(node, "fileName", "").replace("{{run_id}}", run_id)),
        )
        .await;
    }
    if kind == "read_document" {
        let supported = Path::new(&path).extension().is_some_and(|ext| {
            [
                "docx", "doc", "odt", "xlsx", "xls", "pptx", "ppt", "epub", "pdf", "csv", "txt",
                "md", "png", "jpg", "jpeg", "webp", "bmp", "tiff", "tif",
            ]
            .iter()
            .any(|format| ext.eq_ignore_ascii_case(format))
        });
        if !supported {
            return Err("Formato no soportado en Leer Documento (usa .pdf, .docx, .doc, .odt, .xlsx, .xls, .pptx, .ppt, .epub, .csv, .txt, .md o imagen).".into());
        }
        if renders_pages(node) {
            let out_dir = ctx.render_template(
                &config_str(node, "pagesDir", ".loors/pages/{{run_id}}")
                    .replace("{{run_id}}", run_id),
            );
            return crate::tools::pdf_pages::render_pdf_pages(
                workspace,
                &path,
                out_dir.trim(),
                config_u64(node, "dpi", 150) as u32,
                config_u64(node, "startPage", 0) as usize,
                config_u64(node, "endPage", 0) as usize,
            )
            .await
            .map(|pages| serde_json::json!(pages).to_string());
        }
        let input = crate::tools::resolve_safe_path(workspace, &path)?;
        let full_text = crate::tools::docs::read_document_or_text(&input).await?;
        let start = config_u64(node, "startPage", 0);
        let end = config_u64(node, "endPage", 0);
        return Ok(crate::tools::docs::slice_document_pages(
            &full_text,
            (start > 0).then_some(start as usize),
            (end > 0).then_some(end as usize),
        ));
    }

    let source = ctx.render_template(&config_str(node, "sourceTemplate", "{{agent_output}}"));
    if kind == "excel_rows" {
        // A list of rows or one row, whichever comes first: a model often wraps either in a code
        // fence or a sentence.
        let rows = super::executor::parse_json_output(&source, "any")?;
        let sheet = config_str(node, "sheet", "");
        let key = config_str(node, "keyColumn", "");
        // With an account, `path` is the link to a workbook in OneDrive or SharePoint.
        let account = config_str(node, "connection", "");
        return match account.trim() {
            "" => crate::tools::excel_rows::write_rows(workspace, &path, &sheet, &key, rows).await,
            account => {
                crate::tools::excel_rows::write_remote_rows(account, &path, &sheet, &key, rows)
                    .await
            }
        };
    }
    let template =
        ctx.render_template(&config_str(node, "templatePath", "").replace("{{run_id}}", run_id));
    if matches!(kind, "create_word" | "create_excel") && !template.trim().is_empty() {
        let data = super::executor::parse_json_output(&source, "object")?;
        let allow_missing = node
            .data
            .config
            .get("allowMissing")
            .and_then(Value::as_bool)
            == Some(true);
        return crate::tools::templates::fill_template(
            workspace,
            template.trim(),
            &path,
            data,
            allow_missing,
        )
        .await;
    }
    if matches!(kind, "create_excel" | "create_csv") {
        let rows = super::executor::parse_json_output(&source, "array")?;
        let columns: Vec<&str> = node
            .data
            .config
            .get("columnKeys")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .lines()
            .map(str::trim)
            .filter(|column| !column.is_empty())
            .collect();
        let format = if kind == "create_csv" {
            crate::tools::spreadsheet::TableFormat::Csv(
                crate::tools::spreadsheet::Separator::parse(&config_str(node, "separator", ","))?,
            )
        } else {
            crate::tools::spreadsheet::TableFormat::Excel
        };
        return crate::tools::spreadsheet::create_table(
            workspace,
            &path,
            rows,
            Some(serde_json::json!(columns)),
            format,
        )
        .await;
    }
    let format = if kind == "create_word" { "docx" } else { "pdf" };
    // An upstream JSON object keeps the structured {title, sections} form; anything else is
    // Markdown, which is what models write best.
    if !source.trim_start().starts_with('{') {
        return crate::tools::report::create_report_from_markdown(
            workspace, &path, format, &source,
        )
        .await;
    }
    let content = super::executor::parse_json_output(&source, "object")?;
    crate::tools::report::create_report(workspace, &path, format, content).await
}
