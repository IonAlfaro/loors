# Conversaciones en terminal y editores

## Terminal

Ejecuta `loors agent` sin petición para abrir una conversación. Selecciona el
modelo con `--model` o con la variable de entorno `LOORS_MODEL`.

```sh
loors agent --model /ruta/al/modelo.gguf
loors agent --session <id>
```

Escribe una petición por línea. Los turnos comparten el historial. Sal con
`/exit`, `/quit` o fin de entrada. El identificador que aparece al abrir la
sesión sirve para retomarla. Para automatizar un turno, pasa una única petición
entre comillas. La opción `--jsonl` requiere esa petición.

## Editores compatibles con ACP

Registra un agente personalizado con el ejecutable `loors` o su ruta absoluta
y el argumento `acp`. En el entorno del editor, define `LOORS_MODEL` con una
ruta absoluta a un modelo GGUF o un URI `cloud::proveedor::modelo` configurado.

El editor inicia el proceso y se comunica mediante ACP v1 por la entrada y
salida estándar. El editor indica el directorio de trabajo, muestra el texto
a medida que llega y pide permiso para las herramientas cuando corresponde.
Cada aprobación se aplica a una sola llamada. El botón de detener cancela el
turno en curso.

Cada conexión admite un turno activo a la vez. Las peticiones pueden incluir
texto y enlaces a recursos. El editor puede proporcionar servidores MCP por entrada y salida estándar con rutas absolutas a sus ejecutables. La carga de sesiones existentes mediante ACP aún no está disponible.

[Documentación en inglés](16-headless-deployment.md#editor-integration-acp)

## Novedades de las conversaciones

- **Volver o bifurcar** abre una petición anterior. Puedes conservar los
  archivos, deshacer las ediciones registradas del agente o crear otra
  conversación con el historial anterior. **Recuperar** restaura la
  conversación anterior al retroceso. Los cambios de comandos se conservan.
- Los subagentes que editan trabajan en copias separadas. Sus informes
  muestran los cambios y las comprobaciones antes de incorporarlos.
- Puedes guardar comandos reutilizables y perfiles de subagente en Markdown
  dentro de `.loors/commands/` y `.loors/agents/`.
- Los hooks de `.loors/hooks.json` permiten ejecutar comandos antes o después
  de una herramienta o al terminar un turno. La configuración del proyecto
  requiere aprobación. **Solo lectura** no ejecuta hooks.
- **Comprobar al terminar** muestra el resultado real de las pruebas y puede
  volver a intentar el trabajo en un repositorio Git. El formateo de archivos
  editados se puede desactivar con `--no-format`.
- **Convertir en flujo de trabajo** reutiliza una conversación desde Studio.
  Desde la terminal, usa `loors agent --session <id> --save-workflow <archivo>`.
