//! Looks inside binary files: format, sections, strings.

use super::commands;
use super::execution::typed_read;
use super::status::{resolve_safe_path, ToolResult};
use std::fs;
use std::path::{Path, PathBuf};
use tokio::process::Command;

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

fn extract_printable_strings(
    bytes: &[u8],
    min_len: usize,
    filter: Option<&str>,
    max_items: usize,
) -> Vec<String> {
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
        "Size: {} bytes ({:.2} KB) | Overall entropy: {:.2}/8.00{}\n",
        size,
        size as f64 / 1024.0,
        overall_ent,
        if overall_ent > 7.2 {
            " [HIGH ENTROPY: possible UPX packing/encryption or compressed sections]"
        } else {
            ""
        }
    );

    if bytes.starts_with(b"MZ") && bytes.len() >= 0x40 {
        append_pe_summary(bytes, &mut report);
    } else if bytes.starts_with(b"\x7FELF") && bytes.len() >= 64 {
        append_elf_summary(bytes, &mut report);
    } else if bytes.len() >= 4
        && matches!(
            u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
            0xFEEDFACE | 0xFEEDFACF | 0xCAFEBABE | 0xCEFAEDFE | 0xCFFAEDFE
        )
    {
        report.push_str("Format: Apple Mach-O / Universal Binary\n");
    } else {
        report.push_str("Format: raw / unknown binary\n");
    }

    append_interesting_strings(bytes, &mut report);
    report
}

/// PE headers and section table.
fn append_pe_summary(bytes: &[u8], report: &mut String) {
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
            _ => "unknown PE",
        };
        let is_dll = (characteristics & 0x2000) != 0;
        report.push_str(&format!(
            "Format: Windows PE ({}) | Architecture: {} | Sections: {}\n",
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
        report.push_str("\nPE SECTIONS:\n");
        for i in 0..num_sections.min(32) {
            let off = sec_table + i * 40;
            if off + 40 > bytes.len() {
                break;
            }
            let name_raw = &bytes[off..off + 8];
            let name = String::from_utf8_lossy(name_raw)
                .trim_end_matches('\0')
                .to_string();
            let vsize = u32::from_le_bytes([
                bytes[off + 8],
                bytes[off + 9],
                bytes[off + 10],
                bytes[off + 11],
            ]);
            let vrva = u32::from_le_bytes([
                bytes[off + 12],
                bytes[off + 13],
                bytes[off + 14],
                bytes[off + 15],
            ]);
            let raw_size = u32::from_le_bytes([
                bytes[off + 16],
                bytes[off + 17],
                bytes[off + 18],
                bytes[off + 19],
            ]) as usize;
            let raw_ptr = u32::from_le_bytes([
                bytes[off + 20],
                bytes[off + 21],
                bytes[off + 22],
                bytes[off + 23],
            ]) as usize;
            let flags = u32::from_le_bytes([
                bytes[off + 36],
                bytes[off + 37],
                bytes[off + 38],
                bytes[off + 39],
            ]);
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
                "  {:<8} | RVA 0x{:08X} | VSize 0x{:06X} | Raw 0x{:06X} | {}{}{} | Entropy {:.2}{}\n",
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
}

/// ELF class, endianness, architecture and entry point.
fn append_elf_summary(bytes: &[u8], report: &mut String) {
    let class = match bytes[4] {
        1 => "ELF32",
        2 => "ELF64",
        _ => "ELF",
    };
    let endian = if bytes[5] == 1 {
        "Little-Endian"
    } else {
        "Big-Endian"
    };
    let machine = u16::from_le_bytes([bytes[18], bytes[19]]);
    let arch = match machine {
        0x3E => "x86_64",
        0x03 => "x86",
        0xB7 => "AArch64",
        0x28 => "ARM",
        0xF3 => "RISC-V",
        _ => "other",
    };
    let entry = if bytes[4] == 2 {
        u64::from_le_bytes([
            bytes[24], bytes[25], bytes[26], bytes[27], bytes[28], bytes[29], bytes[30], bytes[31],
        ])
    } else {
        u32::from_le_bytes([bytes[24], bytes[25], bytes[26], bytes[27]]) as u64
    };
    report.push_str(&format!(
        "Format: {} ({}) | Architecture: {} | EntryPoint: 0x{:X}\n",
        class, endian, arch, entry
    ));
}

/// Libraries and sensitive API names or URLs found among the printable strings.
fn append_interesting_strings(bytes: &[u8], report: &mut String) {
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
            && apis_or_urls.len() < 40
            && !apis_or_urls.contains(&val.to_string())
        {
            apis_or_urls.push(val.to_string());
        }
    }

    if !dlls_or_libs.is_empty() {
        report.push_str(&format!(
            "\nLIBRARIES / DLLS DETECTED ({}):\n  {}\n",
            dlls_or_libs.len(),
            dlls_or_libs.join(", ")
        ));
    }
    if !apis_or_urls.is_empty() {
        report.push_str(&format!(
            "\nSYMBOLS / SENSITIVE APIS / URLS ({}):\n  {}\n",
            apis_or_urls.len(),
            apis_or_urls.join("\n  ")
        ));
    }
}

pub(super) async fn run_binary_inspect(
    workspace: &str,
    path_str: &str,
    mode: &str,
    filter: Option<&str>,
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
        return ToolResult::failed(format!("Binary file not found: '{}'", target.display()));
    }

    let bytes = match (|| -> std::io::Result<Vec<u8>> {
        use std::io::Read;
        let file = fs::File::open(&target)?;
        if !file.metadata()?.is_file() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "Not a regular file",
            ));
        }
        let mut bytes = Vec::new();
        file.take(32 * 1024 * 1024 + 1).read_to_end(&mut bytes)?;
        if bytes.len() > 32 * 1024 * 1024 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "Binary exceeds 32 MiB limit",
            ));
        }
        Ok(bytes)
    })() {
        Ok(b) => b,
        Err(e) => {
            return ToolResult::failed(format!(
                "Could not read the binary '{}': {e}",
                target.display()
            ))
        }
    };

    let target_str = target.to_string_lossy().to_string();

    match mode {
        "strings" => {
            let list = extract_printable_strings(&bytes, 4, filter, 150);
            if list.is_empty() {
                ToolResult::success("No strings found with that criterion.")
            } else {
                ToolResult::success(format!(
                    "EXTRACTED STRINGS ({} shown):\n{}",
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
                let mut cmd = crate::host_env::host(Command::new(bin));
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
                                    "DISASSEMBLY ({bin}, filter '{sym}'):\n{}",
                                    filtered.join("\n")
                                ));
                            }
                        }
                        let snippet: String = text.lines().take(220).collect::<Vec<_>>().join("\n");
                        return ToolResult::success(format!(
                            "DISASSEMBLY ({bin}, first 220 lines):\n{snippet}"
                        ));
                    }
                }
            }
            ToolResult::failed(format!(
                "Neither llvm-objdump, objdump nor dumpbin was found in PATH for disassembly.\n\n{}",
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

            // One of its own: Ghidra locks a project while it works on it.
            let project = match tempfile::tempdir() {
                Ok(dir) => dir,
                Err(e) => return ToolResult::failed(format!("Could not create the project: {e}")),
            };
            let mut cmd = crate::host_env::host(Command::new(&ghidra_headless));
            cmd.arg(project.path())
                .arg("LoorsProject")
                .arg("-import")
                .arg(&target_str)
                .arg("-overwrite");
            cmd.kill_on_drop(true);
            match tokio::time::timeout(std::time::Duration::from_secs(180), cmd.output()).await {
                Ok(Ok(out)) => {
                    let stdout = String::from_utf8_lossy(&out.stdout);
                    let stderr = String::from_utf8_lossy(&out.stderr);
                    ToolResult::command(out.status.code(), format!(
                        "Ghidra Headless finished (exit_code={:?}):\n{}\n{}",
                        out.status.code(),
                        stdout.chars().take(8000).collect::<String>(),
                        stderr.chars().take(4000).collect::<String>()
                    ))
                }
                Ok(Err(e)) => ToolResult::failed(format!(
                    "Could not launch Ghidra analyzeHeadless ({}): {e}. Set GHIDRA_INSTALL_DIR or connect an MCP Server node with the 'Ghidra (GhidraMCP)' preset.\n\nNative static summary:\n{}",
                    ghidra_headless.display(),
                    parse_binary_header_summary(&bytes)
                )),
                Err(_) => ToolResult::timeout("Ghidra analyzeHeadless ran longer than 180 s and was stopped."),
            }
        }
        _ => ToolResult::success(parse_binary_header_summary(&bytes)),
    }
}
