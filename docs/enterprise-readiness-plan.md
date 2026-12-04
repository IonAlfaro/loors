# Plan de adopción empresarial de Loors

Estado: borrador para discusión. Nada de esto está implementado.
Base: análisis de huecos (7 bloques) contrastado con el código en la rama `feat/ui-polish`.

## 0. Hallazgos que cambian el plan

Lo que ya existe y se puede aprovechar:

- **Punto único de checkpoint.** `execute_graph_with_depth` (`engine/executor.rs`) recorre el grafo en un bucle secuencial. Tras cada nodo con éxito ya guarda un `LastRunSnapshot` en memoria (rama `Continue`, ~línea 778). Persistir ahí es barato. Además existe `start_run_from(start_node_id)` y `hydrate_into`, o sea la mecánica de «reanudar desde el nodo X».
- **Todos los eventos pasan por un emisor.** `EngineEvent` (`RunStarted`, `NodeStatus`, `NodeResult`, `HumanGateWaiting`, `RunFinished`, `run_usage`...) sale por un único `emit`. Un *sink* que escriba en una BD da historial de runs sin tocar el motor.
- **Persistencia parcial.** `trigger_state/` guarda offsets de Telegram y los IDs de email vistos (`record_seen_email`). `gate_decisions.jsonl` y `audit.jsonl` ya existen. `rusqlite` ya es dependencia.
- **Presupuesto por run** (`RunLlmBudget`, `reserve_llm_call`): es el patrón donde engancha el presupuesto acumulado.
- **Identidad de aprobador verificada** (`HumanDecision.channel/decided_by`, rellenado solo por el servidor) y `LOORS_TRUSTED_PROXY_USER_HEADER`.
- `tokio-tungstenite`, `hmac`, `sha2`, `ring` y `tokio-postgres` ya son dependencias.

Lo que complica el plan (el análisis original no lo decía):

1. **`LastRunSnapshot` no es un checkpoint completo.** No guarda `loop_counts`, `loop_ledger`, `for_each_queues`, `for_each_index`, `iteration`, `llm_call_count`, `current_prompt/initial_prompt`, `last_http_status`, `last_swarm_*`. Reanudar un `for_each` por el ítem 180 hoy perdería la cola. Además se descarta en silencio si supera 4 MiB, que una remesa de 300 facturas puede rebasar.
2. **El `human_gate` espera con un `oneshot` en memoria** y sondea cada 250 ms. Los listeners de Telegram/email del gate viven dentro del run. `resolve_human_gate_for` busca en el mapa `runs` en memoria. Con 24 h de espera, un reinicio lo pierde todo.
3. **Los nodos compuestos** (`subgraph`, `parallel_fanout`, `swarm`) ejecutan `execute_graph_with_depth` anidado con su propio contexto. El checkpoint solo existe en el nivel superior.
4. **El servidor HTTP es artesanal.** `headless.rs` (4.173 líneas) parsea HTTP/1.1 sobre `TcpStream`, y cada trigger webhook abre además su propio listener. No hay cookies, multipart, redirecciones OIDC ni enrutado. Es el mayor riesgo de arquitectura para los bloques 3, 4 y 7.
5. **`executor.rs` tiene 7.514 líneas** con un `match` gigante por tipo de nodo. Añadir mocks, dry-run y estado tipado sin una abstracción previa tocará cientos de sitios.
6. **Los datos entre nodos son `String`.** `node_outputs: HashMap<String,String>` más ~30 variables globales `last_*`. Los contratos tipados exigen un almacén paralelo, no un cambio de tipo.
7. **Cron propio solo UTC** (`triggers/cron.rs`, sin `chrono`). Añadir zonas horarias implica elegir un crate de tzdata y resolver DST.
8. **MCP propio solo stdio** (`mcp/mod.rs`, JSON-RPC a mano).
9. **Todo es global por proceso:** rutas de datos, `providers.json`, secretos, variables de entorno. Los namespaces (bloque 7) tocan casi todo.

Pendiente de verificar antes de diseñar en detalle: si las ramas de `parallel_fanout` comparten o aíslan `ExecutionContext`; si `email.rs` soporta XOAUTH2; qué admite `POST /api/runs` como entradas; qué historial guarda hoy la UI de escritorio (`latest.log`).

## 1. Fase 0: cimientos (todo lo demás depende de esto)

| Pieza | Qué es | Por qué primero |
|---|---|---|
| **Run Store** | SQLite (`<data-dir>/loors.db`, WAL, un único hilo escritor). Tablas: `runs`, `run_steps`, `run_events`, `checkpoints`, `gate_requests`, `trigger_events`, `idempotency_keys`, `dlq_items`, `usage`, `artifacts`. Blobs grandes en `runs/<id>/` y referencia en BD. | Bloques 1, 2, 4 y el presupuesto lo usan. |
| **Sink de eventos** | Suscriptor del `emit` que escribe en el Run Store. | Historial v0 sin tocar el motor: da valor inmediato y valida el esquema. |
| **`workspace_id` en el esquema desde el día 1** | Columna `namespace` en todas las tablas y `DataPaths` inyectable en lugar de rutas globales. | Evita una migración dolorosa en el bloque 7. |
| **Contexto serializable** | `ExecutionContext` con `Serialize/Deserialize` y `schemaVersion`; el snapshot pasa a ser completo. | Requisito del checkpoint. |
| **`EffectPolicy`** | Trait inyectado en el contexto: `Live`, `Mock(fixtures)`, `DryRun(record)`, `Replay(cassette)`. Los nodos con efectos (`http_request`, `database`, `email`, `notify`, escritura de ficheros) pasan por él. | Una sola pieza sirve para dry-run, tests, replay y journal de efectos. |
| **Gateway HTTP** | Decisión: adoptar `hyper`/`axum` para la superficie nueva (webhooks, OIDC, formularios, subida de ficheros) y migrar el servidor artesanal por rutas. | Ver riesgo 4. Alternativa: seguir a mano y asumir el coste de seguridad y mantenimiento. |
| **Migraciones de harness** | `schemaVersion` en `.loors.json` y migraciones. | Todos los bloques añaden campos a los nodos. |

Riesgos de la fase: refactor grande de `executor.rs` y `headless.rs` sin red de seguridad; hay que ampliar los tests de integración (`cli_e2e`) antes de tocar nada.

## 2. Bloque 1: durabilidad, idempotencia y DLQ

**Diseño**

- **Checkpoint por nodo** en la transacción SQLite: `(run_id, step, node_id, ctx_json, graph_hash)`. Se guarda también el **grafo completo** del run: reanudar debe usar el grafo con el que empezó, no el fichero actual si alguien lo editó entre medias.
- **Recuperación al arrancar:** runs en estado `running` sin lease vivo se reanudan desde el último checkpoint. Con una sola instancia basta un flag; con varias hace falta `owner_id` + lease con latido.
- **Semántica de reanudación = al-menos-una-vez.** El nodo que estaba en curso se vuelve a ejecutar. Se clasifican los nodos: *puros* (reintentar sin riesgo), *idempotentes* (`PUT`, upsert) y *no idempotentes* (enviar email, `POST`, `INSERT`). Para los últimos se escribe un **registro de intención** antes de ejecutar (`effect_journal`), se envía una `Idempotency-Key` derivada de `(run_id, node_id, iteration, item_index)` y, si tras un crash el estado es «desconocido», el run pasa a `needs_attention` en vez de repetir a ciegas.
- **Human gate durable:** `gate_requests` con `deadline` absoluto. Al llegar al gate el run **se suspende** (estado `waiting_human`, el task termina, se libera memoria). Cualquier proceso que reciba la decisión rehidrata y continúa. Los pollers de Telegram/email pasan a ser servicios globales que leen los gates pendientes de la BD. Los timeouts vencidos se aplican al arrancar.
- **Cola de triggers en BD** (`trigger_events`): el webhook responde `202` solo tras persistir. Desaparece el límite de 64 y el `Service queue full`. Política: backpressure configurable en lugar de perder eventos.
- **Idempotencia de entrada:** clave por cabecera `Idempotency-Key`, o por JSONPath del payload (nº de factura), o hash del cuerpo; TTL configurable. Se generaliza lo que ya hace `record_seen_email`.
- **DLQ:** cuando un ítem de `for_each` falla (hoy va por el puerto `error`), se guarda `(run, node, item_index, item, error)`. «Reintentar ítem» lanza `start_run_from(for_each)` con la cola `[item]`.

**Problemas previstos**

- Nodos compuestos atómicos: tras un crash, un `parallel_fanout` o `swarm` se repite entero. Aceptable en v1 si se documenta; `for_each` de primer nivel sí es reanudable.
- El workspace en disco (ficheros, git) puede quedar a medias; el checkpoint no lo cubre. Exige volúmenes persistentes en Docker.
- Run «envenenado» que provoca crash en bucle: contador `max_resume_attempts` y paso a `failed`.
- Crecimiento de la BD: política de retención y compactación de checkpoints (guardar todos los de un run solo mientras esté vivo o haya fallado).
- Los secretos y PII acaban en checkpoints: cifrado en reposo con `storage_crypto` y redacción antes de persistir (ver bloque 7).
- Tests de caos: inyección de crash en cada paso (matar el proceso entre checkpoint y efecto).

## 3. Bloque 2: Control Tower, observabilidad y costes

- **Historial v0:** sink de eventos (Fase 0). **v1:** entradas/salidas por nodo con tope por blob, ficheros generados en `artifacts`, tokens, coste estimado y duración por nodo y por run. Endpoints `GET /api/runs`, `/api/runs/{id}`, y vistas en el panel web.
- **Replay / Run from failed node:** parte de los checkpoints por paso (Bloque 1). Al reanudar sobre un run histórico hay que decidir el comportamiento de los efectos: confirmación explícita o modo `DryRun` por defecto en el replay.
- **OTLP:** exportador OTLP/HTTP en JSON escrito a mano (evita arrastrar el stack `opentelemetry`, que pesa mucho en binario y tiempo de compilación). Spans: `run` → `node` → `llm_call`/`tool_call`. Hoy el motor no emite eventos por llamada LLM ni por herramienta: hay que añadirlos en `inference` y `agent_chat`.
- **Presupuestos acumulados:** tabla `budgets(scope, period, limit_usd, alert_pct)` y comprobación atómica en SQLite dentro de `reserve_llm_call`. Alertas al 80 % por `notify`/email antes de cortar al 100 % (`Exhausted`).

Problemas: el coste es una **estimación** (tabla de precios por modelo que caduca; modelos locales = 0; modelos desconocidos sin precio); varios runs concurrentes compiten por el mismo presupuesto (reserva previa + liquidación posterior); los datos de runs son datos de negocio (retención, RGPD, derecho al borrado).

## 4. Bloque 3: conectividad empresarial

Orden por valor/riesgo:

1. **Cron con zona horaria y calendarios laborales.** Elegir `jiff` o `chrono-tz` (ambos traen tzdata). DST: hueco de primavera (02:30 inexistente) y repetición de otoño; reglas explícitas (ejecutar una vez, en el siguiente instante válido). Calendario laboral (festivos por lista/ICS) como módulo pequeño compartido con los SLAs del bloque 4.
2. **Router único de webhooks** `/webhooks/<service_id>` sobre el puerto de `serve`/`daemon`, con verificación de firma por modo: HMAC genérico (cabecera y prefijo `sha256=` configurables, estilo `X-Hub-Signature-256`), GitHub, Stripe (`t=`,`v1=` con tolerancia de timestamp anti-replay), Slack (`v0`, 5 min). Comparación en tiempo constante, cuerpo crudo sin reserializar. Compatibilidad: mantener el listener por puerto como modo legado. Problema: el `daemon` hoy solo tiene un puerto de salud; hay que definir un único componente *gateway* compartido por `serve` y `daemon`.
3. **OAuth 2.0 como «conexiones».** Un almacén de conexiones cifrado y una referencia `connection: ms365` en `http_request`, `email` y MCP que inyecta `Authorization`. No construir integraciones por SaaS: genérico primero, presets finos (Graph, Google) después. Flujos: `client_credentials` (sencillo); `authorization_code` + PKCE con redirect loopback en escritorio; en servidor, el administrador autoriza desde el panel web (necesita Gateway + cookies) o *device code*. Riesgos: refresco concurrente (un solo refresco en vuelo por conexión), rotación de refresh tokens, caducidad (apps de Google en modo prueba, políticas de acceso condicional de Microsoft), revocación, tokens como secreto de alto valor.
4. **Correo con OAuth.** Opción A: XOAUTH2 en `email.rs` (hay que comprobar si el cliente IMAP/SMTP artesanal lo permite). Opción B: API de Microsoft Graph / Gmail API en un nodo de correo alternativo. B es más robusta ante la retirada de Basic Auth y evita IMAP, pero es otro conector.
5. **MCP Streamable HTTP.** Transporte nuevo en `mcp/mod.rs`: `POST` con respuesta JSON o SSE, `Mcp-Session-Id`, cabecera de versión de protocolo, reconexión; autenticación por cabecera o OAuth. Conflicto con la política SSRF (los MCP internos están en IPs privadas): lista de permitidos por servidor. El modo *Isolated Workflow* deshabilita MCP.
6. **Slack y Teams en `notify` y `human_gate`.**
   - *Slack:* usar **Socket Mode** (WebSocket saliente con `tokio-tungstenite`): no requiere URL pública, encaja con la filosofía de «solo conexiones salientes» del gate de Telegram. Botones con Block Kit.
   - *Teams:* mucho más costoso. Las tarjetas interactivas exigen un bot (Bot Framework / Azure Bot + app de Entra) y un endpoint HTTPS de entrada alcanzable. Publicar con Workflows (Power Automate) sirve solo para notificar. Recomendación: Teams en una segunda iteración.
   - **Alternativa transversal:** enlace de aprobación firmado y de un solo uso hacia la bandeja del operador (bloque 4). Funciona en cualquier canal, incluido el email, sin códigos que teclear. Requiere URL alcanzable.
7. **MSSQL** con `tiberius` (TDS en Rust puro, TLS). Riesgos: no existe `SET TRANSACTION READ ONLY`, así que el modo lectura se apoya en un login de solo lectura más un filtro de sentencias (más débil que en Postgres/MySQL; hay que decirlo en la documentación); autenticación integrada de Windows/Kerberos limitada fuera de Windows (muy habitual en ERPs); parámetros `@P1`.
8. **Ficheros:** S3 (firma SigV4 con `hmac`/`sha2` ya presentes, o SDK si el peso lo permite) y SFTP (`russh`, async y sin dependencias C; `ssh2` arrastra libssh2/openssl y complica Windows y Docker). **SMB:** no hay crate maduro; recomendar montaje a nivel de SO. **SharePoint/OneDrive:** vía Graph (cubierto por OAuth).

## 5. Bloque 4: experiencia para usuarios de negocio

- **Operator Inbox:** vista aparte en el panel web con rol `operator` limitado a harnesses «publicados». Depende de ACL por harness (mínimo: flag `publishedForOperators`; completo: namespaces del bloque 7).
- **Formulario de entrada tipado:** `inputSchema` (JSON Schema) en el nodo `trigger`/`task_input`. El mismo esquema valida la API, la CLI y genera el formulario. Subida de ficheros: multipart sobre el Gateway, con límite de tamaño, tipo y almacenamiento confinado al workspace del run (valorar antivirus).
- **Descarga de resultados:** registro de `artifacts` por run y endpoint autenticado con confinamiento de rutas.
- **Gate con formulario:** `HumanDecision` gana `data: Value`; el nodo define `formSchema` y qué salida previa precarga. Visor de PDF en el panel (pdf.js) con el fichero servido por el endpoint de artefactos. La decisión guarda el **diff entre lo extraído y lo corregido**, valioso para auditoría y para mejorar prompts. Solo funciona en el panel web; en email/Slack se envía enlace.
- **SLA y escalado:** requiere el gate durable. Un planificador revisa gates pendientes: recordatorio a T1, escalado al suplente a T2, aborto a T3, contando en horas laborables (calendario del bloque 3). Problema: «suplente» necesita un directorio (grupos de SSO) o configuración estática; delegación y ausencias fuera de alcance. Añadir regla de cuatro ojos (el que lanza no aprueba) y enlaces de un solo uso.

## 6. Bloque 5: documentos

- **PDF → imagen:** hoy solo hay `lopdf` (parseo). Opciones: `pdfium-render` con binarios de pdfium por plataforma (licencia BSD; sube el tamaño del paquete y complica el CI), o `pdftoppm` externo (instalarlo en Docker). Evitar MuPDF por **licencia AGPL**.
- **Extracción estructurada:** salida con esquema por proveedor (ver bloque 6). VLM local: necesita `mmproj` y rinde peor con tablas anidadas. Coste: imágenes × páginas.
- **«Confianza por campo»:** los LLM no dan confianza calibrada. Enfoque honesto y más fiable: confianza autoinformada + doble pasada + **validadores deterministas** (base + IVA = total, letra del NIF/NIE, IBAN mod 97, Luhn, fechas). Lo que falla un validador se marca para revisión humana. Documentar que es heurístico.
- **Plantillas `.docx`:** el problema clásico es que Word parte un marcador `{{nombre}}` en varios `<w:r>`; hay que fusionar runs. Además, bucles en tablas, imágenes y logos. No hay templater maduro en Rust: construirlo sobre `zip` + `quick-xml`.
- **Plantillas `.xlsx`:** parchear el XML directamente (celdas y rangos con nombre) conserva fórmulas, estilos, gráficos y formato condicional; librerías de lectura/escritura completa (`umya-spreadsheet`) pueden perder características. Marcar `fullCalcOnLoad`. Riesgo principal: corrupción silenciosa. Mitigación: tests con ficheros dorados abiertos en LibreOffice headless en CI.

## 7. Bloque 6: pruebas, contratos y resiliencia

- **`loors-cli test` / `eval`:** fichero de suite (casos con entradas, mocks por nodo, aserciones deterministas o de juez), matriz de modelos, informe de acierto/coste/latencia, salida JUnit y código de salida para CI. Se apoya en `EffectPolicy` (Fase 0). **Cassettes** de respuestas LLM (grabar/reproducir) permiten probar la lógica del flujo sin coste ni no determinismo, y reservar las llamadas reales para evals de modelo (temperatura 0, N repeticiones).
- **Dry-run:** mismo mecanismo. Límite: el nodo `shell` y los agentes con herramientas de escritura no se pueden interceptar semánticamente; en dry-run se ejecutan en una copia del workspace (el código de worktrees del agente ya existe) o se bloquean.
- **Salida estructurada:** `outputSchema` por nodo. Cada proveedor es distinto: OpenAI `json_schema` estricto (todos los campos obligatorios, subconjunto de JSON Schema), Anthropic vía herramienta forzada, Gemini `responseSchema`, llama.cpp por esquema→GBNF. Combinar herramientas y esquema en un agente no siempre se permite. Estrategia universal de respaldo: **validar y reparar** (reintento con el error), apoyándose en el nodo `json_validator` existente.
- **Contratos entre nodos:** almacén tipado paralelo (`node_values: Map<NodeId, Value>`) accesible como `{{node:ID.ruta}}`; las variables globales `{{stdout}}` se mantienen por compatibilidad con aviso en `validate` cuando se usan tras una unión paralela.
- **Fallback entre proveedores** (`cloud.rs`): reintentos con `Retry-After` en 429, cambio de modelo en 5xx/timeout, solo si aún no se ha emitido salida. Riesgos: formatos de herramientas y ventanas de contexto distintos (cambia la compactación), reproducibilidad (registrar qué modelo respondió) y **cumplimiento**: un fallback no debe enviar datos a un proveedor no permitido por la política de PII/residencia (bloque 7).

## 8. Bloque 7: seguridad, multi-departamento y RAG

- **Identidad (SSO):**
  - Ganancia rápida: ampliar `LOORS_TRUSTED_PROXY_USER_HEADER` para mapear usuario y **grupos** (`X-Forwarded-Groups`) a roles, con oauth2-proxy, Pomerium o Keycloak delante.
  - OIDC nativo (authorization code + PKCE, validación de JWT/JWKS con `ring`): requiere sesiones por cookie, CSRF y redirecciones, o sea el Gateway del Fase 0.
  - **SAML: no implementar de forma nativa.** La validación de firmas XML es una fuente histórica de vulnerabilidades. Resolverlo con un broker (Keycloak/Entra) delante.
- **Namespaces:** rutas de datos, flujos, ejecuciones, secretos, `providers.json` y tokens por espacio, con roles por espacio. Es una refactorización transversal (estado global, variables de entorno). **Aviso importante:** un namespace es separación lógica, no un límite de seguridad frente a un autor de flujos malicioso (el nodo `shell` corre con el mismo usuario del SO aunque haya sandbox). Para aislamiento fuerte entre departamentos sigue siendo válido un contenedor por departamento, y conviene decirlo en la documentación. Tests de aislamiento entre namespaces obligatorios.
- **PII / DLP:** detectores deterministas con checksum (DNI/NIF/NIE, IBAN, tarjetas con Luhn, email, teléfono); nombres y direcciones necesitarían un modelo NER local y seguirían teniendo falsos negativos, así que se vende como «mejor esfuerzo», no como garantía. Tokenización reversible (`<IBAN_1>`) con mapa por run. Punto único de aplicación: el constructor de peticiones de `chat_stream_cloud` (cubre agente, juez y dispatcher), más RAG y el historial del bloque 2. Tensión: en un flujo de extracción de facturas el modelo necesita el IBAN. La solución es una **política por nodo/proveedor** («datos clasificados solo a modelos locales o a proveedores permitidos»), que además gobierna el fallback. Las imágenes para VLM no se pueden filtrar con regex: usar OCR previo o prohibir VLM cloud en documentos sensibles.
- **RAG externo:** trait `VectorStore` (hoy `knowledge/mod.rs` indexa ficheros locales). `pgvector` con `tokio-postgres` es lo más barato; Qdrant y Meilisearch por REST. El **principal** (usuario) debe viajar al contexto del run para filtrar por permisos. Primero ACL por colección; sincronizar permisos por documento desde SharePoint es otro proyecto. Hace falta un camino de ingesta (nodo o CLI) y reindexado si cambia el modelo de embeddings (dimensión).

## 9. Orden propuesto

Hitos con dependencias. Esfuerzo relativo: S ≈ días, M ≈ 1–3 semanas, L ≈ 1–2 meses, XL ≈ más de 2 meses (para un equipo pequeño; sin fechas hasta saber el equipo).

| Hito | Contenido | Esfuerzo | Depende de |
|---|---|---|---|
| **M0** | Fase 0: Run Store, sink de eventos, contexto serializable, `EffectPolicy`, `schemaVersion`, decisión de Gateway | L | — |
| **M1** | Victorias rápidas independientes: cron con zona horaria, firma HMAC de webhooks, mapeo de grupos del proxy de confianza, redacción PII determinista, fallback de proveedor, salida estructurada con validar-y-reparar, MSSQL | M cada una | — (en paralelo a M0) |
| **M2** | Durabilidad: checkpoints completos, reanudación, gate durable, cola en BD, idempotencia, DLQ | L–XL | M0 |
| **M3** | Control Tower: API y UI de historial, replay, presupuestos acumulados, OTLP | L | M0, M2 |
| **M4** | Conectividad: Gateway con router de webhooks, OAuth («conexiones»), MCP HTTP, Slack Socket Mode | XL | M0 (Gateway) |
| **M5** | Operator Inbox, formularios de entrada y de gate, SLA/escalado, enlaces de aprobación | L | M2, M4 |
| **M6** | Visión por página, validadores, plantillas docx/xlsx | L | M1 (esquemas) |
| **M7** | `loors-cli test`/`eval`, cassettes, dry-run | M–L | M0 (`EffectPolicy`) |
| **M8** | RAG externo; después (opcional, no bloquea el piloto) namespaces, OIDC nativo y Teams | L–XL | M0, M4 |

**Mínimo para un piloto serio** (lo que haría que una empresa pueda empezar a probar): M0 + M1 + M2 + M3 (historial y relanzado) + OAuth y Slack de M4 + PII de M1. El resto es expansión.

**Escenario de aceptación propuesto:** «Facturas: correo entrante (OAuth) → extracción con VLM y esquema → validadores → gate con formulario editable para las dudosas (Slack/Operator Inbox) → escritura en ERP (MSSQL) → se mata el servidor a mitad de una remesa de 300 y se reanuda sin duplicar nada → informe de coste en el historial». Si ese escenario funciona de punta a punta, los siete bloques están cubiertos de forma coherente.

## 10. Riesgos transversales

- **Deuda del monolito:** `executor.rs` y `headless.rs` necesitan partirse antes (o durante M0). Sin tests de caracterización ampliados, cada hito arriesga regresiones.
- **Compatibilidad hacia atrás:** harnesses existentes, variables `{{...}}` y triggers por puerto deben seguir funcionando; migraciones versionadas.
- **Superficie de ataque:** cada endpoint de entrada nuevo (webhooks, OIDC, subida de ficheros, enlaces de aprobación) necesita revisión de seguridad, límites de tamaño, rate limiting y registro en `audit.jsonl`.
- **Binario y compilación:** tzdata, pdfium, russh, tiberius y OTLP aumentan tamaño y tiempo de CI en Windows, Linux y macOS. Valorar `features` de Cargo opcionales (la compilación headless ya usa `--no-default-features`).
- **Mensajes en español dentro del motor:** si habrá clientes no hispanos, i18n antes de que crezca más.
- **Documentación y operación:** guía de despliegue (volúmenes, backups de `loors.db`, rotación de claves, actualización con runs en vuelo), y runbooks.
- **Promesas comerciales:** no prometer «cumplimiento RGPD» por el filtro de PII ni aislamiento fuerte por namespaces; ambos son mitigaciones con límites conocidos.

## 11. Decisiones abiertas

1. **Despliegue objetivo: CERRADA.** Un servidor por empresa (monoinquilino). Si un departamento necesita aislamiento fuerte, un contenedor propio con su `--data-dir`. Consecuencias: M8 ya no bloquea el piloto; los namespaces quedan como mejora posterior (se mantiene la columna `namespace` en el esquema, que es barata); el aislamiento fuerte se documenta como «un contenedor por departamento».
2. **Alcance de red: CERRADA.** Solo red interna / VPN, con todo el tráfico iniciado desde dentro. Consecuencias:
   - Slack con **Socket Mode** (sin URL pública). Teams interactivo y webhooks entrantes de SaaS externos (Stripe, GitHub) quedan **fuera de alcance** de la primera versión.
   - OAuth: `client_credentials` y *device code*; `authorization_code` con redirect a la URL interna del panel (los proveedores aceptan `https://loors.empresa.local/...` si está registrada) o loopback en escritorio. Sin callbacks públicos.
   - Los webhooks firmados (HMAC, M1) siguen valiendo para sistemas internos y para SaaS que alcancen la red por túnel o relay propio de la empresa.
   - Enlaces de aprobación: solo funcionan para empleados dentro de la red o VPN. Es aceptable para el caso de uso.
   - SSO: basta el proxy de confianza con grupos (M1). OIDC nativo baja de prioridad.
   - Menor superficie de ataque: el Gateway sigue siendo necesario, pero sin requisitos de exposición pública (rate limiting y TLS siguen siendo obligatorios en el proxy inverso).
3. **Gateway: CERRADA (confirmada).** Sustituir el transporte HTTP artesanal por **`hyper` 1.x (+ `hyper-util`, `http-body-util`) sin `axum`**, y unificar los tres parsers actuales en un único módulo `gateway`.
   - *Por qué hay que tocarlo:* hoy existen **tres** parsers HTTP a mano: `headless.rs` (servidor y panel), `triggers/mod.rs::read_trigger_http_request` (cada webhook) y `headless.rs::handle_service_health_connection` (salud/métricas de `up`/`daemon`). Los bloques 3, 4 y 5 piden multipart, subida y descarga de ficheros grandes (`MAX_HTTP_BODY_BYTES` es 32 MiB en memoria), cookies/CSRF opcionales y enrutado. Hacerlo a mano multiplica el riesgo de errores de parseo (request smuggling, límites, *slowloris*).
   - *Por qué `hyper` y no `axum`:* `hyper`, `hyper-util`, `http-body-util`, `tower` y `h2` **ya están compilados** por `reqwest` (solo falta activar `server`/`http1`), así que el coste en binario es mínimo. El panel tiene ~30 rutas: un `match` por método y ruta más un router de prefijos propio basta. `axum` añade dependencias y una forma de escribir handlers que obligaría a reescribir todo; no compensa. Multipart con el crate `multer`.
   - *Por qué no mantener el servidor propio:* ya tiene defensas buenas (rechazo de `Transfer-Encoding` + `Content-Length`, límite de peticiones por socket, 429 con `Retry-After`, cabeceras CSP/HSTS, auditoría) y esas se **conservan**, pero cada función nueva sería otro parser. Con `hyper` se obtienen cuerpos en *streaming*, cabeceras con límites, y SSE (`/api/events`) sin gestión manual.
   - *Plan en tres pasos, sin big-bang:* (1) módulo `gateway` con `hyper` que convierte la petición al `ParsedRequest` actual, de modo que los handlers existentes no cambian; los tests de `headless.rs` (chunked, cabeceras duplicadas de proxy, 429, keep-alive) se ejecutan contra ambos transportes. (2) Migrar el listener de webhooks y el de salud al mismo gateway (aquí nace el router `/webhooks/<id>` del bloque 3); el modo «un puerto por trigger» queda como legado. (3) Retirar los parsers a mano.
   - *Riesgos:* diferencias sutiles de comportamiento (fusión de cabeceras duplicadas, orden, errores de cierre de conexión); que el SSE y las cancelaciones se comporten igual; compilar sin la feature `desktop`. Mitigación: pruebas de caracterización antes de cambiar nada y variable de entorno `LOORS_LEGACY_HTTP=1` durante una versión como salida de emergencia.
   - *TLS:* no se termina en Loors (red interna con proxy inverso). Si algún cliente lo exige, se añade después con `tokio-native-tls`, que ya es dependencia.
   - *Esfuerzo:* M para los pasos 1 y 2; el paso 3 es S.
4. **Primeros conectores: CERRADA.** Microsoft 365 (Graph) + Slack por Socket Mode + SQL Server.
   - *Orden dentro de M4:* (a) OAuth genérico con `client_credentials`, que cubre Graph de aplicación (buzones compartidos, SharePoint/OneDrive); (b) preset Microsoft Graph con correo por API (nodo de correo alternativo a IMAP/SMTP, ver bloque 3 punto 4, opción B) y SharePoint; (c) Slack Socket Mode en `notify` y `human_gate`; (d) MSSQL con `tiberius`, que puede adelantarse a M1 porque no depende de nada.
   - *Pospuestos:* Google Workspace (el OAuth genérico ya lo permite vía `http_request`, sin preset), Teams interactivo, S3/SFTP salvo que un cliente piloto los exija. MCP HTTP sigue en M4 pero baja de prioridad frente a los tres conectores anteriores.
   - *A validar con el primer cliente:* si su SQL Server usa autenticación integrada de Windows (`tiberius` fuera de Windows queda limitado: habría que usar login SQL o ejecutar Loors en Windows); si su tenant permite registrar una aplicación con permisos de aplicación (suele requerir consentimiento de administrador) y si restringe los buzones accesibles; si su workspace de Slack permite apps con Socket Mode.
5. **Equipo: CERRADA.** Una persona con Claude. Consecuencias: los hitos van **en serie**, no en paralelo; el tamaño relativo de la tabla de la sección 9 debe leerse como esfuerzo de una sola persona. Se prioriza lo que desbloquea más con menos riesgo: M0 → victorias rápidas de M1 → M2 → M3. El piloto serio (sección 9) es la meta; M5–M8 se planifican cuando el piloto esté en manos de un cliente real. Cada hito entra como PR pequeño con pruebas de caracterización previas, para poder revisar y revertir.
6. **Licencias: CERRADA.** Solo permisivas (MIT/Apache/BSD, ISC). Se evitan AGPL y GPL (MuPDF fuera) y LGPL. Se añade `cargo-deny` al CI para vigilar licencias y avisos de seguridad, y el bloque 5 usa `pdfium-render` con binarios de pdfium (BSD/Apache) o `pdftoppm` solo como herramienta externa opcional. Cada dependencia nueva de este plan (`hyper`, `multer`, `tiberius`, `russh`, `jiff`/`chrono-tz`) se comprobará contra esta regla antes de añadirla.
7. **Idioma: CERRADA.** Inglés primero. Los mensajes del motor y del panel que hoy están en español (`executor.rs`, `triggers`, UI) se pasan a inglés, con claves de mensaje para poder añadir español después. Es trabajo previo a M0 o dentro de M0 (S–M): toca textos que los tests comparan literalmente, así que se hace como un PR aparte, mecánico, con los tests actualizados, antes de los refactors grandes. Los contenidos de usuario (prompts de los harness existentes, plantillas) no se traducen automáticamente.
