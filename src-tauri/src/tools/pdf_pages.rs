//! Renders the pages of a PDF as PNG images, so a vision model can read scans and layouts that
//! text extraction loses. Rendering is done by `pdftoppm` (Poppler), an external program that is
//! only run, never linked; set `LOORS_PDFTOPPM` to its path if it is not on `PATH`. In the
//! container image it is installed with `poppler-utils`.
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const MAX_PAGES: usize = 100;
const MAX_PDF_BYTES: u64 = 100 * 1024 * 1024;
const RENDER_TIMEOUT: Duration = Duration::from_secs(180);

fn binary() -> String {
    std::env::var("LOORS_PDFTOPPM")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| "pdftoppm".to_string())
}

/// The arguments for one render. `last == 0` means up to the page cap.
pub fn build_args(dpi: u32, first: usize, last: usize, pdf: &Path, prefix: &Path) -> Vec<String> {
    let first = first.max(1);
    let last = if last == 0 || last < first {
        first + MAX_PAGES - 1
    } else {
        last.min(first + MAX_PAGES - 1)
    };
    vec![
        "-png".into(),
        "-r".into(),
        dpi.clamp(50, 300).to_string(),
        "-f".into(),
        first.to_string(),
        "-l".into(),
        last.to_string(),
        pdf.to_string_lossy().into_owned(),
        prefix.to_string_lossy().into_owned(),
    ]
}

/// `page-3.png` / `page-003.png` → 3.
fn page_number(file: &str) -> Option<usize> {
    file.strip_suffix(".png")?.rsplit('-').next()?.parse().ok()
}

/// The PNGs a render left in `dir`, in page order.
pub fn rendered_pages(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut pages: Vec<(usize, PathBuf)> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            let meta = std::fs::symlink_metadata(e.path()).ok()?;
            (meta.is_file() && name.starts_with("page-"))
                .then(|| page_number(&name).map(|n| (n, e.path())))
                .flatten()
        })
        .collect();
    pages.sort_by_key(|(n, _)| *n);
    pages.into_iter().map(|(_, p)| p).collect()
}

async fn render_with(
    program: &str,
    workspace: &str,
    pdf: &str,
    out_dir: &str,
    dpi: u32,
    first: usize,
    last: usize,
) -> Result<Vec<String>, String> {
    if !Path::new(pdf)
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
    {
        return Err("Only .pdf files can be rendered as page images".into());
    }
    if last != 0 && last < first {
        return Err(format!(
            "The last page ({last}) comes before the first one ({first})"
        ));
    }
    let source = super::resolve_safe_path(workspace, pdf)?;
    let meta = std::fs::metadata(&source).map_err(|e| format!("Cannot open the PDF: {e}"))?;
    if !meta.is_file() || meta.len() > MAX_PDF_BYTES {
        return Err("The PDF is not a file or is larger than 100 MiB".into());
    }
    let target = super::resolve_safe_path(workspace, out_dir)?;
    std::fs::create_dir_all(&target).map_err(|e| format!("Cannot create the pages folder: {e}"))?;
    let staging = tempfile::Builder::new()
        .prefix(".render-")
        .tempdir_in(&target)
        .map_err(|e| format!("Cannot prepare a pages folder: {e}"))?;
    let args = build_args(dpi, first, last, &source, &staging.path().join("page"));
    let mut command = crate::host_env::host(tokio::process::Command::new(program));
    command
        .args(&args)
        .kill_on_drop(true)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped());
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    let child = command.spawn().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            format!("Rendering pages needs pdftoppm (Poppler: `apt install poppler-utils`, or set LOORS_PDFTOPPM to its path); '{program}' was not found")
        } else {
            format!("Cannot run {program}: {e}")
        }
    })?;
    let output = tokio::time::timeout(RENDER_TIMEOUT, child.wait_with_output())
        .await
        .map_err(|_| "Rendering the pages took too long".to_string())?
        .map_err(|e| format!("Rendering failed: {e}"))?;
    if !output.status.success() {
        let why: String = String::from_utf8_lossy(&output.stderr)
            .trim()
            .chars()
            .take(300)
            .collect();
        return Err(format!("pdftoppm could not render the PDF: {why}"));
    }
    let root = super::resolve_safe_path(workspace, ".")?;
    let pages: Vec<String> = rendered_pages(staging.path())
        .into_iter()
        .map(|p| {
            p.strip_prefix(&root)
                .unwrap_or(&p)
                .to_string_lossy()
                .replace('\\', "/")
        })
        .collect();
    if pages.is_empty() {
        return Err("No pages were rendered (is the page range inside the document?)".into());
    }
    let _ = staging.keep();
    Ok(pages)
}

/// Renders pages `first..=last` (0 = all, up to 100) of a PDF inside the workspace into `out_dir`
/// and returns their paths relative to the workspace, in page order.
pub(crate) async fn render_pdf_pages(
    workspace: &str,
    pdf: &str,
    out_dir: &str,
    dpi: u32,
    first: usize,
    last: usize,
) -> Result<Vec<String>, String> {
    render_with(&binary(), workspace, pdf, out_dir, dpi, first, last).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_clamp_resolution_and_page_range() {
        let a = build_args(10, 0, 0, Path::new("in.pdf"), Path::new("out/page"));
        assert_eq!(
            a[..8],
            ["-png", "-r", "50", "-f", "1", "-l", "100", "in.pdf"]
        );
        assert_eq!(
            build_args(999, 3, 5, Path::new("a"), Path::new("b"))[2..7],
            ["300", "-f", "3", "-l", "5"]
        );
        assert_eq!(
            build_args(150, 5, 2, Path::new("a"), Path::new("b"))[4..7],
            ["5", "-l", "104"]
        );
        assert_eq!(
            build_args(150, 1, 5000, Path::new("a"), Path::new("b"))[6],
            "100"
        );
    }

    #[test]
    fn pages_are_listed_in_numeric_order_whatever_the_padding() {
        let dir = tempfile::tempdir().unwrap();
        for name in [
            "page-10.png",
            "page-2.png",
            "page-001.png",
            "other.png",
            "page-x.png",
            "page-3.txt",
        ] {
            std::fs::write(dir.path().join(name), "x").unwrap();
        }
        let names: Vec<String> = rendered_pages(dir.path())
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["page-001.png", "page-2.png", "page-10.png"]);
    }

    #[tokio::test]
    async fn a_missing_renderer_or_a_bad_path_is_explained_instead_of_failing_silently() {
        let ws = tempfile::tempdir().unwrap();
        std::fs::write(ws.path().join("a.pdf"), "%PDF-1.4").unwrap();
        std::fs::write(ws.path().join("a.txt"), "x").unwrap();
        std::fs::create_dir_all(ws.path().join("pages")).unwrap();
        std::fs::write(ws.path().join("pages/page-1.png"), "previous render").unwrap();
        let root = ws.path().to_str().unwrap();
        let err = render_with("loors-no-such-renderer", root, "a.pdf", "pages", 150, 0, 0)
            .await
            .unwrap_err();
        assert!(
            err.contains("poppler-utils") && err.contains("was not found"),
            "{err}"
        );
        assert_eq!(
            std::fs::read(ws.path().join("pages/page-1.png")).unwrap(),
            b"previous render"
        );
        assert!(render_with("x", root, "a.txt", "pages", 150, 0, 0)
            .await
            .unwrap_err()
            .contains(".pdf"));
        assert!(render_with("x", root, "a.pdf", "pages", 150, 5, 2)
            .await
            .unwrap_err()
            .contains("comes before"));
        assert!(render_with("x", root, "../a.pdf", "pages", 150, 0, 0)
            .await
            .is_err());
        assert!(render_with("x", root, "a.pdf", "../pages", 150, 0, 0)
            .await
            .is_err());
        assert!(render_with("x", root, "missing.pdf", "pages", 150, 0, 0)
            .await
            .is_err());
    }

    /// Real Poppler: `LOORS_REAL_PDF=<file.pdf> LOORS_PDFTOPPM=<pdftoppm> cargo test real_poppler -- --ignored --nocapture`.
    #[tokio::test]
    #[ignore]
    async fn real_poppler_renders_every_page_in_order() {
        let Ok(pdf) = std::env::var("LOORS_REAL_PDF") else {
            return;
        };
        let ws = tempfile::tempdir().unwrap();
        std::fs::copy(&pdf, ws.path().join("doc.pdf")).unwrap();
        let pages = render_pdf_pages(ws.path().to_str().unwrap(), "doc.pdf", "pages", 80, 0, 0)
            .await
            .unwrap();
        println!("{pages:?}");
        assert_eq!(pages.len(), 2);
        assert!(
            pages[0].ends_with("-1.png") || pages[0].ends_with("-01.png"),
            "{pages:?}"
        );
        let bytes = std::fs::read(ws.path().join(&pages[1])).unwrap();
        assert_eq!(&bytes[1..4], b"PNG");
        let only = render_pdf_pages(ws.path().to_str().unwrap(), "doc.pdf", "pages2", 80, 2, 2)
            .await
            .unwrap();
        assert_eq!(only.len(), 1, "{only:?}");
    }
}
