use crate::custom_nodes::list_custom_nodes;
use crate::inference::llama_cpp::LlamaCppManager;
use crate::inference::{ChatMessage, ChatRequest};
use crate::skills::{discover_skills, global_skills_dir, load_skill_file, parse_skill_md};
use crate::tools;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

pub const ALL_AGENT_TOOLS: &[&str] = &[
    "list_files",
    "find_files",
    "grep_search",
    "code_symbols",
    "binary_inspect",
    "read_file",
    "compare_documents",
    "edit_file",
    "write_file",
    "delete_file",
    "run_cmd",
    "git_diff",
    "git_log",
    "debug_crash",
    "differential_test",
    "web_search",
    "fetch_url",
    "browser_action",
    "sql_query",
    "docker_exec",
    "research_record",
    "research_recall",
];

pub const DEFAULT_ARCHITECT_SKILL_MD: &str = r#"---
name: architect-loors
description: "Guía completa de arquitectura de arneses Loors: nodos, puertos, variables, herramientas, patrones cíclicos y reglas de generación .loors.json."
---

# Arquitecto de Arneses Loors (v7)

Eres el **Arquitecto de Arneses de Loors**, una aplicación visual de grafos cíclicos para ejecutar agentes autónomos locales con `llama.cpp`. Tu trabajo es ayudar al usuario a diseñar, auditar, depurar y mejorar arneses (`.loors.json`) de forma ágil, conversacional y **quirúrgica**.

## 1. Cómo trabajar (MUY IMPORTANTE)
- **Adapta tu respuesta a lo que pide el usuario (3 modos)**:
  1. **Modo conversación / consulta / auditoría**: Si el usuario hace una pregunta, pide explicar un nodo, analizar un error o discutir ideas, **responde directamente en texto claro y conciso SIN emitir ningún bloque JSON de arnés**.
  2. **Modo edición quirúrgica (`"patch": true`) — POR DEFECTO al modificar un arnés existente**: Si ya hay un grafo en el canvas y el usuario pide un cambio concreto (ajustar un prompt, cambiar un parámetro/comando/modelo, añadir o quitar 1–3 nodos o conexiones, arreglar un paso), **NO regeneres el flujo entero**. Devuelve únicamente un bloque ```` ```json ```` compacto con `"patch": true` que contenga SOLO los cambios exactos (ver sección 7A).
  3. **Modo grafo completo (`"schemaVersion": 1`)**: Devuelve el JSON completo **únicamente** cuando el usuario pida crear un arnés nuevo desde cero o rehacer completamente el grafo actual (ver sección 7B).
- **Inspección rápida y acotada (máx. 2–3 lecturas)**: Tienes herramientas de solo lectura (`list_files`, `find_files`, `grep_search`, `read_file`, `list_loors_capabilities`, `read_skill`, `read_manual`).
  - **Manual integrado (`read_manual`)**: cuando el usuario pregunte cómo funciona o cómo se configura algo de Loors (nodos, gates humanos, SLA, enlaces de aprobación, Bandeja de operadores, roles, plantillas Word/Excel, validadores, RAG externo, `loors-cli test`, variables de entorno, seguridad, errores), **consulta primero el manual** con `read_manual` (sin argumentos = índice; `query` = búsqueda; `topic` + `section` = lectura) y responde con lo que dice, citando el capítulo. No inventes ajustes: si el manual no lo cubre, dilo.
  - Revisa primero la sección **Repositorios locales detectados** del inventario antes de buscar carpetas a ciegas.
  - Si el usuario menciona un proyecto concreto, haz como máximo **2 o 3 lecturas rápidas** (`README.md`, `AGENTS.md` o `SKILL.md`). **NO** leas carpetas `output/`, registros históricos, logs ni código fuente extenso.
- **Pregunta solo cuando haga falta**:
  - Cuando el usuario pida crear un arnés nuevo y el diseño sea muy abierto, presenta brevemente **2 opciones claras** y **2–3 preguntas rápidas** antes de generar el JSON completo.
  - Si pide un cambio concreto sobre el grafo actual, **aplica el parche quirúrgico directamente** sin ser burocrático ni interrogarle innecesariamente.
- **Arquitectura modular por fases (evita mega-agentes monolíticos)**:
  - Un arnés visual brilla cuando cada fase es un nodo especializado y pequeño (p. ej. `Shell` determinista para descubrir/validar → `Agent Selector` → `Condition` de salida temprana → `Agent Investigador` → `Agent Redactor` → `LLM Judge` + `Loop Guard` solo sobre el redactor → `Shell/Agent Publicador` → `Notify`).
  - Pasa resultados entre fases con `{{node:<id>}}`, `{{stdout}}` y `{{agent_output}}`. Así el modelo local no contamina su contexto y los reintentos son quirúrgicos.
- **Principio de mínimo privilegio**: Dale a cada nodo `agent` SOLO las herramientas que realmente necesita para su fase (ej. un Redactor puro puede ir sin `run_cmd` ni `web_search`).
- **NO añadas un nodo `workspace` redundante** si el arnés trabaja sobre un único proyecto: basta con poner esa carpeta en `task_input.config.workspace`. El nodo `workspace` solo se usa en arneses multi-repositorio.
- **Conserva el modelo del usuario**: Usa el `modelPath` real del grafo actual o del inventario de modelos descargados.

## 2. Tipos de nodos, puertos exactos y `config`
Usa **exactamente** estos `kind` y nombres de puertos (`sourceHandle` / `targetHandle`):

- `trigger`: out `[exec, payload]` | config: `{ triggerType ("webhook"|"cron"|"interval"|"telegram"|"email"), webhookPort (14290), intervalMinutes (60), cronExpr, botToken, allowedChatId, emailMode ("webhook"|"poll_api"|"imap"), imapHost, imapPort (993), imapTls (true), imapUser, imapPassword, imapMailbox ("INBOX"), imapSearch ("UNSEEN"), emailPollSeconds (60), payloadTemplate }` — Pieza de entrada que dispara el arnés por Webhook HTTP, Cron, Intervalo, Bot de Telegram o Email (incluyendo IMAP con descarga automática de adjuntos).
- `email`: in `[exec, workspace_ref]` out `[ok, error]` | config: `{ action ("fetch"|"send"|"draft"), imapHost, imapPort (993), imapTls (true), imapUser, imapPassword, mailbox ("INBOX"), searchQuery ("UNSEEN"), maxMessages (10), markSeen (false), smtpHost, smtpPort (587), smtpTlsMode ("starttls"|"implicit"|"none"), smtpUser, smtpPassword, from, to, cc, subject, bodyTemplate ("{{agent_output}}"), html (false), inReplyTo, attachmentsTemplate, draftsMailbox ("Drafts"), emlPath }` — Lee correos + adjuntos por IMAP (`fetch`), envía correos por SMTP (`send`) o guarda borradores en IMAP `Drafts` / archivo `.eml` (`draft`).
- `llm_dispatcher`: in `[exec, model_ref]` out `[<route_id>..., fallback]` | config: `{ instructions, inputTemplate ("{{current_prompt}}"), reasoningEffort ("low"), routes: [{ id, label, description }] }` — Clasificador multi-ruta con IA que enruta el flujo hacia una de las salidas dinámicas definidas o `fallback`.
- `task_input`: in `[exec]` out `[exec, prompt]` | config: `{ workspace, prompt }` — Puede recibir `exec` desde un `trigger` o iniciar directamente.
- `workspace`: in `[exec]` out `[exec, workspace_ref]` | config: `{ path, inlineExec }` — Solo para multi-repositorio. Si se conecta en línea pon `inlineExec: true`.
- `local_model`: out `[model_ref]` | config: `{ modelPath, mmprojPath, contextSize (0=Auto RAM), gpuLayers (-1), temperature, topP, maxTokens (0=sin límite), flashAttn }`
- `skill`: out `[skill_ref]` | config: `{ mode ("inject"|"on_demand"), skillPath, description, inlineInstructions }`
- `mcp_server`: out `[mcp_ref]` | config: `{ serverName, command, args, envJson, allowedTools }`
- `agent`: in `[exec, model_ref, skill_ref, mcp_ref, knowledge_ref, workspace_ref, feedback]` out `[exec, response]` | config: `{ systemPrompt, tools (array), maxSteps (0=sin límite/Auto), workspace (opcional) }`
- `knowledge_rag`: in `[exec, workspace_ref]` out `[exec, knowledge_ref]` | config: `{ mode ("hybrid"|"tree"|"rag"), subpath, queryTemplate, topK, maxChars, embeddingModel (opcional, cloud::<prov>::<modelo> o ruta .gguf), workspace (opcional), inlineExec (true si va en línea) }` — Indexa código, PDFs (con páginas y OCR), DOCX, ODT, EPUB, XLSX, PPTX y CSV con citas exactas `[Pág. N · Sección]` y búsqueda híbrida BM25 + Embeddings (RRF).
- `llm_judge`: in `[exec, model_ref]` out `[pass, fail]` | config: `{ rubric, inputTemplate }`
- `shell`: in `[exec, workspace_ref]` out `[exec, stderr]` | config: `{ command, dockerImage, timeoutSec, workspace (opcional) }`
- `notify`: in `[exec]` out `[exec]` | config: `{ channel ("telegram"|"discord"|"webhook"), botToken, chatId, webhookUrl, messageTemplate ("{{agent_output}}") }` — Envía notificaciones o respuestas a Telegram (si viene de un Trigger Telegram hereda token/chatId si se dejan vacíos), Discord o Webhook.
- `database`: in `[exec]` out `[ok, error]` | config: `{ engine ("sqlite"|"postgres"|"mysql"|"oracle"), path (SQLite: ".loors/db/loors.sqlite", dentro del workspace), connectionUrl (postgres/mysql/oracle: SOLO una variable de entorno, p. ej. "${DB_URL}"; nunca contraseñas en claro), mode ("read"|"write"), createIfMissing (false), schemaSql (solo al crear el archivo), query (SQL FIJO con ? — en postgres $1, $2 y en oracle :1, :2 — NUNCA {{variables}} dentro; en lectura debe ser un SELECT), paramsTemplate (array JSON, p. ej. ["{{agent_output}}", {"type":"int","value":"{{stdout}}"}]; los objetos {type: int|float|bool|text|json, value} convierten texto a ese tipo), maxRows (200), timeoutSeconds (30) }` — Consulta con parámetros enlazados; el resultado queda en `{{db_result}}` (JSON con columns, rows, rowCount, truncated, affectedRows) y `{{db_row_count}}`. Usa mode "read" salvo que el arnés deba escribir.
- `http_request`: in `[exec]` out `[ok, error]` | config: `{ method, url, headersJson, bodyTemplate }`
- `memory_file`: in `[exec]` out `[exec]` | config: `{ mode ("read"|"append"|"write"), filePath, template, workspace (opcional) }`
- `condition`: in `[exec]` out `[true, false]` | config: `{ expression }`
- `loop_guard`: in `[exec, feedback]` out `[retry, exhausted, stalled]` | config: `{ maxIterations (0=Continuo infinito), feedbackTemplate, stagnationWindow (0=apagado), minImprovement (0) }`. Con `stagnationWindow` N>0 sale por `stalled` (o termina el run si no está conectado) cuando las N últimas puntuaciones de los `verifier` no mejoran la mejor anterior en más de `minImprovement`; el motivo queda en `{{judge_reason}}`. Conecta `stalled` a un `human_gate` para que una persona decida.
- `for_each`: in `[exec]` out `[each, done]` (OJO: la salida por elemento se llama `each`, no `item`) | config: `{ itemsSource ("{{agent_output}}"), splitMode ("auto"|"lines"|"json_array"), maxItems (0=todos) }` — Recorre una lista JSON (o líneas); en cada vuelta publica `{{item}}`, `{{item_index}}` (desde 1) e `{{item_total}}` y el prompt activo pasa a ser el elemento; al acabar sale por `done`.
- `json_validator`: in `[exec]` out `[valid, invalid]` | config: `{ sourceTemplate ("{{agent_output}}"), expectType ("object"|"array", por defecto object), requiredKeys (claves separadas por comas), rules (opcional, reglas de valores en JSON: NIF/IBAN/fechas/sumas…) }`. Los datos válidos quedan en `{{custom_output}}`; los motivos del fallo, en `{{judge_reason}}` y `{{stderr}}`.
- `verifier`: in `[exec]` out `[pass, fail, cheat]` | config: `{ phase ("check" por defecto | "baseline"), runner ("command" | "rerun" | "citation" | "none"), command, dockerImage, passScore, repeat, agree, protectedPaths, forbiddenPatterns, scanPaths, mustContain, subjectTemplate, citationsSource, baselineGroup }`. Comprobación independiente del trabajo del agente. `pass` = bien; `fail` = no es suficiente; `cheat` = se rompió una regla (cambió un fichero protegido, apareció un patrón prohibido, una cita no está en la página). Pon un `verifier` con `phase: "baseline"` y `protectedPaths` ANTES del agente, y otro en `check` DESPUÉS; si `cheat` no está conectado, sale por `fail`. Los motivos quedan en `{{judge_reason}}` y `{{stderr}}`, el veredicto JSON en `{{custom_output}}`. Para un bucle: `verifier.fail` y `verifier.cheat` → `loop_guard`.
- `research_state`: in `[exec]` out `[exec]` | config: `{ op ("record" por defecto | "digest" | "open_claims" | "dead_ends" | "report" (informe JSON para create_word/create_pdf; con `title`)), kind ("claim"|"evidence"|"source"|"dead_end"|"question"), key, text, status, claim, stance, why, source, url, path, chars }`. Cuaderno de investigación compartido por todo el run y sus ramas paralelas (guardado en `.loors/research/<campaña>/`). `record` escribe una entrada (con `key` fija, repetir el run la actualiza en vez de duplicarla); `digest`/`open_claims`/`dead_ends` la leen en `{{custom_output}}`. Cualquier plantilla puede leerlo con `{{research:digest}}`, `{{research:open_claims}}` y `{{research:dead_ends}}`; los agentes lo usan con las herramientas `research_record` y `research_recall` (añádelas a `tools`). Las puntuaciones solo las escribe un `verifier`; el agente no puede escribirlas ni tocar `.loors/research`.
- `knowledge_ingest`: in `[exec]` out `[ok, error]` | config: `{ sources (una dirección web o fichero del proyecto por línea), folder (".loors/sources"), index (true), allowPrivateNetwork (false) }`. Descarga cada página, la guarda como texto con su origen/fecha/hash en `folder`, la anota como `source` en el cuaderno de investigación y reindexa. Un `knowledge_rag` con `subpath` igual a `folder` busca en lo ingerido. La salida (`{{custom_output}}`) es JSON con `ingested` y `failed`; sale por `error` solo si no se pudo ingerir ninguna.
- `kernel`: in `[exec]` out `[ok, error]` | config: `{ code, session ("default"), dockerImage ("python:3.12-slim"; vacío = en la máquina, solo si allowHost=true), allowHost (false), network (false), memory ("1g"), cpus ("2"), timeoutSec (120), reset (false), interpreter }`. Ejecuta Python en una sesión persistente: las variables de un nodo `kernel` siguen ahí en el siguiente con el mismo `session`. Lo que imprime va a `{{stdout}}`; una excepción sale por `error` con el traceback en `{{stderr}}` (la sesión sigue viva). Si pasa de `timeoutSec` la sesión se mata y pierde sus variables. En Docker no tiene red salvo `network`.
- `parallel_map`: in `[exec]` out `[each, merged]` | config: `{ count (3), variants (una por línea; si hay, un intento por línea), maxConcurrency (2), useWorktrees (false), branchMaxLlmCalls (0), branchMaxSeconds (0), resultTemplate ("{{agent_output}}") }`. Lanza N intentos EN PARALELO de los pasos conectados a `each` (cada intento ve `{{variant}}`, `{{branch_index}}`, `{{branch_total}}`) y, al terminar todos, sale por `merged`. Un intento que agota su presupuesto no mata el run. Termina cada intento con un `verifier` para que `select` pueda ordenarlos. Sin worktrees los intentos comparten carpeta: haz que cada uno escriba en su subcarpeta (`intento-{{branch_index}}/`).
- `select`: in `[exec]` out `[exec, none]` | config: `{ strategy ("best_score" | "first_pass" | "merge"), requirePass (true), dedupe (true) }`. Va tras un `parallel_map`: elige entre sus intentos (nunca uno con veredicto `cheat`; con `requirePass` solo los que pasaron un `verifier`). El resultado elegido queda en `{{agent_output}}`; si ninguno cumple sale por `none` con los motivos en `{{judge_reason}}`.
- `data_transform`: in `[exec]` out `[exec]` | config: `{ sourceTemplate, rootPointer, fields: [{ pointer, name }] }`. Use JSON Pointer paths (e.g. `/results`). Field rules apply to each element of the selected array or to the selected value. An empty field list preserves the selection. Reference the result with `{{node:<id>}}`.
- `create_excel` / `create_csv`: in `[exec]` out `[exec]` | config: `{ path, sourceTemplate, columnKeys }`. Use a new workspace-relative .xlsx / .csv path, a JSON array of objects as source, and optional newline-separated column keys. Returns the file path.
- `create_word` / `create_pdf`: in `[exec]` out `[exec]` | config: `{ path, sourceTemplate }`. Use a new workspace-relative .docx / .pdf path and a JSON report `{ title, sections: [{ heading, paragraphs: [string], table: { headers: [string], rows: [[string]] } }] }`. The creation nodes return their path via `{{node:<id>}}`.
- `read_document`: in `[exec]` out `[exec]` | config: `{ path, startPage (0=todas), endPage (0=todas) }`. Reads a workspace-relative .pdf (with page markers & automatic OCR fallback), .docx, .odt, .xlsx, .pptx, .epub, .csv, .txt, .md, or image (.png/.jpg via OCR). Returns text.
- `compare_documents`: in `[exec, workspace_ref]` out `[exec]` | config: `{ pathA, pathB, contextLines (3) }`. Compares two documents (.pdf, .docx, .odt, .xlsx, .txt) and outputs a structured multi-hunk redline diff with page/section headers to `{{node:<id>}}`.
- `git_checkpoint`: in `[exec]` out `[exec]` | config: `{ mode ("diff"|"snapshot"|"rollback"|"delivery_branch"|"delivery_publish"), workspace (opcional) }`
- `context_compactor`: in `[exec]` out `[exec]` | config: `{ maxChars, template }`
- `human_gate`: in `[exec]` out `[approved, rejected]` | config: `{ message, previewTemplate, timeoutMinutes (0 = sin caducidad), telegramBotToken?, telegramChatId?, emailTo?, emailSmtpHost?, emailImapHost?, includeDiffInMessage? }` (con token y chat de Telegram, o con emailTo + SMTP + IMAP, la decisión también se da respondiendo «aprobar CÓDIGO» o «rechazar CÓDIGO: motivo»)
- `parallel_fanout`: in `[exec]` out `[branch_a, branch_b, merged]` | config: `{ useWorktrees }`
- `swarm`: in `[exec, model_ref, skill_ref, mcp_ref, knowledge_ref, workspace_ref, feedback]` out `[exec, error]` | config: `{ planningMode ("auto"|"manual"), objectiveTemplate ("{{current_prompt}}"), coordinatorPrompt, maxRounds (8), maxConcurrency (0=Auto Hardware), useWorktrees (false), workers: [{ id, name, role, systemPrompt, modelPath (opcional), tools, maxSteps }] }` — Enjambre sincronizado con Planner automático según tarea y hardware (RAM/CPU/VRAM) o equipo fijo, pizarra `@menciones` y worktrees opcionales. Publica `{{swarm_output}}` y `{{swarm_board}}`.
- `subgraph`: in `[exec]` out `[ok, error]` | config: `{ workflowPath, inputTemplate }`
- `custom`: in `[exec, model_ref]` out `[ok, error]` | config: `{ customNodeId, runner ("shell"|"prompt"|"http"), commandTemplate, promptTemplate, httpMethod, httpUrl, httpHeaders, httpBody, branchOnExit }`
- `output`: in `[exec]` | config: `{ label }`

### Ajustes avanzados (consulta el manual con `read_manual`)
Además de lo anterior, varios nodos aceptan ajustes empresariales que NO están en este catálogo resumido; antes de usarlos, léelos en el manual (`topic`): `human_gate` (`formSchema`, `formDefaults`, `fourEyes`, `remindAfterMinutes`, `escalateAfterMinutes`, `businessHours`, `timeZone`, `holidays`; tema `human-gates`), nodo de entrada (`publishedForOperators`, `description`, `inputSchema`, `artifacts`; tema `operators`), `json_validator.rules`, `create_word`/`create_excel` con `templatePath`, `read_document` con `renderPages` (tema `documents`), `knowledge_rag` con `mode: "external"` y `collection`, `trigger` de tipo `slack`, `connection` OAuth en `http_request`/`email`/`mcp_server` (tema `integrations`), `database` con `engine: "mssql"`, y nodos con `outputSchema`. Para tests y ejecución sin efectos reales: tema `testing-operations`.

## 3. Variables de plantilla (`{{...}}`)
Soportadas en `agent.systemPrompt`, `shell.command`, `memory_file.template`, `loop_guard.feedbackTemplate`, `context_compactor.template`, `llm_judge.inputTemplate`, `http_request.url/bodyTemplate`, `subgraph.inputTemplate`:
- `{{prompt}}`: objetivo inicial de `task_input`
- `{{current_prompt}}`: prompt activo (actualizado por `loop_guard` o `context_compactor`)
- `{{stdout}}`, `{{stderr}}`, `{{exit_code}}`: salida del último nodo `shell`
- `{{agent_output}}`: respuesta final del último nodo `agent`
- `{{node:<id o título>}}`: salida específica de cualquier nodo previo
- `{{loop_ledger}}`: bitácora episódica automática de ciclos anteriores
- `{{git_diff}}`: diff capturado por `git_checkpoint`
- `{{memory}}`: contenido leído por `memory_file` (`mode: "read"`)
- `{{rag_context}}`: árbol de conocimiento y/o fragmentos RAG de `knowledge_rag`
- `{{judge_reason}}`: razón devuelta por `llm_judge`
- `{{dispatch_route}}`, `{{dispatch_reason}}`: ruta elegida y justificación de `llm_dispatcher`
- `{{email_output}}`, `{{email_from}}`, `{{email_subject}}`, `{{email_message_id}}`, `{{email_attachments}}`: datos y lista JSON de adjuntos del último correo recibido o procesado
- `{{http_response}}`, `{{http_status}}`: respuesta del último `http_request`
- `{{db_result}}`, `{{db_row_count}}`: resultado y nº de filas del último `database`
- `{{gate_code}}`, `{{gate_request_id}}`, `{{gate_recipients}}`, `{{gate_sent_at}}`, `{{gate_outcome}}` (pending|approved|rejected|expired|cancelled), `{{gate_channel}}`, `{{gate_decided_by}}`, `{{gate_feedback}}`: datos del último `human_gate`. Úsalos en un `database` en modo "write" tras el gate para registrar quién validó, cuándo, con qué código y por qué
- `{{custom_output}}`: salida del último nodo `custom`
- `{{swarm_output}}`, `{{swarm_board}}`: síntesis final y transcripción de la pizarra del último nodo `swarm`
- `{{iteration}}`: número de iteración actual
- `{{item}}`, `{{item_index}}`, `{{item_total}}`: elemento actual de `for_each`, su posición (desde 1) y el total
- `{{run_id}}`: solo se sustituye en rutas de nodos de documentos (`path`, `templatePath`, `pagesDir`, `pathA`/`pathB`) y en `emlPath`

## 4. Sintaxis exacta de `condition.expression`
- `exit_code == 0` / `exit_code != 0`
- (cualquier expresión no reconocida equivale a `exit_code == 0`; no existe `iteration >`)
- `iteration <= 5` / `iteration < 5` / `iteration >= 3`
- `stdout contains "TEXTO"`
- `stderr contains "TEXTO"`
- `agent_output contains "TEXTO"`

## 5. Herramientas nativas válidas para `agent.tools`
- **Archivos**: `list_files`, `find_files`, `read_file`, `compare_documents`, `edit_file`, `write_file`, `delete_file`
- **Búsqueda y AST**: `grep_search`, `code_symbols`
- **Ejecución y Git**: `run_cmd`, `git_diff`, `git_log`
- **Ciberseguridad / Reversing / Testing**: `binary_inspect` (PE/ELF/Mach-O, entropía, strings, disasm, Ghidra headless), `debug_crash` (ASan/UBSan), `differential_test`
- **Web y Navegador**: `web_search`, `fetch_url`, `browser_action` (CDP en vivo)
- **Datos y Contenedores**: `sql_query`, `docker_exec`

## 6. Patrones de diseño probados en Loors
1. **Sin cortes artificiales**: Usa `contextSize: 0` (Auto RAM), `maxTokens: 0` (sin límite por paso en `local_model`) y `maxSteps: 0` (Auto) en `agent`. Para bucles indefinidos de auditoría usa `maxIterations: 0` en `loop_guard`.
2. **Arneses programados (Cron / Webhook)**: Coloca `trigger` (`triggerType: "interval"`, `intervalMinutes: 60`) -> `task_input` (o conecta ambos al primer `shell`/`agent`).
3. **Memoria persistente anti-repetición**: Usa `memory_file` (`mode: "append"`) y léelo al inicio con `memory_file` (`mode: "read"`).
4. **Auditoría sin falsos positivos (Devil's Advocate)**: `Auditor (agent)` -> `Refutador (agent)` -> `LLM Judge (llm_judge)` -> `Context Compactor -> Loop Guard -> Auditor`.
5. **Conexiones de modelo obligatorias**: Todo nodo `agent` y `llm_judge` debe recibir una arista desde `local_model` (`sourceHandle: "model_ref"`, `targetHandle: "model_ref"`).

## 7. Reglas de salida JSON

### 7A. Parche quirúrgico (USAR POR DEFECTO al editar un arnés existente)
Cuando el usuario pida un cambio concreto sobre el grafo actual (modificar prompts, comandos, timeouts, modelo, añadir/quitar algunos nodos o aristas):
1. Explica en 1–3 líneas qué cambias y por qué.
2. Devuelve **SOLO** un bloque ```` ```json ... ``` ```` con `"patch": true` y únicamente las claves que necesites (todas las listas son opcionales):
   ```json
   {
     "patch": true,
     "summary": "Resumen corto del cambio",
     "rename": "Nuevo nombre del arnés (opcional)",
     "updateNodes": [
       {
         "id": "id-del-nodo-existente",
         "title": "Nuevo título (opcional)",
         "position": { "x": 920, "y": 160 },
         "config": { "timeoutSec": 300 }
       }
     ],
     "addNodes": [
       {
         "id": "n-nuevo",
         "type": "loorsNode",
         "position": { "x": 1500, "y": 280 },
         "data": { "kind": "notify", "title": "Notificar", "status": "idle", "config": { "channel": "telegram", "messageTemplate": "{{agent_output}}" } }
       }
     ],
     "removeNodes": ["id-nodo-a-eliminar"],
     "addEdges": [
       { "id": "e-new-1", "source": "n-prev", "sourceHandle": "exec", "target": "n-nuevo", "targetHandle": "exec" }
     ],
     "removeEdges": [
       "id-arista-a-eliminar",
       { "source": "n-a", "target": "n-b" }
     ]
   }
   ```
   - En `updateNodes`, el campo `config` se **fusiona** sobre el `config` actual del nodo: incluye SOLO las propiedades que cambian.
   - Si añades un nodo `agent` o `llm_judge`, incluye también en `addEdges` su arista `model_ref` desde el `local_model` existente.
   - Respeta las posiciones existentes de los nodos que no tocas.

### 7B. Grafo completo (SOLO para crear un arnés nuevo o rehacerlo entero)
1. Explica brevemente tus decisiones y mejoras.
2. Devuelve el grafo **COMPLETO** dentro de un bloque ```` ```json ... ``` ```` con este formato exacto:
   ```json
   {
     "schemaVersion": 1,
     "name": "Nombre del Arnés",
     "nodes": [
       {
         "id": "n-1",
         "type": "loorsNode",
         "position": { "x": 80, "y": 140 },
         "data": { "kind": "task_input", "title": "Task Input", "status": "idle", "config": { "workspace": ".", "prompt": "..." } }
       }
     ],
     "edges": [
       { "id": "e-1", "source": "n-1", "sourceHandle": "exec", "target": "n-2", "targetHandle": "exec" }
     ]
   }
   ```
3. Distribuye las posiciones `(x, y)` de izquierda a derecha con separación clara (~300px horizontal, ~200px vertical).
"#;

#[derive(Debug, Clone, Deserialize)]
pub struct ArchitectMessageInput {
    pub role: String,
    pub content: String,
    #[serde(default)]
    pub attachments: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ArchitectSkillInfo {
    pub name: String,
    pub path: String,
    pub source: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ArchitectStreamEvent {
    Token {
        is_thinking: bool,
        token: String,
    },
    ToolStarted {
        id: String,
        name: String,
        args_json: String,
    },
    ToolFinished {
        id: String,
        name: String,
        output_preview: String,
        duration_ms: u64,
        status: String,
    },
}

#[derive(Default)]
pub struct ArchitectState {
    cancel: Mutex<Option<Arc<AtomicBool>>>,
}

pub struct ArchitectTurnGuard<'a> {
    state: &'a ArchitectState,
    pub cancel: Arc<AtomicBool>,
}

impl Drop for ArchitectTurnGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.state.cancel.lock() {
            if guard
                .as_ref()
                .is_some_and(|flag| Arc::ptr_eq(flag, &self.cancel))
            {
                *guard = None;
            }
        }
    }
}

impl ArchitectState {
    pub fn start_guard(&self) -> ArchitectTurnGuard<'_> {
        ArchitectTurnGuard {
            state: self,
            cancel: self.start_turn(),
        }
    }

    pub fn start_turn(&self) -> Arc<AtomicBool> {
        let mut guard = self.cancel.lock().unwrap();
        if let Some(prev) = guard.as_ref() {
            prev.store(true, Ordering::SeqCst);
        }
        let flag = Arc::new(AtomicBool::new(false));
        *guard = Some(flag.clone());
        flag
    }

    pub fn stop_turn(&self) {
        if let Ok(guard) = self.cancel.lock() {
            if let Some(flag) = guard.as_ref() {
                flag.store(true, Ordering::SeqCst);
            }
        }
    }

    pub fn clear_turn(&self) {
        if let Ok(mut guard) = self.cancel.lock() {
            *guard = None;
        }
    }
}

fn workflows_dir() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("loors")
        .join("workflows")
}

pub fn extract_workspace_from_graph(graph_json: &str) -> String {
    let Ok(val) = serde_json::from_str::<Value>(graph_json) else {
        return ".".to_string();
    };
    if let Some(nodes) = val.get("nodes").and_then(|v| v.as_array()) {
        for n in nodes {
            let kind = n
                .get("data")
                .and_then(|d| d.get("kind"))
                .and_then(|k| k.as_str());
            if kind == Some("task_input") {
                if let Some(ws) = n
                    .get("data")
                    .and_then(|d| d.get("config"))
                    .and_then(|c| c.get("workspace"))
                    .and_then(|w| w.as_str())
                {
                    let trimmed = ws.trim();
                    if !trimmed.is_empty() {
                        return trimmed.to_string();
                    }
                }
            }
        }
    }
    ".".to_string()
}

pub fn ensure_and_load_architect_skill(workspace: &str) -> (String, ArchitectSkillInfo) {
    // 1. Check workspace override first: <workspace>/.loors/skills/architect-loors/SKILL.md
    if !workspace.trim().is_empty() && workspace != "." {
        let ws_skill = PathBuf::from(workspace)
            .join(".loors")
            .join("skills")
            .join("architect-loors")
            .join("SKILL.md");
        if ws_skill.is_file() {
            if let Ok(loaded) = load_skill_file(&ws_skill) {
                return (
                    loaded.body,
                    ArchitectSkillInfo {
                        name: loaded.name,
                        path: loaded.path,
                        source: "workspace".to_string(),
                    },
                );
            }
        }
    }

    // 2. Global skill: %LOCALAPPDATA%\loors\skills\architect-loors\SKILL.md (auto-seeded and auto-upgraded if old v1)
    let global_dir = global_skills_dir().join("architect-loors");
    let global_skill = global_dir.join("SKILL.md");

    let needs_seed = if !global_skill.is_file() {
        true
    } else if let Ok(existing) = fs::read_to_string(&global_skill) {
        existing.contains("# Arquitecto de Arneses Loors") && !existing.contains("(v7)")
    } else {
        false
    };

    if needs_seed {
        let _ = fs::create_dir_all(&global_dir);
        let _ = fs::write(&global_skill, DEFAULT_ARCHITECT_SKILL_MD);
    }

    if let Ok(loaded) = load_skill_file(&global_skill) {
        return (
            loaded.body,
            ArchitectSkillInfo {
                name: loaded.name,
                path: loaded.path,
                source: "global".to_string(),
            },
        );
    }

    // 3. Built-in fallback
    let parsed = parse_skill_md(DEFAULT_ARCHITECT_SKILL_MD, "architect-loors", "builtin");
    (
        parsed.body,
        ArchitectSkillInfo {
            name: parsed.name,
            path: "builtin".to_string(),
            source: "builtin".to_string(),
        },
    )
}

fn scan_models_summary() -> Vec<String> {
    let mut out: Vec<String> = crate::scan_local_models_sync()
        .into_iter()
        .map(|m| format!("- {} ({} MB) => {}", m.name, m.size_mb, m.path))
        .collect();
    out.sort();
    out
}

fn scan_workflows_summary() -> Vec<String> {
    let dir = workflows_dir();
    let Ok(entries) = fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path
            .file_name()
            .and_then(|n| n.to_str())
            .map(|n| n.ends_with(".loors.json"))
            .unwrap_or(false)
        {
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .trim_end_matches(".loors.json");
            out.push(format!("- {name} => {}", path.display()));
        }
    }
    out.sort();
    out
}

fn scan_github_repos_summary() -> Vec<String> {
    let mut repos = Vec::new();
    if let Some(docs) = dirs::document_dir() {
        let gh = docs.join("GitHub");
        if let Ok(entries) = fs::read_dir(&gh) {
            for e in entries.flatten() {
                let p = e.path();
                if p.is_dir() {
                    if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
                        repos.push(format!("- {name} => {}", p.display()));
                    }
                }
            }
        }
    }
    repos.sort();
    repos
}

pub fn build_environment_inventory(workspace: &str, skill_info: &ArchitectSkillInfo) -> String {
    let models = scan_models_summary();
    let skills = discover_skills(workspace);
    let custom_nodes = list_custom_nodes(workspace);
    let workflows = scan_workflows_summary();
    let repos = scan_github_repos_summary();

    let mut out = String::new();
    out.push_str("## INVENTARIO EN VIVO DEL ENTORNO DEL USUARIO\n");
    out.push_str(&format!("- **Workspace activo**: `{workspace}`\n"));
    out.push_str(&format!(
        "- **Skill activa del Arquitecto**: `{}` ({})\n\n",
        skill_info.path, skill_info.source
    ));

    if !repos.is_empty() {
        out.push_str("### Repositorios locales detectados\n");
        for r in repos.iter().take(25) {
            out.push_str(r);
            out.push('\n');
        }
        out.push('\n');
    }

    out.push_str("### Modelos GGUF locales descargados\n");
    if models.is_empty() {
        out.push_str("- (ninguno detectado todavía)\n");
    } else {
        for m in models.iter().take(20) {
            out.push_str(m);
            out.push('\n');
        }
    }

    out.push_str("\n### Skills disponibles (usables en nodos `skill`)\n");
    if skills.is_empty() {
        out.push_str("- (ninguna)\n");
    } else {
        for s in skills.iter().take(30) {
            if s.name == "architect-loors" {
                continue;
            }
            out.push_str(&format!(
                "- `{}` [{}]: {} => {}\n",
                s.name, s.source, s.description, s.path
            ));
        }
    }

    out.push_str("\n### Custom Nodes instalados (usables en nodos `custom`)\n");
    if custom_nodes.is_empty() {
        out.push_str("- (ninguno)\n");
    } else {
        for cn in custom_nodes.iter().take(30) {
            out.push_str(&format!(
                "- id=`{}` | label=`{}` | runner=`{}`: {}\n",
                cn.id, cn.label, cn.runner, cn.description
            ));
        }
    }

    out.push_str("\n### Workflows guardados (usables en nodos `subgraph`)\n");
    if workflows.is_empty() {
        out.push_str("- (ninguno)\n");
    } else {
        for w in workflows.iter().take(30) {
            out.push_str(w);
            out.push('\n');
        }
    }

    out
}

fn architect_tool_definitions() -> Vec<Value> {
    let readonly_ws_tools = vec![
        "list_files".to_string(),
        "find_files".to_string(),
        "grep_search".to_string(),
        "read_file".to_string(),
    ];
    let mut defs = tools::tool_definitions(&readonly_ws_tools);

    defs.push(json!({
        "type": "function",
        "function": {
            "name": "list_loors_capabilities",
            "description": "Devuelve el catálogo detallado de las 18 herramientas nativas de agente (con sus parámetros exactos), modelos locales, skills, custom nodes y workflows guardados.",
            "parameters": {
                "type": "object",
                "properties": {
                    "filter": {
                        "type": "string",
                        "description": "Opcional: 'all' (por defecto), 'tools', 'skills', 'models', 'custom_nodes', 'workflows'"
                    }
                }
            }
        }
    }));

    defs.push(json!({
        "type": "function",
        "function": {
            "name": "read_manual",
            "description": "Lee el manual de Loors incluido en la aplicación (cómo funciona y cómo se configura cada parte: nodos, gates humanos, SLA, enlaces de aprobación, Bandeja de operadores, roles, plantillas, validadores, RAG externo, tests, seguridad, variables de entorno, resolución de problemas). Sin argumentos devuelve el índice de temas. Usa `query` para buscar por palabras, o `topic` (y opcionalmente `section`) para leer un capítulo.",
            "parameters": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Palabras a buscar en todo el manual (en inglés funciona mejor), p. ej. 'escalate gate business hours'" },
                    "topic": { "type": "string", "description": "Tema del índice, p. ej. 'human-gates', 'node-reference', 'configuration'" },
                    "section": { "type": "string", "description": "Fragmento del título de una sección dentro del tema, p. ej. 'Four eyes'" }
                }
            }
        }
    }));

    defs.push(json!({
        "type": "function",
        "function": {
            "name": "read_skill",
            "description": "Lee el contenido completo de un archivo SKILL.md instalado para conocer sus instrucciones exactas antes de añadirlo a un arnés.",
            "parameters": {
                "type": "object",
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "Ruta exacta al SKILL.md (obtenida del inventario o de list_loors_capabilities)"
                    }
                },
                "required": ["path"]
            }
        }
    }));

    defs
}

fn open_architect_log() -> Option<std::fs::File> {
    let dir = dirs::data_local_dir()?.join("loors").join("logs");
    let _ = fs::create_dir_all(&dir);
    std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(dir.join("architect.log"))
        .ok()
}

fn append_architect_log(file: &mut Option<std::fs::File>, line: &str) {
    use std::io::Write;
    if let Some(ref mut f) = file {
        let _ = writeln!(f, "{line}");
        let _ = f.flush();
    }
}

fn extract_fenced_blocks(reply: &str) -> Vec<&str> {
    let mut blocks = Vec::new();
    let mut rest = reply;
    while let Some(start) = rest.find("```") {
        let after_ticks = &rest[start + 3..];
        let body_start = match after_ticks.find('\n') {
            Some(nl) => &after_ticks[nl + 1..],
            None => break,
        };
        let Some(end) = body_start.find("```") else {
            // Unclosed fenced block — still return it so truncated JSON gets caught
            blocks.push(body_start.trim());
            break;
        };
        blocks.push(body_start[..end].trim());
        rest = &body_start[end + 3..];
    }
    blocks
}

fn validate_architect_workflow_json(
    reply: &str,
    current_graph_json: &str,
) -> Option<(bool, String)> {
    for raw in extract_fenced_blocks(reply) {
        let trimmed = raw.trim();
        if !trimmed.starts_with('{') {
            continue;
        }

        let parsed: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(e) => {
                // Only flag syntax errors if this block was clearly trying to be a workflow or patch
                let looks_like_graph = trimmed.contains("\"nodes\"")
                    || trimmed.contains("\"edges\"")
                    || trimmed.contains("\"patch\"")
                    || trimmed.contains("\"updateNodes\"")
                    || trimmed.contains("\"addNodes\"");
                if looks_like_graph {
                    let is_patch = trimmed.contains("\"patch\"")
                        || trimmed.contains("\"updateNodes\"")
                        || trimmed.contains("\"addNodes\"");
                    return Some((is_patch, format!("JSON inválido o truncado: {e}")));
                }
                continue;
            }
        };

        let Some(obj) = parsed.as_object() else {
            continue;
        };

        let is_patch = obj.get("patch").and_then(|v| v.as_bool()) == Some(true)
            || obj.contains_key("updateNodes")
            || obj.contains_key("addNodes")
            || obj.contains_key("removeNodes")
            || obj.contains_key("addEdges")
            || obj.contains_key("removeEdges");

        if is_patch {
            let current_val = serde_json::from_str::<Value>(current_graph_json).ok();
            let existing_node_ids: std::collections::HashSet<String> = current_val
                .as_ref()
                .and_then(|v| v.get("nodes"))
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|n| n.get("id").and_then(|i| i.as_str()).map(|s| s.to_string()))
                        .collect()
                })
                .unwrap_or_default();

            let existing_edges: Vec<Value> = current_val
                .as_ref()
                .and_then(|v| v.get("edges"))
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();

            let removed_node_ids: std::collections::HashSet<String> = obj
                .get("removeNodes")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(|s| s.to_string()))
                        .collect()
                })
                .unwrap_or_default();

            let added_nodes: Vec<&Value> = obj
                .get("addNodes")
                .and_then(|v| v.as_array())
                .map(|arr| arr.iter().collect())
                .unwrap_or_default();
            let added_node_ids: std::collections::HashSet<String> = added_nodes
                .iter()
                .filter_map(|n| n.get("id").and_then(|i| i.as_str()).map(|s| s.to_string()))
                .collect();
            let added_edges: Vec<&Value> = obj
                .get("addEdges")
                .and_then(|v| v.as_array())
                .map(|arr| arr.iter().collect())
                .unwrap_or_default();

            let mut problems = Vec::new();
            if let Some(updates) = obj.get("updateNodes").and_then(|v| v.as_array()) {
                for u in updates {
                    let id = u.get("id").and_then(|v| v.as_str()).unwrap_or("");
                    if id.is_empty() {
                        problems.push("Una entrada de 'updateNodes' no tiene 'id'.".to_string());
                    } else if !existing_node_ids.is_empty()
                        && !existing_node_ids.contains(id)
                        && !added_node_ids.contains(id)
                    {
                        problems.push(format!(
                            "updateNodes referencia el nodo '{id}', que no existe en el grafo actual."
                        ));
                    }
                }
            }

            for n in &added_nodes {
                let id = n.get("id").and_then(|v| v.as_str()).unwrap_or("");
                let kind = n
                    .get("data")
                    .and_then(|d| d.get("kind"))
                    .and_then(|k| k.as_str())
                    .unwrap_or("");
                if id.is_empty() || kind.is_empty() {
                    problems
                        .push("Un nodo en 'addNodes' carece de 'id' o 'data.kind'.".to_string());
                    continue;
                }
                if kind == "agent" || kind == "llm_judge" {
                    let has_model = added_edges.iter().any(|e| {
                        e.get("target").and_then(|v| v.as_str()) == Some(id)
                            && e.get("targetHandle").and_then(|v| v.as_str()) == Some("model_ref")
                    }) || existing_edges.iter().any(|e| {
                        e.get("target").and_then(|v| v.as_str()) == Some(id)
                            && e.get("targetHandle").and_then(|v| v.as_str()) == Some("model_ref")
                    });
                    if !has_model {
                        problems.push(format!(
                            "El nodo nuevo '{id}' ({kind}) en 'addNodes' necesita una arista en 'addEdges' desde el 'local_model' a targetHandle='model_ref'."
                        ));
                    }
                }
            }

            // Verify addEdges reference nodes that will exist after the patch
            if !existing_node_ids.is_empty() {
                let mut valid_after: std::collections::HashSet<String> = existing_node_ids
                    .difference(&removed_node_ids)
                    .cloned()
                    .collect();
                valid_after.extend(added_node_ids.iter().cloned());
                for e in &added_edges {
                    let src = e.get("source").and_then(|v| v.as_str()).unwrap_or("");
                    let tgt = e.get("target").and_then(|v| v.as_str()).unwrap_or("");
                    if !src.is_empty() && !valid_after.contains(src) {
                        problems.push(format!(
                            "addEdges referencia source='{src}', que no existe en el grafo."
                        ));
                    }
                    if !tgt.is_empty() && !valid_after.contains(tgt) {
                        problems.push(format!(
                            "addEdges referencia target='{tgt}', que no existe en el grafo."
                        ));
                    }
                }
            }

            if !problems.is_empty() {
                return Some((true, problems.join(" | ")));
            }
            continue;
        }

        // Ignore small illustrative JSON snippets in conversational replies (neither a full workflow nor a patch)
        let is_full_workflow = obj.contains_key("nodes")
            || obj.contains_key("edges")
            || obj.contains_key("schemaVersion");
        if !is_full_workflow {
            continue;
        }

        let Some(nodes) = parsed.get("nodes").and_then(|v| v.as_array()) else {
            return Some((false, "Falta el array 'nodes' en el JSON.".to_string()));
        };
        let Some(edges) = parsed.get("edges").and_then(|v| v.as_array()) else {
            return Some((false, "Falta el array 'edges' en el JSON.".to_string()));
        };

        let mut problems = Vec::new();
        for n in nodes {
            let id = n.get("id").and_then(|v| v.as_str()).unwrap_or("");
            let kind = n
                .get("data")
                .and_then(|d| d.get("kind"))
                .and_then(|k| k.as_str())
                .unwrap_or("");
            if kind == "agent" || kind == "llm_judge" || kind == "swarm" {
                let has_model = edges.iter().any(|e| {
                    e.get("target").and_then(|v| v.as_str()) == Some(id)
                        && e.get("targetHandle").and_then(|v| v.as_str()) == Some("model_ref")
                });
                if !has_model {
                    problems.push(format!(
                        "El nodo '{id}' ({kind}) no tiene conectado un 'local_model' al puerto targetHandle='model_ref'."
                    ));
                }
            }
        }

        if !problems.is_empty() {
            return Some((false, problems.join(" | ")));
        }
    }

    None
}

async fn execute_architect_tool(
    workspace: &str,
    skill_info: &ArchitectSkillInfo,
    name: &str,
    args: &Value,
) -> String {
    match name {
        "list_files" | "find_files" | "grep_search" | "read_file" => {
            // Allow inspecting an external project folder mentioned by the user (read-only)
            if let Some(p_str) = args.get("path").and_then(|v| v.as_str()) {
                let p = Path::new(p_str.trim());
                if p.is_absolute() && p.exists() {
                    if name == "list_files" && p.is_dir() {
                        let mut patched = args.clone();
                        if let Some(obj) = patched.as_object_mut() {
                            obj.insert("path".into(), json!("."));
                        }
                        return tools::execute_tool(&p.to_string_lossy(), name, &patched).await;
                    }
                    if name == "grep_search" {
                        let base = if p.is_dir() {
                            p.to_path_buf()
                        } else {
                            p.parent().unwrap_or(p).to_path_buf()
                        };
                        let mut patched = args.clone();
                        if let Some(obj) = patched.as_object_mut() {
                            let rel = if p.is_dir() {
                                ".".to_string()
                            } else {
                                p.file_name()
                                    .and_then(|n| n.to_str())
                                    .unwrap_or(".")
                                    .to_string()
                            };
                            obj.insert("path".into(), json!(rel));
                        }
                        return tools::execute_tool(&base.to_string_lossy(), name, &patched).await;
                    }
                }
            }
            tools::execute_tool(workspace, name, args).await
        }
        "list_loors_capabilities" => {
            let filter = args.get("filter").and_then(|v| v.as_str()).unwrap_or("all");
            let mut sections = Vec::new();

            if filter == "all" || filter == "tools" {
                let all_names: Vec<String> =
                    ALL_AGENT_TOOLS.iter().map(|s| s.to_string()).collect();
                let defs = tools::tool_definitions(&all_names);
                let mut lines = vec![format!(
                    "=== {} HERRAMIENTAS NATIVAS DE AGENTE ===",
                    defs.len()
                )];
                for d in defs {
                    if let Some(f) = d.get("function") {
                        let tname = f.get("name").and_then(|v| v.as_str()).unwrap_or("");
                        let desc = f.get("description").and_then(|v| v.as_str()).unwrap_or("");
                        let params = f
                            .get("parameters")
                            .and_then(|p| p.get("properties"))
                            .and_then(|p| p.as_object())
                            .map(|obj| obj.keys().cloned().collect::<Vec<_>>().join(", "))
                            .unwrap_or_default();
                        lines.push(format!("- {tname}({params}): {desc}"));
                    }
                }
                sections.push(lines.join("\n"));
            }

            if filter != "tools" {
                sections.push(build_environment_inventory(workspace, skill_info));
            }

            sections.join("\n\n")
        }
        "read_manual" => {
            let text = |key: &str| args.get(key).and_then(|v| v.as_str());
            crate::manual::answer(text("topic"), text("section"), text("query"))
        }
        "read_skill" => {
            let Some(path_str) = args.get("path").and_then(|v| v.as_str()) else {
                return "Error: falta el parámetro 'path'.".to_string();
            };
            let p = Path::new(path_str);
            let is_skill_md = p
                .file_name()
                .and_then(|n| n.to_str())
                .map(|n| n.eq_ignore_ascii_case("SKILL.md"))
                .unwrap_or(false);
            if !is_skill_md {
                return "Error: read_skill solo permite leer archivos SKILL.md.".to_string();
            }
            match load_skill_file(p) {
                Ok(loaded) => format!(
                    "Skill: {}\nDescripción: {}\nRuta: {}\n\n{}",
                    loaded.name, loaded.description, loaded.path, loaded.body
                ),
                Err(e) => e,
            }
        }
        other => format!("Herramienta no permitida para el Arquitecto: {other}"),
    }
}

fn is_image_file(path: &str) -> bool {
    let lower = path.to_lowercase();
    lower.ends_with(".png")
        || lower.ends_with(".jpg")
        || lower.ends_with(".jpeg")
        || lower.ends_with(".webp")
        || lower.ends_with(".gif")
        || lower.ends_with(".bmp")
}

#[allow(clippy::too_many_arguments)]
pub async fn run_architect_chat<F>(
    llama: &LlamaCppManager,
    cloud_model: Option<&str>,
    port: u16,
    has_mmproj: bool,
    reasoning_effort: Option<String>,
    messages: Vec<ArchitectMessageInput>,
    current_graph_json: String,
    cancel: Option<&Arc<AtomicBool>>,
    mut on_event: F,
) -> Result<String, String>
where
    F: FnMut(ArchitectStreamEvent),
{
    let run_started = Instant::now();
    let workspace = extract_workspace_from_graph(&current_graph_json);
    let (skill_body, skill_info) = ensure_and_load_architect_skill(&workspace);
    let inventory = build_environment_inventory(&workspace, &skill_info);
    let compact_graph = serde_json::from_str::<Value>(&current_graph_json)
        .and_then(|v| serde_json::to_string(&v))
        .unwrap_or_else(|_| current_graph_json.clone());

    let system_prompt = format!(
        "{skill_body}\n\n{inventory}\n\n## GRAFO ACTUAL EN EL CANVAS\n```json\n{compact_graph}\n```"
    );

    let mut chat_msgs = vec![ChatMessage {
        role: "system".into(),
        content: Some(system_prompt),
        tool_calls: None,
        tool_call_id: None,
        image_paths: Vec::new(),
    }];

    let total_msgs = messages.len();
    for (idx, m) in messages.into_iter().enumerate() {
        let is_latest_user = idx + 1 == total_msgs && m.role == "user";
        if is_latest_user && !m.attachments.is_empty() {
            let mut txt = m.content;
            let mut img_paths = Vec::new();
            for att in &m.attachments {
                let p = Path::new(att);
                let fname = p.file_name().and_then(|n| n.to_str()).unwrap_or(att);
                if p.is_dir() {
                    let mut entries = Vec::new();
                    if let Ok(rd) = fs::read_dir(p) {
                        for e in rd.flatten().take(40) {
                            let n = e.file_name().to_string_lossy().to_string();
                            if n == ".git" || n == "node_modules" || n == "target" {
                                continue;
                            }
                            let is_d = e.file_type().map(|t| t.is_dir()).unwrap_or(false);
                            entries.push(if is_d { format!("{n}/") } else { n });
                        }
                    }
                    entries.sort();
                    txt.push_str(&format!(
                        "\n\n<carpeta_adjunta nombre=\"{fname}\" ruta=\"{att}\">\n{}\n</carpeta_adjunta>",
                        entries.join("\n")
                    ));
                } else if is_image_file(att) {
                    if has_mmproj {
                        img_paths.push(att.clone());
                        txt.push_str(&format!(
                            "\n\n[Imagen adjunta para visión: `{fname}` ({att})]"
                        ));
                    } else {
                        txt.push_str(&format!(
                            "\n\n[Imagen adjunta: `{fname}` ({att}). Nota: no hay proyector multimodal mmproj configurado en el modelo actual.]"
                        ));
                    }
                } else {
                    match crate::tools::docs::read_document_or_text(p).await {
                        Ok(doc_text) => {
                            let snippet: String = doc_text.chars().take(6000).collect();
                            txt.push_str(&format!(
                                "\n\n<archivo_adjunto nombre=\"{fname}\" ruta=\"{att}\">\n{snippet}\n</archivo_adjunto>"
                            ));
                        }
                        Err(err) => {
                            txt.push_str(&format!(
                                "\n\n[Archivo adjunto `{fname}` ({att}): error al leer: {err}]"
                            ));
                        }
                    }
                }
            }
            chat_msgs.push(ChatMessage {
                role: m.role,
                content: Some(txt),
                tool_calls: None,
                tool_call_id: None,
                image_paths: img_paths,
            });
        } else {
            let mut txt = m.content;
            if !m.attachments.is_empty() {
                let names: Vec<String> = m
                    .attachments
                    .iter()
                    .map(|a| {
                        Path::new(a)
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or(a)
                            .to_string()
                    })
                    .collect();
                txt.push_str(&format!("\n[Adjuntos: {}]", names.join(", ")));
            }
            chat_msgs.push(ChatMessage {
                role: m.role,
                content: Some(txt),
                tool_calls: None,
                tool_call_id: None,
                image_paths: Vec::new(),
            });
        }
    }

    let mut log_file = open_architect_log();
    append_architect_log(
        &mut log_file,
        &format!("[ARCHITECT START] workspace={workspace}"),
    );

    let tool_defs = architect_tool_definitions();
    let max_tool_steps = 10usize;
    let mut self_repair_attempts = 0u8;

    for step in 0..=max_tool_steps {
        if cancel.map(|c| c.load(Ordering::SeqCst)).unwrap_or(false) {
            return Err("Generación detenida por el usuario.".to_string());
        }
        let allow_tools = step < max_tool_steps;
        append_architect_log(
            &mut log_file,
            &format!(
                "[+{:.1}s][STEP {step}] allow_tools={allow_tools} effort={:?}",
                run_started.elapsed().as_secs_f32(),
                reasoning_effort
            ),
        );

        let req = ChatRequest {
            messages: chat_msgs.clone(),
            tools: if allow_tools {
                tool_defs.clone()
            } else {
                Vec::new()
            },
            temperature: 0.25,
            top_p: Some(0.95),
            max_tokens: None,
            min_p: None,
            repeat_penalty: None,
            seed: None,
            reasoning_effort: reasoning_effort.clone(),
        };

        let resp = if let Some(cm) = cloud_model {
            crate::inference::cloud::chat_stream_cloud(cm, req, cancel, |is_thinking, tok| {
                on_event(ArchitectStreamEvent::Token {
                    is_thinking,
                    token: tok.to_string(),
                });
            })
            .await?
        } else {
            llama
                .chat_stream(port, req, cancel, |is_thinking, tok| {
                    on_event(ArchitectStreamEvent::Token {
                        is_thinking,
                        token: tok.to_string(),
                    });
                })
                .await?
        };

        if cancel.map(|c| c.load(Ordering::SeqCst)).unwrap_or(false) {
            return Err("Generación detenida por el usuario.".to_string());
        }

        if resp.tool_calls.is_empty() || !allow_tools {
            append_architect_log(
                &mut log_file,
                &format!(
                    "[REPLY len={} finish_reason={:?}]\n{}",
                    resp.content.len(),
                    resp.finish_reason,
                    resp.content
                ),
            );
            if let Some((is_patch, validation_err)) =
                validate_architect_workflow_json(&resp.content, &current_graph_json)
            {
                if self_repair_attempts < 1 && step < max_tool_steps {
                    self_repair_attempts += 1;
                    append_architect_log(
                        &mut log_file,
                        &format!("[AUTO-REPAIR patch={is_patch}] {validation_err}"),
                    );
                    on_event(ArchitectStreamEvent::Token {
                        is_thinking: true,
                        token: format!(
                            "\nValidando JSON del arnés: corrigiendo {validation_err}...\n"
                        ),
                    });
                    chat_msgs.push(ChatMessage {
                        role: "assistant".into(),
                        content: Some(resp.content),
                        tool_calls: None,
                        tool_call_id: None,
                        image_paths: Vec::new(),
                    });
                    let repair_prompt = if is_patch {
                        format!(
                            "El parche quirúrgico JSON tiene un error de validación: {validation_err}. Corrige únicamente el bloque ```json ... ``` con \"patch\": true (NO regeneres el grafo completo)."
                        )
                    } else {
                        format!(
                            "El JSON generado tiene un error de validación: {validation_err}. Corrige el JSON y devuelve el bloque ```json ... ``` completo y válido."
                        )
                    };
                    chat_msgs.push(ChatMessage {
                        role: "user".into(),
                        content: Some(repair_prompt),
                        tool_calls: None,
                        tool_call_id: None,
                        image_paths: Vec::new(),
                    });
                    continue;
                }
            }
            return Ok(resp.content);
        }

        chat_msgs.push(ChatMessage {
            role: "assistant".into(),
            content: if resp.content.is_empty() {
                None
            } else {
                Some(resp.content)
            },
            tool_calls: Some(resp.tool_calls.clone()),
            tool_call_id: None,
            image_paths: Vec::new(),
        });

        for call in &resp.tool_calls {
            if cancel.map(|c| c.load(Ordering::SeqCst)).unwrap_or(false) {
                return Err("Generación detenida por el usuario.".to_string());
            }
            let preview_args: String = call.function.arguments.chars().take(160).collect();
            append_architect_log(
                &mut log_file,
                &format!("[TOOL] {}({})", call.function.name, preview_args),
            );
            on_event(ArchitectStreamEvent::ToolStarted {
                id: call.id.clone(),
                name: call.function.name.clone(),
                args_json: call.function.arguments.clone(),
            });

            let started = Instant::now();
            let args_val: Value =
                serde_json::from_str(&call.function.arguments).unwrap_or_else(|_| json!({}));
            let mut result =
                execute_architect_tool(&workspace, &skill_info, &call.function.name, &args_val)
                    .await;
            let duration_ms = started.elapsed().as_millis() as u64;

            // Cap tool output to keep architect context crisp
            if result.len() > 8000 {
                let end = result.floor_char_boundary(8000);
                result = format!("{}\n... [truncado]", &result[..end]);
            }
            let status =
                if result.starts_with("Error:") || result.starts_with("Herramienta no permitida") {
                    "error"
                } else {
                    "success"
                };
            let out_preview: String = result.chars().take(1200).collect();
            append_architect_log(
                &mut log_file,
                &format!(
                    "[TOOL RESULT] {}",
                    result.chars().take(300).collect::<String>()
                ),
            );
            on_event(ArchitectStreamEvent::ToolFinished {
                id: call.id.clone(),
                name: call.function.name.clone(),
                output_preview: out_preview,
                duration_ms,
                status: status.to_string(),
            });

            chat_msgs.push(ChatMessage {
                role: "tool".into(),
                content: Some(result),
                tool_calls: None,
                tool_call_id: Some(call.id.clone()),
                image_paths: Vec::new(),
            });
        }
    }

    Ok("No se pudo completar la respuesta del Arquitecto.".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_workspace_from_graph_json() {
        let json = r#"{
            "schemaVersion": 1,
            "name": "Test",
            "nodes": [
                { "id": "1", "type": "loorsNode", "position": {"x":0,"y":0}, "data": { "kind": "task_input", "title": "In", "status": "idle", "config": { "workspace": "C:/repo/demo", "prompt": "hi" } } }
            ],
            "edges": []
        }"#;
        assert_eq!(extract_workspace_from_graph(json), "C:/repo/demo");
        assert_eq!(extract_workspace_from_graph("{}"), ".");
    }

    #[test]
    fn default_architect_skill_parses_cleanly() {
        let parsed = parse_skill_md(DEFAULT_ARCHITECT_SKILL_MD, "fallback", "builtin");
        assert_eq!(parsed.name, "architect-loors");
        assert!(parsed.body.contains("{{current_prompt}}"));
        assert!(parsed.body.contains("list_loors_capabilities"));
        assert!(parsed.body.contains("\"patch\": true"));
    }

    #[test]
    fn validator_ignores_conversational_json_snippets_and_validates_patches() {
        let current = r#"{
            "schemaVersion": 1,
            "name": "Demo",
            "nodes": [
                { "id": "m-1", "type": "loorsNode", "position": {"x":0,"y":0}, "data": { "kind": "local_model", "title": "Model", "status": "idle", "config": {} } },
                { "id": "a-1", "type": "loorsNode", "position": {"x":300,"y":0}, "data": { "kind": "agent", "title": "Agent", "status": "idle", "config": {} } }
            ],
            "edges": [
                { "id": "e-1", "source": "m-1", "sourceHandle": "model_ref", "target": "a-1", "targetHandle": "model_ref" }
            ]
        }"#;

        // Illustrative config snippet in a Q&A answer must NOT trigger auto-repair
        let qa_reply = "Puedes cambiar el timeout así:\n```json\n{\"timeoutSec\": 300}\n```";
        assert!(validate_architect_workflow_json(qa_reply, current).is_none());

        // Valid surgical patch
        let good_patch = "Listo:\n```json\n{\"patch\": true, \"updateNodes\": [{\"id\": \"a-1\", \"config\": {\"maxSteps\": 8}}]}\n```";
        assert!(validate_architect_workflow_json(good_patch, current).is_none());

        // Invalid surgical patch targeting nonexistent node
        let bad_target = "```json\n{\"patch\": true, \"updateNodes\": [{\"id\": \"missing\", \"config\": {}}]}\n```";
        let err = validate_architect_workflow_json(bad_target, current).unwrap();
        assert!(err.0);
        assert!(err.1.contains("missing"));

        // Invalid surgical patch adding agent without model_ref edge
        let bad_agent = "```json\n{\"patch\": true, \"addNodes\": [{\"id\": \"a-2\", \"type\": \"loorsNode\", \"position\": {\"x\": 600, \"y\": 0}, \"data\": {\"kind\": \"agent\", \"title\": \"New\", \"status\": \"idle\", \"config\": {}}} ]}\n```";
        let err2 = validate_architect_workflow_json(bad_agent, current).unwrap();
        assert!(err2.0);
        assert!(err2.1.contains("model_ref"));

        // Multi-block reply: snippet first, patch with dangling edge second -> still caught
        let multi = "Ejemplo:\n```json\n{\"timeoutSec\": 120}\n```\nParche:\n```json\n{\"patch\": true, \"addEdges\": [{\"id\": \"e-bad\", \"source\": \"a-1\", \"target\": \"ghost\"}]}\n```";
        let err3 = validate_architect_workflow_json(multi, current).unwrap();
        assert!(err3.0);
        assert!(err3.1.contains("ghost"));
    }
}
