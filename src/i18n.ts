import { useGraphStore } from "./store/useGraphStore";
import { NODE_BLUEPRINTS, type LoorsNodeKind } from "./types/graph";

export type AppLocale = "en" | "es";

const TRANSLATIONS = {
  en: {
    // Topbar & Modes
    "nav.agent": "Agent",
    "nav.harnesses": "Workflows",
    "nav.workflowsShort": "Workflows",
    "nav.new": "New",
    "nav.library": "Library",
    "nav.run": "Run",
    "nav.stop": "Stop",
    "nav.runtimeTooltip": "Local engine (llama.cpp)",
    "nav.updatesTooltip": "Check for Loors updates",
    "nav.languageTooltip": "Switch language (EN / ES)",

    // Harness Canvas & Sidebar
    "canvas.arrange": "Arrange",
    "canvas.wires": "Links",
    "canvas.inspector": "Inspector",
    "canvas.architect": "Workflow Designer",
    "canvas.selectNodeHint": "Select a node on the canvas to edit its properties.",
    "canvas.console": "Console",
    "canvas.logs": "Logs",
    "canvas.gitDiff": "Git Diff",
    "canvas.reports": "Reports (.loors)",
    "canvas.ready": "Ready",
    "canvas.running": "Running",
    "canvas.autoScroll": "Auto",
    "canvas.consoleEmpty": "Press Run to see live thinking, token streaming, tool calls, and stdout/stderr.",
    "sidebar.searchNode": "Search node…",
    "sidebar.receive": "Receive",
    "sidebar.read": "Read",
    "sidebar.decide": "Decide",
    "sidebar.approve": "Approve",
    "sidebar.send": "Send",
    "sidebar.technical": "Technical",
    "sidebar.customNodes": "Custom Nodes",
    "sidebar.create": "Create",

    // Agent View
    "agent.newConversation": "New conversation",
    "agent.projects": "Projects",
    "agent.addFirstProject": "Add first project…",
    "agent.noProject": "No project",
    "agent.freeChat": "Free conversation",
    "agent.newSession": "New session",
    "agent.files": "Files",
    "agent.diff": "Diff",
    "agent.terminals": "Terminals",
    "agent.browser": "Browser",
    "agent.filterFiles": "Filter project files…",
    "agent.pickProjectTree": "Choose a project on the left to view its file tree.",
    "agent.liveBrowser": "Live browser",
    "agent.noBrowserSession": "No active browser session",
    "agent.noBrowserDesc": "The live view will appear here when the agent browses or interacts with a web page.",
    "agent.chooseOtherFolder": "+ Choose another folder…",
    "agent.composerPlaceholder": "Write a message…",
    "agent.composerQueuePlaceholder": "Tell the agent something while it works…",
    "agent.chooseModel": "Choose model…",
    "agent.searchModel": "Search model or quantization…",
    "agent.noModelsYet": "No local models or active APIs yet.",
    "agent.noLocalMatches": "No matches in your local models.",
    "agent.localModelsBtn": "GGUF Models…",
    "agent.cloudApisBtn": "APIs / Cloud…",
    "agent.localPermissions": "Local permissions",
    "agent.permReadOnly": "Read-only",
    "agent.permReadOnlyDesc": "Inspect and search without editing or running commands.",
    "agent.permAskBeforeActing": "Ask before acting",
    "agent.permAskDesc": "Ask for approval before editing files or running commands.",
    "agent.permAuto": "Auto",
    "agent.permAutoDesc": "AI checks if each command is safe; only asks you if risky.",
    "agent.permTurbo": "Turbo",
    "agent.permTurboDesc": "Run edits and commands immediately without asking.",
    "agent.permPendingShort": "when done",
    "agent.permPendingTip": "A response is running. This mode applies as soon as it finishes.",
    "agent.attachFiles": "Attach files, PDFs or images…",
    "agent.pinFile": "Pin project file…",
    "agent.noPinMatches": "No matching files in this project.",

    // Onboarding
    "onboarding.title": "Configure a local runtime or connect an API provider to get started.",
    "onboarding.optA": "Local Runtime",
    "onboarding.rtReady": "llama.cpp ready",
    "onboarding.rtInstalling": "Installing llama.cpp…",
    "onboarding.rtInstallCta": "Install llama.cpp",
    "onboarding.rtInstallDesc": "Automatic GPU detection (CUDA, Vulkan, Metal, or CPU)",
    "onboarding.rtInstalledPrefix": "Installed",
    "onboarding.ggufCta": "Select or download a GGUF model",
    "onboarding.ggufDesc": "Browse Hugging Face or use existing local models",
    "onboarding.ggufDetected": "model(s) available",
    "onboarding.optB": "Cloud & Local APIs",
    "onboarding.cloudCta": "Connect an API provider",
    "onboarding.cloudDesc": "OpenAI, Anthropic, Gemini, LM Studio, Ollama, or custom endpoints",

    // Suggestions

    // Local models
    "models.title": "Local models",
    "models.tabLocal": "Downloaded",
    "models.tabDiscover": "Explore Hugging Face",
    "models.tabCloud": "Providers",
    "models.rescan": "Rescan",
    "models.searchLocal": "Search local models (name, family or quantization Q4, Q8…)",
    "models.emptyLocal": "No local .gguf files yet",
    "models.emptyLocalDesc": "Loors automatically detects models from LM Studio and its local folder, or you can download quantizations from Hugging Face.",
    "models.cloudHint": "Enter your API key and click Connect & load models: Loors automatically fetches available models from each provider.",
    "models.addCustom": "Add custom provider",
    "models.save": "Save",
    "models.saving": "Saving…",
    "models.baseUrl": "Base URL",
    "models.apiKey": "API Key (or ${ENV_VAR})",
    "models.connectLoad": "Connect & load models",
    "models.refreshModels": "Refresh models",
    "models.fetching": "Querying API…",
    "models.filterModels": "Filter models…",
    "models.modelsCount": "models",
    "models.close": "Close",

    // Dictation
    "dictation.start": "Dictate",
    "dictation.stop": "Stop and write it down",
    "dictation.discard": "Discard the recording",
    "dictation.transcribing": "Writing down what you said…",
    "dictation.needsRuntime": "Dictation runs on the machine where Loors runs and needs the llama.cpp engine, which is not installed.",
    "dictation.openRuntime": "Install the engine",
    "dictation.needsModel": "To dictate, Loors needs a speech model. It runs on the machine where Loors runs: your voice is not sent to any other service.",
    "dictation.download": "Download",
    "dictation.downloading": "Downloading…",
    "dictation.paused": "Paused in Downloads:",
    "dictation.ready": "Dictation is ready. Press the microphone and speak.",
    "dictation.problem.insecure": "The browser only allows the microphone over HTTPS or on localhost.",
    "dictation.problem.unsupported": "This system does not let Loors record audio.",
    "dictation.problem.denied": "Loors has no permission to use the microphone. Allow it in the system or browser settings and try again.",
    "dictation.problem.missing": "No microphone was found.",
    "dictation.problem.failed": "The microphone could not be started.",
    "dictation.problem.silence": "Nothing was heard. Check that the right microphone is selected and not muted.",
    "dictation.problem.transcription": "What you said could not be written down.",

    // Architect Chat
    "architect.subtitle": "Visual workflow designer (.loors.json)",
    "architect.placeholder": "Describe the workflow…",
    "architect.queuePlaceholder": "Write another message to queue it… (Enter to queue)",
    "architect.emptyIntro": "Ask me to design a workflow from scratch or improve the current canvas. You can attach files, folders, or screenshots.",
    "architect.p1": "Improve this workflow and add a Devil's Advocate reviewer before the Judge.",
    "architect.p2": "Create an autonomous TDD workflow (Coder -> Tests -> Repetir hasta -> Human Gate).",
    "architect.p3": "Create a Jira-connected workflow that reads a ticket, fixes the code, and posts a comment.",
    "architect.p4": "Review the prompts and tools of the agents in my current workflow and optimize them.",
    "architect.noModels": "No local models or connected APIs.",
    "architect.configModels": "Configure models or APIs…",
    "architect.localGroup": "Local models (GGUF)",
    "architect.readTools": "6 read-only tools",

    // Runtime Modal
    "runtime.title": "Local engine (llama.cpp)",
    "runtime.backend": "Inference backend",
    "runtime.auto": "Automatic (recommended)",
    "runtime.install": "Download / Update llama.cpp",
    "runtime.done": "Done",

    // Update Modal
    "updates.title": "Loors Updates",
    "updates.installed": "Installed version",
    "updates.check": "Check for updates",
    "updates.checking": "Checking…",
    "updates.repoLabel": "GitHub Releases repository (owner/repo)",
    "updates.upToDate": "Loors is up to date",
    "updates.newAvailable": "New version available",
    "updates.viewRelease": "View release",
    "updates.downloadInstall": "Download & install",
    "updates.downloading": "Downloading update…",

    // Library Modal
    "library.title": "Workflow library",
    "library.save": "Save to library",
    "library.export": "Export",
    "library.copyJson": "Copy JSON",
    "library.import": "Import file",
    "library.localHeader": "LOCAL WORKFLOW LIBRARY",
    "library.emptyLocal": "You haven't saved any workflows to your local library yet. You can also drag and drop a .loors.json file directly onto the canvas.",
    "library.templatesHeader": "EXAMPLE TEMPLATES",
    "library.use": "Use",
    "library.pasteLabel": "Import by pasting JSON directly",
    "library.importPasted": "Import pasted JSON",
  },
  es: {
    // Topbar & Modes
    "nav.agent": "Agente",
    "nav.harnesses": "Flujos de trabajo",
    "nav.workflowsShort": "Flujos",
    "nav.new": "Nuevo",
    "nav.library": "Biblioteca",
    "nav.run": "Ejecutar",
    "nav.stop": "Detener",
    "nav.runtimeTooltip": "Motor local (llama.cpp)",
    "nav.updatesTooltip": "Buscar actualizaciones de Loors",
    "nav.languageTooltip": "Cambiar idioma (EN / ES)",

    // Harness Canvas & Sidebar
    "canvas.arrange": "Ordenar",
    "canvas.wires": "Enlaces",
    "canvas.inspector": "Inspector",
    "canvas.architect": "Diseñador de flujos",
    "canvas.selectNodeHint": "Selecciona un nodo en el lienzo para editar sus propiedades.",
    "canvas.console": "Consola",
    "canvas.logs": "Logs",
    "canvas.gitDiff": "Git Diff",
    "canvas.reports": "Reportes (.loors)",
    "canvas.ready": "Listo",
    "canvas.running": "Ejecutando",
    "canvas.autoScroll": "Auto",
    "canvas.consoleEmpty": "Pulsa Ejecutar para ver el pensamiento, transmisión de tokens, llamadas a herramientas y stdout/stderr en vivo.",
    "sidebar.searchNode": "Buscar nodo…",
    "sidebar.receive": "Recibir",
    "sidebar.read": "Leer",
    "sidebar.decide": "Decidir",
    "sidebar.approve": "Aprobar",
    "sidebar.send": "Enviar",
    "sidebar.technical": "Técnico",
    "sidebar.customNodes": "Nodos Custom",
    "sidebar.create": "Crear",

    // Agent View
    "agent.newConversation": "Nueva conversación",
    "agent.projects": "Proyectos",
    "agent.addFirstProject": "Añadir primer proyecto…",
    "agent.noProject": "Sin proyecto",
    "agent.freeChat": "Conversación libre",
    "agent.newSession": "Nueva sesión",
    "agent.files": "Archivos",
    "agent.diff": "Diff",
    "agent.terminals": "Terminales",
    "agent.browser": "Navegador",
    "agent.filterFiles": "Filtrar archivos del proyecto…",
    "agent.pickProjectTree": "Elige un proyecto a la izquierda para ver su árbol de archivos.",
    "agent.liveBrowser": "Navegador en vivo",
    "agent.noBrowserSession": "Sin sesión de navegador activa",
    "agent.noBrowserDesc": "La vista en vivo se mostrará aquí cuando el agente navegue o interactúe con una página web.",
    "agent.chooseOtherFolder": "+ Elegir otra carpeta…",
    "agent.composerPlaceholder": "Escribe un mensaje…",
    "agent.composerQueuePlaceholder": "Dile algo al agente mientras trabaja…",
    "agent.chooseModel": "Elegir modelo…",
    "agent.searchModel": "Buscar modelo o cuantización…",
    "agent.noModelsYet": "No hay modelos descargados ni APIs activas todavía.",
    "agent.noLocalMatches": "Sin coincidencias en tus modelos locales.",
    "agent.localModelsBtn": "Modelos GGUF…",
    "agent.cloudApisBtn": "APIs / Cloud…",
    "agent.localPermissions": "Permisos locales",
    "agent.permReadOnly": "Solo lectura",
    "agent.permReadOnlyDesc": "Inspecciona y busca sin editar ni ejecutar comandos.",
    "agent.permAskBeforeActing": "Preguntar antes de actuar",
    "agent.permAskDesc": "Pide aprobación antes de editar o ejecutar comandos.",
    "agent.permAuto": "Auto",
    "agent.permAutoDesc": "La IA evalúa si el comando es seguro; solo te pregunta si hay riesgo.",
    "agent.permTurbo": "Turbo",
    "agent.permTurboDesc": "Ejecuta ediciones y comandos directamente sin preguntar.",
    "agent.permPendingShort": "al terminar",
    "agent.permPendingTip": "Hay una respuesta en curso. Este modo se aplicará en cuanto termine.",
    "agent.attachFiles": "Adjuntar archivos, PDFs o imágenes…",
    "agent.pinFile": "Fijar archivo del proyecto…",
    "agent.noPinMatches": "Sin archivos que coincidan en el proyecto.",

    // Onboarding
    "onboarding.title": "Configura un motor local o conecta un proveedor API para empezar.",
    "onboarding.optA": "Ejecución local",
    "onboarding.rtReady": "llama.cpp listo",
    "onboarding.rtInstalling": "Instalando llama.cpp…",
    "onboarding.rtInstallCta": "Instalar llama.cpp",
    "onboarding.rtInstallDesc": "Detección automática de GPU (CUDA, Vulkan, Metal o CPU)",
    "onboarding.rtInstalledPrefix": "Instalado",
    "onboarding.ggufCta": "Elegir o descargar un modelo GGUF",
    "onboarding.ggufDesc": "Explora Hugging Face o usa modelos locales existentes",
    "onboarding.ggufDetected": "modelo(s) disponible(s)",
    "onboarding.optB": "APIs en la nube y locales",
    "onboarding.cloudCta": "Conectar proveedor API",
    "onboarding.cloudDesc": "OpenAI, Anthropic, Gemini, LM Studio, Ollama o endpoints personalizados",

    // Suggestions

    // Local models
    "models.title": "Modelos locales",
    "models.tabLocal": "Descargados",
    "models.tabDiscover": "Explorar Hugging Face",
    "models.tabCloud": "Proveedores",
    "models.rescan": "Reescanear",
    "models.searchLocal": "Buscar entre tus modelos locales (nombre, familia o cuantización Q4, Q8…)",
    "models.emptyLocal": "No hay archivos .gguf locales todavía",
    "models.emptyLocalDesc": "Loors detecta automáticamente modelos descargados en LM Studio y en su carpeta local, o puedes descargar cuantizaciones ahora desde Hugging Face.",
    "models.cloudHint": "Introduce tu API Key y pulsa Conectar y cargar modelos: Loors consulta automáticamente los modelos disponibles en cada proveedor.",
    "models.addCustom": "Añadir proveedor personalizado",
    "models.save": "Guardar",
    "models.saving": "Guardando…",
    "models.baseUrl": "URL base",
    "models.apiKey": "API Key (o ${ENV_VAR})",
    "models.connectLoad": "Conectar y cargar modelos",
    "models.refreshModels": "Actualizar modelos",
    "models.fetching": "Consultando API…",
    "models.filterModels": "Filtrar modelos…",
    "models.modelsCount": "modelos",
    "models.close": "Cerrar",

    // Dictation
    "dictation.start": "Dictar",
    "dictation.stop": "Parar y escribirlo",
    "dictation.discard": "Descartar la grabación",
    "dictation.transcribing": "Escribiendo lo que has dicho…",
    "dictation.needsRuntime": "El dictado funciona en el equipo donde está Loors y necesita el motor llama.cpp, que no está instalado.",
    "dictation.openRuntime": "Instalar el motor",
    "dictation.needsModel": "Para dictar, Loors necesita un modelo de voz. Se ejecuta en el equipo donde está Loors: tu voz no se envía a ningún otro servicio.",
    "dictation.download": "Descargar",
    "dictation.downloading": "Descargando…",
    "dictation.paused": "En pausa en Descargas:",
    "dictation.ready": "El dictado está listo. Pulsa el micrófono y habla.",
    "dictation.problem.insecure": "El navegador solo permite el micrófono con HTTPS o en localhost.",
    "dictation.problem.unsupported": "Este sistema no permite que Loors grabe audio.",
    "dictation.problem.denied": "Loors no tiene permiso para usar el micrófono. Permítelo en los ajustes del sistema o del navegador y prueba otra vez.",
    "dictation.problem.missing": "No se ha encontrado ningún micrófono.",
    "dictation.problem.failed": "No se pudo iniciar el micrófono.",
    "dictation.problem.silence": "No se ha oído nada. Comprueba que el micrófono elegido es el correcto y no está silenciado.",
    "dictation.problem.transcription": "No se pudo escribir lo que has dicho.",

    // Architect Chat
    "architect.subtitle": "Diseñador de flujos de trabajo .loors.json",
    "architect.placeholder": "Describe el flujo de trabajo…",
    "architect.queuePlaceholder": "Escribe otro mensaje para encolarlo… (Enter para encolar)",
    "architect.emptyIntro": "Pídeme que diseñe un flujo de trabajo desde cero o que mejore el flujo de trabajo actual del lienzo. Puedes adjuntar archivos, carpetas o capturas.",
    "architect.p1": "Mejora este flujo de trabajo y añade un nodo revisor crítico (Devil's Advocate) antes del LLM Judge.",
    "architect.p2": "Crea un flujo de trabajo TDD autónomo (Coder -> Tests -> Repetir hasta -> Human Gate).",
    "architect.p3": "Crea un flujo de trabajo conectado a Jira que lea un ticket, corrija el código y comente el resultado.",
    "architect.p4": "Revisa los prompts y tools de los agentes de mi flujo de trabajo actual y optimízalos.",
    "architect.noModels": "No hay modelos locales ni APIs conectadas.",
    "architect.configModels": "Configurar modelos o APIs…",
    "architect.localGroup": "Modelos locales (GGUF)",
    "architect.readTools": "6 herramientas de solo lectura",

    // Runtime Modal
    "runtime.title": "Motor local (llama.cpp)",
    "runtime.backend": "Backend de inferencia",
    "runtime.auto": "Automático (recomendado)",
    "runtime.install": "Descargar / Actualizar llama.cpp",
    "runtime.done": "Listo",

    // Update Modal
    "updates.title": "Actualizaciones de Loors",
    "updates.installed": "Versión instalada",
    "updates.check": "Buscar actualizaciones",
    "updates.checking": "Comprobando…",
    "updates.repoLabel": "Repositorio GitHub Releases (usuario/repo)",
    "updates.upToDate": "Loors está actualizado",
    "updates.newAvailable": "Nueva versión disponible",
    "updates.viewRelease": "Ver release",
    "updates.downloadInstall": "Descargar e instalar",
    "updates.downloading": "Descargando actualización…",

    // Library Modal
    "library.title": "Biblioteca de flujos de trabajo",
    "library.save": "Guardar en biblioteca",
    "library.export": "Exportar",
    "library.copyJson": "Copiar JSON",
    "library.import": "Importar archivo",
    "library.localHeader": "BIBLIOTECA LOCAL DE FLUJOS DE TRABAJO",
    "library.emptyLocal": "Aún no has guardado flujos de trabajo en tu biblioteca local. También puedes arrastrar y soltar un archivo .loors.json directamente sobre el canvas.",
    "library.templatesHeader": "PLANTILLAS DE EJEMPLO",
    "library.use": "Usar",
    "library.pasteLabel": "Importar pegando JSON directamente",
    "library.importPasted": "Importar JSON pegado",
  },
} as const;

export type TranslationKey = keyof typeof TRANSLATIONS.en;

export function translate(locale: AppLocale, key: TranslationKey): string {
  return TRANSLATIONS[locale][key] ?? TRANSLATIONS.en[key] ?? key;
}

// Plain names for steps whose blueprint label is jargon. Only the shown name changes.
const NODE_LABELS_EN: Partial<Record<LoorsNodeKind, string>> = {
  loop_guard: "Repeat Until",
  swarm: "Team",
  verifier: "Check",
  parallel_fanout: "In Parallel",
};

// Node names are English in the blueprints; only these have a Spanish name.
const NODE_LABELS_ES: Partial<Record<LoorsNodeKind, string>> = {
  data_transform: "Transformar datos",
  create_excel: "Crear Excel",
  excel_rows: "Filas en Excel",
  cloud_file: "Fichero en la nube",
  create_csv: "Crear CSV",
  create_word: "Crear Word",
  create_pdf: "Crear PDF",
  read_document: "Leer documento",
  compare_documents: "Comparar documentos",
  workspace: "Workspace / Proyecto",
  subgraph: "Sub-flujo",
  database: "Base de datos (SQL)",
  loop_guard: "Repetir hasta",
  swarm: "Equipo",
  verifier: "Comprobar",
  select: "Seleccionar resultado",
  parallel_fanout: "En paralelo",
  knowledge_rag: "Búsqueda de conocimiento",
  memory_file: "Archivo de estado",
};

// The English ones are in the blueprints.
const NODE_DESCRIPTIONS_ES: Record<LoorsNodeKind, string> = {
  task_input: "Define la tarea inicial y el workspace del proyecto.",
  trigger: "Inicia el flujo de trabajo automáticamente mediante Cron, intervalo, Webhook HTTP, Bot de Telegram o Email entrante.",
  workspace: "Carpeta de proyecto conectable: conéctala a Agent/Shell/RAG (workspace) o úsala en línea (exec) para cambiar de proyecto en mitad del flujo.",
  local_model: "Carga un modelo GGUF en el runtime embebido de llama.cpp.",
  skill: "Conecta una skill (SKILL.md o en línea) a un Agent (inject u on_demand).",
  mcp_server: "Conecta un servidor MCP por stdio (Jira, GitHub, Postgres, Playwright...) a un agente.",
  agent: "Ejecuta un agente con herramientas de código, skills y MCP conectados.",
  shell: "Ejecuta un comando de terminal (tests, build, lint) y captura stdout/stderr.",
  condition: "Evalúa una condición y bifurca el flujo en true o false.",
  loop_guard: "Controla el límite de iteraciones e inyecta feedback de vuelta al agente.",
  git_checkpoint: "Captura git diff ({{git_diff}}), crea un snapshot o hace rollback seguro.",
  knowledge_rag: "Índice RAG híbrido (BM25 + Embeddings semánticos) sobre código, PDFs y documentos Office con citas de página/cláusula.",
  context_compactor: "Compacta y formatea el contexto entre iteraciones para evitar saturación.",
  human_gate: "Pausa el flujo de trabajo para revisar el git diff y aprobar o devolver feedback.",
  memory_file: "Lee, sobrescribe o añade entradas a BACKLOG.md / DECISIONS.md ({{memory}}).",
  llm_judge: "Evalúa calidad/mejora con IA local y decide pass (keep) o fail (revert/retry).",
  llm_dispatcher: "Clasifica el contexto con IA y enruta dinámicamente el flujo hacia una de múltiples salidas.",
  email: "Lee correos y adjuntos por IMAP, envía emails por SMTP o guarda borradores en Drafts / .eml.",
  http_request: "Conecta el flujo de trabajo con Jira, GitHub, webhooks o APIs REST ({{http_response}}).",
  database: "Consulta o escribe en SQLite, PostgreSQL, MySQL, SQL Server u Oracle con parámetros seguros ({{db_result}}).",
  parallel_fanout: "Ejecuta Rama A y Rama B en paralelo en git worktrees aislados (Best-of-N) y fusiona resultados.",
  swarm: "Equipo sincronizado de agentes especialistas con tablero de mensajes compartido (@menciones), concurrencia segura y worktrees opcionales.",
  subgraph: "Ejecuta otro flujo .loors.json completo como un único bloque reutilizable.",
  custom: "Nodo personalizado definido por el usuario (CLI, Prompt o HTTP).",
  notify: "Envía resultados o alertas por Teams, Telegram, Slack, Discord, correo o Webhook HTTP.",
  for_each: "Itera sobre un array JSON o líneas de texto, emitiendo {{item}} por 'each' y cerrando por 'done'.",
  create_excel: "Convierte una lista de objetos JSON en un archivo .xlsx.",
  excel_rows: "Añade o actualiza filas de un .xlsx que ya existe, sin cambiar su formato.",
  cloud_file: "Trae un fichero de OneDrive o SharePoint a la carpeta de trabajo, o sube uno.",
  create_csv: "Convierte una lista de objetos JSON en un archivo CSV separado por comas o puntos y comas.",
  create_word: "Genera un .docx editable desde Markdown (o título y secciones) con estilos reales, listas y tablas.",
  create_pdf: "Genera un PDF desde Markdown (o título y secciones) con títulos, listas, tablas y código.",
  read_document: "Extrae texto y tablas de .pdf (con páginas y OCR automático), .docx/.doc, .odt, .xlsx/.xls, .pptx/.ppt, .epub, .csv e imágenes.",
  compare_documents: "Compara dos documentos (.pdf, .docx, .odt, .xlsx, .txt) y genera el diff estructurado (redline) por cláusulas y páginas.",
  data_transform: "Extrae un valor JSON y selecciona o renombra campos de un objeto o de cada elemento de una lista.",
  json_validator: "Extrae y valida JSON estricto + claves obligatorias; enruta a 'valid' o 'invalid'.",
  verifier: "Comprueba el trabajo del agente de forma independiente: ejecuta un comando, repite el cálculo o confirma citas, y detecta manipulaciones e infracciones (tests editados, patrones prohibidos). Sale por 'pass', 'fail' o 'violation'.",
  research_state: "Guarda o lee el cuaderno de investigación del run (hipótesis, evidencia, callejones sin salida, preguntas), compartido por todos los nodos y ramas paralelas.",
  knowledge_ingest: "Descarga páginas web (o toma ficheros del proyecto), las guarda como texto con su origen y fecha, las anota como fuentes del cuaderno de investigación y reindexa el conocimiento.",
  kernel: "Ejecuta Python en una sesión que conserva sus variables entre pasos (cálculos largos, datos, simulaciones). En Docker sin red, en un entorno virtual que crea Loors, en uno tuyo (venv, conda) o en el Python de este equipo.",
  parallel_map: "Lanza N intentos en paralelo de los pasos conectados a 'each' (cada uno con su variante y su presupuesto) y recoge los resultados para un nodo Select.",
  select: "Elige entre los intentos de un Parallel Map: el mejor puntuado, el primero que pasa, o los junta. Nunca elige un intento que haya incumplido una regla.",
  output: "Finaliza el flujo y resume iteraciones y cambios aplicados.",
};

const NODE_GUIDES: Record<LoorsNodeKind, { en: string; es: string }> = {
  task_input: {
    en: "Pick your project folder and write the initial task prompt, then connect 'exec' to the first step.",
    es: "Elige la carpeta del proyecto, escribe la tarea inicial y conecta 'exec' al primer paso.",
  },
  trigger: {
    en: "Choose Webhook, Cron interval, or Telegram Bot, then connect 'exec' to the first step to run automatically.",
    es: "Elige Webhook, Cron o Bot de Telegram y conecta 'exec' al primer paso para iniciar el flujo de trabajo automáticamente.",
  },
  workspace: {
    en: "Select a project folder and plug its 'workspace' port into Agent, Shell, or RAG nodes.",
    es: "Selecciona una carpeta de proyecto y conecta su puerto 'workspace' en nodos Agent, Shell o RAG.",
  },
  local_model: {
    en: "Pick a local GGUF model or a connected Cloud API, then plug its 'model' port into Agent or LLM Judge nodes.",
    es: "Elige un GGUF local o una API Cloud conectada y conecta su puerto 'model' en nodos Agent o LLM Judge.",
  },
  skill: {
    en: "Choose a Markdown skill (.md) and plug its 'skill' port into an Agent to inject specialized instructions.",
    es: "Elige una skill Markdown (.md) y conecta 'skill' en un Agent para inyectarle instrucciones especializadas.",
  },
  mcp_server: {
    en: "Configure an MCP stdio command, test its tools, and plug 'mcp' into an Agent node.",
    es: "Configura un servidor MCP (stdio), prueba sus herramientas y conecta 'mcp' en un nodo Agent.",
  },
  knowledge_rag: {
    en: "Plug 'knowledge' into an Agent (or run inline) for hybrid BM25 + vector RRF search across code, PDFs, and Office docs with page citations.",
    es: "Conecta 'knowledge' en un Agent (o ejecútalo en línea) para búsqueda híbrida BM25 + embeddings sobre código, PDFs y documentos con citas de página.",
  },
  agent: {
    en: "Connect a Model node to 'model', write the System Prompt, pick allowed tools, and wire 'exec' to the next step.",
    es: "Conecta un nodo Model al puerto 'model', escribe el System Prompt, elige herramientas y conecta 'exec' al siguiente paso.",
  },
  shell: {
    en: "Enter a shell command (e.g. npm test, cargo test). Connect 'exec' to continue or 'stderr' / Condition to branch on failure.",
    es: "Escribe un comando (ej. npm test, cargo test). Conecta 'exec' para seguir o usa Condition para bifurcar si falla.",
  },
  database: {
    en: "Write static SQL with ? placeholders and list the values in Parameters (JSON array, supports {{variables}}). Read-only by default. 'ok' returns rows in {{db_result}}; 'error' on any failure.",
    es: "Escribe SQL fijo con marcadores ? y los valores en Parámetros (array JSON, admite {{variables}}). Solo lectura por defecto. 'ok' devuelve las filas en {{db_result}}; 'error' ante cualquier fallo.",
  },
  http_request: {
    en: "Set method, URL, headers, and JSON body (supports {{variables}}). Use 'ok' for 2xx responses and 'error' for failures.",
    es: "Configura método, URL, headers y cuerpo JSON (admite {{variables}}). Usa 'ok' para respuestas 2xx y 'error' para fallos.",
  },
  memory_file: {
    en: "Pick Read, Append, or Write on a file inside .loors/ to persist state between loop iterations.",
    es: "Elige Leer, Añadir o Escribir sobre un archivo en .loors/ para guardar memoria entre iteraciones del bucle.",
  },
  condition: {
    en: "Set a rule (e.g. exit_code == 0 or output contains PASS), then wire 'true' for success and 'false' to retry or handle errors.",
    es: "Define una regla (ej. exit_code == 0 o output contains PASS) y conecta 'true' al éxito y 'false' para reintentar o manejar fallos.",
  },
  llm_judge: {
    en: "Connect a Model node to 'model', write your grading rubric, and wire 'pass' to finish or 'fail' to Repeat Until.",
    es: "Conecta un nodo Model a 'model', escribe la rúbrica de evaluación y conecta 'pass' al final o 'fail' a Repetir hasta.",
  },
  llm_dispatcher: {
    en: "Connect a Model node to 'model', define your routes and descriptions, and wire each route port to its target branch.",
    es: "Conecta un nodo Model a 'model', define tus rutas y criterios, y conecta cada puerto de salida a su rama correspondiente.",
  },
  email: {
    en: "Choose Fetch (IMAP + attachments), Send (SMTP), or Draft (IMAP Drafts / .eml) to compose inbound and outbound mail flows.",
    es: "Elige Leer (IMAP + adjuntos), Enviar (SMTP) o Borrador (IMAP Drafts / .eml) para componer flujos de correo entrante y saliente.",
  },
  loop_guard: {
    en: "Set max retries (0 = infinite), wire 'retry' BACK to your Agent's 'retry' port, and wire 'max_hit' to Output. With 'Stop when scores stall' the loop leaves by 'stalled' once the Verifiers stop improving (reason in {{judge_reason}}).",
    es: "Define el máximo de reintentos (0 = infinito), conecta 'retry' HACIA ATRÁS al puerto 'retry' del Agent y 'max_hit' a Output. Con 'Parar si las puntuaciones se estancan' el bucle sale por 'stalled' cuando los Verifiers dejan de mejorar (motivo en {{judge_reason}}).",
  },
  for_each: {
    en: "Point Items source to a JSON array or lines (e.g. {{agent_output}}). Wire 'each' to your processing steps, loop back to this node's 'exec', and wire 'done' to finish.",
    es: "Apunta la fuente a un array JSON o líneas (ej. {{agent_output}}). Conecta 'each' a tus pasos, vuelve al 'exec' de este nodo y conecta 'done' al final.",
  },
  create_excel: {
    en: "Use a JSON array of objects. If you leave the columns blank, all keys are included in alphabetical order. The output value is the new file's workspace-relative path.",
    es: "Usa una lista JSON de objetos. Si dejas las columnas vacías, se incluyen todas las claves en orden alfabético. La salida es la ruta del archivo relativa al workspace.",
  },
  excel_rows: {
    en: "The workbook must exist and its first row name the columns. Give a JSON object or a list of them. With a key column, matching rows are updated and the rest added.",
    es: "El libro debe existir y su primera fila dar nombre a las columnas. Pasa un objeto JSON o una lista. Con columna clave se actualizan las filas que coinciden y se añaden las demás.",
  },
  cloud_file: {
    en: "Paste the link of a file or folder (Share → Copy link) and pick the Microsoft 365 or Google account. A Google Sheet, Doc or Slides file downloads as .xlsx, .docx or .pptx. Download saves the file in the workspace and outputs its path; upload sends a workspace file and outputs the link to open it.",
    es: "Pega el enlace de un fichero o carpeta (Compartir → Copiar vínculo) y elige la cuenta de Microsoft 365 o Google. Una hoja, documento o presentación de Google se descarga como .xlsx, .docx o .pptx. Descargar guarda el fichero en la carpeta de trabajo y devuelve su ruta; subir envía un fichero de la carpeta de trabajo y devuelve el enlace para abrirlo.",
  },
  create_csv: {
    en: "Use a JSON array of objects. Columns are optional and default to all keys in alphabetical order. The CSV uses UTF-8 and commas; choose semicolons if Excel puts everything in one column (decimals are then written with a comma). The output is the file path.",
    es: "Usa una lista JSON de objetos. Las columnas son opcionales y por defecto se incluyen todas las claves en orden alfabético. El CSV usa UTF-8 y comas; elige punto y coma si Excel lo pone todo en una columna (los decimales se escriben entonces con coma). La salida es la ruta del archivo.",
  },
  create_word: {
    en: "Use Markdown (headings, lists, bold, links, tables, code) or a JSON report with title and sections. The output is the file path.",
    es: "Usa Markdown (títulos, listas, negritas, enlaces, tablas, código) o un informe JSON con title y sections. La salida es la ruta del archivo.",
  },
  create_pdf: {
    en: "Uses the same input as Create Word (Markdown or JSON) and prints it to PDF using an available Chromium-based browser. The output is the file path.",
    es: "Usa la misma entrada que Crear Word (Markdown o JSON) y la imprime a PDF con un navegador Chromium disponible. La salida es la ruta del archivo.",
  },
  read_document: {
    en: "Enter a workspace-relative path (or variable) and optional page range. Supports .pdf (with automatic OCR for scans), .docx/.doc, .odt, .xlsx/.xls, .pptx/.ppt, .epub, .csv, and images.",
    es: "Escribe una ruta relativa al workspace (o variable) y rango de páginas opcional. Soporta .pdf (con OCR automático si está escaneado), .docx/.doc, .odt, .xlsx/.xls, .pptx/.ppt, .epub, .csv e imágenes.",
  },
  compare_documents: {
    en: "Set Base (A) and Revised (B) document paths. Outputs a multi-hunk redline diff with page/clause headers to {{node:<id>}}.",
    es: "Indica el documento Base (A) y el Revisado (B). Genera un diff redline multi-bloque con páginas y cláusulas en {{node:<id>}}.",
  },
  data_transform: {
    en: "Use JSON Pointer paths such as /results or /metadata/title. Leave the root path blank to use the entire input. Field paths are relative to the selected value or each array element. Use the node's output variable to pass the result to For Each.",
    es: "Usa rutas JSON Pointer como /results o /metadata/title. Deja la ruta raíz vacía para usar la entrada completa. Las rutas de los campos parten del valor seleccionado o de cada elemento de la lista. Usa la variable de salida del nodo para pasar el resultado a For Each.",
  },
  json_validator: {
    en: "Set expected JSON type and comma-separated required keys. Wire 'valid' to continue and 'invalid' to a Repeat Until for automatic repair.",
    es: "Define el tipo JSON esperado y las claves obligatorias separadas por comas. Conecta 'valid' para seguir e 'invalid' a un Repetir hasta para auto-reparación.",
  },
  parallel_map: {
    en: "Connect 'each' to the steps every attempt runs (they run side by side, 'Concurrency' at a time) and 'merged' to a Select Result node. Give it a number of attempts, or one variant per line to make each attempt try a different approach ({{variant}}, {{branch_index}}). Put a Verifier at the end of the attempt so Select can rank them. Attempts share the project folder unless you turn on worktrees: have each one write to its own subfolder (e.g. attempt-{{branch_index}}).",
    es: "Conecta 'each' a los pasos que ejecuta cada intento (corren a la vez, tantos como 'Concurrencia') y 'merged' a un nodo Select Result. Indica cuántos intentos, o una variante por línea para que cada intento pruebe un enfoque distinto ({{variant}}, {{branch_index}}). Pon un Verifier al final del intento para que Select pueda ordenarlos. Los intentos comparten la carpeta del proyecto salvo que actives los worktrees: haz que cada uno escriba en su propia subcarpeta (p. ej. intento-{{branch_index}}).",
  },
  select: {
    en: "Place after a Parallel Map. 'best_score' picks the highest score among attempts that passed their verifier; 'first_pass' the lowest-numbered one that passed; 'merge' joins them all for a later step to combine. The chosen result goes to {{agent_output}}. If nothing qualifies, the 'none' port is taken with the reasons in {{judge_reason}}.",
    es: "Colócalo tras un Parallel Map. 'best_score' elige la mejor puntuación entre los intentos que pasaron su verificador; 'first_pass' el de número más bajo que pasó; 'merge' los junta todos para que un paso posterior los combine. El resultado elegido va a {{agent_output}}. Si ninguno cumple, sale por 'none' con los motivos en {{judge_reason}}.",
  },
  knowledge_ingest: {
    en: "One web address or project file per line (supports {{variables}}). Each page is saved as text in the folder with its address, date and a hash, and noted as a source in the research notebook; repeating the node changes nothing if the page is the same. Add a Knowledge node pointing at the same folder to search what was ingested. Addresses on private networks are refused unless you allow them. The node leaves by 'error' only if no source could be ingested; the output ({{custom_output}}) lists what was saved and what failed.",
    es: "Una dirección web o fichero del proyecto por línea (admite {{variables}}). Cada página se guarda como texto en la carpeta con su dirección, fecha y un hash, y se anota como fuente en el cuaderno de investigación; repetir el nodo no cambia nada si la página es la misma. Añade un nodo Knowledge apuntando a la misma carpeta para buscar lo ingerido. Las direcciones de redes privadas se rechazan salvo que las permitas. Sale por 'error' solo si no se pudo ingerir ninguna fuente; la salida ({{custom_output}}) lista lo guardado y lo que falló.",
  },
  kernel: {
    en: "Code runs in a Python session that stays alive for the whole run: variables set by one Kernel node are there in the next (use the same session name). Output goes to {{stdout}}; an exception leaves by 'error' with the traceback in {{stderr}} and the session keeps its variables. Choose where it runs: a Docker container (no network, memory limit; needs Docker), a Loors environment (a virtual environment Loors creates, so your Python stays clean), an environment of yours (venv, conda) or this computer's Python. Everything but Docker runs without isolation. Add packages (numpy, pandas...) to install them once into the project. If the code overruns the time limit the session is stopped and its variables are lost, unless you keep them on disk: then numbers, text, lists and other picklable values come back (functions do not). A run that restarts after a crash starts with empty sessions unless variables are kept on disk. Agents can use the same sessions with the python_exec tool.",
    es: "El código corre en una sesión de Python que sigue viva todo el run: las variables de un nodo Kernel están en el siguiente (usa el mismo nombre de sesión). La salida va a {{stdout}}; una excepción sale por 'error' con el traceback en {{stderr}} y la sesión conserva sus variables. Elige dónde se ejecuta: un contenedor Docker (sin red y con límite de memoria; necesita Docker), un entorno de Loors (un entorno virtual que crea Loors para que tu Python quede limpio), un entorno tuyo (venv, conda) o el Python de este equipo. Todo salvo Docker corre sin aislamiento. Añade paquetes (numpy, pandas...) para instalarlos una vez en el proyecto. Si el código pasa del tiempo límite la sesión se detiene y se pierden sus variables, salvo que las guardes en disco: entonces vuelven los números, textos, listas y demás valores serializables (las funciones no). Un run que se reanuda tras un fallo empieza con las sesiones vacías salvo que guardes las variables en disco. Los agentes pueden usar las mismas sesiones con la herramienta python_exec.",
  },
  research_state: {
    en: "Choose 'record' to write an entry (give it a key so a repeated run updates it instead of duplicating it) or 'digest' to read a summary into {{custom_output}}. Every node can also read the notebook with {{research:digest}}, and agents can use the research_record and research_recall tools.",
    es: "Elige 'record' para escribir una entrada (dale una clave para que repetir el run la actualice en vez de duplicarla) o 'digest' para leer un resumen en {{custom_output}}. Cualquier nodo puede leer el cuaderno con {{research:digest}}, y los agentes pueden usar las herramientas research_record y research_recall.",
  },
  verifier: {
    en: "Put a 'baseline' Verifier before the agent to protect files (tests, specs), and a 'check' Verifier after it. 'pass' continues; 'fail' means the work is not good enough; 'violation' means a rule was broken (a protected file changed, a forbidden pattern appeared, a quote is not on the page). Wire 'fail' and 'violation' to a Repeat Until to retry with the reasons in {{judge_reason}}.",
    es: "Pon un Verifier en fase 'baseline' antes del agente para proteger ficheros (tests, especificaciones) y otro en 'check' después. 'pass' continúa; 'fail' significa que el trabajo no es suficiente; 'violation' que se rompió una regla (cambió un fichero protegido, apareció un patrón prohibido, una cita no está en la página). Conecta 'fail' y 'violation' a un Repetir hasta para reintentar con los motivos en {{judge_reason}}.",
  },
  git_checkpoint: {
    en: "Choose 'diff' to inspect changes, 'snapshot' to save a commit before edits, or 'revert' to roll back on failure.",
    es: "Elige 'diff' para inspeccionar cambios, 'snapshot' para guardar estado o 'revert' para deshacer cambios si falla.",
  },
  context_compactor: {
    en: "Place inside long loops to trim old stdout/stderr and keep prompts within your model's context window.",
    es: "Colócalo dentro de bucles largos para recortar logs antiguos y evitar desbordar el contexto del modelo.",
  },
  human_gate: {
    en: "Place before sensitive steps: pauses execution to show you the content or Git diff and routes to 'approved' or 'feedback'.",
    es: "Colócalo antes de pasos críticos: pausa la ejecución para revisar el contenido o Git diff y enruta a 'approved' o 'feedback'.",
  },
  parallel_fanout: {
    en: "Define parallel branch tasks; Loors creates isolated Git worktrees and merges results on completion.",
    es: "Define tareas paralelas; Loors crea worktrees Git aislados para cada rama y recoge los resultados al terminar.",
  },
  swarm: {
    en: "Connect a model to 'model', configure your specialist workers (or pick a preset), and watch them collaborate via @mentions in the Console Swarm tab.",
    es: "Conecta un modelo al puerto 'model', configura tus workers especialistas (o elige un preset) y sigue su colaboración con @menciones en la pestaña Swarm.",
  },
  subgraph: {
    en: "Pick another saved .loors.json workflow from your library to run it as a modular step.",
    es: "Elige otro flujo de trabajo .loors.json guardado en tu biblioteca para ejecutarlo como un paso modular.",
  },
  notify: {
    en: "Configure Teams, Telegram, Slack, Discord, or Webhook and write the message template (supports {{agent_output}}, {{stdout}}).",
    es: "Configura Teams, Telegram, Slack, Discord o Webhook y escribe la plantilla del mensaje (admite {{agent_output}}, {{stdout}}).",
  },
  custom: {
    en: "Fill in this custom node's parameters and connect 'ok' / 'error' to the rest of your workflow.",
    es: "Rellena los parámetros de este nodo personalizado y conecta 'ok' / 'error' al resto del flujo de trabajo.",
  },
  output: {
    en: "Terminal node: connect your final 'exec' / 'pass' / 'true' edge here to finish the run cleanly.",
    es: "Nodo final: conecta aquí tu cable final ('exec', 'pass' o 'true') para cerrar la ejecución limpiamente.",
  },
};

export function getNodeGuide(kind: LoorsNodeKind, locale: AppLocale): string {
  const entry = NODE_GUIDES[kind];
  if (!entry) return "";
  return locale === "es" ? entry.es : entry.en;
}

export function getNodeLabel(kind: LoorsNodeKind, locale: AppLocale): string {
  if (locale === "es" && NODE_LABELS_ES[kind]) {
    return NODE_LABELS_ES[kind]!;
  }
  return (locale === "en" ? NODE_LABELS_EN[kind] : undefined) ?? NODE_BLUEPRINTS[kind]?.label ?? kind;
}

export function getNodeDescription(kind: LoorsNodeKind, locale: AppLocale): string {
  return (locale === "es" ? NODE_DESCRIPTIONS_ES[kind] : NODE_BLUEPRINTS[kind]?.description) ?? "";
}

/** The name a step shows: its own, or the translated one of its kind while nobody has renamed it. */
export function getNodeTitle(data: { kind: LoorsNodeKind; title: string }, locale: AppLocale): string {
  return data.title === NODE_BLUEPRINTS[data.kind]?.label ? getNodeLabel(data.kind, locale) : data.title;
}

export function useI18n() {
  const locale = useGraphStore((s) => s.locale);
  const setLocale = useGraphStore((s) => s.setLocale);
  const t = (key: TranslationKey) => translate(locale, key);
  return { locale, setLocale, t };
}
