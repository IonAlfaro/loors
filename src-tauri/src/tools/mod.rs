pub mod bg_tasks;
mod browser;
pub mod commands;
pub mod docs;
pub mod scheduler;
pub(crate) mod report;
pub(crate) mod spreadsheet;
pub(crate) mod templates;
pub(crate) mod pdf_pages;

pub use bg_tasks::{get_bg_task_status, kill_bg_task, start_bg_task};
#[cfg(feature = "desktop")]
pub use browser::BrowserInteractResponse;
pub use browser::{
    browser_interact, set_browser_frame_listener, set_browser_screencast_listener,
    shutdown_browser, BrowserInteractRequest,
};
pub use scheduler::{cancel_scheduled_task, list_scheduled_tasks, schedule_task};

use serde_json::{json, Value};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;
use tokio::process::Command;

/// Estado de una herramienta después de su ejecución.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolStatus {
    /// La herramienta se ejecutó correctamente.
    Success,
    /// La herramienta encontró un error (parámetros, archivo no encontrado, etc.).
    Failed,
    /// La herramienta fue denegada por políticas de permisos.
    Denied,
    /// La herramienta fue cancelada explícitamente.
    Cancelled,
    /// La herramienta excedió el tiempo límite.
    Timeout,
}

/// Resultado tipado de una herramienta.
#[derive(Debug, Clone)]
pub struct ToolResult {
    pub status: ToolStatus,
    pub output: String,
    pub error: Option<String>,
    pub exit_code: Option<i32>,
    pub duration_ms: u64,
}

impl ToolStatus {
    pub fn record_status(&self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::Failed => "error",
            Self::Denied => "denied",
            Self::Cancelled => "cancelled",
            Self::Timeout => "timeout",
        }
    }
}

impl ToolResult {
    pub fn success(output: impl Into<String>) -> Self {
        Self { status: ToolStatus::Success, output: output.into(), error: None, exit_code: None, duration_ms: 0 }
    }

    fn failure(status: ToolStatus, message: impl Into<String>) -> Self {
        Self { status, output: String::new(), error: Some(message.into()), exit_code: None, duration_ms: 0 }
    }

    pub fn failed(error: impl Into<String>) -> Self { Self::failure(ToolStatus::Failed, error) }
    pub fn denied(reason: impl Into<String>) -> Self { Self::failure(ToolStatus::Denied, reason) }
    pub fn cancelled(reason: impl Into<String>) -> Self { Self::failure(ToolStatus::Cancelled, reason) }
    pub fn timeout(reason: impl Into<String>) -> Self { Self::failure(ToolStatus::Timeout, reason) }

    pub fn command(exit_code: Option<i32>, output: String) -> Self {
        let mut result = Self::success(output);
        result.exit_code = exit_code;
        if exit_code != Some(0) {
            result.status = ToolStatus::Failed;
            result.error = Some("Command did not exit successfully".into());
        }
        result
    }

    pub fn from_io_error(context: &str, error: std::io::Error) -> Self {
        let message = format!("{context}: {error}");
        if error.kind() == std::io::ErrorKind::TimedOut { Self::timeout(message) }
        else { Self::failed(message) }
    }

    pub fn with_output(mut self, output: String) -> Self {
        self.output = output;
        self
    }

    pub fn elapsed(mut self, start: Instant) -> Self {
        self.duration_ms = start.elapsed().as_millis() as u64;
        self
    }

    pub fn into_message(self) -> String {
        if self.output.is_empty() { self.error.unwrap_or_default() } else { self.output }
    }

    pub fn into_model_message(self) -> String {
        let status = self.status.record_status();
        let body = self.into_message();
        format!("[Tool status: {status}]\n{body}")
    }
}

#[cfg(test)]
mod typed_result_tests {
    use super::*;
    #[test]
    fn native_exit_status_is_independent_of_stdout() {
        let result = ToolResult::command(Some(7), "exit_code: 0\nstdout:\nhello".into());
        assert_eq!(result.exit_code, Some(7));
        assert_eq!(result.status, ToolStatus::Failed);
        let result = ToolResult::command(Some(0), "Error: denied timeout cancelled".into());
        assert_eq!(result.status, ToolStatus::Success);
        assert_eq!(ToolResult::command(None, "exit_code: 0".into()).status, ToolStatus::Failed);
    }
    #[test]
    fn timeout_and_non_process_success_have_no_fabricated_exit_code() {
        assert_eq!(ToolResult::timeout("timeout").exit_code, None);
        assert_eq!(ToolResult::success("data").exit_code, None);
        assert_eq!(ToolResult::cancelled("cancelled").exit_code, None);
    }
}

const IGNORED_DIRS: &[&str] = &[
    ".git",
    "node_modules",
    "target",
    "dist",
    "build",
    ".next",
    "__pycache__",
];

pub fn tool_definitions(enabled: &[String]) -> Vec<Value> {
    let has = |name: &str| enabled.iter().any(|t| t == name);
    let mut defs = Vec::new();

    if has("list_files") {
        defs.push(json!({
            "type": "function",
            "function": {
                "name": "list_files",
                "description": "Lista archivos y directorios dentro del workspace.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "Ruta relativa (por defecto '.')" },
                        "recursive": { "type": "boolean", "description": "Si true, lista subcarpetas ignorando node_modules/target/.git" }
                    }
                }
            }
        }));
    }

    if has("find_files") {
        defs.push(json!({
            "type": "function",
            "function": {
                "name": "find_files",
                "description": "Busca archivos en el workspace cuyo nombre o ruta contenga el patrón indicado.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "pattern": { "type": "string", "description": "Subcadena o extensión (ej. '.rs', 'App.tsx', 'test')" }
                    },
                    "required": ["pattern"]
                }
            }
        }));
    }

    if has("grep_search") {
        defs.push(json!({
            "type": "function",
            "function": {
                "name": "grep_search",
                "description": "Busca texto o expresiones regulares (regex case-insensitive) en un archivo o carpeta del workspace y devuelve archivo:línea: contenido.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "pattern": { "type": "string", "description": "Texto o regex (ej. 'boundsCheck|checkBounds', 'WasmBoundsCheckValue')" },
                        "path": { "type": "string", "description": "Archivo o subcarpeta opcional donde buscar" }
                    },
                    "required": ["pattern"]
                }
            }
        }));
    }

    if has("read_file") {
        defs.push(json!({
            "type": "function",
            "function": {
                "name": "read_file",
                "description": "Lee un archivo de texto, documento (.pdf con páginas y OCR automático, .docx, .xlsx, .csv, .pptx, .odt, .epub) o imagen (.png/.jpg vía OCR) del workspace con números de línea (soporta start_line..end_line y start_page..end_page).",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "Ruta relativa del archivo" },
                        "start_line": { "type": "integer", "description": "Línea inicial (1-indexed, opcional)" },
                        "end_line": { "type": "integer", "description": "Línea final inclusiva (opcional)" },
                        "start_page": { "type": "integer", "description": "Página/slide inicial para PDF/PPTX/EPUB (1-indexed, opcional)" },
                        "end_page": { "type": "integer", "description": "Página/slide final inclusiva (opcional)" }
                    },
                    "required": ["path"]
                }
            }
        }));
    }

    if has("compare_documents") {
        defs.push(json!({
            "type": "function",
            "function": {
                "name": "compare_documents",
                "description": "Compara dos documentos o archivos del workspace (.pdf, .docx, .odt, .xlsx, .csv, .md, .txt...) y devuelve un diff estructurado multi-sección (redline) indicando cláusulas o líneas añadidas, eliminadas y modificadas con su página o sección.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path_a": { "type": "string", "description": "Ruta relativa del documento base (versión A)" },
                        "path_b": { "type": "string", "description": "Ruta relativa del documento revisado (versión B)" },
                        "context_lines": { "type": "integer", "description": "Líneas de contexto alrededor de cada cambio (por defecto 3)" }
                    },
                    "required": ["path_a", "path_b"]
                }
            }
        }));
    }

    for (name, extension) in [("create_excel", "xlsx"), ("create_csv", "csv")] {
        if !has(name) {
            continue;
        }
        defs.push(json!({
            "type": "function",
            "function": {
                "name": name,
                "description": format!("Crea un archivo .{extension} nuevo en el workspace a partir de una lista de objetos JSON. Devuelve la ruta relativa del archivo."),
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": format!("Ruta relativa del nuevo archivo .{extension}") },
                        "rows": { "type": "array", "items": { "type": "object", "additionalProperties": true } },
                        "columns": { "type": "array", "items": { "type": "string" }, "description": "Claves de las columnas en orden. Si se omiten, se usan todas las claves." }
                    },
                    "required": ["path", "rows"]
                }
            }
        }));
    }

    for (name, extension) in [("create_word", "docx"), ("create_pdf", "pdf")] {
        if has(name) {
            defs.push(json!({
                "type": "function",
                "function": {
                    "name": name,
                    "description": format!("Crea un informe .{extension} nuevo en el workspace y devuelve su ruta."),
                    "parameters": {
                        "type": "object",
                        "properties": {
                            "path": { "type": "string", "description": format!("Ruta relativa del nuevo archivo .{extension}") },
                            "content": {
                                "type": "object",
                                "properties": {
                                    "title": { "type": "string" },
                                    "sections": { "type": "array", "items": {
                                        "type": "object", "properties": {
                                            "heading": { "type": "string" },
                                            "paragraphs": { "type": "array", "items": { "type": "string" } },
                                            "table": { "type": "object", "properties": {
                                                "headers": { "type": "array", "items": { "type": "string" } },
                                                "rows": { "type": "array", "items": { "type": "array", "items": { "type": "string" } } }
                                            }, "required": ["headers", "rows"] }
                                        }
                                    }}
                                },
                                "required": ["title", "sections"]
                            }
                        },
                        "required": ["path", "content"]
                    }
                }
            }));
        }
    }

    if has("edit_file") {
        defs.push(json!({
            "type": "function",
            "function": {
                "name": "edit_file",
                "description": "Edita quirúrgicamente un archivo reemplazando exactamente old_text por new_text.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "Ruta relativa del archivo" },
                        "old_text": { "type": "string", "description": "Fragmento exacto existente a reemplazar" },
                        "new_text": { "type": "string", "description": "Nuevo contenido de reemplazo" }
                    },
                    "required": ["path", "old_text", "new_text"]
                }
            }
        }));
    }

    if has("write_file") {
        defs.push(json!({
            "type": "function",
            "function": {
                "name": "write_file",
                "description": "Crea o sobrescribe un archivo completo dentro del workspace.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "Ruta relativa del archivo" },
                        "content": { "type": "string", "description": "Contenido completo del archivo" }
                    },
                    "required": ["path", "content"]
                }
            }
        }));
    }

    if has("delete_file") {
        defs.push(json!({
            "type": "function",
            "function": {
                "name": "delete_file",
                "description": "Elimina un archivo dentro del workspace.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "Ruta relativa del archivo a eliminar" }
                    },
                    "required": ["path"]
                }
            }
        }));
    }

    if has("run_cmd") {
        let shell = if cfg!(target_os = "windows") { "PowerShell" } else { "sh" };
        defs.push(json!({
            "type": "function",
            "function": {
                "name": "run_cmd",
                "description": format!("Ejecuta un comando con {shell} desde la raíz del workspace. Devuelve exit_code, stdout y stderr; no hace falta cambiar de directorio ni redirigir la salida."),
                "parameters": {
                    "type": "object",
                    "properties": {
                        "command": { "type": "string", "description": "Si el usuario dio un comando exacto, usa ese texto sin añadir envoltorios." }
                    },
                    "required": ["command"]
                }
            }
        }));
    }

    if has("git_diff") {
        defs.push(json!({
            "type": "function",
            "function": {
                "name": "git_diff",
                "description": "Muestra git status y git diff actuales del workspace (o de un archivo concreto).",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "Archivo opcional para filtrar el diff" }
                    }
                }
            }
        }));
    }

    if has("web_search") {
        defs.push(json!({
            "type": "function",
            "function": {
                "name": "web_search",
                "description": "Busca información técnica, documentación o errores en Internet.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "query": { "type": "string", "description": "Consulta de búsqueda" }
                    },
                    "required": ["query"]
                }
            }
        }));
    }

    if has("fetch_url") {
        defs.push(json!({
            "type": "function",
            "function": {
                "name": "fetch_url",
                "description": "Descarga y lee el texto limpio de una URL (documentación, APIs, páginas).",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "url": { "type": "string", "description": "URL completa (https://...)" }
                    },
                    "required": ["url"]
                }
            }
        }));
    }

    if has("browser_action") {
        defs.push(json!({
            "type": "function",
            "function": {
                "name": "browser_action",
                "description": "Controla un navegador real persistente (Edge/Chrome) con puntero visual en vivo: abrir URLs, ver elementos interactivos, hacer click, hover, escribir en inputs, pulsar teclas, scroll, evaluar JS, auditar errores de consola/red y sacar screenshots.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "action": {
                            "type": "string",
                            "enum": ["goto", "snapshot", "click", "hover", "type", "press", "scroll", "evaluate", "screenshot", "close"],
                            "description": "Acción a ejecutar en el navegador"
                        },
                        "url": { "type": "string", "description": "URL a abrir (obligatorio en goto o primera acción)" },
                        "selector": { "type": "string", "description": "Selector CSS, índice '[3]' del snapshot o texto visible del botón/input" },
                        "text": { "type": "string", "description": "Texto a escribir (para type)" },
                        "key": { "type": "string", "description": "Tecla a pulsar (Enter, Tab, Escape...)" },
                        "direction": { "type": "string", "enum": ["down", "up"], "description": "Dirección del scroll" },
                        "script": { "type": "string", "description": "Código JS a ejecutar (para evaluate)" },
                        "screenshotPath": { "type": "string", "description": "Ruta relativa donde guardar captura PNG" }
                    },
                    "required": ["action"]
                }
            }
        }));
    }

    if has("code_symbols") {
        defs.push(json!({
            "type": "function",
            "function": {
                "name": "code_symbols",
                "description": "Busca definiciones (class/struct/fn/function/method) y callers de un símbolo en C++/Rust/TS/Python dentro del workspace.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "symbol": { "type": "string", "description": "Nombre del símbolo, clase o función" },
                        "path": { "type": "string", "description": "Subcarpeta opcional para acotar la búsqueda" }
                    },
                    "required": ["symbol"]
                }
            }
        }));
    }

    if has("git_log") {
        defs.push(json!({
            "type": "function",
            "function": {
                "name": "git_log",
                "description": "Muestra los últimos commits del repo (o el diff de un commit concreto con 'commit') para auditar regresiones.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "count": { "type": "integer", "description": "Número de commits a listar (por defecto 15)" },
                        "path": { "type": "string", "description": "Subcarpeta o archivo opcional" },
                        "commit": { "type": "string", "description": "Hash de commit opcional para ver git show" }
                    }
                }
            }
        }));
    }

    if has("debug_crash") {
        defs.push(json!({
            "type": "function",
            "function": {
                "name": "debug_crash",
                "description": "Ejecuta un binario o PoC con opciones de ASan/UBSan simbolizadas (ej. jsc, test binario, fuzzer target) y reporta crashes, assertions y stacktraces.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "command": { "type": "string", "description": "Comando completo a ejecutar (ej. './WebKitBuild/Debug/bin/jsc poc.js')" },
                        "timeout_sec": { "type": "integer", "description": "Timeout en segundos (por defecto 30)" }
                    },
                    "required": ["command"]
                }
            }
        }));
    }

    if has("differential_test") {
        defs.push(json!({
            "type": "function",
            "function": {
                "name": "differential_test",
                "description": "Ejecuta dos comandos (ej. intérprete vs JIT, o dos versiones) y detecta discrepancias de exit_code o stdout (differential testing).",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "cmd_a": { "type": "string", "description": "Primer comando (ej. 'jsc --useJIT=false poc.js')" },
                        "cmd_b": { "type": "string", "description": "Segundo comando (ej. 'jsc --useJIT=true poc.js')" }
                    },
                    "required": ["cmd_a", "cmd_b"]
                }
            }
        }));
    }

    if has("binary_inspect") {
        defs.push(json!({
            "type": "function",
            "function": {
                "name": "binary_inspect",
                "description": "Analiza un binario ejecutable o librería (PE .exe/.dll, ELF, Mach-O) estilo Ghidra/Reverse Engineering: cabeceras, arquitectura, secciones, entropía, imports/exports, strings, desensamblado (objdump/llvm-objdump/dumpbin) o análisis con Ghidra Headless (analyzeHeadless).",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "Ruta al binario a analizar" },
                        "mode": {
                            "type": "string",
                            "enum": ["summary", "strings", "disasm", "ghidra_headless"],
                            "description": "Modo: 'summary' (cabeceras PE/ELF/Mach-O, secciones, entropía, imports/símbolos), 'strings' (cadenas ASCII/UTF-16 con filtro opcional), 'disasm' (desensamblado de sección o símbolo), 'ghidra_headless' (ejecuta analyzeHeadless de Ghidra si está instalado)"
                        },
                        "filter": { "type": "string", "description": "Filtro opcional (para 'strings') o nombre de función/símbolo (para 'disasm')" },
                        "ghidra_script": { "type": "string", "description": "Script postScript opcional para ghidra_headless" }
                    },
                    "required": ["path"]
                }
            }
        }));
    }

    if has("sql_query") {
        defs.push(json!({
            "type": "function",
            "function": {
                "name": "sql_query",
                "description": "Ejecuta una consulta SQL en SQLite (archivo .db/.sqlite) o PostgreSQL (connection string).",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "engine": { "type": "string", "enum": ["sqlite", "postgres"], "description": "Motor de base de datos" },
                        "target": { "type": "string", "description": "Ruta relativa del .db/.sqlite o URL postgres://..." },
                        "query": { "type": "string", "description": "Consulta SQL a ejecutar" }
                    },
                    "required": ["engine", "target", "query"]
                }
            }
        }));
    }

    if has("docker_exec") {
        defs.push(json!({
            "type": "function",
            "function": {
                "name": "docker_exec",
                "description": "Ejecuta un comando de forma aislada dentro de un contenedor Docker efímero montando el workspace en /workspace.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "image": { "type": "string", "description": "Imagen Docker (ej. 'ubuntu:24.04', 'python:3.12-slim', 'node:22-alpine')" },
                        "command": { "type": "string", "description": "Comando a ejecutar dentro del contenedor" }
                    },
                    "required": ["image", "command"]
                }
            }
        }));
    }

    defs
}

pub(crate) fn workspace_root(workspace: &str) -> Result<PathBuf, String> {
    let root = if workspace.trim().is_empty() || workspace == "." {
        std::env::current_dir().map_err(|e| format!("Error obteniendo directorio actual: {e}"))?
    } else {
        PathBuf::from(workspace)
    };
    if commands::isolated_tools_required() {
        commands::authorize_workspace(&root)
    } else {
        Ok(root)
    }
}

pub(crate) fn resolve_safe_path(workspace: &str, rel: &str) -> Result<PathBuf, String> {
    let base = workspace_root(workspace)?;
    let rel_path = Path::new(rel);
    if rel_path.has_root() || matches!(rel_path.components().next(), Some(Component::Prefix(_))) {
        return Err("Solo se permiten rutas relativas dentro del workspace.".to_string());
    }
    for comp in rel_path.components() {
        if matches!(comp, Component::ParentDir) {
            return Err("Ruta rechazada: no se permite salir del workspace con '..'.".to_string());
        }
    }
    let root = base.canonicalize().map_err(|err| err.to_string())?;
    let mut resolved = root.clone();
    for component in rel_path.components() {
        let Component::Normal(part) = component else { continue };
        resolved.push(part);
        match fs::symlink_metadata(&resolved) {
            Ok(_) => {
                resolved = resolved.canonicalize().map_err(|err| err.to_string())?;
                if !resolved.starts_with(&root) {
                    return Err("Ruta rechazada: el destino queda fuera del workspace.".into());
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(err.to_string()),
        }
    }
    Ok(resolved)
}

const MAX_EDIT_BYTES: usize = 2 * 1024 * 1024;
// Serialize native file mutations made by this Loors process. External writers
// do not participate; this is not a cross-process locking guarantee.
static WORKSPACE_MUTATIONS: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn read_editable_file(path: &Path) -> std::io::Result<String> {
    use std::io::Read;
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_file() || meta.len() > MAX_EDIT_BYTES as u64 {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "Not a regular file or exceeds edit limit"));
    }
    let mut content = String::new();
    fs::File::open(path)?.take(MAX_EDIT_BYTES as u64 + 1).read_to_string(&mut content)?;
    if content.len() > MAX_EDIT_BYTES {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "File exceeds edit limit"));
    }
    Ok(content)
}

fn atomic_write_workspace_file(path: &Path, content: &str) -> std::io::Result<()> {
    atomic_write_workspace_file_checked(path, content, None)
}

fn atomic_write_workspace_file_checked(path: &Path, content: &str, expected: Option<&str>) -> std::io::Result<()> {
    use std::io::Write;
    if content.len() > MAX_EDIT_BYTES {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "Content exceeds 2 MiB limit"));
    }
    let permissions = match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => Some(meta.permissions()),
        Ok(_) => return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "Not a regular file")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e),
    };
    let parent = path.parent().ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "Missing parent"))?;
    fs::create_dir_all(parent)?;
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    temp.write_all(content.as_bytes())?;
    if let Some(permissions) = permissions {
        #[cfg(unix)]
        let permissions = {
            use std::os::unix::fs::PermissionsExt;
            // Do not copy setuid, setgid or sticky bits to replacement files.
            fs::Permissions::from_mode(permissions.mode() & 0o777)
        };
        temp.as_file().set_permissions(permissions)?;
    }
    temp.as_file().sync_all()?;
    if let Some(expected) = expected {
        // Detect changes made since edit_file read the original. There is
        // still a small race with writers outside Loors before persist.
        if read_editable_file(path)? != expected {
            return Err(std::io::Error::new(std::io::ErrorKind::WouldBlock,
                "File changed during edit; read it again before retrying"));
        }
    }
    temp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

#[cfg(test)]
#[test]
fn checked_atomic_edit_rejects_stale_content() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("file.txt");
    fs::write(&path, "newer external content").unwrap();
    assert!(atomic_write_workspace_file_checked(&path, "replacement", Some("stale")).is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), "newer external content");
    atomic_write_workspace_file_checked(&path, "replacement", Some("newer external content")).unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), "replacement");
}

pub fn capture_file_state(workspace: &str, rel_path: &str) -> Result<(PathBuf, Option<String>), String> {
    if commands::isolated_tools_required() { return Err("Direct snapshots disabled in isolated tools mode".into()); }
    let abs = resolve_safe_path(workspace, rel_path)?;
    let existing = match fs::metadata(&abs) {
        Ok(m) if m.is_file() && m.len() <= 2 * 1024 * 1024 => Some(read_editable_file(&abs).map_err(|e| e.to_string())?),
        Ok(_) => return Err("Cannot snapshot non-regular or oversized file".into()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e.to_string()),
    };
    Ok((abs, existing))
}

// An absent file has a distinct fingerprint from an empty file.
pub(crate) fn file_state_fingerprint(content: Option<&str>) -> String {
    use sha2::{Digest, Sha256};
    match content {
        Some(text) => format!("sha256:{}", hex::encode(Sha256::digest(text.as_bytes()))),
        None => "missing".into(),
    }
}

pub(crate) fn restore_file_state(workspace: &str, rel: &str, expected: &str, previous: Option<&str>) -> Result<(), String> {
    use std::io::Write;
    if commands::isolated_tools_required() {
        return Err("Direct restoration disabled in isolated mode".into());
    }
    let _guard = WORKSPACE_MUTATIONS.lock().map_err(|_| "File mutation lock poisoned")?;
    let (path, current) = capture_file_state(workspace, rel)?;
    if file_state_fingerprint(current.as_deref()) != expected {
        return Err("Cannot undo: the file changed after this operation".into());
    }
    match (current.as_deref(), previous) {
        (Some(current), Some(previous)) => atomic_write_workspace_file_checked(&path, previous, Some(current)).map_err(|e| e.to_string()),
        (None, Some(previous)) => {
            if previous.len() > MAX_EDIT_BYTES { return Err("Snapshot exceeds size limit".into()); }
            let parent = path.parent().ok_or("Missing file parent")?;
            // No parent creation and no overwriting a newly created file.
            let mut temp = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
            temp.write_all(previous.as_bytes()).map_err(|e| e.to_string())?;
            temp.as_file().sync_all().map_err(|e| e.to_string())?;
            temp.persist_noclobber(&path).map_err(|e| e.error.to_string())?;
            Ok(())
        }
        (Some(current), None) => {
            if read_editable_file(&path).map_err(|e| e.to_string())? != current {
                return Err("Cannot undo: file changed during restoration".into());
            }
            fs::remove_file(&path).map_err(|e| e.to_string())
        }
        (None, None) => Err("No file change to undo".into()),
    }
}

#[cfg(test)]
#[test]
fn restore_file_state_rejects_newer_content_and_recreated_files() {
    let dir = tempfile::tempdir().unwrap();
    let workspace = dir.path().to_str().unwrap();
    let path = dir.path().join("file.txt");
    fs::write(&path, "newer").unwrap();
    assert!(restore_file_state(workspace, "file.txt", &file_state_fingerprint(Some("old edit")), Some("original")).is_err());
    assert!(restore_file_state(workspace, "file.txt", "missing", Some("original")).is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), "newer");
    restore_file_state(workspace, "file.txt", &file_state_fingerprint(Some("newer")), Some("original")).unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), "original");
}

pub fn compute_compact_diff(
    old: Option<&str>,
    new: Option<&str>,
    rel_path: &str,
) -> (String, usize, usize) {
    let old_lines: Vec<&str> = old.map(|s| s.lines().collect()).unwrap_or_default();
    let new_lines: Vec<&str> = new.map(|s| s.lines().collect()).unwrap_or_default();

    let mut prefix = 0usize;
    while prefix < old_lines.len()
        && prefix < new_lines.len()
        && old_lines[prefix] == new_lines[prefix]
    {
        prefix += 1;
    }

    let mut suffix = 0usize;
    while suffix + prefix < old_lines.len()
        && suffix + prefix < new_lines.len()
        && old_lines[old_lines.len() - 1 - suffix] == new_lines[new_lines.len() - 1 - suffix]
    {
        suffix += 1;
    }

    let old_mid_end = old_lines.len().saturating_sub(suffix);
    let new_mid_end = new_lines.len().saturating_sub(suffix);
    let removed = old_mid_end.saturating_sub(prefix);
    let added = new_mid_end.saturating_sub(prefix);

    let ctx_start = prefix.saturating_sub(2);
    let ctx_old_end = (old_mid_end + 2).min(old_lines.len());
    let ctx_new_end = (new_mid_end + 2).min(new_lines.len());

    let mut diff = format!("--- a/{rel_path}\n+++ b/{rel_path}\n");
    for l in &old_lines[ctx_start..prefix] {
        diff.push_str(&format!("  {l}\n"));
    }
    for l in old_lines[prefix..old_mid_end].iter().take(40) {
        diff.push_str(&format!("- {l}\n"));
    }
    if removed > 40 {
        diff.push_str(&format!("- ... (+{} líneas eliminadas)\n", removed - 40));
    }
    for l in new_lines[prefix..new_mid_end].iter().take(40) {
        diff.push_str(&format!("+ {l}\n"));
    }
    if added > 40 {
        diff.push_str(&format!("+ ... (+{} líneas añadidas)\n", added - 40));
    }
    for l in &new_lines[new_mid_end..ctx_new_end] {
        if ctx_old_end > old_mid_end || !l.is_empty() {
            diff.push_str(&format!("  {l}\n"));
        }
    }

    if diff.len() > 4000 {
        let end = diff.floor_char_boundary(4000);
        diff = format!("{}\n... [diff truncado]", &diff[..end]);
    }

    (diff.trim_end().to_string(), added, removed)
}

pub async fn execute_tool_cancellable(
    workspace: &str,
    name: &str,
    args: &Value,
    cancel: Option<&Arc<AtomicBool>>,
) -> String {
    execute_tool_result_cancellable(workspace, name, args, cancel).await.into_message()
}

fn validate_tool_input(name: &str, args: &Value) -> Result<(), String> {
    if name.is_empty() || name.len() > 256 || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-') {
        return Err("Invalid tool name".into());
    }
    if !args.is_object() { return Err("Tool arguments must be a JSON object".into()); }
    let mut pending = vec![(args, 0usize)];
    let mut nodes = 0usize;
    let mut bytes = 0usize;
    while let Some((value, depth)) = pending.pop() {
        nodes += 1;
        if depth > 32 || nodes > 16384 { return Err("Tool argument complexity exceeds limit".into()); }
        match value {
            Value::String(s) => bytes = bytes.saturating_add(s.len()),
            Value::Object(map) => {
                if map.len() > 16384usize.saturating_sub(pending.len()) { return Err("Too many tool arguments".into()); }
                for (key, child) in map { bytes = bytes.saturating_add(key.len()); pending.push((child, depth + 1)); }
            }
            Value::Array(items) => {
                if items.len() > 16384usize.saturating_sub(pending.len()) { return Err("Too many tool arguments".into()); }
                pending.extend(items.iter().map(|child| (child, depth + 1)));
            }
            _ => {}
        }
        if bytes > 1024 * 1024 { return Err("Tool argument size exceeds limit".into()); }
    }
    Ok(())
}

pub(crate) fn isolated_dispatch_allowed(name: &str) -> bool {
    // Windows host Job Objects are not a filesystem sandbox. Its broker is
    // exposed separately by the desktop agent and never by generic dispatch.
    (cfg!(any(target_os = "linux", target_os = "macos"))
        && matches!(name, "run_cmd" | "debug_crash" | "differential_test"))
        || (cfg!(target_os = "linux") && matches!(name, "read_file" | "write_file" | "list_files" | "find_files" | "grep_search" | "edit_file" | "delete_file"))
        || (cfg!(windows) && matches!(name, "read_file" | "list_files" | "find_files" | "grep_search"))
}

fn enforce_isolated_dispatch(name: &str) -> Result<(), String> {
    if commands::isolated_tools_required() && !isolated_dispatch_allowed(name) {
        return Err("Tool disabled by isolated tools policy".into());
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn isolated_dispatch_rejects_alternative_host_tools() {
    for name in ["sql_query", "docker_exec", "browser_action", "binary_inspect",
        "git_diff", "git_log", "fetch_url", "web_search", "unknown"] {
        assert!(!isolated_dispatch_allowed(name));
    }
    assert_eq!(isolated_dispatch_allowed("run_cmd"), cfg!(any(target_os = "linux", target_os = "macos")));
    assert!(!isolated_dispatch_allowed("run_isolated_cmd"));
    assert_eq!(isolated_dispatch_allowed("debug_crash"), cfg!(any(target_os = "linux", target_os = "macos")));
    assert_eq!(isolated_dispatch_allowed("differential_test"), cfg!(any(target_os = "linux", target_os = "macos")));
    assert_eq!(isolated_dispatch_allowed("read_file"), cfg!(any(target_os = "linux", windows)));
    for name in ["list_files", "find_files", "grep_search"] {
        assert_eq!(isolated_dispatch_allowed(name), cfg!(any(target_os = "linux", windows)));
    }
    assert_eq!(isolated_dispatch_allowed("write_file"), cfg!(target_os = "linux"));
    assert_eq!(isolated_dispatch_allowed("edit_file"), cfg!(target_os = "linux"));
    assert_eq!(isolated_dispatch_allowed("delete_file"), cfg!(target_os = "linux"));
}

pub(crate) async fn execute_tool_result_cancellable(
    workspace: &str,
    name: &str,
    args: &Value,
    cancel: Option<&Arc<AtomicBool>>,
) -> ToolResult {
    let start = Instant::now();
    if let Err(error) = enforce_isolated_dispatch(name) {
        return ToolResult::denied(format!("Error: {error}")).elapsed(start);
    }
    if commands::isolated_tools_required() {
        if let Err(error) = workspace_root(workspace) {
            return ToolResult::denied(format!("Error: {error}")).elapsed(start);
        }
    }
    if let Err(error) = validate_tool_input(name, args) {
        return ToolResult::failed(format!("Error: {error}")).elapsed(start);
    }
    let execute = execute_tool_typed(workspace, name, args);
    let result = if let Some(flag) = cancel {
        if flag.load(Ordering::SeqCst) {
            return ToolResult::cancelled(format!("Herramienta '{name}' cancelada por el usuario.")).elapsed(start);
        }
        tokio::select! {
            biased;
            res = execute => res,
            _ = async {
                while !flag.load(Ordering::SeqCst) {
                    tokio::time::sleep(std::time::Duration::from_millis(90)).await;
                }
            } => ToolResult::cancelled(format!("Herramienta '{name}' cancelada; comprueba el estado antes de reintentar.")),
        }
    } else { execute.await };
    result.elapsed(start)
}

fn typed_read(result: Result<String, String>) -> ToolResult {
    match result {
        Ok(output) => ToolResult::success(output),
        Err(error) if error.starts_with("Ruta rechazada:") => ToolResult::denied(error),
        Err(error) => ToolResult::failed(error),
    }
}

fn typed_json_result(output: String, success_key: &str) -> ToolResult {
    let success = serde_json::from_str::<Value>(&output).ok().is_some_and(|value| {
        if success_key == "ok" { value.get("ok").and_then(Value::as_bool) == Some(true) }
        else { value.get(success_key).and_then(Value::as_str).is_some_and(|path| !path.is_empty()) }
    });
    if success { ToolResult::success(output) }
    else { ToolResult::failed(output) }
}

async fn execute_file_tool(workspace: &str, name: &str, args: &Value) -> ToolResult {
    match name {
        "list_files" => {
            let rel = args.get("path").and_then(|v| v.as_str()).unwrap_or(".");
            let recursive = args
                .get("recursive")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            #[cfg(any(target_os = "linux", windows))]
            if commands::isolated_tools_required() {
                return match workspace_root(workspace).and_then(|root| isolated_list_paths(&root, Path::new(rel), recursive, if recursive { 250 } else { 200 })) {
                    Ok((names, partial)) => ToolResult::success(isolated_listing_output(names, partial)),
                    Err(e) => ToolResult::failed(format!("Error: {e}")),
                };
            }
            match resolve_safe_path(workspace, rel) {
                Ok(dir) => {
                    if recursive {
                        let mut out = Vec::new();
                        walk_files(&dir, &dir, &mut out, 0, 250);
                        out.sort();
                        ToolResult::success(out.join("\n"))
                    } else {
                        match fs::read_dir(&dir) {
                            Ok(entries) => {
                                let mut names: Vec<String> = entries
                                    .flatten()
                                    .map(|e| {
                                        let suffix = if e.path().is_dir() { "/" } else { "" };
                                        format!("{}{}", e.file_name().to_string_lossy(), suffix)
                                    })
                                    .collect();
                                names.sort();
                                names.truncate(200);
                                ToolResult::success(names.join("\n"))
                            }
                            Err(e) => ToolResult::failed(format!("Error listando '{}': {e}", rel)),
                        }
                    }
                }
                Err(e) => typed_read(Err(e)),
            }
        }

        "find_files" => {
            let Some(pattern) = args.get("pattern").and_then(|v| v.as_str()) else {
                return ToolResult::failed("Falta el parámetro obligatorio 'pattern'.");
            };
            let needle = pattern.to_lowercase();
            #[cfg(any(target_os = "linux", windows))]
            if commands::isolated_tools_required() {
                return match workspace_root(workspace).and_then(|root| isolated_list_paths(&root, Path::new("."), true, 1500)) {
                    Ok((names, partial)) => {
                        let mut matches: Vec<_> = names.into_iter().filter(|name| name.to_lowercase().contains(&needle)).collect();
                        let partial = partial || matches.len() > 100;
                        matches.truncate(100);
                        ToolResult::success(isolated_listing_output(matches, partial))
                    }
                    Err(e) => ToolResult::failed(format!("Error: {e}")),
                };
            }
            match workspace_root(workspace) {
                Ok(root) => {
                    let mut all = Vec::new();
                    if let Err(error) = fs::read_dir(&root) {
                        return ToolResult::failed(format!("Error listando el workspace: {error}"));
                    }
                    walk_files(&root, &root, &mut all, 0, 1500);
                    let matches: Vec<String> = all
                        .into_iter()
                        .filter(|p| p.to_lowercase().contains(&needle))
                        .take(100)
                        .collect();
                    if matches.is_empty() {
                        ToolResult::success(format!("No se encontraron archivos que coincidan con '{pattern}'.") )
                    } else {
                        ToolResult::success(matches.join("\n"))
                    }
                }
                Err(e) => typed_read(Err(e)),
            }
        }

        "grep_search" => {
            let Some(pattern) = args.get("pattern").and_then(|v| v.as_str()) else {
                return ToolResult::failed("Falta el parámetro obligatorio 'pattern'.");
            };
            let rel = args.get("path").and_then(|v| v.as_str()).unwrap_or(".");
            #[cfg(any(target_os = "linux", windows))]
            if commands::isolated_tools_required() {
                let root = match workspace_root(workspace) {
                    Ok(root) => root,
                    Err(e) => return ToolResult::failed(format!("Error: {e}")),
                };
                let path = PathBuf::from(rel);
                let pattern = pattern.to_owned();
                return match tokio::task::spawn_blocking(move || isolated_grep(&root, &path, &pattern)).await {
                    Ok(Ok(output)) => ToolResult::success(output),
                    Ok(Err(e)) => ToolResult::failed(format!("Error: {e}")),
                    Err(_) => ToolResult::failed("Error: isolated search worker failed"),
                };
            }
            let compiled_re = regex::RegexBuilder::new(pattern)
                .case_insensitive(true)
                .build()
                .ok();
            let needle_lower = pattern.to_lowercase();

            match resolve_safe_path(workspace, rel) {
                Ok(target_path) => {
                    let file_pairs: Vec<(String, PathBuf)> = if target_path.is_file() {
                        vec![(rel.to_string(), target_path)]
                    } else {
                        let mut files = Vec::new();
                        walk_files(&target_path, &target_path, &mut files, 0, 1500);
                        files
                            .into_iter()
                            .map(|f| {
                                let full = target_path.join(&f);
                                (f, full)
                            })
                            .collect()
                    };

                    let mut hits = Vec::new();
                    let mut rich_docs_scanned = 0usize;
                    for (display_name, full) in file_pairs {
                        if hits.len() >= 80 {
                            break;
                        }
                        let Ok(meta) = fs::metadata(&full) else {
                            continue;
                        };
                        if !meta.is_file() {
                            continue;
                        }
                        let ext = full
                            .extension()
                            .and_then(|e| e.to_str())
                            .map(|s| s.to_lowercase())
                            .unwrap_or_default();
                        let is_rich = docs::is_rich_document_ext(&ext);
                        let content = if is_rich {
                            if rich_docs_scanned >= 40 || meta.len() > docs::MAX_DOCUMENT_FILE_SIZE {
                                continue;
                            }
                            rich_docs_scanned += 1;
                            let Ok(extracted) = docs::read_document_or_text(&full).await else {
                                continue;
                            };
                            extracted
                        } else {
                            if meta.len() > 1024 * 1024 {
                                continue;
                            }
                            let Ok(raw) = fs::read_to_string(&full) else {
                                continue;
                            };
                            raw
                        };
                        let mut current_page_tag: Option<String> = None;
                        for (idx, line) in content.lines().enumerate() {
                            let trimmed = line.trim();
                            if is_rich && (trimmed.starts_with("--- [Página ") || trimmed.starts_with("## Slide ")) {
                                current_page_tag = Some(
                                    trimmed
                                        .trim_start_matches("---")
                                        .trim_end_matches("---")
                                        .trim()
                                        .to_string(),
                                );
                            }
                            let matched = match &compiled_re {
                                Some(re) => re.is_match(line),
                                None => line.to_lowercase().contains(&needle_lower),
                            };
                            if matched {
                                let preview: String = trimmed.chars().take(2048).collect();
                                if let Some(ref ptag) = current_page_tag {
                                    hits.push(format!("{}:{}: {} {}", display_name, idx + 1, ptag, preview));
                                } else {
                                    hits.push(format!("{}:{}: {}", display_name, idx + 1, preview));
                                }
                                if hits.len() >= 80 {
                                    break;
                                }
                            }
                        }
                    }
                    if hits.is_empty() {
                        ToolResult::success(format!("Sin coincidencias para '{pattern}'.") )
                    } else {
                        ToolResult::success(hits.join("\n"))
                    }
                }
                Err(e) => typed_read(Err(e)),
            }
        }

        "edit_file" => {
            let Some(rel) = args.get("path").and_then(|v| v.as_str()) else {
                return ToolResult::failed("Falta el parámetro obligatorio 'path'.");
            };
            let Some(old_text) = args.get("old_text").and_then(|v| v.as_str()) else {
                return ToolResult::failed("Falta el parámetro obligatorio 'old_text'.");
            };
            let Some(new_text) = args.get("new_text").and_then(|v| v.as_str()) else {
                return ToolResult::failed("Falta el parámetro obligatorio 'new_text'.");
            };

            #[cfg(target_os = "linux")]
            if commands::isolated_tools_required() {
                return match isolated_mutate_text(workspace, rel, "edit", old_text, new_text).await {
                    Ok(_) => ToolResult::success(format!("Archivo '{rel}' editado correctamente.")),
                    Err(e) => ToolResult::failed(format!("Error: {e}")),
                };
            }
            let _mutation = match WORKSPACE_MUTATIONS.lock() {
                Ok(guard) => guard,
                Err(_) => return ToolResult::failed("Error: file mutation lock poisoned"),
            };
            if old_text.is_empty() { return ToolResult::failed("Error: old_text must not be empty"); }
            match resolve_safe_path(workspace, rel) {
                Ok(path) => match read_editable_file(&path) {
                    Ok(content) => {
                        let Some((updated, match_line)) = apply_fuzzy_edit(&content, old_text, new_text) else {
                            return ToolResult::failed(format!(
                                "No se encontró el bloque 'old_text' en '{rel}' (ni con normalización CRLF ni por líneas). Lee el archivo primero con read_file."
                            ));
                        };
                        match atomic_write_workspace_file_checked(&path, &updated, Some(&content)) {
                            Ok(_) => {
                                let lines: Vec<&str> = updated.lines().collect();
                                let new_line_count = new_text.lines().count().max(1);
                                let snippet_start = match_line.saturating_sub(4);
                                let snippet_end = (match_line + new_line_count + 5).min(lines.len());
                                let snippet: String = lines[snippet_start..snippet_end]
                                    .iter()
                                    .enumerate()
                                    .map(|(i, l)| format!("{:>4} | {l}", snippet_start + i + 1))
                                    .collect::<Vec<_>>()
                                    .join("\n");
                                ToolResult::success(format!(
                                    "Archivo '{rel}' editado correctamente.\nLíneas actualizadas ({}..{}):\n{snippet}",
                                    snippet_start + 1,
                                    snippet_end
                                ))
                            }
                            Err(e) => ToolResult::failed(format!("Error guardando '{rel}': {e}")),
                        }
                    }
                    Err(e) => ToolResult::failed(format!("Error leyendo '{}': {e}", rel)),
                },
                Err(e) => typed_read(Err(e)),
            }
        }

        "write_file" => {
            let Some(rel) = args.get("path").and_then(|v| v.as_str()) else {
                return ToolResult::failed("Falta el parámetro obligatorio 'path'.");
            };
            let Some(content) = args.get("content").and_then(|v| v.as_str()) else {
                return ToolResult::failed("Falta el parámetro obligatorio 'content'.");
            };
            let _mutation = match WORKSPACE_MUTATIONS.lock() {
                Ok(guard) => guard,
                Err(_) => return ToolResult::failed("Error: file mutation lock poisoned"),
            };
            #[cfg(target_os = "linux")]
            if commands::isolated_tools_required() {
                let result = workspace_root(workspace)
                    .and_then(|root| isolated_create_text(&root, Path::new(rel), content));
                return match result {
                    Ok(()) => ToolResult::success(format!("Archivo '{rel}' creado ({} bytes).", content.len())),
                    Err(e) => ToolResult::failed(format!("Error: {e}")),
                };
            }
            match resolve_safe_path(workspace, rel) {
                Ok(path) => {
                    match atomic_write_workspace_file(&path, content) {
                        Ok(_) => ToolResult::success(format!("Archivo '{}' escrito ({} bytes).", rel, content.len())),
                        Err(e) => ToolResult::failed(format!("Error escribiendo '{}': {e}", rel)),
                    }
                }
                Err(e) => typed_read(Err(e)),
            }
        }

        "delete_file" => {
            let Some(rel) = args.get("path").and_then(|v| v.as_str()) else {
                return ToolResult::failed("Falta el parámetro obligatorio 'path'.");
            };
            #[cfg(target_os = "linux")]
            if commands::isolated_tools_required() {
                return match isolated_mutate_text(workspace, rel, "delete", "", "").await {
                    Ok(_) => ToolResult::success(format!("Archivo '{rel}' eliminado.")),
                    Err(e) => ToolResult::failed(format!("Error: {e}")),
                };
            }
            let _mutation = match WORKSPACE_MUTATIONS.lock() {
                Ok(guard) => guard,
                Err(_) => return ToolResult::failed("Error: file mutation lock poisoned"),
            };
            match resolve_safe_path(workspace, rel) {
                Ok(path) if path.is_file() => match fs::remove_file(&path) {
                    Ok(_) => ToolResult::success(format!("Archivo '{rel}' eliminado.")),
                    Err(e) => ToolResult::failed(format!("Error eliminando '{rel}': {e}")),
                },
                Ok(_) => ToolResult::failed("Error: deletion requires a regular file"),
                Err(e) => typed_read(Err(e)),
            }
        }

        _ => ToolResult::failed("Unknown file tool"),
    }
}

#[cfg(windows)]
pub(crate) fn isolated_list_paths(root: &Path, requested: &Path, recursive: bool, limit: usize) -> Result<(Vec<String>, bool), String> {
    commands::windows_readonly_list(root, requested, recursive, limit)
}

#[cfg(windows)]
pub(crate) fn isolated_read_text_with_limit(root: &Path, requested: &Path, limit: u64) -> Result<String, String> {
    commands::windows_readonly_text(root, requested, limit)
}

// All descendants are reopened relative to the workspace descriptor, never
// relative to a process current directory or a previously listed absolute path.
#[cfg(target_os = "linux")]
pub(crate) fn isolated_list_paths(root: &Path, requested: &Path, recursive: bool, limit: usize) -> Result<(Vec<String>, bool), String> {
    use rustix::fs::{open, openat2, Dir, FileType, Mode, OFlags, ResolveFlags};
    if requested.is_absolute() || requested.components().any(|c| matches!(c, Component::ParentDir | Component::RootDir | Component::Prefix(_))) {
        return Err("Invalid isolated directory path".into());
    }
    let flags = ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS;
    let sys = open("/", OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty()).map_err(|e| e.to_string())?;
    let root_relative = root.strip_prefix("/").map_err(|_| "Expected absolute workspace")?;
    let directory = openat2(&sys, root_relative, OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(), flags).map_err(|e| format!("Cannot securely open workspace: {e}"))?;
    let flags = flags | ResolveFlags::NO_XDEV;
    let start = if requested.as_os_str().is_empty() { Path::new(".") } else { requested };
    let mut pending = vec![(PathBuf::from("."), 0usize)];
    let mut names = Vec::new();
    let mut scanned = 0usize;
    let mut partial = false;
    'walk: while let Some((sub, depth)) = pending.pop() {
        let path = start.join(&sub);
        let fd = match openat2(&directory, &path, OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(), flags) {
            Ok(fd) => fd,
            Err(e) if depth == 0 => return Err(format!("Cannot list isolated directory: {e}")),
            Err(_) => { partial = true; continue; }
        };
        let dir = Dir::read_from(&fd).map_err(|e| e.to_string())?;
        for entry in dir {
            scanned += 1;
            if scanned > 8192 || names.len() >= limit { partial = true; break 'walk; }
            let entry = match entry { Ok(e) => e, Err(_) => { partial = true; break; } };
            let Ok(name) = entry.file_name().to_str() else { partial = true; continue; };
            if name == "." || name == ".." { continue; }
            if name.chars().any(char::is_control) { partial = true; continue; }
            let relative = if sub == Path::new(".") { PathBuf::from(name) } else { sub.join(name) };
            match entry.file_type() {
                FileType::Directory => {
                    // Check the directory itself before advertising it.
                    if openat2(&directory, start.join(&relative), OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
                        Mode::empty(), flags).is_err() { partial = true; continue; }
                    if recursive {
                        if IGNORED_DIRS.contains(&name) { continue; }
                        if depth < 8 { pending.push((relative, depth + 1)); }
                        else { partial = true; }
                    } else {
                        names.push(format!("{name}/"));
                    }
                }
                FileType::RegularFile => {
                    // O_PATH does not open a device or FIFO for I/O.
                    let Ok(file) = openat2(&directory, start.join(&relative), OFlags::PATH | OFlags::CLOEXEC,
                        Mode::empty(), flags) else { partial = true; continue; };
                    use std::os::unix::fs::MetadataExt;
                    let Ok(meta) = fs::File::from(file).metadata() else { partial = true; continue; };
                    if meta.is_file() && meta.nlink() == 1 {
                        names.push(relative.to_string_lossy().into_owned());
                    }
                }
                _ => {}
            }
        }
    }
    names.sort();
    Ok((names, partial))
}

#[cfg(any(target_os = "linux", windows))]
fn isolated_listing_output(mut names: Vec<String>, partial: bool) -> String {
    if partial { names.push("[Partial listing: traversal limit or inaccessible entries]".into()); }
    names.join("\n")
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn isolated_listing_skips_symlinks_and_hardlinks() {
    use std::os::unix::fs::symlink;
    let project = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let root = project.path().canonicalize().unwrap();
    fs::create_dir(root.join("nested")).unwrap();
    fs::write(root.join("nested/visible.txt"), "visible").unwrap();
    fs::write(outside.path().join("secret.txt"), "secret").unwrap();
    symlink(outside.path(), root.join("escape")).unwrap();
    fs::hard_link(outside.path().join("secret.txt"), root.join("alias")).unwrap();
    let (names, _) = isolated_list_paths(&root, Path::new("."), true, 250).unwrap();
    assert_eq!(names, vec!["nested/visible.txt".to_string()]);
    assert!(isolated_list_paths(&root, Path::new("escape"), true, 250).is_err());
    assert!(isolated_list_paths(&root, Path::new(".."), true, 250).is_err());
    let (names, _) = isolated_list_paths(&root, Path::new("."), false, 250).unwrap();
    assert_eq!(names, vec!["nested/".to_string()]);
}

// Read the already-open descriptor. No second path lookup by a document parser.
#[cfg(any(target_os = "linux", windows))]
fn isolated_read_text(root: &Path, requested: &Path) -> Result<String, String> {
    isolated_read_text_with_limit(root, requested, docs::MAX_FILE_SIZE)
}

#[cfg(target_os = "linux")]
pub(crate) fn isolated_read_text_with_limit(root: &Path, requested: &Path, limit: u64) -> Result<String, String> {
    use rustix::fs::{open, openat2, Mode, OFlags, ResolveFlags};
    use std::os::fd::AsRawFd;
    use std::io::Read;
    use std::os::unix::fs::MetadataExt;
    let relative = if requested.is_absolute() {
        requested.strip_prefix(root).map_err(|_| "File outside workspace")?
    } else { requested };
    if relative.as_os_str().is_empty() || relative.components().any(|c| matches!(c, Component::ParentDir | Component::RootDir | Component::Prefix(_))) {
        return Err("Invalid isolated file path".into());
    }
    let flags = ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS;
    let system_root = open("/", OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty())
        .map_err(|e| e.to_string())?;
    let root_relative = root.strip_prefix("/").map_err(|_| "Expected absolute workspace")?;
    let directory = openat2(&system_root, root_relative,
        OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty(), flags)
        .map_err(|e| format!("Cannot securely open workspace: {e}"))?;
    let fd = openat2(&directory, relative, OFlags::PATH | OFlags::CLOEXEC,
        Mode::empty(), flags | ResolveFlags::NO_XDEV)
        .map_err(|e| format!("Cannot securely open workspace file: {e}"))?;
    // Inspect with O_PATH first: do not perform I/O on a device or FIFO.
    let pinned = fs::File::from(fd);
    let metadata = pinned.metadata().map_err(|e| e.to_string())?;
    if !metadata.is_file() || metadata.nlink() != 1 || metadata.len() > limit {
        return Err("Isolated reads require a regular, singly linked file within the byte limit".into());
    }
    // Reopen only the inode already pinned by our descriptor, not the workspace path.
    let file = fs::File::from(open(format!("/proc/self/fd/{}", pinned.as_raw_fd()),
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::NOCTTY,
        Mode::empty()).map_err(|e| e.to_string())?);
    let opened = file.metadata().map_err(|e| e.to_string())?;
    if !opened.is_file() || opened.dev() != metadata.dev() || opened.ino() != metadata.ino()
        || opened.nlink() != 1 || opened.len() > limit {
        return Err("File changed during isolated open".into());
    }
    let mut text = String::new();
    file.take(limit + 1).read_to_string(&mut text).map_err(|e| e.to_string())?;
    if text.len() as u64 > limit { return Err("File exceeds read limit".into()); }
    Ok(text)
}

#[cfg(any(target_os = "linux", windows))]
fn isolated_grep(root: &Path, requested: &Path, pattern: &str) -> Result<String, String> {
    const MAX_FILES: usize = 256;
    const MAX_ATTEMPTED_BYTES: u64 = 32 * 1024 * 1024;
    const MAX_FILE_BYTES: u64 = 1024 * 1024;
    const MAX_HITS: usize = 80;
    if pattern.is_empty() || pattern.len() > 4096 {
        return Err("Search pattern must contain 1 to 4096 bytes".into());
    }
    if requested.is_absolute() || requested.components().any(|c| matches!(c, Component::ParentDir | Component::RootDir | Component::Prefix(_))) {
        return Err("Invalid isolated search path".into());
    }
    let re = regex::RegexBuilder::new(pattern).case_insensitive(true)
        .size_limit(1024 * 1024).dfa_size_limit(1024 * 1024)
        .nest_limit(64).build().map_err(|_| "Invalid or overly complex search regex")?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let (files, mut partial) = match isolated_list_paths(root, requested, true, MAX_FILES) {
        Ok((names, partial)) => (names.into_iter().map(|name| requested.join(name)).collect::<Vec<_>>(), partial),
        Err(_) => (vec![requested.to_owned()], false),
    };
    let mut attempted = 0u64;
    let mut hits = Vec::new();
    for path in files {
        if attempted >= MAX_ATTEMPTED_BYTES || hits.len() >= MAX_HITS || std::time::Instant::now() >= deadline {
            partial = true;
            break;
        }
        // Charge the full read allowance even on errors (e.g. invalid UTF-8).
        attempted += MAX_FILE_BYTES;
        let content = match isolated_read_text_with_limit(root, &path, MAX_FILE_BYTES - 1) {
            Ok(text) => text,
            Err(_) => { partial = true; continue; }
        };
        if content.contains('\0') { partial = true; continue; }
        for (i, line) in content.lines().enumerate() {
            if std::time::Instant::now() >= deadline {
                partial = true;
                break;
            }
            if re.is_match(line) {
                let display: String = path.to_string_lossy().chars().filter(|c| !c.is_control()).take(1024).collect();
                let preview: String = line.trim().chars().filter(|c| !c.is_control()).take(1024).collect();
                hits.push(format!("{display}:{}: {preview}", i + 1));
                if hits.len() >= MAX_HITS {
                    partial = true;
                    break;
                }
            }
        }
    }
    if hits.is_empty() { hits.push("No matches in scanned files.".into()); }
    if partial { hits.push("[Partial search: resource limit or inaccessible/unsupported files]".into()); }
    Ok(hits.join("\n"))
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn isolated_grep_matches_nested_text_but_not_linked_external_content() {
    use std::os::unix::fs::symlink;
    let project = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let root = project.path().canonicalize().unwrap();
    fs::create_dir(root.join("nested")).unwrap();
    fs::write(root.join("nested/local.txt"), "needle visible").unwrap();
    fs::write(outside.path().join("secret.txt"), "needle external").unwrap();
    symlink(outside.path().join("secret.txt"), root.join("escape.txt")).unwrap();
    let output = isolated_grep(&root, Path::new("."), "NEEDLE").unwrap();
    assert!(output.contains("needle visible"));
    assert!(!output.contains("needle external"));
    assert!(isolated_grep(&root, Path::new("nested/local.txt"), "visible").unwrap().contains("needle visible"));
    assert!(isolated_grep(&root, Path::new(".."), "needle").is_err());
    assert!(isolated_grep(&root, Path::new("."), "[").is_err());
}

// Mutations of existing files run inside the Linux sandbox, not the host.
// Fixed code receives untrusted data over bounded stdin, never shell interpolation.
#[cfg(target_os = "linux")]
#[derive(serde::Deserialize)]
pub(crate) struct IsolatedMutationSnapshot {
    pub previous: Option<String>,
    pub expected: Option<String>,
}

#[cfg(target_os = "linux")]
pub(crate) async fn isolated_mutate_text(workspace: &str, rel: &str, operation: &str, old: &str, new: &str) -> Result<IsolatedMutationSnapshot, String> {
    static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let root = workspace_root(workspace)?;
    let path = Path::new(rel);
    if path.is_absolute() || path.file_name().is_none()
        || path.components().any(|c| matches!(c, Component::ParentDir | Component::RootDir | Component::Prefix(_)))
        || rel.chars().any(char::is_control) {
        return Err("Invalid isolated mutation path".into());
    }
    if operation == "edit" && old.is_empty() { return Err("old_text must not be empty".into()); }
    let payload = serde_json::to_vec(&json!({"path": rel, "operation": operation, "old": old, "new": new}))
        .map_err(|e| e.to_string())?;
    const HELPER: &str = r#"
import json, os, stat, sys, secrets, hashlib
MAX = 2 * 1024 * 1024
data = json.loads(sys.stdin.buffer.read(4 * 1024 * 1024 + 1))
parts = data["path"].split("/")
if not parts or any(p in ("", ".", "..") for p in parts):
    raise ValueError("invalid path")
flags = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW | os.O_CLOEXEC
parent = os.open("/workspace", flags)
device = os.fstat(parent).st_dev
temp = None
try:
    for part in parts[:-1]:
        child = os.open(part, flags, dir_fd=parent)
        os.close(parent)
        parent = child
        if os.fstat(parent).st_dev != device:
            raise ValueError("mount crossing")
    name = parts[-1]
    def snapshot():
        fd = os.open(name, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK | os.O_CLOEXEC, dir_fd=parent)
        with os.fdopen(fd, "rb") as f:
            before = os.fstat(f.fileno())
            if not stat.S_ISREG(before.st_mode) or before.st_nlink != 1 or before.st_dev != device or before.st_size > MAX:
                raise ValueError("unsupported file")
            content = f.read(MAX + 1)
            after = os.fstat(f.fileno())
            if len(content) > MAX or identity(before) != identity(after):
                raise ValueError("file changed while reading")
        return after, content
    def identity(s):
        return (s.st_dev, s.st_ino, s.st_mode, s.st_nlink, s.st_size, s.st_mtime_ns, s.st_ctime_ns)
    def digest(content):
        return "sha256:" + hashlib.sha256(content).hexdigest()
    def emit_snapshot(previous, expected):
        # Bound JSON expansion below the runner's 1 MiB output cap.
        if len(previous) > 128 * 1024:
            print('{"previous":null,"expected":null}')
            return
        try:
            record = json.dumps({"previous": previous.decode("utf-8"), "expected": expected}, ensure_ascii=False)
        except UnicodeDecodeError:
            print('{"previous":null,"expected":null}')
            return
        if len(record.encode("utf-8")) > 900000:
            print('{"previous":null,"expected":null}')
        else:
            print(record)
    if data["operation"] == "undo_delete":
        updated = data["new"].encode("utf-8")
        if len(updated) > MAX:
            raise ValueError("restoration exceeds limit")
        temp = ".loors-restore-" + secrets.token_hex(16)
        fd = os.open(temp, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW | os.O_CLOEXEC, 0o600, dir_fd=parent)
        with os.fdopen(fd, "wb") as f:
            f.write(updated)
            f.flush()
            os.fsync(f.fileno())
            # Publish the pinned inode only if the original filename is absent.
            os.link("/proc/self/fd/" + str(f.fileno()), name, dst_dir_fd=parent, follow_symlinks=True)
        os.unlink(temp, dir_fd=parent)
        temp = None
        print('{"previous":null,"expected":null}')
    else:
        original, content = snapshot()
    if data["operation"] in ("edit", "undo_edit"):
        text = content.decode("utf-8")
        old, new = data["old"], data["new"]
        if data["operation"] == "undo_edit":
            if not secrets.compare_digest(digest(content), old):
                raise ValueError("file changed after editing")
            updated = new.encode("utf-8")
        else:
            if not old or text.count(old) != 1:
                raise ValueError("old_text must match exactly once")
            updated = text.replace(old, new, 1).encode("utf-8")
        if len(updated) > MAX:
            raise ValueError("replacement exceeds limit")
        temp = ".loors-edit-" + secrets.token_hex(16)
        fd = os.open(temp, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW | os.O_CLOEXEC, 0o600, dir_fd=parent)
        with os.fdopen(fd, "wb") as f:
            f.write(updated)
            f.flush()
            os.fchmod(f.fileno(), stat.S_IMODE(original.st_mode) & 0o777)
            os.fsync(f.fileno())
            staged = os.fstat(f.fileno())
        current, current_bytes = snapshot()
        if identity(original) != identity(current) or content != current_bytes:
            raise ValueError("file changed before replacement")
        if identity(staged) != identity(os.stat(temp, dir_fd=parent, follow_symlinks=False)):
            raise ValueError("temporary file changed")
        os.replace(temp, name, src_dir_fd=parent, dst_dir_fd=parent)
        temp = None
        if data["operation"] == "edit":
            emit_snapshot(content, digest(updated))
        else:
            print('{"previous":null,"expected":null}')
    elif data["operation"] in ("delete", "undo_create"):
        if data["operation"] == "undo_create":
            expected = "sha256:" + hashlib.sha256(content).hexdigest()
            if not secrets.compare_digest(expected, data["old"]):
                raise ValueError("file changed after creation")
        current, current_bytes = snapshot()
        if identity(original) != identity(current) or content != current_bytes:
            raise ValueError("file changed before removal")
        os.unlink(name, dir_fd=parent)
        if data["operation"] == "delete":
            emit_snapshot(content, "missing")
        else:
            print('{"previous":null,"expected":null}')
    elif data["operation"] != "undo_delete":
        raise ValueError("unsupported operation")
finally:
    if temp is not None:
        try:
            os.unlink(temp, dir_fd=parent)
        except FileNotFoundError:
            pass
    os.close(parent)
"#;
    let _guard = LOCK.lock().await;
    // Only a fixed trusted script is quoted into the shell invocation.
    let script = format!("exec /usr/bin/python3 -I -S -c '{}'", HELPER.replace('\'', "'\\''"));
    let mut cmd = commands::shell_command(&root, &script)?;
    let output = commands::bounded_output_with_input(&mut cmd, 20, Some(&payload)).await.map_err(|e| e.to_string())?;
    if !output.status.success() {
        return Err("Isolated mutation failed: file unavailable, changed, ambiguous, or sandbox dependency missing".into());
    }
    serde_json::from_slice(&output.stdout).map_err(|_| "Invalid isolated mutation receipt".into())
}

// The existing desktop/headless Undo APIs are synchronous. Run the bounded
// asynchronous sandbox command on its own runtime, not on the caller runtime.
#[cfg(target_os = "linux")]
pub(crate) fn undo_isolated_mutation(workspace: &str, rel: &str, expected: &str, previous: Option<&str>) -> Result<(), String> {
    if !commands::isolated_tools_required() {
        return Err("Isolated undo requires the restrictive policy".into());
    }
    let operation = if expected == "missing" && previous.is_some() {
        "undo_delete"
    } else {
        let digest = expected.strip_prefix("sha256:").ok_or("Invalid undo fingerprint")?;
        if digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("Invalid undo fingerprint".into());
        }
        if previous.is_some() { "undo_edit" } else { "undo_create" }
    };
    let previous = previous.unwrap_or("").to_owned();
    let workspace = workspace.to_owned();
    let rel = rel.to_owned();
    let expected = expected.to_owned();
    std::thread::Builder::new().name("loors-isolated-undo".into()).spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all()
            .build().map_err(|e| e.to_string())?;
        runtime.block_on(isolated_mutate_text(&workspace, &rel, operation, &expected, &previous)).map(|_| ())
    }).map_err(|e| e.to_string())?.join().map_err(|_| "Isolated undo worker failed".to_string())?
}

// Publish a new file atomically without following an existing destination.
// Existing-file mutations use the sandboxed helper above.
#[cfg(target_os = "linux")]
fn isolated_create_text(root: &Path, requested: &Path, content: &str) -> Result<(), String> {
    use rustix::fs::{linkat, open, openat, openat2, AtFlags, Mode, OFlags, ResolveFlags, CWD};
    use std::io::Write;
    use std::os::fd::AsRawFd;
    if content.len() > MAX_EDIT_BYTES {
        return Err("Content exceeds 2 MiB limit".into());
    }
    if requested.is_absolute() || requested.components().any(|c| matches!(c, Component::ParentDir | Component::RootDir | Component::Prefix(_))) {
        return Err("Invalid isolated destination".into());
    }
    let name = requested.file_name().ok_or("Expected a file name")?;
    let parent = requested.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let flags = ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS;
    let system_root = open("/", OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty())
        .map_err(|e| e.to_string())?;
    let root_relative = root.strip_prefix("/").map_err(|_| "Expected absolute workspace")?;
    let directory = openat2(&system_root, root_relative,
        OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty(), flags)
        .map_err(|e| format!("Cannot securely open workspace: {e}"))?;
    let parent_fd = openat2(&directory, parent, OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(), flags | ResolveFlags::NO_XDEV)
        .map_err(|e| format!("Cannot securely open destination directory: {e}"))?;
    // O_TMPFILE has no name that another process can exchange for a symlink.
    let fd = openat(&parent_fd, ".", OFlags::TMPFILE | OFlags::WRONLY | OFlags::CLOEXEC,
        Mode::RUSR | Mode::WUSR)
        .map_err(|e| format!("Filesystem does not permit anonymous temporary file: {e}"))?;
    let mut file = fs::File::from(fd);
    file.write_all(content.as_bytes()).map_err(|e| e.to_string())?;
    file.sync_all().map_err(|e| e.to_string())?;
    // Linking through our own live descriptor works without CAP_DAC_READ_SEARCH.
    // The destination is a single filename relative to the already-open parent.
    // linkat refuses existing entries, including symlinks, without overwriting.
    let source = format!("/proc/self/fd/{}", file.as_raw_fd());
    linkat(CWD, source.as_str(), &parent_fd, name, AtFlags::SYMLINK_FOLLOW)
        .map_err(|e| format!("Cannot publish new file (overwriting is disabled): {e}"))?;
    Ok(())
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn isolated_create_never_overwrites_existing_files_or_follows_symlinks() {
    use std::os::unix::fs::symlink;
    let project = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let root = project.path().canonicalize().unwrap();
    fs::create_dir(root.join("nested")).unwrap();
    fs::write(outside.path().join("secret"), "original").unwrap();
    symlink(outside.path(), root.join("escape")).unwrap();
    symlink(outside.path().join("secret"), root.join("alias")).unwrap();
    isolated_create_text(&root, Path::new("nested/new.txt"), "created").unwrap();
    assert_eq!(fs::read_to_string(root.join("nested/new.txt")).unwrap(), "created");
    assert!(isolated_create_text(&root, Path::new("nested/new.txt"), "overwrite").is_err());
    assert!(isolated_create_text(&root, Path::new("escape/new.txt"), "escape").is_err());
    assert!(isolated_create_text(&root, Path::new("alias"), "overwrite").is_err());
    assert!(isolated_create_text(&root, Path::new("../new.txt"), "escape").is_err());
    assert_eq!(fs::read_to_string(root.join("nested/new.txt")).unwrap(), "created");
    assert_eq!(fs::read_to_string(outside.path().join("secret")).unwrap(), "original");
    assert!(!outside.path().join("new.txt").exists());
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn isolated_read_rejects_symlinks_hardlinks_and_parent_paths() {
    use std::os::unix::fs::symlink;
    let project = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let root = project.path().canonicalize().unwrap();
    fs::write(root.join("safe.txt"), "safe").unwrap();
    fs::write(other.path().join("secret.txt"), "secret").unwrap();
    symlink(other.path(), root.join("escape")).unwrap();
    symlink(root.join("safe.txt"), root.join("internal")).unwrap();
    assert_eq!(isolated_read_text(&root, Path::new("safe.txt")).unwrap(), "safe");
    assert!(isolated_read_text(&root, Path::new("escape/secret.txt")).is_err());
    assert!(isolated_read_text(&root, Path::new("internal")).is_err());
    assert!(isolated_read_text(&root, Path::new("../secret.txt")).is_err());
    fs::hard_link(root.join("safe.txt"), root.join("alias")).unwrap();
    assert!(isolated_read_text(&root, Path::new("alias")).is_err());
}

async fn read_file_result(workspace: &str, args: &Value) -> Result<String, String> {
    let rel = args.get("path").and_then(Value::as_str)
        .ok_or("Falta el parámetro obligatorio 'path'.")?;
    let start = args.get("start_line").and_then(Value::as_u64)
        .map(|line| line.max(1) as usize);
    let end = args.get("end_line").and_then(Value::as_u64)
        .map(|line| line as usize);
    let start_page = args.get("start_page").and_then(Value::as_u64)
        .map(|p| p.max(1) as usize);
    let end_page = args.get("end_page").and_then(Value::as_u64)
        .map(|p| p.max(1) as usize);
    let candidate = Path::new(rel);
    let root = workspace_root(workspace)?.canonicalize().map_err(|e| e.to_string())?;
    let content = if commands::isolated_tools_required() {
        #[cfg(any(target_os = "linux", windows))]
        { isolated_read_text(&root, candidate)? }
        #[cfg(not(any(target_os = "linux", windows)))]
        { return Err("Secure direct file reads are unavailable on this platform; use an isolated shell".into()); }
    } else {
    let path = if candidate.is_absolute() {
        candidate.canonicalize().map_err(|e| e.to_string())?
    } else {
        resolve_safe_path(workspace, rel)?.canonicalize().map_err(|e| e.to_string())?
    };
    if !path.starts_with(&root) || !path.is_file() {
        return Err("Ruta rechazada: read_file requires a regular file inside the workspace.".into());
    }
    docs::read_document_or_text(&path).await
        .map_err(|error| format!("Error leyendo '{rel}': {error}"))?

    };
    let content = docs::slice_document_pages(&content, start_page, end_page);
    let lines: Vec<_> = content.lines().collect();
    let total = lines.len();
    let start = start.unwrap_or(1).saturating_sub(1).min(total);
    let end = end.unwrap_or_else(|| (start + 200).min(total)).min(total).max(start);
    let mut output = lines[start..end].iter().enumerate()
        .map(|(index, line)| format!("{:>4} | {line}", start + index + 1))
        .collect::<Vec<_>>().join("\n");
    if end < total {
        output.push_str(&format!(
            "\n... [Mostrando líneas {}..{} de {} totales; usa start_line/end_line para leer más]",
            start + 1, end, total,
        ));
    }
    if output.len() > 18_000 {
        output.truncate(output.floor_char_boundary(18_000));
        output.push_str("\n... [truncado a 18KB; usa start_line/end_line]");
    }
    Ok(output)
}

pub async fn execute_tool(workspace: &str, name: &str, args: &Value) -> String {
    execute_tool_result_cancellable(workspace, name, args, None).await.into_message()
}

async fn execute_tool_typed(workspace: &str, name: &str, args: &Value) -> ToolResult {
    match name {
        "list_files" | "find_files" | "grep_search" =>
            execute_file_tool(workspace, name, args).await,

        "create_excel" | "create_csv" => {
            let path = args.get("path").and_then(Value::as_str).unwrap_or_default();
            let rows = args.get("rows").cloned().unwrap_or(Value::Null);
            let columns = args.get("columns").cloned();
            let format = if name == "create_csv" {
                spreadsheet::TableFormat::Csv
            } else {
                spreadsheet::TableFormat::Excel
            };
            match spreadsheet::create_table(workspace, path, rows, columns, format).await {
                Ok(path) => ToolResult::success(json!({ "path": path }).to_string()),
                Err(error) => ToolResult::failed(json!({ "error": error }).to_string()),
            }
        }
        "create_word" | "create_pdf" => {
            let path = args.get("path").and_then(Value::as_str).unwrap_or_default();
            let content = args.get("content").cloned().unwrap_or(Value::Null);
            let format = if name == "create_word" { "docx" } else { "pdf" };
            match report::create_report(workspace, path, format, content).await {
                Ok(path) => ToolResult::success(json!({ "path": path }).to_string()),
                Err(error) => ToolResult::failed(json!({ "error": error }).to_string()),
            }
        }
        "read_file" => typed_read(read_file_result(workspace, args).await),

        "compare_documents" => {
            let path_a = args.get("path_a").and_then(Value::as_str).unwrap_or_default();
            let path_b = args.get("path_b").and_then(Value::as_str).unwrap_or_default();
            let context_lines = args
                .get("context_lines")
                .and_then(Value::as_u64)
                .unwrap_or(3) as usize;
            typed_read(docs::compare_documents_in_workspace(workspace, path_a, path_b, context_lines).await)
        }

        "edit_file" | "write_file" | "delete_file" =>
            execute_file_tool(workspace, name, args).await,

        "run_cmd" => commands::execute_command_result(workspace, args).await,

        "git_diff" => {
            let target = args.get("path").and_then(|v| v.as_str());
            let root = match workspace_root(workspace).and_then(|p| p.canonicalize().map_err(|e| e.to_string())) {
                Ok(p) if p.is_dir() => p,
                _ => return ToolResult::failed("Error: invalid workspace"),
            };
            if let Some(p) = target {
                if let Err(e) = resolve_safe_path(workspace, p) { return ToolResult::failed(format!("Error: {e}")); }
            }
            let mut status_cmd = Command::new("git");
            let mut diff_cmd = Command::new("git");
            for cmd in [&mut status_cmd, &mut diff_cmd] {
                cmd.current_dir(&root)
                    .env_remove("GIT_DIR").env_remove("GIT_WORK_TREE")
                    .env_remove("GIT_INDEX_FILE").env_remove("GIT_EXTERNAL_DIFF")
                    .env_remove("GIT_CONFIG_COUNT").env_remove("GIT_CONFIG_PARAMETERS")
                    .env("GIT_OPTIONAL_LOCKS", "0")
                    .env("GIT_TERMINAL_PROMPT", "0")
                    .args(["--no-pager", "--literal-pathspecs", "-c", "core.fsmonitor=false", "-c", "core.hooksPath=", "-c", "diff.external=", "-c", "submodule.recurse=false"]);
                #[cfg(target_os = "windows")]
                cmd.creation_flags(0x0800_0000);
            }
            status_cmd.args(["status", "--short", "--ignore-submodules=all"]);
            diff_cmd.args(["diff", "--no-color", "--no-ext-diff", "--no-textconv", "--ignore-submodules=all"]);
            if let Some(p) = target {
                diff_cmd.arg("--").arg(p);
            }
            let status_out = match commands::bounded_output(&mut status_cmd, 30).await {
                Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout).into_owned(),
                Ok(o) => return ToolResult::failed(format!("Error: git status exited with {:?}", o.status.code())),
                Err(e) => return ToolResult::from_io_error("Error: git status", e),
            };
            let diff_out = match commands::bounded_output(&mut diff_cmd, 30).await {
                Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout).into_owned(),
                Ok(o) => return ToolResult::failed(format!("Error: git diff exited with {:?}", o.status.code())),
                Err(e) => return ToolResult::from_io_error("Error: git diff", e),
            };
            ToolResult::success(format!("STATUS:\n{status_out}\nDIFF:\n{diff_out}"))
        }

        "fetch_url" => {
            let Some(url) = args.get("url").and_then(|v| v.as_str()) else {
                return ToolResult::failed("Falta el parámetro obligatorio 'url'.");
            };
            typed_read(fetch_clean_text(url).await)
        }

        "web_search" => {
            let Some(query) = args.get("query").and_then(|v| v.as_str()) else {
                return ToolResult::failed("Falta el parámetro obligatorio 'query'.");
            };
            typed_read(web_search_ddg(query).await)
        }

        "browser_action" => typed_json_result(browser::run_browser_action(workspace, args).await, "ok"),

        "code_symbols" => {
            let Some(symbol) = args.get("symbol").and_then(|v| v.as_str()) else {
                return ToolResult::failed("Falta el parámetro obligatorio 'symbol'.");
            };
            let rel = args.get("path").and_then(|v| v.as_str()).unwrap_or(".");
            match resolve_safe_path(workspace, rel) {
                Ok(start_dir) => {
                    let mut files = Vec::new();
                    walk_files(&start_dir, &start_dir, &mut files, 0, 1500);
                    let mut defs_found = Vec::new();
                    let mut refs_found = Vec::new();
                    let def_keywords = [
                        "class ", "struct ", "enum ", "fn ", "function ", "def ", "void ",
                        "bool ", "int ", "auto ", "impl ", "interface ", "type ",
                    ];

                    for rel_file in files {
                        if defs_found.len() >= 30 && refs_found.len() >= 40 {
                            break;
                        }
                        let full = start_dir.join(&rel_file);
                        let Ok(meta) = fs::metadata(&full) else {
                            continue;
                        };
                        if meta.len() > 512 * 1024 {
                            continue;
                        }
                        let Ok(content) = fs::read_to_string(&full) else {
                            continue;
                        };
                        for (idx, line) in content.lines().enumerate() {
                            if !line.contains(symbol) {
                                continue;
                            }
                            let trimmed = line.trim();
                            let is_def = def_keywords.iter().any(|kw| trimmed.contains(kw))
                                && (trimmed.contains(&format!("{symbol}("))
                                    || trimmed.contains(&format!("{symbol} "))
                                    || trimmed.contains(&format!("{symbol}:"))
                                    || trimmed.contains(&format!("{symbol}<"))
                                    || trimmed.contains(&format!("::{symbol}(")));
                            if is_def && defs_found.len() < 30 {
                                defs_found.push(format!("{}:{}: {}", rel_file, idx + 1, trimmed));
                            } else if refs_found.len() < 40 {
                                refs_found.push(format!("{}:{}: {}", rel_file, idx + 1, trimmed));
                            }
                        }
                    }

                    ToolResult::success(format!(
                        "DEFINITIONS ({}):\n{}\n\nREFERENCES / CALLERS ({}):\n{}",
                        defs_found.len(),
                        if defs_found.is_empty() {
                            "(ninguna)".to_string()
                        } else {
                            defs_found.join("\n")
                        },
                        refs_found.len(),
                        if refs_found.is_empty() {
                            "(ninguna)".to_string()
                        } else {
                            refs_found.join("\n")
                        }
                    ))
                }
                Err(e) => typed_read(Err(e)),
            }
        }

        "git_log" => {
            let commit = args.get("commit").and_then(|v| v.as_str());
            let count = args.get("count").and_then(|v| v.as_u64()).unwrap_or(15);
            let rel_path = args.get("path").and_then(|v| v.as_str());

            let mut cmd = Command::new("git");
            cmd.kill_on_drop(true);
            #[cfg(target_os = "windows")]
            cmd.creation_flags(0x0800_0000);
            if let Some(hash) = commit {
                cmd.args(["show", "--stat", "--patch", "--no-color", hash]);
                if let Some(p) = rel_path {
                    if !p.trim().is_empty() {
                        cmd.arg("--").arg(p);
                    }
                }
            } else {
                cmd.args(["log", "-n", &count.to_string(), "--oneline", "--no-color"]);
                if let Some(p) = rel_path {
                    if !p.trim().is_empty() {
                        cmd.arg("--").arg(p);
                    }
                }
            }
            if !workspace.trim().is_empty() && workspace != "." {
                cmd.current_dir(workspace);
            }
            cmd.kill_on_drop(true);
            match commands::bounded_output(&mut cmd, 60).await {
                Ok(out) => {
                    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
                    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
                    let combined = if stdout.trim().is_empty() { stderr } else { stdout };
                    let output = if combined.len() > 16_000 {
                        let end = combined.floor_char_boundary(16_000);
                        format!("{}... [truncado]", &combined[..end])
                    } else {
                        combined
                    };
                    ToolResult::command(out.status.code(), output)
                }
                Err(e) => ToolResult::from_io_error("Error ejecutando git log", e),
            }
        }

        "debug_crash" => {
            let Some(cmd_str) = args.get("command").and_then(|v| v.as_str()) else {
                return ToolResult::failed("Falta el parámetro obligatorio 'command'.");
            };
            let timeout_sec = args.get("timeout_sec").and_then(|v| v.as_u64()).unwrap_or(30);
            commands::run_debug_crash(workspace, cmd_str, timeout_sec).await
        }

        "differential_test" => {
            let Some(cmd_a) = args.get("cmd_a").and_then(|v| v.as_str()) else {
                return ToolResult::failed("Falta el parámetro obligatorio 'cmd_a'.");
            };
            let Some(cmd_b) = args.get("cmd_b").and_then(|v| v.as_str()) else {
                return ToolResult::failed("Falta el parámetro obligatorio 'cmd_b'.");
            };
            commands::run_differential_test(workspace, cmd_a, cmd_b).await
        }

        "binary_inspect" => {
            let Some(path) = args.get("path").and_then(|v| v.as_str()) else {
                return ToolResult::failed("Falta el parámetro obligatorio 'path'.");
            };
            let mode = args
                .get("mode")
                .and_then(|v| v.as_str())
                .unwrap_or("summary");
            let filter = args.get("filter").and_then(|v| v.as_str());
            let ghidra_script = args.get("ghidra_script").and_then(|v| v.as_str());
            
            let root = match workspace_root(workspace).and_then(|p| p.canonicalize().map_err(|e| e.to_string())) {
                Ok(p) => p,
                Err(e) => return ToolResult::failed(format!("Error: {e}")),
            };
            let candidate = if Path::new(path).is_absolute() {
                PathBuf::from(path).canonicalize().map_err(|e| e.to_string())
            } else {
                resolve_safe_path(workspace, path).and_then(|p| p.canonicalize().map_err(|e| e.to_string()))
            };
            let target = match candidate {
                Ok(p) if p.starts_with(&root) && p.is_file() => p,
                _ => return ToolResult::failed("Error: binary path must be a regular file inside the workspace"),
            };
            if ghidra_script.is_some() {
                return ToolResult::failed("Error: custom Ghidra scripts are not permitted by this tool");
            }
            let Some(target) = target.to_str() else {
                return ToolResult::failed("Error: invalid binary path encoding");
            };
            run_binary_inspect(workspace, target, mode, filter, None).await
        }

        "sql_query" => {
            let engine = args
                .get("engine")
                .and_then(|v| v.as_str())
                .unwrap_or("sqlite");
            let Some(target) = args.get("target").and_then(|v| v.as_str()) else {
                return ToolResult::failed("Falta el parámetro obligatorio 'target'.");
            };
            let Some(query) = args.get("query").and_then(|v| v.as_str()) else {
                return ToolResult::failed("Falta el parámetro obligatorio 'query'.");
            };
            commands::run_sql_query(workspace, engine, target, query).await
        }

        "docker_exec" => {
            let Some(image) = args.get("image").and_then(|v| v.as_str()) else {
                return ToolResult::failed("Falta el parámetro obligatorio 'image'.");
            };
            let Some(command) = args.get("command").and_then(|v| v.as_str()) else {
                return ToolResult::failed("Falta el parámetro obligatorio 'command'.");
            };
            commands::run_docker_exec(workspace, image, command).await
        }

        other => ToolResult::failed(format!("Herramienta desconocida: '{other}'")),
    }
}

fn walk_files(root: &Path, dir: &Path, out: &mut Vec<String>, depth: usize, limit: usize) {
    if depth > 8 || out.len() >= limit {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if out.len() >= limit {
            break;
        }
        let Ok(kind) = entry.file_type() else { continue; };
        if kind.is_symlink() { continue; }
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if path.is_dir() {
            if IGNORED_DIRS.iter().any(|d| *d == name) {
                continue;
            }
            walk_files(root, &path, out, depth + 1, limit);
        } else if let Ok(rel) = path.strip_prefix(root) {
            out.push(rel.to_string_lossy().replace('\\', "/"));
        }
    }
}

pub(crate) fn apply_fuzzy_edit(content: &str, old_text: &str, new_text: &str) -> Option<(String, usize)> {
    if let Some(pos) = content.find(old_text) {
        let line_idx = content[..pos].matches('\n').count();
        return Some((content.replacen(old_text, new_text, 1), line_idx));
    }

    let uses_crlf = content.contains("\r\n");
    let norm_content = content.replace("\r\n", "\n");
    let norm_old = old_text.replace("\r\n", "\n");
    let norm_new = new_text.replace("\r\n", "\n");

    if let Some(pos) = norm_content.find(&norm_old) {
        let line_idx = norm_content[..pos].matches('\n').count();
        let replaced = norm_content.replacen(&norm_old, &norm_new, 1);
        let final_txt = if uses_crlf {
            replaced.replace('\n', "\r\n")
        } else {
            replaced
        };
        return Some((final_txt, line_idx));
    }

    // Fallback: unique line-trimmed block match
    let file_lines: Vec<&str> = norm_content.lines().collect();
    let old_lines: Vec<&str> = norm_old.lines().collect();
    if old_lines.is_empty() || old_lines.len() > file_lines.len() {
        return None;
    }

    let mut matched_starts = Vec::new();
    for i in 0..=file_lines.len() - old_lines.len() {
        let all_eq = old_lines
            .iter()
            .enumerate()
            .all(|(j, ol)| file_lines[i + j].trim() == ol.trim());
        if all_eq {
            matched_starts.push(i);
        }
    }

    if matched_starts.len() != 1 {
        return None;
    }

    let start_idx = matched_starts[0];
    let mut result_lines: Vec<String> = file_lines[..start_idx]
        .iter()
        .map(|s| s.to_string())
        .collect();
    for nl in norm_new.lines() {
        result_lines.push(nl.to_string());
    }
    for after in &file_lines[start_idx + old_lines.len()..] {
        result_lines.push((*after).to_string());
    }
    let mut joined = result_lines.join("\n");
    if norm_content.ends_with('\n') {
        joined.push('\n');
    }
    let final_txt = if uses_crlf {
        joined.replace('\n', "\r\n")
    } else {
        joined
    };
    Some((final_txt, start_idx))
}

fn public_web_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v) => {
            let [a,b,c,_] = v.octets();
            !(a == 0 || a == 10 || a == 127 || a >= 224 ||
              (a == 100 && (64..=127).contains(&b)) ||
              (a == 169 && b == 254) || (a == 172 && (16..=31).contains(&b)) ||
              (a == 192 && (b == 168 || b == 0 || (b == 88 && c == 99))) ||
              (a == 198 && (b == 18 || b == 19 || (b == 51 && c == 100))) ||
              (a == 203 && b == 0 && c == 113))
        }
        std::net::IpAddr::V6(v) => {
            let seg = v.segments();
            // Only ordinary global unicast; exclude transition and special ranges.
            (seg[0] & 0xe000) == 0x2000 && seg[0] != 0x2002 &&
                !(seg[0] == 0x2001 && (seg[1] < 0x0200 || seg[1] == 0x0db8))
        }
    }
}

async fn bounded_web_text(mut response: reqwest::Response) -> Result<String, String> {
    const LIMIT: usize = 2 * 1024 * 1024;
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| "HTTP body read failed")? {
        if chunk.len() > LIMIT - bytes.len() { return Err("HTTP body exceeds 2 MiB".into()); }
        bytes.extend_from_slice(&chunk);
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// User-editable identity for `fetch_url`, stored next to the other app settings.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct WebFetchSettings {
    /// Empty means the built-in browser-like User-Agent.
    pub user_agent: String,
    /// Extra request headers, one `Name: value` per line.
    pub headers: String,
}

pub const DEFAULT_FETCH_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

fn web_fetch_settings_path() -> Option<std::path::PathBuf> {
    dirs::data_local_dir().map(|dir| dir.join("loors").join("web_fetch.json"))
}

pub fn load_web_fetch_settings() -> WebFetchSettings {
    web_fetch_settings_path()
        .and_then(|path| std::fs::read(path).ok())
        .filter(|raw| raw.len() <= 16 * 1024)
        .and_then(|raw| serde_json::from_slice(&raw).ok())
        .unwrap_or_default()
}

fn parse_fetch_headers(text: &str) -> Result<reqwest::header::HeaderMap, String> {
    use reqwest::header::{HeaderMap, HeaderName, HeaderValue, ACCEPT, ACCEPT_LANGUAGE};

    let mut headers = HeaderMap::new();
    for (index, line) in text.lines().enumerate().filter(|(_, l)| !l.trim().is_empty()) {
        let Some((name, value)) = line.split_once(':') else {
            return Err(format!("Line {}: use the format Name: value.", index + 1));
        };
        let name = HeaderName::from_bytes(name.trim().as_bytes())
            .map_err(|_| format!("Line {}: invalid header name.", index + 1))?;
        // These preferences apply to every origin, including URLs selected by the agent.
        if name != ACCEPT && name != ACCEPT_LANGUAGE {
            return Err(format!("Line {}: only Accept and Accept-Language are supported.", index + 1));
        }
        let value = HeaderValue::from_str(value.trim())
            .map_err(|_| format!("Line {}: invalid header value.", index + 1))?;
        if headers.insert(name, value).is_some() {
            return Err(format!("Line {}: duplicate header.", index + 1));
        }
    }
    Ok(headers)
}

pub fn save_web_fetch_settings(settings: &WebFetchSettings) -> Result<(), String> {
    use std::io::Write;
    if settings.user_agent.len() > 512 || settings.headers.len() > 8 * 1024 {
        return Err("The User-Agent or headers are too long.".into());
    }
    if !settings.user_agent.trim().is_empty() {
        reqwest::header::HeaderValue::from_str(settings.user_agent.trim()).map_err(|_| "Invalid User-Agent.".to_string())?;
    }
    parse_fetch_headers(&settings.headers)?;
    let path = web_fetch_settings_path().ok_or("Application data directory unavailable")?;
    let dir = path.parent().ok_or("Invalid settings path")?;
    std::fs::create_dir_all(dir).map_err(|_| "Cannot create settings directory")?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir).map_err(|_| "Cannot write web settings")?;
    let clean = WebFetchSettings { user_agent: settings.user_agent.trim().into(), headers: settings.headers.clone() };
    tmp.write_all(serde_json::to_string(&clean).map_err(|_| "Cannot write web settings")?.as_bytes())
        .and_then(|_| tmp.as_file().sync_all())
        .map_err(|_| "Cannot write web settings")?;
    tmp.persist(&path).map_err(|_| "Cannot save web settings")?;
    Ok(())
}

fn web_fetch_headers(settings: &WebFetchSettings) -> reqwest::header::HeaderMap {
    let mut headers = parse_fetch_headers(&settings.headers).unwrap_or_default();
    headers.entry(reqwest::header::ACCEPT).or_insert(reqwest::header::HeaderValue::from_static(
        "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
    ));
    headers.entry(reqwest::header::ACCEPT_LANGUAGE)
        .or_insert(reqwest::header::HeaderValue::from_static("en-US,en;q=0.9,es;q=0.8"));
    headers
}

async fn fetch_clean_text(raw_url: &str) -> Result<String, String> {
    let custom = load_web_fetch_settings();
    let url = match reqwest::Url::parse(raw_url) {
        Ok(u) if matches!(u.scheme(), "http" | "https") && u.username().is_empty() && u.password().is_none() => u,
        _ => return Err("Error: invalid public HTTP URL".into()),
    };
    let Some(host) = url.host_str() else { return Err("Error: missing host".into()); };
    let port = url.port_or_known_default().unwrap_or(0);
    if !matches!(port, 80 | 443) { return Err("Error: unsupported web port".into()); }
    let dns_host = host.trim_matches(&['[', ']'][..]);
    let addresses = match tokio::time::timeout(std::time::Duration::from_secs(5), tokio::net::lookup_host((dns_host, port))).await {
        Ok(Ok(addrs)) => addrs.collect::<Vec<_>>(),
        _ => return Err("Error: DNS resolution failed".into()),
    };
    if addresses.is_empty() || addresses.iter().any(|a| !public_web_ip(a.ip())) {
        return Err("Error: non-public destination rejected".into());
    }
    let Ok(client) = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .resolve_to_addrs(dns_host, &addresses)
        .user_agent(if custom.user_agent.is_empty() { DEFAULT_FETCH_USER_AGENT } else { custom.user_agent.as_str() })
        .timeout(std::time::Duration::from_secs(20))
        .build() else { return Err("Error initializing HTTP client".into()); };
    let resp = match client.get(url).headers(web_fetch_headers(&custom)).send().await {
        Ok(r) => r,
        Err(_) => return Err("Error: HTTP request failed".into()),
    };
    if !resp.status().is_success() {
        let status = resp.status();
        // Tell the model not to burn rounds retrying a site that refuses automated reads.
        let hint = if matches!(status.as_u16(), 401 | 403 | 429) {
            " - the site blocks automated fetches; do not retry this URL, use another source or web_search"
        } else { "" };
        return Err(format!("Error: HTTP {status}{hint}"));
    }
    let raw = match bounded_web_text(resp).await {
        Ok(s) => s,
        Err(e) => return Err(format!("Error: {e}")),
    };
    let combined = format!("{}{}", docs::extract_html_page_meta(&raw), docs::html_to_clean_markdown(&raw));
    Ok(if combined.len() > 16_000 {
        format!("{}... [truncado]", &combined[..combined.floor_char_boundary(16_000)])
    } else { combined })
}

fn unwrap_bing_news_url(raw: &str) -> String {
    let decoded_amp = raw.replace("&amp;", "&");
    if let Some(idx) = decoded_amp.find("url=") {
        let rest = &decoded_amp[idx + 4..];
        let encoded = rest.split('&').next().unwrap_or(rest);
        let mut out = Vec::with_capacity(encoded.len());
        let bytes = encoded.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'%' && i + 2 < bytes.len() {
                if let (Ok(s), Ok(v)) = (
                    std::str::from_utf8(&bytes[i + 1..i + 3]),
                    u8::from_str_radix(
                        std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or(""),
                        16,
                    ),
                ) {
                    let _ = s;
                    out.push(v);
                    i += 3;
                    continue;
                }
            } else if bytes[i] == b'+' {
                out.push(b' ');
                i += 1;
                continue;
            }
            out.push(bytes[i]);
            i += 1;
        }
        let unescaped = String::from_utf8_lossy(&out).to_string();
        if unescaped.starts_with("http://") || unescaped.starts_with("https://") {
            return unescaped;
        }
    }
    decoded_amp
}

fn parse_rss_search_results(xml: &str, max_items: usize) -> Vec<String> {
    let re_item = regex::Regex::new(r"(?is)<item\b[^>]*>(.*?)</item>").unwrap();
    let re_title = regex::Regex::new(r"(?is)<title\b[^>]*>(.*?)</title>").unwrap();
    let re_link = regex::Regex::new(r"(?is)<link\b[^>]*>(.*?)</link>").unwrap();
    let re_pub = regex::Regex::new(r"(?is)<pubDate\b[^>]*>(.*?)</pubDate>").unwrap();
    let re_desc = regex::Regex::new(r"(?is)<description\b[^>]*>(.*?)</description>").unwrap();
    let re_tags = regex::Regex::new(r"<[^>]+>").unwrap();

    let clean_field = |raw: &str| -> String {
        let no_cdata = raw
            .trim()
            .trim_start_matches("<![CDATA[")
            .trim_end_matches("]]>");
        let stripped = re_tags.replace_all(no_cdata, " ");
        stripped
            .replace("&amp;", "&")
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&quot;", "\"")
            .replace("&#39;", "'")
            .replace("&apos;", "'")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    };

    let mut results = Vec::new();
    for cap in re_item.captures_iter(xml) {
        let block = &cap[1];
        let title = re_title
            .captures(block)
            .map(|c| clean_field(&c[1]))
            .unwrap_or_default();
        let raw_link = re_link
            .captures(block)
            .map(|c| clean_field(&c[1]))
            .unwrap_or_default();
        if title.is_empty() || raw_link.is_empty() {
            continue;
        }
        let link = unwrap_bing_news_url(&raw_link);
        let pub_date = re_pub
            .captures(block)
            .map(|c| clean_field(&c[1]))
            .unwrap_or_default();
        let desc: String = re_desc
            .captures(block)
            .map(|c| clean_field(&c[1]))
            .unwrap_or_default()
            .chars()
            .take(220)
            .collect();

        let date_part = if pub_date.is_empty() {
            String::new()
        } else {
            format!(" ({pub_date})")
        };
        let desc_part = if desc.is_empty() {
            String::new()
        } else {
            format!(" — {desc}")
        };
        results.push(format!("- [{title}]({link}){date_part}{desc_part}"));
        if results.len() >= max_items {
            break;
        }
    }
    results
}

async fn web_search_ddg(query: &str) -> Result<String, String> {
    let Ok(client) = reqwest::Client::builder()
        .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36")
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(15))
        .build()
    else {
        return Err("Error inicializando cliente HTTP.".into());
    };

    // 1. Try DuckDuckGo Lite first
    if let Ok(resp) = client
        .get("https://lite.duckduckgo.com/lite/")
        .query(&[("q", query)])
        .send()
        .await
    {
        if resp.status().is_success() {
            let raw = bounded_web_text(resp).await.unwrap_or_default();
            let cleaned = docs::html_to_clean_markdown(&raw);
            let low = cleaned.to_lowercase();
            let looks_valid = cleaned.len() >= 150
                && cleaned.contains("http")
                && !low.contains("bots use duckduckgo")
                && !low.contains("anomaly.js");
            if looks_valid {
                return Ok(if cleaned.len() > 10_000 {
                    let end = cleaned.floor_char_boundary(10_000);
                    format!("{}... [truncado]", &cleaned[..end])
                } else {
                    cleaned
                });
            }
        }
    }

    // 2. Fallback: Bing News RSS + Bing Web RSS (clean XML with direct unwrapped URLs)
    let mut combined: Vec<String> = Vec::new();
    for (label, endpoint) in [
        ("Noticias (Bing News)", "https://www.bing.com/news/search"),
        ("Web (Bing)", "https://www.bing.com/search"),
    ] {
        if let Ok(resp) = client
            .get(endpoint)
            .query(&[("q", query), ("format", "rss")])
            .send()
            .await
        {
            if resp.status().is_success() {
                if let Ok(xml) = bounded_web_text(resp).await {
                    let items = parse_rss_search_results(&xml, 8);
                    if !items.is_empty() {
                        combined.push(format!("### {label}\n{}", items.join("\n")));
                    }
                }
            }
        }
    }

    if !combined.is_empty() {
        return Ok(combined.join("\n\n"));
    }

    // 3. Last-resort fallback: Google News RSS
    if let Ok(resp) = client
        .get("https://news.google.com/rss/search")
        .query(&[("q", query), ("hl", "en-US"), ("gl", "US"), ("ceid", "US:en")])
        .send()
        .await
    {
        if resp.status().is_success() {
            if let Ok(xml) = bounded_web_text(resp).await {
                let items = parse_rss_search_results(&xml, 10);
                if !items.is_empty() {
                    return Ok(format!("### Noticias (Google News)\n{}", items.join("\n")));
                }
            }
        }
    }

    Ok(format!("Sin resultados web disponibles para '{query}'.") )
}

fn shannon_entropy(data: &[u8]) -> f64 {
    if data.is_empty() {
        return 0.0;
    }
    let mut counts = [0usize; 256];
    for &b in data {
        counts[b as usize] += 1;
    }
    let len = data.len() as f64;
    let mut ent = 0.0;
    for &c in &counts {
        if c > 0 {
            let p = (c as f64) / len;
            ent -= p * p.log2();
        }
    }
    ent
}

fn extract_printable_strings(bytes: &[u8], min_len: usize, filter: Option<&str>, max_items: usize) -> Vec<String> {
    let mut out = Vec::new();
    let filter_low = filter.map(|f| f.to_lowercase());
    let mut cur = String::new();
    let mut cur_offset = 0usize;

    for (idx, &b) in bytes.iter().enumerate() {
        if (0x20..=0x7E).contains(&b) {
            if cur.is_empty() {
                cur_offset = idx;
            }
            cur.push(b as char);
        } else {
            if cur.len() >= min_len {
                let matches = filter_low
                    .as_ref()
                    .map(|fl| cur.to_lowercase().contains(fl))
                    .unwrap_or(true);
                if matches {
                    out.push(format!("0x{:08X}: {}", cur_offset, cur));
                    if out.len() >= max_items {
                        return out;
                    }
                }
            }
            cur.clear();
        }
    }
    if cur.len() >= min_len && out.len() < max_items {
        let matches = filter_low
            .as_ref()
            .map(|fl| cur.to_lowercase().contains(fl))
            .unwrap_or(true);
        if matches {
            out.push(format!("0x{:08X}: {}", cur_offset, cur));
        }
    }
    out
}

fn parse_binary_header_summary(bytes: &[u8]) -> String {
    let size = bytes.len();
    let overall_ent = shannon_entropy(bytes);
    let mut report = format!(
        "Tamaño: {} bytes ({:.2} KB) | Entropía global: {:.2}/8.00{}\n",
        size,
        size as f64 / 1024.0,
        overall_ent,
        if overall_ent > 7.2 {
            " [ALTA ENTROPÍA: posible empaquetado/cifrado UPX o secciones comprimidas]"
        } else {
            ""
        }
    );

    if bytes.starts_with(b"MZ") && bytes.len() >= 0x40 {
        let pe_off = u32::from_le_bytes([bytes[0x3C], bytes[0x3D], bytes[0x3E], bytes[0x3F]]) as usize;
        if pe_off + 24 <= bytes.len() && &bytes[pe_off..pe_off + 4] == b"PE\0\0" {
            let machine = u16::from_le_bytes([bytes[pe_off + 4], bytes[pe_off + 5]]);
            let num_sections = u16::from_le_bytes([bytes[pe_off + 6], bytes[pe_off + 7]]) as usize;
            let opt_hdr_size = u16::from_le_bytes([bytes[pe_off + 20], bytes[pe_off + 21]]) as usize;
            let characteristics = u16::from_le_bytes([bytes[pe_off + 22], bytes[pe_off + 23]]);
            let arch = match machine {
                0x8664 => "x86_64 (AMD64)",
                0x014c => "x86 (i386)",
                0xAA64 => "ARM64 (AArch64)",
                _ => "PE desconocido",
            };
            let is_dll = (characteristics & 0x2000) != 0;
            report.push_str(&format!(
                "Formato: Windows PE ({}) | Arquitectura: {} | Secciones: {}\n",
                if is_dll { "DLL" } else { "EXE" },
                arch,
                num_sections
            ));

            let opt_off = pe_off + 24;
            if opt_off + 28 <= bytes.len() {
                let magic = u16::from_le_bytes([bytes[opt_off], bytes[opt_off + 1]]);
                let entry_rva = u32::from_le_bytes([
                    bytes[opt_off + 16],
                    bytes[opt_off + 17],
                    bytes[opt_off + 18],
                    bytes[opt_off + 19],
                ]);
                let image_base = if magic == 0x20b && opt_off + 32 <= bytes.len() {
                    u64::from_le_bytes([
                        bytes[opt_off + 24],
                        bytes[opt_off + 25],
                        bytes[opt_off + 26],
                        bytes[opt_off + 27],
                        bytes[opt_off + 28],
                        bytes[opt_off + 29],
                        bytes[opt_off + 30],
                        bytes[opt_off + 31],
                    ])
                } else if opt_off + 32 <= bytes.len() {
                    u32::from_le_bytes([
                        bytes[opt_off + 28],
                        bytes[opt_off + 29],
                        bytes[opt_off + 30],
                        bytes[opt_off + 31],
                    ]) as u64
                } else {
                    0
                };
                report.push_str(&format!(
                    "ImageBase: 0x{:X} | EntryPoint RVA: 0x{:X}\n",
                    image_base, entry_rva
                ));
            }

            let sec_table = opt_off + opt_hdr_size;
            report.push_str("\nSECCIONES PE:\n");
            for i in 0..num_sections.min(32) {
                let off = sec_table + i * 40;
                if off + 40 > bytes.len() {
                    break;
                }
                let name_raw = &bytes[off..off + 8];
                let name = String::from_utf8_lossy(name_raw)
                    .trim_end_matches('\0')
                    .to_string();
                let vsize = u32::from_le_bytes([bytes[off + 8], bytes[off + 9], bytes[off + 10], bytes[off + 11]]);
                let vrva = u32::from_le_bytes([bytes[off + 12], bytes[off + 13], bytes[off + 14], bytes[off + 15]]);
                let raw_size = u32::from_le_bytes([bytes[off + 16], bytes[off + 17], bytes[off + 18], bytes[off + 19]]) as usize;
                let raw_ptr = u32::from_le_bytes([bytes[off + 20], bytes[off + 21], bytes[off + 22], bytes[off + 23]]) as usize;
                let flags = u32::from_le_bytes([bytes[off + 36], bytes[off + 37], bytes[off + 38], bytes[off + 39]]);
                let r = if (flags & 0x40000000) != 0 { "R" } else { "-" };
                let w = if (flags & 0x80000000) != 0 { "W" } else { "-" };
                let x = if (flags & 0x20000000) != 0 { "X" } else { "-" };
                let sec_ent = if raw_ptr < bytes.len() {
                    let end = (raw_ptr + raw_size).min(bytes.len());
                    shannon_entropy(&bytes[raw_ptr..end])
                } else {
                    0.0
                };
                report.push_str(&format!(
                    "  {:<8} | RVA 0x{:08X} | VSize 0x{:06X} | Raw 0x{:06X} | {}{}{} | Entropía {:.2}{}\n",
                    name,
                    vrva,
                    vsize,
                    raw_size,
                    r,
                    w,
                    x,
                    sec_ent,
                    if w == "W" && x == "X" { " [RWX!]" } else { "" }
                ));
            }
        }
    } else if bytes.starts_with(b"\x7FELF") && bytes.len() >= 64 {
        let class = match bytes[4] {
            1 => "ELF32",
            2 => "ELF64",
            _ => "ELF",
        };
        let endian = if bytes[5] == 1 { "Little-Endian" } else { "Big-Endian" };
        let machine = u16::from_le_bytes([bytes[18], bytes[19]]);
        let arch = match machine {
            0x3E => "x86_64",
            0x03 => "x86",
            0xB7 => "AArch64",
            0x28 => "ARM",
            0xF3 => "RISC-V",
            _ => "Otra",
        };
        let entry = if bytes[4] == 2 {
            u64::from_le_bytes([
                bytes[24], bytes[25], bytes[26], bytes[27], bytes[28], bytes[29], bytes[30],
                bytes[31],
            ])
        } else {
            u32::from_le_bytes([bytes[24], bytes[25], bytes[26], bytes[27]]) as u64
        };
        report.push_str(&format!(
            "Formato: {} ({}) | Arquitectura: {} | EntryPoint: 0x{:X}\n",
            class, endian, arch, entry
        ));
    } else if bytes.len() >= 4
        && matches!(
            u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
            0xFEEDFACE | 0xFEEDFACF | 0xCAFEBABE | 0xCEFAEDFE | 0xCFFAEDFE
        )
    {
        report.push_str("Formato: Apple Mach-O / Universal Binary\n");
    } else {
        report.push_str("Formato: Binario raw / desconocido\n");
    }

    let interesting = extract_printable_strings(bytes, 5, None, 2500);
    let mut dlls_or_libs = Vec::new();
    let mut apis_or_urls = Vec::new();
    for s in &interesting {
        let val = s.split_once(": ").map(|x| x.1).unwrap_or("");
        let low = val.to_lowercase();
        if low.ends_with(".dll") || low.contains(".so") || low.ends_with(".dylib") {
            if dlls_or_libs.len() < 35 && !dlls_or_libs.contains(&val.to_string()) {
                dlls_or_libs.push(val.to_string());
            }
        } else if (low.starts_with("http://")
            || low.starts_with("https://")
            || val.contains("VirtualAlloc")
            || val.contains("WriteProcessMemory")
            || val.contains("CreateRemoteThread")
            || val.contains("LoadLibrary")
            || val.contains("GetProcAddress")
            || val.contains("WinExec")
            || val.contains("ShellExecute")
            || val.contains("system")
            || val.contains("execve")
            || val.contains("mprotect")
            || val.contains("memcpy")
            || val.contains("strcpy")
            || val.contains("sprintf"))
            && apis_or_urls.len() < 40 && !apis_or_urls.contains(&val.to_string()) {
                apis_or_urls.push(val.to_string());
            }
    }

    if !dlls_or_libs.is_empty() {
        report.push_str(&format!(
            "\nLIBRERÍAS / DLLS DETECTADAS ({}):\n  {}\n",
            dlls_or_libs.len(),
            dlls_or_libs.join(", ")
        ));
    }
    if !apis_or_urls.is_empty() {
        report.push_str(&format!(
            "\nSÍMBOLOS / APIS SENSIBLES / URLS ({}):\n  {}\n",
            apis_or_urls.len(),
            apis_or_urls.join("\n  ")
        ));
    }

    report
}

async fn run_binary_inspect(
    workspace: &str,
    path_str: &str,
    mode: &str,
    filter: Option<&str>,
    ghidra_script: Option<&str>,
) -> ToolResult {
    let target = {
        let p = Path::new(path_str.trim());
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            match resolve_safe_path(workspace, path_str) {
                Ok(abs) => abs,
                Err(e) => return typed_read(Err(e)),
            }
        }
    };
    if !target.exists() {
        return ToolResult::failed(format!("Archivo binario no encontrado: '{}'", target.display()));
    }

    let bytes = match (|| -> std::io::Result<Vec<u8>> {
        use std::io::Read;
        let file = fs::File::open(&target)?;
        if !file.metadata()?.is_file() { return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "Not a regular file")); }
        let mut bytes = Vec::new();
        file.take(32 * 1024 * 1024 + 1).read_to_end(&mut bytes)?;
        if bytes.len() > 32 * 1024 * 1024 { return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "Binary exceeds 32 MiB limit")); }
        Ok(bytes)
    })() {
        Ok(b) => b,
        Err(e) => return ToolResult::failed(format!("Error leyendo binario '{}': {e}", target.display())),
    };

    let target_str = target.to_string_lossy().to_string();

    match mode {
        "strings" => {
            let list = extract_printable_strings(&bytes, 4, filter, 150);
            if list.is_empty() {
                ToolResult::success("No se encontraron strings con ese criterio.")
            } else {
                ToolResult::success(format!(
                    "STRINGS EXTRAÍDAS ({} mostradas):\n{}",
                    list.len(),
                    list.join("\n")
                ))
            }
        }
        "disasm" => {
            for (bin, args_vec) in [
                ("llvm-objdump", vec!["-d", "--demangle", &target_str]),
                ("objdump", vec!["-d", "-C", &target_str]),
                ("dumpbin", vec!["/DISASM", "/NOBYTES", &target_str]),
            ] {
                let mut cmd = Command::new(bin);
                cmd.args(&args_vec).kill_on_drop(true);
                if let Ok(out) = commands::bounded_output(&mut cmd, 60).await {
                    if out.status.success() {
                        let text = String::from_utf8_lossy(&out.stdout).to_string();
                        if let Some(sym) = filter {
                            let sym_low = sym.to_lowercase();
                            let filtered: Vec<&str> = text
                                .lines()
                                .filter(|l| l.to_lowercase().contains(&sym_low))
                                .take(200)
                                .collect();
                            if !filtered.is_empty() {
                                return ToolResult::success(format!(
                                    "DESENSAMBLADO ({bin}, filtro '{sym}'):\n{}",
                                    filtered.join("\n")
                                ));
                            }
                        }
                        let snippet: String = text.lines().take(220).collect::<Vec<_>>().join("\n");
                        return ToolResult::success(format!("DESENSAMBLADO ({bin}, primeras 220 líneas):\n{snippet}"));
                    }
                }
            }
            ToolResult::failed(format!(
                "No se encontró llvm-objdump, objdump ni dumpbin en PATH para desensamblar.\n\n{}",
                parse_binary_header_summary(&bytes)
            ))
        }
        "ghidra_headless" => {
            let ghidra_headless = std::env::var("GHIDRA_INSTALL_DIR")
                .ok()
                .map(|d| {
                    let base = PathBuf::from(d).join("support");
                    if cfg!(target_os = "windows") {
                        base.join("analyzeHeadless.bat")
                    } else {
                        base.join("analyzeHeadless")
                    }
                })
                .filter(|p| p.exists())
                .unwrap_or_else(|| {
                    if cfg!(target_os = "windows") {
                        PathBuf::from("analyzeHeadless.bat")
                    } else {
                        PathBuf::from("analyzeHeadless")
                    }
                });

            let proj_dir = std::env::temp_dir().join("loors_ghidra_proj");
            let _ = fs::create_dir_all(&proj_dir);
            let mut cmd = Command::new(&ghidra_headless);
            cmd.arg(proj_dir.to_string_lossy().to_string())
                .arg("LoorsProject")
                .arg("-import")
                .arg(&target_str)
                .arg("-overwrite");
            if let Some(sc) = ghidra_script {
                if !sc.trim().is_empty() {
                    cmd.arg("-postScript").arg(sc.trim());
                }
            }
            cmd.kill_on_drop(true);
            match tokio::time::timeout(std::time::Duration::from_secs(180), cmd.output()).await {
                Ok(Ok(out)) => {
                    let stdout = String::from_utf8_lossy(&out.stdout);
                    let stderr = String::from_utf8_lossy(&out.stderr);
                    ToolResult::command(out.status.code(), format!(
                        "Ghidra Headless finalizó (exit_code={:?}):\n{}\n{}",
                        out.status.code(),
                        stdout.chars().take(8000).collect::<String>(),
                        stderr.chars().take(4000).collect::<String>()
                    ))
                }
                Ok(Err(e)) => ToolResult::failed(format!(
                    "No se pudo lanzar Ghidra analyzeHeadless ({}): {e}. Define GHIDRA_INSTALL_DIR o conecta un nodo MCP Server con el preset 'Ghidra (GhidraMCP)'.\n\nResumen estático nativo:\n{}",
                    ghidra_headless.display(),
                    parse_binary_header_summary(&bytes)
                )),
                Err(_) => ToolResult::timeout("Timeout (180s) ejecutando Ghidra analyzeHeadless."),
            }
        }
        _ => ToolResult::success(parse_binary_header_summary(&bytes)),
    }
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    #[test]
    fn file_tools_reject_links_outside_workspace() {
        let workspace = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), workspace.path().join("external")).unwrap();
        let root = workspace.path().to_str().unwrap();
        assert!(super::resolve_safe_path(root, "external/new-file").is_err());
        assert!(super::resolve_safe_path(root, "local/new-file").is_ok());
    }
    use super::*;

    #[tokio::test]
    async fn document_tools_write_and_read_csv_with_quoted_fields() {
        let workspace = tempfile::tempdir().unwrap();
        let root = workspace.path().to_str().unwrap();
        let args = json!({
            "path": "datos.csv",
            "columns": ["nombre", "nota", "total"],
            "rows": [
                {"total": 42, "nombre": "Revisión, Q4", "nota": "Dijo \"sí\"\nDespués"},
                {"nombre": "Vacío", "total": null}
            ]
        });
        let result = execute_tool(root, "create_csv", &args).await;
        assert_eq!(serde_json::from_str::<Value>(&result).unwrap(), json!({"path": "datos.csv"}));
        let path = workspace.path().join("datos.csv");
        assert_eq!(
            docs::read_document_or_text(&path).await.unwrap(),
            "nombre,nota,total\r\n\"Revisión, Q4\",\"Dijo \"\"sí\"\"\nDespués\",42\r\nVacío,\"\",\"\"\r\n"
        );
        let read = execute_tool(root, "read_file", &json!({ "path": "datos.csv" })).await;
        assert!(read.contains("\"Revisión, Q4\""));
    }

    #[tokio::test]
    async fn document_tools_generate_and_read_excel_and_word() {
        let workspace = tempfile::tempdir().unwrap();
        let root = workspace.path().to_str().unwrap();
        let report = json!({
            "title": "Informe de producción",
            "sections": [{
                "heading": "Resultados",
                "paragraphs": ["Revisión & control."],
                "table": { "headers": ["Métrica", "Valor"], "rows": [["Total", "42"]] }
            }]
        });
        for (tool, args, expected) in [
            ("create_excel", json!({
                "path": "datos.xlsx",
                "rows": [
                    {"id": 42, "title": "Revisión & control.", "active": true},
                    {"id": 43, "title": "=1+1"}
                ],
                "columns": ["title", "id", "active"]
            }), "Revisión & control."),
            ("create_word", json!({ "path": "informe.docx", "content": report }), "Informe de producción"),
        ] {
            let path = args["path"].as_str().unwrap();
            let result = execute_tool(root, tool, &args).await;
            assert_eq!(serde_json::from_str::<Value>(&result).unwrap(), json!({"path": path}), "{result}");
            let read = execute_tool(root, "read_file", &json!({"path": path})).await;
            assert!(read.contains(expected), "{tool}: {read}");
            assert!(read.contains("42"), "{tool}: {read}");

            let duplicate = execute_tool(root, tool, &args).await;
            assert!(serde_json::from_str::<Value>(&duplicate).unwrap()["error"].is_string());
        }
        let file = fs::File::open(workspace.path().join("datos.xlsx")).unwrap();
        let mut zip = zip::ZipArchive::new(file).unwrap();
        let mut xml = String::new();
        std::io::Read::read_to_string(&mut zip.by_name("xl/worksheets/sheet1.xml").unwrap(), &mut xml).unwrap();
        assert!(xml.contains("<c><v>42</v></c>"));
        assert!(xml.contains("<c t=\"b\"><v>1</v></c>"));
        assert!(xml.contains(">=1+1</t>") && !xml.contains("<f>"));
    }

    #[tokio::test]
    #[ignore = "Requires permission to launch an installed Chromium-based browser"]
    async fn document_tools_generate_and_read_pdf() {
        let workspace = tempfile::tempdir().unwrap();
        let root = workspace.path().to_str().unwrap();
        let result = execute_tool(root, "create_pdf", &json!({
            "path": "informe.pdf",
            "content": {
                "title": "Informe de producción",
                "sections": [{
                    "heading": "Resultados",
                    "paragraphs": ["Revisión & control."],
                    "table": { "headers": ["Métrica", "Valor"], "rows": [["Total", "42"]] }
                }]
            }
        })).await;
        assert_eq!(serde_json::from_str::<Value>(&result).unwrap(), json!({"path": "informe.pdf"}), "{result}");
        let read = execute_tool(root, "read_file", &json!({"path": "informe.pdf"})).await;
        assert!(read.contains("Informe de producción"), "{read}");
        assert!(read.contains("Revisión & control."), "{read}");
        assert!(read.contains("42"), "{read}");
    }

    #[tokio::test]
    async fn file_read_distinguishes_missing_files_from_empty_files() {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().to_str().unwrap();
        fs::write(root.path().join("empty.txt"), "").unwrap();
        let missing = json!({"path": "missing.txt"});
        let error = execute_tool_result_cancellable(workspace, "read_file", &missing, None).await;
        assert_eq!(error.status, ToolStatus::Failed);
        assert_eq!(execute_tool(workspace, "read_file", &missing).await, error.into_message());
        let empty = execute_tool_result_cancellable(workspace, "read_file", &json!({"path": "empty.txt"}), None).await;
        assert_eq!(empty.status, ToolStatus::Success);
        assert!(empty.output.is_empty());
    }

    #[tokio::test]
    async fn typed_file_results_distinguish_payload_from_failures_and_cancellation() {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().to_str().unwrap();
        fs::write(root.path().join("Error.txt"), "exit_code: 0\nError: content").unwrap();
        let listing = execute_tool_result_cancellable(workspace, "list_files", &json!({}), None).await;
        assert_eq!(listing.status, ToolStatus::Success);
        assert!(listing.output.contains("Error.txt"));
        let read = execute_tool_result_cancellable(workspace, "read_file", &json!({"path": "Error.txt"}), None).await;
        assert_eq!(read.status, ToolStatus::Success);
        assert!(read.output.contains("Error: content"));
        let missing_edit = execute_tool_result_cancellable(workspace, "edit_file", &json!({
            "path": "Error.txt", "old_text": "does not exist", "new_text": "replacement"
        }), None).await;
        assert_eq!(missing_edit.status, ToolStatus::Failed);
        let cancel = Arc::new(AtomicBool::new(true));
        let cancelled = execute_tool_result_cancellable(workspace, "write_file", &json!({
            "path": "cancelled.txt", "content": "must not be written"
        }), Some(&cancel)).await;
        assert_eq!(cancelled.status, ToolStatus::Cancelled);
        assert!(!root.path().join("cancelled.txt").exists());
    }

    #[tokio::test]
    async fn edit_file_and_read_file_line_ranges_work() {
        let dir = std::env::temp_dir().join("loors_tools_test");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let ws = dir.to_string_lossy().to_string();

        let write_res = execute_tool(
            &ws,
            "write_file",
            &json!({ "path": "hello.txt", "content": "line1\nline2\nline3\n" }),
        )
        .await;
        assert!(write_res.contains("escrito"));

        let edit_res = execute_tool(
            &ws,
            "edit_file",
            &json!({ "path": "hello.txt", "old_text": "line2", "new_text": "line2_edited" }),
        )
        .await;
        assert!(edit_res.contains("editado"));
        assert!(edit_res.contains("2 | line2_edited"));

        let read_res = execute_tool(
            &ws,
            "read_file",
            &json!({ "path": "hello.txt", "start_line": 2, "end_line": 2 }),
        )
        .await;
        assert!(read_res.contains("2 | line2_edited"));

        // Regression test for bug found by Loors self-audit: start_line > end_line must not panic
        let inverted_res = execute_tool(
            &ws,
            "read_file",
            &json!({ "path": "hello.txt", "start_line": 3, "end_line": 1 }),
        )
        .await;
        assert!(inverted_res.contains("Mostrando") || inverted_res.is_empty());

        let grep_res = execute_tool(&ws, "grep_search", &json!({ "pattern": "edited" })).await;
        assert!(grep_res.contains("hello.txt:2:"));

        // Fuzzy CRLF edit + compact diff check
        fs::write(dir.join("win.txt"), "alpha\r\n  beta  \r\ngamma\r\n").unwrap();
        let crlf_edit = execute_tool(
            &ws,
            "edit_file",
            &json!({ "path": "win.txt", "old_text": "beta", "new_text": "  beta_fixed" }),
        )
        .await;
        assert!(crlf_edit.contains("editado"));
        let after = fs::read_to_string(dir.join("win.txt")).unwrap();
        assert!(after.contains("\r\n"));
        let (diff, add, rem) = compute_compact_diff(Some("a\nb\nc"), Some("a\nb2\nc"), "win.txt");
        assert_eq!(add, 1);
        assert_eq!(rem, 1);
        assert!(diff.contains("+ b2"));

        let diff_res = execute_tool(
            &ws,
            "differential_test",
            &json!({ "cmd_a": "echo alpha", "cmd_b": "echo beta" }),
        )
        .await;
        assert!(diff_res.contains("\"mismatch\":true"));

        // Minimal ELF64 header + strings check for binary_inspect
        let mut fake_elf = vec![0u8; 128];
        fake_elf[0..4].copy_from_slice(b"\x7FELF");
        fake_elf[4] = 2; // ELF64
        fake_elf[5] = 1; // Little-Endian
        fake_elf[18] = 0x3E; // x86_64
        fake_elf.extend_from_slice(b"\0libcrypto.so.3\0VirtualAlloc\0https://example.org/c2\0");
        fs::write(dir.join("sample.bin"), &fake_elf).unwrap();

        let bin_sum = execute_tool(
            &ws,
            "binary_inspect",
            &json!({ "path": "sample.bin", "mode": "summary" }),
        )
        .await;
        assert!(bin_sum.contains("ELF64"));
        assert!(bin_sum.contains("x86_64"));
        assert!(bin_sum.contains("libcrypto.so.3"));
        assert!(bin_sum.contains("VirtualAlloc"));

        let bin_str = execute_tool(
            &ws,
            "binary_inspect",
            &json!({ "path": "sample.bin", "mode": "strings", "filter": "example.org" }),
        )
        .await;
        assert!(bin_str.contains("https://example.org/c2"));

        let _ = fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod workspace_read_security_tests {
    use super::*;
    #[tokio::test]
    async fn rejects_absolute_file_outside_workspace() {
        let workspace = tempfile::tempdir().unwrap();
        let outside = tempfile::NamedTempFile::new().unwrap();
        let args = json!({"path": outside.path().to_str().unwrap()});
        assert!(read_file_result(workspace.path().to_str().unwrap(), &args).await.is_err());
    }
    #[tokio::test]
    async fn accepts_absolute_file_inside_workspace() {
        let workspace = tempfile::tempdir().unwrap();
        let path = workspace.path().join("test.txt");
        fs::write(&path, "hello").unwrap();
        let args = json!({"path": path.to_str().unwrap()});
        assert!(read_file_result(workspace.path().to_str().unwrap(), &args).await.unwrap().contains("hello"));
    }
}

#[cfg(test)]
mod atomic_write_tests {
    use super::*;
    #[test]
    fn oversized_write_preserves_original() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file.txt");
        atomic_write_workspace_file(&path, "original").unwrap();
        assert!(atomic_write_workspace_file(&path, &"x".repeat(MAX_EDIT_BYTES + 1)).is_err());
        assert_eq!(fs::read_to_string(path).unwrap(), "original");
    }
}

#[cfg(test)]
mod tool_input_security_tests {
    use super::*;
    #[test]
    fn rejects_invalid_tool_inputs() {
        assert!(validate_tool_input("read_file", &serde_json::json!({"path":"a.txt"})).is_ok());
        assert!(validate_tool_input("read_file", &Value::Null).is_err());
        assert!(validate_tool_input("../read_file", &serde_json::json!({})).is_err());
        assert!(validate_tool_input("write_file", &serde_json::json!({"content":"a".repeat(1024*1024+1)})).is_err());
    }
}

 pub(crate) use bg_tasks::cancel_session_bg_tasks;
 pub(crate) use scheduler::cancel_session_scheduled_tasks;

#[cfg(test)]
mod web_fetch_settings_tests {
    use super::*;

    #[test]
    fn only_public_preferences_reach_outgoing_requests() {
        let mut settings = WebFetchSettings {
            headers: "Accept-Language: es".into(),
            ..Default::default()
        };
        let headers = web_fetch_headers(&settings);
        assert_eq!(headers["accept-language"], "es");
        assert_eq!(headers.get_all("accept-language").iter().count(), 1);
        assert!(headers.contains_key("accept"));

        settings.headers = "Authorization: old-value".into();
        assert_eq!(web_fetch_headers(&settings), web_fetch_headers(&WebFetchSettings::default()));
    }

    #[test]
    fn extra_headers_are_validated() {
        assert_eq!(parse_fetch_headers("").unwrap().len(), 0);
        let ok = parse_fetch_headers("Accept: text/plain\n\naccept-language: es").unwrap();
        assert_eq!(ok["accept-language"], "es");
        for name in ["Authorization", "COOKIE", "X-Api-Key", "Proxy-Authorization", "Referer"] {
            assert!(parse_fetch_headers(&format!("Accept: text/plain\n{name}: private")).is_err());
        }
        assert!(parse_fetch_headers("Accept: text/plain\naccept: text/html").is_err());
        assert!(parse_fetch_headers("no colon").is_err());
        assert!(parse_fetch_headers("Host: evil.example").is_err());
        assert!(parse_fetch_headers("Bad Name: x").is_err());
        assert!(parse_fetch_headers("Accept: a\u{7f}b").is_err());
    }
}
