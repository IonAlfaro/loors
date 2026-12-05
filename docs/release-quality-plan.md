# Plan de calidad de la candidata

Base revisada: Loors `0.1.24` (`d163e09`). Los cambios se implementan en `codex/quality-plan`.

## Hecho en esta rama

- El modo mock/dry-run intercepta también efectos de `memory_file`; `dry-run` devuelve códigos de salida distintos para éxito, cancelación y error.
- Reanudar automáticamente una ejecución con nodos `agent` y otros efectos no seguros queda bloqueado.
- Las comprobaciones de texto de la suite no aprueban resultados truncados como si fueran completos.
- Se rechazan tipos de nodo desconocidos antes de ejecutar el workflow.
- La conversión de páginas PDF conserva los PNG anteriores si falla el render y publica el nuevo lote solo tras completar el render.
- La publicación requiere que CI haya terminado correctamente para el mismo SHA y valida que la clave privada de actualización corresponda a la clave pública configurada. El tag manual se crea solo después de esos gates.
- MCP guarda su configuración en el directorio de datos activo y lee la ubicación antigua como recuperación cuando la nueva aún no existe.
- El límite de tareas en segundo plano cuenta solo procesos que siguen activos.
- Las herramientas MCP y las salidas JSON estructuradas comparten el validador; ahora respeta esquemas booleanos, `additionalProperties` con esquema y límites de profundidad también dentro de `anyOf`/`oneOf`.
- El borrador local tiene un máximo de espera de persistencia aunque el store siga recibiendo eventos, y el estado de swarm se conserva separado por pestaña.

## Pendiente antes de declarar la release verificada

### Bloqueos de release

1. Ejecutar el workflow real de CI sobre el SHA candidato y comprobar en GitHub que el gate nuevo detecta correctamente el run `ci.yml` completado.
2. Ejecutar los pipelines de publicación Windows, macOS y Linux; revisar instaladores, CLI, firma, manifiesto del updater y actualización desde una versión anterior. La compilación local no sustituye la verificación de artefactos firmados.
3. Confirmar en el repositorio de GitHub que `LOORS_UPDATE_PUBKEY`, `LOORS_UPDATE_SIGNING_KEY` y la configuración de SignPath están presentes y corresponden al entorno de release.
4. Los dos E2E de navegador pasan en la suite local de Windows, pero CI los omite expresamente; habilitarlos o ejecutarlos en una tarea dedicada y completar pruebas manuales de instalación/actualización en Windows, macOS y Linux.

### Exactitud y seguridad de ejecución

5. Añadir una regresión de integración del executor para comprobar que los efectos en subgrafos y `parallel_fanout` permanecen bajo mock/dry-run/record. El código actual los espera dentro de la tarea con `await`/`tokio::join!`, así que heredan el ámbito; queda protegido con una prueba de ámbito anidado/paralelo y documentado el requisito de volver a envolver el futuro si se cambia a `tokio::spawn`.
6. Compartir un contrato de puertos entre editor y backend, y rechazar conexiones con IDs de puerto inexistentes o incompatibles antes de ejecutar.
7. Probar reanudación ante fallos en nodos que escriben archivos y crean artefactos, con política explícita de idempotencia para evitar duplicados.
8. Añadir regresiones de integración para eventos y persistencia de pestañas del store; este repositorio no tiene actualmente un runner de pruebas de frontend configurado.

### Mantenibilidad y experiencia de desarrollo

9. Dividir el bundle inicial del frontend: `npm run build` termina, pero Vite informa un chunk de entrada de 1,67 MB minificado (umbral de aviso: 500 kB).
10. Dar feedback visible si el guardado local del borrador falla por cuota o almacenamiento no disponible.
11. Separar el store del editor por dominios y extraer módulos del executor. Es una refactorización amplia; primero debe quedar cubierta por pruebas para no alterar la semántica de workflows.
12. Normalizar gradualmente el formato Rust. `cargo fmt --all -- --check` informa diferencias en muchos archivos preexistentes; se evitará mezclar una reformatación total con fixes funcionales.

## Verificaciones locales de esta iteración

- `npm ci --offline`: correcto; auditoría del lockfile informó 0 vulnerabilidades.
- `npm run build`: correcto; queda el aviso de tamaño de bundle documentado arriba.
- `cargo test --no-default-features --lib schema_check::tests`: 5 pruebas correctas.
- `cargo test --no-default-features --lib agent_chat::tool_catalog::tests`: 8 pruebas correctas, incluida la paridad del validador.
- `cargo test --no-default-features --lib engine::effects::tests`: 4 pruebas correctas, incluida cobertura de futuros anidados y ramas `join!`.
- `cargo test --no-default-features --lib -- --test-threads=1`: 647 correctas, 0 fallidas y 30 omitidas por requisitos ambientales.
- `cargo clippy --no-default-features --lib -- -D warnings`: correcto.
- `rustfmt --check` de los módulos `effects`, `schema_check` y `tool_catalog`, y `git diff --check`: correctos.
- `cargo fmt --all -- --check`: no pasa por formato preexistente en numerosos archivos. Los módulos Rust modificados se formatean de manera localizada.
- El entorno local no tiene instalados Ruby ni un parser YAML de Python/Node; el workflow debe validarse al ejecutarlo en GitHub CI antes de publicar.
