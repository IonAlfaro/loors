# Plan de calidad de la candidata

Base revisada: Loors `0.1.24` (`d163e09`). Los cambios se implementan en `codex/quality-plan`.

## Estado de los 17 puntos

| Nº | Estado | Resultado |
|---:|---|---|
| 1 | Hecho local | Studio, CLI y executor rechazan versiones futuras, nodos y puertos inválidos; mantienen workflows antiguos sin `schemaVersion`. Los errores nombran el nodo o conexión. |
| 2 | Hecho local | Mock/dry-run interceptan `memory_file` y generadores de documentos antes del I/O. El renderizado de páginas de PDF también se intercepta y notify usa el puerto exec. Una prueba de integración verifica escritura, anexado, renderizado y CSV frente a un workspace temporal. Los efectos heredados por futures anidados y `join!` tienen cobertura. |
| 3 | Hecho | El CLI propaga éxito, fallo, cancelación y timeout como códigos distintos. |
| 4 | Hecho | Las aserciones usan la salida completa y fallan con resultado inconcluyente cuando solo existe una vista truncada. |
| 5 | Hecho local | El render PDF usa un directorio staging único; fallos y timeouts preservan el lote anterior y evitan mezclar salidas concurrentes. |
| 6 | Hecho local | La política compartida clasifica por efectos. Agentes, documentos generados, comandos y efectos externos se pausan para decisión humana si pueden repetirse; los nodos idempotentes o seguros siguen reanudando. |
| 7 | Hecho en workflow; pendiente CI | Publicación exige CI exitosa para `GITHUB_SHA`, claves de updater coincidentes y crea el tag manual solo tras superar los gates. El workflow se inspeccionó, pero falta observarlo ejecutado en GitHub sobre el SHA candidato. |
| 8 | Pendiente externo | Hay que construir los paquetes firmados y probar instalación/actualización desde v0.1.23 en Windows, macOS y Linux. No se pueden simular con el build local. |
| 9 | Hecho local | Persistencia de borrador separada de eventos en vivo, máximo de espera de 2 s, guardado pendiente al recibir pagehide y aviso visible cuando localStorage falla. Hay tests de firma de documento, persistencia y cuota. |
| 10 | Hecho local | El historial de swarm se guarda por `tabId` y `runId`; los eventos tardíos no reemplazan el run visible. Hay regresiones de intercalado y separación entre pestañas. |
| 11 | Hecho | MCP escribe en el directorio de datos activo, usa `LOORS_DATA_DIR` y conserva recuperación de la ubicación antigua. |
| 12 | Hecho | El límite de tareas cuenta procesos activos, mientras el historial terminado se conserva por separado. |
| 13 | Hecho | Un único núcleo de validación JSON se usa en catálogo MCP y resultados estructurados con batería compartida de casos. |
| 14 | Hecho local | `src/types/workflow-contract.json` concentra versión, nodos, puertos, recursos y política de reanudación; frontend y backend leen ese contrato. |
| 15 | Hecho local | El store separa grafo/canvas, runs y eventos por pestaña, preferencias, nodos personalizados, hidratación/persistencia, tabs y lifecycle/import-export en slices. Las regresiones cubren undo/redo, preservación de estado vivo, recuperación del borrador, error de cuota, debounce máximo y aislamiento de runs. |
| 16 | Hecho local | El recorrido, las transiciones y los checkpoints permanecen en el motor. Los manejadores de documentos, control de flujo, HTTP, email, base de datos y notificaciones externas viven en módulos por familia; la política de reanudación clasifica los efectos en el contrato compartido y tiene regresiones para nodos inseguros y condicionales. |
| 17 | Parcial | Contratos y dispatch están en `tools/catalog.rs` y `tools/dispatch.rs`; archivos, web, binarios, Git y búsqueda de símbolos tienen módulos propios. La matriz comprueba entradas inválidas y cancelación previa para cada herramienta catalogada. Otra matriz cubre fallos durante ejecución de lecturas, documentos, base de datos y binarios y confirma que no modifica el workspace. Hay regresiones de timeout y cancelación concurrente para `run_cmd`; al estar condicionadas a Linux/macOS, hace falta observarlas en CI Unix. Los contratos todavía residen en un catálogo separado de las implementaciones. |

## Pendiente antes de publicar

- Ejecutar CI y release en GitHub sobre el SHA candidato; validar el gate y los artefactos reales.
- Confirmar las variables/secretos `LOORS_UPDATE_PUBKEY`, `LOORS_UPDATE_SIGNING_KEY` y SignPath.
- Probar firma y actualización desde v0.1.23 en los tres sistemas operativos y habilitar los E2E de navegador omitidos en CI.
- Punto 17: observar en CI Unix las pruebas de timeout/cancelación concurrente de `run_cmd`; en Windows esas dos pruebas están correctamente condicionadas y no se compilan.
- El bundle de entrada bajó de aprox. 1,68 MB a 895 KB minificados (271 KB gzip). El build pasa; Vite todavía avisa por tres chunks diferidos de Mermaid superiores a 500 KB (ChatMarkdown 623 KB, mermaid.core 666 KB y cynefin 691 KB).

## Verificaciones locales

- `npm ci --offline`: correcto; el lockfile informó 0 vulnerabilidades.
- `npm run test:frontend`: 34 pruebas de contrato/importación, borrador, historial/canvas del grafo, ejecución, preferencias y swarm; todas pasan.
- `npx tsc --noEmit`: correcto tras extraer canvas, hidratación/persistencia, pestañas, import/export y ciclo de workflows.
- `npm run build`: correcto; permanece el aviso de tres chunks diferidos de Mermaid.
- `npm run tauri -- build --debug --no-bundle --ci`: correcto; genera la app desktop de Windows.
- `cargo check --locked --no-default-features --tests`: correcto tras extraer el módulo de análisis de binarios y añadir las matrices de herramientas.
- `cargo test --locked --no-default-features --lib -- --test-threads=1`: 662 correctas, 30 ignoradas, 0 fallidas; incluye la matriz de errores/cancelación.
- `cargo check --locked --no-default-features --bin loors-cli` y `cargo test --locked --no-default-features --test cli_e2e -- --test-threads=1`: CLI compila y pasan sus 5 pruebas E2E.
- `cargo clippy --locked --no-default-features --all-targets -- -D warnings`: lint limpio, incluidos tests.
- `rustfmt --edition 2021 --check` pasa en los módulos extraídos. `cargo fmt --all -- --check` sigue señalando formato preexistente en otros archivos; no se hace una reformatación masiva ajena al plan.
- La validación final de YAML y los secrets del workflow requiere el CI real de GitHub.
