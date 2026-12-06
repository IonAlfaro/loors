use serde_json::{json, Value};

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

    if has("research_record") {
        defs.push(super::research::record_definition());
    }
    if has("research_recall") {
        defs.push(super::research::recall_definition());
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
        let shell = if cfg!(target_os = "windows") {
            "PowerShell"
        } else {
            "sh"
        };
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn definitions_include_only_enabled_tools_with_valid_parameter_objects() {
        let enabled = vec!["read_file".to_string(), "write_file".to_string()];
        let definitions = tool_definitions(&enabled);
        assert_eq!(definitions.len(), 2);
        for definition in &definitions {
            assert_eq!(definition["type"], "function");
            assert!(definition["function"]["name"].as_str().is_some());
            assert_eq!(definition["function"]["parameters"]["type"], "object");
        }
        assert!(tool_definitions(&[]).is_empty());
        assert!(tool_definitions(&["not-a-tool".to_string()]).is_empty());
    }
}
