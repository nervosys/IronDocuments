// SPDX-License-Identifier: AGPL-3.0-or-later
//! Compile a snapshot of the source without writing into its project directory.
use crate::session::Session;
use irondocuments::detect::Format;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const PREVIEW_LIMIT: u64 = 64 * 1024 * 1024;
const COMPILE_TIMEOUT: Duration = Duration::from_secs(30);

pub fn compile(source: &str, format: Format) -> Result<Session, String> {
    let scratch = tempfile::Builder::new()
        .prefix("irondoc-preview-")
        .tempdir()
        .map_err(|error| format!("Could not create preview directory: {error}"))?;
    let root = scratch.path();

    match format {
        Format::Typst => write_input(root, "source.typ", source)?,
        Format::Latex => {
            write_input(root, "source.tex", source)?;
            run(
                root,
                "pandoc",
                &[
                    "--sandbox",
                    "--from=latex",
                    "--to=typst",
                    "--output=source.typ",
                    "source.tex",
                ],
            )?;
        }
        _ => return Err("Preview requires Typst or LaTeX source.".into()),
    }

    run(
        root,
        "typst",
        &[
            "compile",
            "--root",
            ".",
            "--jobs",
            "1",
            "--diagnostic-format",
            "short",
            "source.typ",
            "preview.pdf",
        ],
    )?;
    let file = File::open(root.join("preview.pdf"))
        .map_err(|error| format!("Could not read the compiled PDF: {error}"))?;
    let mut bytes = Vec::new();
    file.take(PREVIEW_LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("Could not read the compiled PDF: {error}"))?;
    if bytes.len() as u64 > PREVIEW_LIMIT {
        return Err("The compiled preview exceeds 64 MiB.".into());
    }
    Session::open(bytes).map_err(|error| format!("Could not open the compiled PDF: {error}"))
}

fn write_input(root: &Path, name: &str, source: &str) -> Result<(), String> {
    fs::write(root.join(name), source).map_err(|error| format!("Could not stage source: {error}"))
}

fn run(root: &Path, tool: &str, arguments: &[&str]) -> Result<(), String> {
    let log = root.join("diagnostics.txt");
    let stderr = File::create(&log)
        .map_err(|error| format!("Could not record preview diagnostics: {error}"))?;
    let mut command = Command::new(tool);
    command
        .args(arguments)
        .current_dir(root)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(stderr);
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = command.spawn().map_err(|error| {
        if error.kind() == io::ErrorKind::NotFound {
            format!("Preview requires {tool} on PATH.")
        } else {
            format!("Could not start {tool}: {error}")
        }
    })?;
    let deadline = Instant::now() + COMPILE_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(status)) => {
                return Err(format!("{tool} failed ({status}){}", diagnostic(&log)));
            }
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(30)),
            outcome => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(match outcome {
                    Err(error) => format!("Could not check {tool}: {error}"),
                    _ => format!(
                        "{tool} preview exceeded {} seconds.",
                        COMPILE_TIMEOUT.as_secs()
                    ),
                });
            }
        }
    }
}

fn diagnostic(path: &Path) -> String {
    let mut bytes = Vec::new();
    if File::open(path)
        .and_then(|file| file.take(8192).read_to_end(&mut bytes))
        .is_err()
    {
        return String::new();
    }
    String::from_utf8_lossy(&bytes)
        .lines()
        .find(|line| !line.trim().is_empty())
        .map_or_else(String::new, |line| format!(" — {}", line.trim()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires typst on PATH"]
    fn typst_preview_opens_as_a_pdf_with_visible_content() {
        let pdf = compile(
            "= Native Typst\nThe equation is $x^2 + y^2$.",
            Format::Typst,
        )
        .unwrap();
        assert_eq!(pdf.format(), Format::Pdf);
        assert_eq!(pdf.page_count(), 1);
        assert!(!pdf.display_list().unwrap().ops.is_empty());
        assert!(!pdf.search("Native Typst").is_empty());
    }

    #[test]
    #[ignore = "requires pandoc and typst on PATH"]
    fn latex_translation_preserves_a_visible_heading_and_equation() {
        let source = r"\documentclass{article}
\begin{document}
\section{Preview from LaTeX}
The equation is $x^2 + y^2 = 25$.
\end{document}
";
        let pdf = compile(source, Format::Latex).unwrap();
        assert_eq!(pdf.format(), Format::Pdf);
        assert_eq!(pdf.page_count(), 1);
        assert!(!pdf.display_list().unwrap().ops.is_empty());
        assert!(!pdf.search("Preview from LaTeX").is_empty());
    }
}
