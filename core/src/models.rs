//! The models Heyra offers, with the same archives and checksums. `get` reuses a copy
//! Heyra already downloaded, or downloads, checks and unpacks one into models/.

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use serde::Deserialize;
use sha2::{Digest, Sha256};

#[derive(Deserialize)]
pub struct Model {
    pub id: String,
    pub name: String,
    pub note: String,
    pub credit: String,
    /// To download.
    pub mb: u32,
    /// The languages it's for.
    #[serde(default = "english")]
    pub languages: Vec<String>,
    dir: String,
    /// A file only the current archive has: a copy without it is an older one, and is replaced.
    #[serde(default)]
    has: Option<String>,
    sha256: String,
    sources: Vec<String>,
}

fn english() -> Vec<String> {
    vec!["en".into()]
}

pub fn list() -> Vec<Model> {
    serde_json::from_str(include_str!("models.json")).expect("models.json")
}

pub fn by_id(id: &str) -> Option<Model> {
    list().into_iter().find(|m| m.id == id)
}

fn complete(dir: &Path) -> bool {
    let names: Vec<String> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    ["encoder", "decoder", "joiner"].iter().all(|p| names.iter().any(|n| n.starts_with(p) && n.ends_with(".onnx")))
        && names.iter().any(|n| n == "tokens.txt")
}

impl Model {
    fn complete(&self, dir: &Path) -> bool {
        complete(dir) && self.has.as_ref().is_none_or(|f| dir.join(f).is_file())
    }

    /// Where it is: Heyra's own copy, or one this bench downloaded.
    pub fn find(&self, root: &Path) -> Option<PathBuf> {
        [heyra().map(|h| h.join("models")), Some(root.join("models"))]
            .into_iter()
            .flatten()
            .map(|d| d.join(&self.dir))
            .find(|d| self.complete(d))
    }

    /// Find it, or download, verify and unpack it into models/.
    pub fn get(&self, root: &Path) -> Result<PathBuf, String> {
        let mut said = false;
        let dir = self.get_with(root, &mut |done, total| {
            if let Some(total) = total {
                eprint!("\r  {} of {} MB   ", done / 1_000_000, total / 1_000_000);
                said = true;
            }
            true
        });
        if said {
            eprintln!();
        }
        dir
    }

    /// The same, telling `progress` the bytes so far and in all; it answers false to stop.
    pub fn get_with(&self, root: &Path, progress: &mut dyn FnMut(u64, Option<u64>) -> bool) -> Result<PathBuf, String> {
        if let Some(dir) = self.find(root) {
            return Ok(dir);
        }
        let models = root.join("models");
        fs::create_dir_all(&models).map_err(|e| e.to_string())?;
        let part = models.join(format!("{}.tar.bz2.part", self.dir));
        let mut last = String::new();
        for url in &self.sources {
            eprintln!("{}: downloading {url}", self.id);
            match fetch(url, &part, &self.sha256, progress) {
                Ok(()) => {
                    let file = fs::File::open(&part).map_err(|e| e.to_string())?;
                    let aside = models.join(format!(".unpacking-{}", self.dir));
                    let _ = fs::remove_dir_all(&aside);
                    let unpacked = tar::Archive::new(bzip2::read::BzDecoder::new(file)).unpack(&aside);
                    let _ = fs::remove_file(&part);
                    unpacked.map_err(|e| format!("couldn't unpack: {e}"))?;
                    let target = models.join(&self.dir);
                    let _ = fs::remove_dir_all(&target);
                    settle(&aside.join(&self.dir), &target).map_err(|e| e.to_string())?;
                    let _ = fs::remove_dir_all(&aside);
                    return if self.complete(&target) { Ok(target) } else { Err("the archive was missing files".into()) };
                }
                Err(e) if e == STOPPED => {
                    let _ = fs::remove_file(&part);
                    return Err(e);
                }
                Err(e) => {
                    eprintln!("  {e}");
                    last = e;
                }
            }
        }
        let _ = fs::remove_file(&part);
        Err(format!("couldn't download {} ({last})", self.id))
    }
}

/// The error when `progress` asked for a download to stop.
pub const STOPPED: &str = "Stopped.";

/// Move a finished folder into place, waiting for a virus scanner still reading it.
pub(crate) fn settle(from: &Path, to: &Path) -> std::io::Result<()> {
    for _ in 0..20 {
        if fs::rename(from, to).is_ok() {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    fs::rename(from, to)
}

/// Heyra's own folder on this computer, as its store.rs has it.
fn heyra() -> Option<PathBuf> {
    let env = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from);
    if cfg!(windows) {
        env("APPDATA").map(|d| d.join("Heyra"))
    } else if cfg!(target_os = "macos") {
        env("HOME").map(|d| d.join("Library/Application Support/Heyra"))
    } else {
        env("XDG_DATA_HOME").or_else(|| env("HOME").map(|h| h.join(".local/share"))).map(|d| d.join("heyra"))
    }
}

fn fetch(url: &str, to: &Path, sha256: &str, progress: &mut dyn FnMut(u64, Option<u64>) -> bool) -> Result<(), String> {
    let response = ureq::get(url).call().map_err(|e| e.to_string())?;
    let total = response.body().content_length();
    let mut reader = response.into_body().into_reader();
    let mut file = fs::File::create(to).map_err(|e| e.to_string())?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    let mut done = 0u64;
    loop {
        let n = reader.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        file.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        done += n as u64;
        if !progress(done, total) {
            return Err(STOPPED.into());
        }
    }
    let digest: String = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if digest != sha256 {
        return Err(format!("checksum mismatch ({digest})"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn an_older_copy_of_a_model_is_not_used() {
        let v3 = super::by_id("parakeet-v3-rebuilt").unwrap();
        let dir = std::env::temp_dir().join(format!("heyra-bench-old-model-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for f in ["encoder.int8.onnx", "decoder.int8.onnx", "joiner.int8.onnx", "tokens.txt"] {
            std::fs::write(dir.join(f), "").unwrap();
        }
        assert!(super::complete(&dir) && !v3.complete(&dir));
        std::fs::write(dir.join("encoder.int8.weights"), "").unwrap();
        assert!(v3.complete(&dir));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
