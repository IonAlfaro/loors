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
texto y enlaces a recursos. La carga de sesiones y los servidores MCP que
envía el editor aún no están disponibles.

[Documentación en inglés](16-headless-deployment.md#editor-integration-acp)
