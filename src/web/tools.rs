//! Runs objdump, nm and c++filt from a GCC toolchain.

use crate::{err, Error, Result};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(Debug, Clone)]
pub struct GccTools {
    prefix: String,
}

impl GccTools {
    /// `prefix` is everything before the tool name, or the folder of tools.
    pub fn new(prefix: &str) -> Self {
        let folder = Path::new(prefix).is_dir() && !prefix.ends_with(['/', '\\']);
        Self {
            prefix: format!("{prefix}{}", if folder { "/" } else { "" }),
        }
    }

    /// Looks for `arm-none-eabi-objdump` on PATH.
    pub fn find() -> Option<Self> {
        let name = format!("arm-none-eabi-objdump{}", std::env::consts::EXE_SUFFIX);
        let path = std::env::var_os("PATH")?;
        let folder = std::env::split_paths(&path).find(|dir| dir.join(&name).is_file())?;
        Some(Self {
            prefix: folder.join("arm-none-eabi-").to_str()?.to_owned(),
        })
    }

    pub fn is_riscv(&self) -> bool {
        self.prefix.contains("riscv")
    }

    fn tool(&self, name: &str) -> Result<PathBuf> {
        let path = PathBuf::from(format!(
            "{}{name}{}",
            self.prefix,
            std::env::consts::EXE_SUFFIX
        ));
        if path.is_file() {
            // Absolute, because the tools run in another folder.
            std::path::absolute(&path)
                .map_err(|e| Error(format!("cannot resolve {}: {e}", path.display())))
        } else {
            err(format!("could not find {}", path.display()))
        }
    }

    fn output(&self, name: &str, flags: &str, elf: &Path) -> Result<String> {
        let tool = self.tool(name)?;
        let elf = std::path::absolute(elf)
            .map_err(|e| Error(format!("cannot resolve {}: {e}", elf.display())))?;
        let output = Command::new(&tool)
            .arg(flags)
            .arg(&elf)
            .stderr(Stdio::inherit())
            .output()
            .map_err(|e| Error(format!("cannot run {}: {e}", tool.display())))?;
        if !output.status.success() {
            return err(format!("{name} failed on {}", elf.display()));
        }
        Ok(text(&output.stdout))
    }

    pub fn assembly(&self, elf: &Path) -> Result<String> {
        self.output("objdump", "-dslw", elf)
    }

    pub fn sizes(&self, elf: &Path) -> Result<String> {
        self.output("nm", "-Sl", elf)
    }

    /// Readable names, in the same order. Uses standard input, so there is no
    /// command-line length limit to work around.
    pub fn demangle(&self, names: &[String]) -> Result<Vec<String>> {
        let tool = self.tool("c++filt")?;
        let failed = |e: std::io::Error| Error(format!("cannot run {}: {e}", tool.display()));
        let mut child = Command::new(&tool)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .map_err(failed)?;
        let Some(mut input) = child.stdin.take() else {
            return err("c++filt has no standard input");
        };
        let mut request = names.join("\n");
        request.push('\n');
        // Written from another thread: both pipes can fill up.
        let writer = std::thread::spawn(move || input.write_all(request.as_bytes()));
        let output = child.wait_with_output().map_err(failed)?;
        let wrote = writer.join().is_ok_and(|r| r.is_ok());
        let result: Vec<String> = text(&output.stdout)
            .lines()
            .map(|l| l.trim_end().to_owned())
            .collect();
        if !wrote || result.len() != names.len() {
            return err("c++filt did not return one name per symbol");
        }
        Ok(result)
    }
}

/// Windows tools end lines with CR LF.
fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).replace("\r\n", "\n")
}
