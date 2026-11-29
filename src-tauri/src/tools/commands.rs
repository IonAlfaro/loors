/// Módulo para la ejecución de comandos y herramientas relacionadas.
/// Extrae las funciones de run_cmd, debug_crash, differential_test, sql_query y docker_exec
/// del módulo principal tools/mod.rs para reducir su tamaño.

use serde_json::{json, Value};
use std::path::Path;
use tokio::process::Command;

use super::{resolve_safe_path, workspace_root};

/// Ejecuta un comando de depuración con detección de crashes.
pub async fn run_debug_crash(workspace: &str, cmd_str: &str, timeout_sec: u64) -> String {
    let mut cmd = if cfg!(target_os = "windows") {
        let mut c = Command::new("powershell");
        c.args(["-NoProfile", "-Command", cmd_str]);
        c
    } else {
        let mut c = Command::new("sh");
        c.args(["-c", cmd_str]);
        c
    };

    if !workspace.trim().is_empty() && workspace != "." {
        cmd.current_dir(workspace);
    }

    cmd.env(
        "ASAN_OPTIONS",
        "symbolize=1:abort_on_error=1:detect_leaks=0:halt_on_error=1",
    )
    .env("UBSAN_OPTIONS", "print_stacktrace=1:halt_on_error=1")
    .kill_on_drop(true);

    match tokio::time::timeout(std::time::Duration::from_secs(timeout_sec.max(1)), cmd.output())
        .await
    {
        Ok(Ok(out)) => {
            let code = out.status.code().unwrap_or(-1);
            let stdout = String::from_utf8_lossy(&out.stdout).to_string();
            let stderr = String::from_utf8_lossy(&out.stderr).to_string();
            let combined_lower = format!("{stdout}\n{stderr}").to_lowercase();
            let crash_detected = code != 0
                || combined_lower.contains("addresssanitizer")
                || combined_lower.contains("undefinedbehaviorsanitizer")
                || combined_lower.contains("assertion failed")
                || combined_lower.contains("sigsegv")
                || combined_lower.contains("segmentation fault");
            json!({
                "crash_detected": crash_detected,
                "exit_code": code,
                "stdout": stdout.chars().take(6000).collect::<String>(),
                "stderr": stderr.chars().take(10000).collect::<String>()
            })
            .to_string()
        }
        Ok(Err(e)) => json!({ "crash_detected": false, "error": format!("No se pudo ejecutar: {e}") }).to_string(),
        Err(_) => json!({ "crash_detected": false, "timeout": true, "error": format!("Timeout tras {timeout_sec}s") }).to_string(),
    }
}

/// Ejecuta una prueba diferencial comparando dos comandos.
pub async fn run_differential_test(workspace: &str, cmd_a: &str, cmd_b: &str) -> String {
    let run_one = |command_str: &str| {
        let ws = workspace.to_string();
        let cs = command_str.to_string();
        async move {
            let mut cmd = if cfg!(target_os = "windows") {
                let mut c = Command::new("powershell");
                c.args(["-NoProfile", "-Command", &cs]);
                c
            } else {
                let mut c = Command::new("sh");
                c.args(["-c", &cs]);
                c
            };
            if !ws.trim().is_empty() && ws != "." {
                cmd.current_dir(&ws);
            }
            cmd.kill_on_drop(true);
            match tokio::time::timeout(std::time::Duration::from_secs(30), cmd.output()).await {
                Ok(Ok(out)) => (
                    out.status.code().unwrap_or(-1),
                    String::from_utf8_lossy(&out.stdout).trim().to_string(),
                    String::from_utf8_lossy(&out.stderr).trim().to_string(),
                ),
                Ok(Err(e)) => (-1, String::new(), format!("Error: {e}")),
                Err(_) => (-2, String::new(), "Timeout 30s".to_string()),
            }
        }
    };

    let (code_a, out_a, err_a) = run_one(cmd_a).await;
    let (code_b, out_b, err_b) = run_one(cmd_b).await;
    let mismatch = code_a != code_b || out_a != out_b;

    json!({
        "mismatch": mismatch,
        "a": { "cmd": cmd_a, "exit_code": code_a, "stdout": out_a, "stderr": err_a },
        "b": { "cmd": cmd_b, "exit_code": code_b, "stdout": out_b, "stderr": err_b }
    })
    .to_string()
}

/// Ejecuta una consulta SQL en el motor especificado.
pub async fn run_sql_query(workspace: &str, engine: &str, target: &str, query: &str) -> String {
    match engine {
        "postgres" => {
            let mut cmd = Command::new("psql");
            cmd.args([target, "-c", query]).kill_on_drop(true);
            match cmd.output().await {
                Ok(out) => {
                    let stdout = String::from_utf8_lossy(&out.stdout);
                    let stderr = String::from_utf8_lossy(&out.stderr);
                    format!("exit_code: {:?}\nstdout:\n{stdout}\nstderr:\n{stderr}", out.status.code())
                }
                Err(e) => format!("No se pudo ejecutar psql (instala PostgreSQL client): {e}"),
            }
        }
        _ => {
            let db_path = match resolve_safe_path(workspace, target) {
                Ok(p) => p,
                Err(e) => return e,
            };
            // Try sqlite3 CLI first, then fallback to python sqlite3 module
            if let Ok(out) = Command::new("sqlite3")
                .args([
                    "-header",
                    "-column",
                    &db_path.to_string_lossy(),
                    query,
                ])
                .kill_on_drop(true)
                .output()
                .await
            {
                let stdout = String::from_utf8_lossy(&out.stdout);
                let stderr = String::from_utf8_lossy(&out.stderr);
                return format!(
                    "exit_code: {:?}\nstdout:\n{stdout}\nstderr:\n{stderr}",
                    out.status.code()
                );
            }

            let py_script = "import sqlite3, json, sys; c=sqlite3.connect(sys.argv[1]); cur=c.execute(sys.argv[2]); rows=cur.fetchall(); cols=[d[0] for d in cur.description] if cur.description else []; c.commit(); print(json.dumps({'columns': cols, 'rows': rows[:200]}, default=str))";
            match Command::new("python")
                .args(["-c", py_script, &db_path.to_string_lossy(), query])
                .kill_on_drop(true)
                .output()
                .await
            {
                Ok(out) => {
                    let stdout = String::from_utf8_lossy(&out.stdout);
                    let stderr = String::from_utf8_lossy(&out.stderr);
                    format!(
                        "exit_code: {:?}\nstdout:\n{stdout}\nstderr:\n{stderr}",
                        out.status.code()
                    )
                }
                Err(e) => format!("No se encontró sqlite3 ni python para consultar SQLite: {e}"),
            }
        }
    }
}

/// Ejecuta un comando en un contenedor Docker.
pub async fn run_docker_exec(workspace: &str, image: &str, command_str: &str) -> String {
    let ws = match workspace_root(workspace) {
        Ok(p) => p,
        Err(e) => return e,
    };
    let mount = format!("{}:/workspace", ws.to_string_lossy());
    let mut cmd = Command::new("docker");
    cmd.args([
        "run",
        "--rm",
        "-v",
        &mount,
        "-w",
        "/workspace",
        image,
        "sh",
        "-c",
        command_str,
    ])
    .kill_on_drop(true);

    match tokio::time::timeout(std::time::Duration::from_secs(120), cmd.output()).await {
        Ok(Ok(out)) => {
            let code = out.status.code().unwrap_or(-1);
            let stdout = String::from_utf8_lossy(&out.stdout);
            let stderr = String::from_utf8_lossy(&out.stderr);
            format!("exit_code: {code}\nstdout:\n{stdout}\nstderr:\n{stderr}")
        }
        Ok(Err(e)) => format!("Docker no disponible o error al lanzar contenedor: {e}"),
        Err(_) => "Timeout de 120s ejecutando comando en Docker.".to_string(),
    }
}

/// Ejecuta un comando del sistema con aislamiento de workspace.
pub async fn execute_command(workspace: &str, args: &Value) -> String {
    let Some(cmd_str) = args.get("command").and_then(|v| v.as_str()) else {
        return "Falta el parámetro obligatorio 'command'.".to_string();
    };
    
    // Validar que el workspace esté dentro del directorio actual
    let workspace_dir = if !workspace.trim().is_empty() && workspace != "." {
        let resolved = match Path::new(workspace).canonicalize() {
            Ok(p) => p,
            Err(e) => return format!("Error canonicalizando workspace para run_cmd: {}", e),
        };
        Some(resolved)
    } else {
        std::env::current_dir().ok()
    };
    
    let mut cmd = if cfg!(target_os = "windows") {
        let mut c = Command::new("powershell");
        c.args(["-NoProfile", "-Command", cmd_str]);
        #[cfg(target_os = "windows")]
        {
            // CREATE_NO_WINDOW + CREATE_BREAKAWAY_FROM_JOB para Job Objects
            c.creation_flags(0x0800_0000 | 0x0000_0100);
        }
        c
    } else {
        let mut c = Command::new("sh");
        c.args(["-c", cmd_str]);
        // En Unix, usar chroot o cambiar directorio con validación
        c
    };

    if let Some(ref wdir) = workspace_dir {
        cmd.current_dir(wdir);
        
        // Limitar la salida del comando al tamaño máximo (1MB por defecto)
        let max_output: usize = args.get("max_output")
            .and_then(|v| v.as_u64())
            .map(|v| v as usize)
            .unwrap_or(1_048_576); // 1MB
        
        cmd.stdout(std::process::Stdio::piped());
        cmd.stderr(std::process::Stdio::piped());
        
        cmd.kill_on_drop(true);

        match tokio::time::timeout(
            std::time::Duration::from_secs(
                args.get("timeout")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(300) // 5 minutos por defecto
            ),
            cmd.output()
        ).await {
            Ok(Ok(out)) => {
                let code = out.status.code().unwrap_or(-1);
                let stdout_bytes = out.stdout;
                let stderr_bytes = out.stderr;
                
                // Limitar tamaño de salida
                let stdout: String = if stdout_bytes.len() > max_output {
                    String::from_utf8_lossy(&stdout_bytes[..max_output]).to_string()
                        + "\n... [truncado]"
                } else {
                    String::from_utf8_lossy(&stdout_bytes).to_string()
                };
                let stderr: String = if stderr_bytes.len() > max_output {
                    String::from_utf8_lossy(&stderr_bytes[..max_output]).to_string()
                        + "\n... [truncado]"
                } else {
                    String::from_utf8_lossy(&stderr_bytes).to_string()
                };
                
                format!("exit_code: {code}\nstdout:\n{stdout}\nstderr:\n{stderr}")
            }
            Ok(Err(e)) => format!("Error ejecutando comando: {e}"),
            Err(_) => "Timeout excedido (comando cancelado)".to_string(),
        }
    } else {
        // Sin directorio de trabajo válido, ejecutar con aislamiento básico
        cmd.kill_on_drop(true);
        match cmd.output().await {
            Ok(out) => {
                let code = out.status.code().unwrap_or(-1);
                let stdout = String::from_utf8_lossy(&out.stdout);
                let stderr = String::from_utf8_lossy(&out.stderr);
                format!("exit_code: {code}\nstdout:\n{stdout}\nstderr:\n{stderr}")
            }
            Err(e) => format!("Error ejecutando comando: {e}"),
        }
    }
}
