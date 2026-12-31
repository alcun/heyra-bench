//! Models the person brings: a folder here, or a link to one on Hugging Face. Kept in
//! models/custom.json. Only the files a model needs are taken, never scripts, and each
//! is checked against the size and SHA-256 the Hub gives for it.

use std::collections::HashSet;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::kind::{self, Kind};
use crate::{languages, models, store};

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Custom {
    /// Also its folder under results/.
    pub id: String,
    pub name: String,
    /// What kind of model, in words.
    pub kind: String,
    /// Under models/ if downloaded, or a full path to the person's own folder.
    dir: PathBuf,
    pub mb: f32,
    /// The page it came from, if downloaded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub licence: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub languages: Vec<String>,
}

impl Custom {
    pub fn dir(&self, root: &Path) -> PathBuf {
        root.join("models").join(&self.dir)
    }

    pub fn here(&self, root: &Path) -> bool {
        kind::inspect(&self.dir(root)).is_ok()
    }

    /// Where it is, downloaded again from the same commit if its files have gone.
    pub fn get_with(&self, root: &Path, progress: &mut dyn FnMut(u64, Option<u64>) -> bool) -> Result<PathBuf, String> {
        if self.here(root) {
            return Ok(self.dir(root));
        }
        let Some(link) = &self.link else {
            return Err(format!("Its files aren't in {} any more.", self.dir.display()));
        };
        match &look(link)?[..] {
            [plan] => Ok(download(root, plan, progress)?.dir(root)),
            _ => Err("What its link points to has changed. Add it again.".into()),
        }
    }
}

fn file(root: &Path) -> PathBuf {
    root.join("models/custom.json")
}

fn read(root: &Path) -> Result<Vec<Custom>, String> {
    match fs::read_to_string(file(root)) {
        Ok(text) => serde_json::from_str(&text).map_err(|e| format!("models/custom.json can't be read: {e}")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(format!("models/custom.json can't be read: {e}")),
    }
}

fn write(root: &Path, list: &[Custom]) -> Result<(), String> {
    let to = file(root);
    let part = to.with_extension("json.part");
    fs::create_dir_all(root.join("models"))
        .and_then(|_| fs::write(&part, serde_json::to_string_pretty(list).unwrap()))
        .and_then(|_| fs::rename(&part, &to))
        .map_err(|e| format!("couldn't save models/custom.json: {e}"))
}

pub fn list(root: &Path) -> Vec<Custom> {
    read(root).unwrap_or_default()
}

pub fn by_id(root: &Path, id: &str) -> Option<Custom> {
    list(root).into_iter().find(|c| c.id == id)
}

/// Take it off the list. Deletes its files only if the bench downloaded them; results stay.
pub fn remove(root: &Path, id: &str) -> Result<(), String> {
    let mut all = read(root)?;
    let Some(i) = all.iter().position(|c| c.id == id) else { return Ok(()) };
    let gone = all.remove(i);
    write(root, &all)?;
    let ours = gone.dir.to_str().is_some_and(safe_name);
    if gone.link.is_some() && ours && gone.dir(root).is_dir() {
        fs::remove_dir_all(gone.dir(root)).map_err(|e| format!("couldn't delete its files: {e}"))?;
    }
    Ok(())
}

/// A name made safe for a folder, and unlike any already used for something else.
fn new_id(root: &Path, name: &str, dir: &Path, listed: &[Custom]) -> String {
    let mut id = String::new();
    for c in name.to_lowercase().chars() {
        let c = if c.is_ascii_alphanumeric() || c == '.' { c } else { '-' };
        if !(c == '-' && id.ends_with('-')) && id.len() < 60 {
            id.push(c);
        }
    }
    let id = id.trim_matches(['-', '.']).trim_start_matches("sherpa-onnx-");
    let id = if id.is_empty() { "model" } else { id };
    // Results of another model by the same name must not be taken for this one's.
    let taken = |id: &str| {
        models::by_id(id).is_some()
            || listed.iter().any(|c| c.id == id)
            || fs::read_to_string(root.join("results").join(id).join("model.json"))
                .is_ok_and(|m| serde_json::from_str::<Value>(&m).is_ok_and(|m| m["dir"] != *dir.display().to_string()))
    };
    let mut names = std::iter::once(id.to_string()).chain((2..).map(|n| format!("{id}-{n}")));
    names.find(|n| !taken(n)).unwrap()
}

/// Add a folder on this computer, left where it is.
pub fn add_folder(root: &Path, dir: &Path) -> Result<Custom, String> {
    let dir = std::path::absolute(dir).map_err(|e| e.to_string())?;
    let mut all = read(root)?;
    if let Some(c) = all.iter().find(|c| c.dir == dir) {
        return Ok(c.clone());
    }
    let found = kind::inspect(&dir).map_err(cant)?;
    let bytes: u64 = found.files.iter().filter_map(|f| fs::metadata(dir.join(f)).ok()).map(|m| m.len()).sum();
    let name = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let id = new_id(root, &name, &dir, &all);
    let c = Custom {
        name: store::pretty(&id),
        id,
        kind: found.kind.name().into(),
        languages: languages::card(&dir).unwrap_or_default(),
        dir,
        mb: bytes as f32 / 1e6,
        link: None,
        licence: None,
    };
    all.push(c.clone());
    write(root, &all)?;
    Ok(c)
}

/// Note the languages a model is for, when nothing with it says.
pub fn speaks(root: &Path, id: &str, languages: &[String]) -> Result<(), String> {
    let mut all = read(root)?;
    let Some(c) = all.iter_mut().find(|c| c.id == id) else { return Err(format!("there's no model called {id}")) };
    c.languages = languages.to_vec();
    write(root, &all)
}

fn cant(why: String) -> String {
    format!("Can't run this yet: {why}.")
}

// ---- Hugging Face ----

#[derive(Clone, Debug)]
pub struct RemoteFile {
    /// Within the model's folder.
    pub name: String,
    pub size: u64,
    /// The Hub gives this for its large files; the small ones only have a size.
    pub sha256: Option<String>,
}

/// What a link would download.
#[derive(Clone, Debug)]
pub struct Plan {
    pub name: String,
    pub repo: String,
    /// The folder within the repository, empty for the whole of it.
    pub folder: String,
    /// The exact commit, so what's shown is what's downloaded.
    revision: String,
    pub kind: Kind,
    pub files: Vec<RemoteFile>,
    pub licence: Option<String>,
    pub languages: Vec<String>,
}

impl Plan {
    pub fn bytes(&self) -> u64 {
        self.files.iter().map(|f| f.size).sum()
    }

    /// The page on Hugging Face, at the commit downloaded.
    pub fn link(&self) -> String {
        format!("https://huggingface.co/{}/tree/{}/{}", self.repo, self.revision, encode(&self.folder)).trim_end_matches('/').into()
    }

    fn url(&self, name: &str) -> String {
        let path = if self.folder.is_empty() { name.to_string() } else { format!("{}/{name}", self.folder) };
        format!("https://huggingface.co/{}/resolve/{}/{}", self.repo, self.revision, encode(&path))
    }
}

/// One plain file or folder name: nothing that could climb out of where it's put.
fn safe_name(name: &str) -> bool {
    !name.is_empty()
        && !name.ends_with(['.', ' '])
        && !name.starts_with(' ')
        && !name.chars().any(|c| c.is_control() || r#"/\:*?"<>|"#.contains(c))
        && !["con", "prn", "aux", "nul"].contains(&name.split('.').next().unwrap_or("").to_lowercase().as_str())
}

fn safe_path(path: &str) -> bool {
    path.split('/').all(safe_name)
}

/// Data a model is made of; nothing that could run.
fn is_data(name: &str) -> bool {
    [".onnx", ".ort", ".data", "_data", ".weights", ".json", "tokens.txt", "merges.txt", ".vocab"].iter().any(|e| name.ends_with(e))
}

fn encode(path: &str) -> String {
    path.bytes()
        .map(|b| if b.is_ascii_alphanumeric() || b"/-._~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") })
        .collect()
}

fn decode(text: &str) -> Option<String> {
    let (b, mut out, mut i) = (text.as_bytes(), Vec::new(), 0);
    while i < b.len() {
        if b[i] == b'%' {
            out.push(u8::from_str_radix(text.get(i + 1..i + 3)?, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Whether this is the address of a model's page, and not just any text with a slash in it.
pub fn is_link(text: &str) -> bool {
    text.contains("://") && parse(text).is_ok()
}

/// A link's repository, branch and folder: a page address, or just owner/name/folder.
fn parse(link: &str) -> Result<(String, String, String), String> {
    let no = || "That isn't a link to a model on Hugging Face.".to_string();
    let link = link.trim().split(['?', '#']).next().unwrap_or_default().trim_end_matches('/');
    let rest = match link.split_once("://") {
        Some(("https", rest)) => Some(rest),
        Some(_) => return Err(no()),
        None => None,
    };
    let bare = rest.unwrap_or(link);
    let path = ["huggingface.co/", "www.huggingface.co/", "hf.co/"].iter().find_map(|h| bare.strip_prefix(h));
    let path = match path {
        Some(p) => p,
        None if rest.is_none() => bare,
        None => return Err(no()),
    };
    let parts: Vec<String> = path.split('/').map(decode).collect::<Option<_>>().ok_or_else(no)?;
    let plain = |s: &String| safe_name(s) && s.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c));
    if parts.len() < 2 || !plain(&parts[0]) || !plain(&parts[1]) || ["datasets", "spaces", "api"].contains(&parts[0].as_str()) {
        return Err(no());
    }
    let repo = format!("{}/{}", parts[0], parts[1]);
    let (branch, folder) = match parts.get(2).map(String::as_str) {
        Some("tree") => (parts.get(3), parts.get(4..).unwrap_or_default()),
        // A link to one file means the folder it's in.
        Some("blob" | "resolve") => (parts.get(3), parts.get(4..parts.len() - 1).unwrap_or_default()),
        _ => (None, &parts[2..]),
    };
    let folder = folder.join("/");
    if !folder.is_empty() && !safe_path(&folder) {
        return Err(no());
    }
    Ok((repo, branch.map_or("main", String::as_str).to_string(), folder))
}

fn from_hub(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else { return false };
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    // Its large files are served from hf.co.
    host == "huggingface.co" || host.ends_with(".huggingface.co") || host.ends_with(".hf.co")
}

/// GET from Hugging Face, following it only to its own servers.
fn open(url: &str, tail: Option<(u64, u64)>) -> Result<impl Read + use<>, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .https_only(true)
        .max_redirects(0)
        .timeout_connect(Some(Duration::from_secs(20)))
        .timeout_recv_response(Some(Duration::from_secs(60)))
        .build()
        .into();
    let mut url = url.to_string();
    for _ in 0..6 {
        if !from_hub(&url) {
            return Err("Hugging Face sent us to another site, so nothing was downloaded.".into());
        }
        let mut get = agent.get(&url);
        if let Some((from, to)) = tail {
            get = get.header("Range", format!("bytes={from}-{to}"));
        }
        let response = get.call().map_err(|e| match e {
            ureq::Error::StatusCode(401 | 403) => "Hugging Face says this one is private, needs an account or doesn't exist.".into(),
            ureq::Error::StatusCode(404) => "There's nothing at that link.".to_string(),
            ureq::Error::StatusCode(429) => "Hugging Face is asking us to slow down. Try again in a few minutes.".into(),
            ureq::Error::StatusCode(n) => format!("Hugging Face answered with an error ({n})."),
            e => format!("Couldn't reach Hugging Face: {e}."),
        })?;
        if response.status().is_redirection() {
            let to = response.headers().get("location").and_then(|l| l.to_str().ok()).unwrap_or_default();
            url = if to.starts_with('/') && !to.starts_with("//") {
                format!("https://{}{to}", url["https://".len()..].split('/').next().unwrap_or_default())
            } else {
                to.to_string()
            };
            continue;
        }
        return Ok(response.into_body().into_reader());
    }
    Err("Hugging Face sent us round in circles.".into())
}

fn json(url: &str) -> Result<Value, String> {
    let mut text = String::new();
    open(url, None)?.take(20 << 20).read_to_string(&mut text).map_err(|e| format!("Couldn't reach Hugging Face: {e}."))?;
    serde_json::from_str(&text).map_err(|_| "Hugging Face's answer didn't make sense.".into())
}

/// What's at a link: the one model there, or each to choose from if it holds several.
/// Reads the file list and the end of each model file, nothing more.
pub fn look(link: &str) -> Result<Vec<Plan>, String> {
    let (repo, branch, folder) = parse(link)?;
    let about = json(&format!("https://huggingface.co/api/models/{repo}/revision/{}", encode(&branch).replace('/', "%2F")))?;
    let revision = about["sha"].as_str().filter(|s| s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit()));
    let revision = revision.ok_or("Hugging Face's answer didn't make sense.")?.to_string();
    let card = &about["cardData"];
    let words = |v: &Value| -> Vec<String> {
        match v {
            Value::String(s) => vec![s.clone()],
            Value::Array(a) => a.iter().filter_map(|s| s.as_str().map(String::from)).collect(),
            _ => Vec::new(),
        }
    };
    let (languages, licence) = (words(&card["language"]), words(&card["license"]).first().map(|l| licence(l)));

    let tree = format!("https://huggingface.co/api/models/{repo}/tree/{revision}/{}?recursive=true", encode(&folder));
    let listed = json(&tree.replace("/?", "?"))?;
    let all: Vec<RemoteFile> = listed
        .as_array()
        .into_iter()
        .flatten()
        .filter(|f| f["type"] == "file")
        .filter_map(|f| {
            let size = f["size"].as_u64()?;
            let name = f["path"].as_str()?;
            let name = if folder.is_empty() { name } else { name.strip_prefix(&folder)?.strip_prefix('/')? };
            let sha256 = f["lfs"]["oid"].as_str().map(str::to_lowercase);
            safe_path(name).then(|| RemoteFile { name: name.into(), size, sha256 })
        })
        .collect();

    let plan = |inside: &str| -> Result<Plan, String> {
        let files: Vec<RemoteFile> = all
            .iter()
            .filter_map(|f| {
                let name = if inside.is_empty() { &f.name } else { f.name.strip_prefix(inside)?.strip_prefix('/')? };
                Some(RemoteFile { name: name.into(), ..f.clone() })
            })
            .collect();
        let folder = [folder.as_str(), inside].into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join("/");
        let title = repo.split('/').nth(1).unwrap_or_default();
        let mut plan = Plan {
            name: format!("{title} {}", folder.replace('/', " ")).trim().to_string(),
            repo: repo.clone(),
            folder,
            revision: revision.clone(),
            kind: Kind::Whisper,
            files: Vec::new(),
            licence: licence.clone(),
            languages: languages.clone(),
        };
        let names: Vec<String> = files.iter().map(|f| f.name.clone()).collect();
        let mut trouble = None;
        let found = kind::detect(&names, &plan.name, &mut |name| {
            let size = files.iter().find(|f| f.name == name).map_or(0, |f| f.size);
            let mut end = Vec::new();
            let read = open(&plan.url(name), Some((size.saturating_sub(kind::TAIL), size.saturating_sub(1))))
                .and_then(|r| r.take(kind::TAIL).read_to_end(&mut end).map_err(|e| format!("Couldn't reach Hugging Face: {e}.")));
            trouble = read.err().or(trouble.take());
            kind::metadata(&end)
        });
        if let Some(e) = trouble {
            return Err(e);
        }
        let found = found.map_err(cant)?;
        plan.kind = found.kind;
        plan.files = files.into_iter().filter(|f| found.files.contains(&f.name)).collect();
        match plan.files.iter().find(|f| !is_data(&f.name)) {
            Some(f) => Err(cant(format!("it needs {}, which isn't a model file", f.name))),
            None => Ok(plan),
        }
    };

    let whole = match plan("") {
        Ok(p) => return Ok(vec![p]),
        Err(e) => e,
    };
    // Several models can share a repository, each in its own folder.
    let mut seen = HashSet::new();
    let inside: Vec<&str> = all
        .iter()
        .filter(|f| f.name.ends_with(".onnx") || f.name.ends_with(".ort"))
        .filter_map(|f| f.name.rsplit_once('/').map(|(dir, _)| dir))
        .filter(|d| seen.insert(*d))
        .take(12)
        .collect();
    let tried: Vec<Result<Plan, String>> = inside.into_iter().map(plan).collect();
    let first = tried.iter().find_map(|t| t.as_ref().err().cloned());
    let good: Vec<Plan> = tried.into_iter().flatten().collect();
    if good.is_empty() { Err(first.unwrap_or(whole)) } else { Ok(good) }
}

fn licence(id: &str) -> String {
    match id {
        "mit" => "MIT".into(),
        "other" | "unknown" => "Its own licence".into(),
        l if l.starts_with("apache-") => l.replace("apache-", "Apache "),
        l if l.starts_with("cc-") || l.starts_with("cc0") => {
            let l = l.to_uppercase();
            match l.strip_prefix("CC-").and_then(|r| r.rsplit_once('-')) {
                Some((kind, version)) => format!("CC {kind} {version}"),
                None => l,
            }
        }
        l => l.to_string(),
    }
}

/// Download what `look` found and add it. `progress` hears the bytes so far and in all,
/// and stops the download by answering false.
pub fn download(root: &Path, plan: &Plan, progress: &mut dyn FnMut(u64, Option<u64>) -> bool) -> Result<Custom, String> {
    let link = plan.link();
    if let Some(c) = read(root)?.into_iter().find(|c| c.link.as_ref() == Some(&link) && c.here(root)) {
        return Ok(c);
    }
    let slug = new_id(root, &plan.name, Path::new(""), &[]);
    // The commit is in the folder's name, so a later version never passes for this one.
    let dir = format!("{slug}-{}", &plan.revision[..7]);
    let models = root.join("models");
    let (aside, target) = (models.join(format!(".adding-{dir}")), models.join(&dir));
    let disk = |e: std::io::Error| format!("Couldn't save it: {e}.");
    let _ = fs::remove_dir_all(&aside);
    fs::create_dir_all(&aside).map_err(disk)?;
    let result = (|| {
        let (total, mut done) = (plan.bytes(), 0u64);
        for f in &plan.files {
            // Checked when listed; checked again where it matters.
            if !safe_path(&f.name) || !is_data(&f.name) {
                return Err(format!("{} isn't a model file.", f.name));
            }
            let to = aside.join(&f.name);
            fs::create_dir_all(to.parent().unwrap()).map_err(disk)?;
            let mut out = fs::File::create(&to).map_err(disk)?;
            let mut from = open(&plan.url(&f.name), None)?.take(f.size + 1);
            let (mut hash, mut got, mut buf) = (Sha256::new(), 0u64, vec![0u8; 1 << 16]);
            loop {
                let n = from.read(&mut buf).map_err(|e| format!("The download broke off: {e}."))?;
                if n == 0 {
                    break;
                }
                hash.update(&buf[..n]);
                out.write_all(&buf[..n]).map_err(disk)?;
                got += n as u64;
                if !progress(done + got, Some(total)) {
                    return Err(models::STOPPED.into());
                }
            }
            let digest: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
            if got != f.size || f.sha256.as_ref().is_some_and(|s| *s != digest) {
                return Err(format!("{} didn't arrive as Hugging Face describes it, so it was thrown away.", f.name));
            }
            done += got;
        }
        kind::inspect(&aside).map_err(cant)?;
        let _ = fs::remove_dir_all(&target);
        models::settle(&aside, &target).map_err(disk)
    })();
    if let Err(e) = result {
        let _ = fs::remove_dir_all(&aside);
        return Err(e);
    }
    // Read again: another may have been added meanwhile. One whose files had gone gives way.
    let mut all = read(root)?;
    let old = all.iter().position(|c| c.link.as_ref() == Some(&link)).map(|i| all.remove(i));
    let id = old.map_or_else(|| new_id(root, &plan.name, &target, &all), |c| c.id);
    let c = Custom {
        name: store::pretty(&id),
        id,
        kind: plan.kind.name().into(),
        dir: dir.into(),
        mb: plan.bytes() as f32 / 1e6,
        link: Some(link),
        licence: plan.licence.clone(),
        languages: plan.languages.clone(),
    };
    all.push(c.clone());
    write(root, &all)?;
    Ok(c)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links() {
        let ok = |l: &str, r: &str, b: &str, f: &str| assert_eq!(parse(l).unwrap(), (r.into(), b.into(), f.into()), "{l}");
        ok("https://huggingface.co/a/b", "a/b", "main", "");
        ok(" https://huggingface.co/a/b/tree/main/71mb/?x=1\n", "a/b", "main", "71mb");
        ok("https://huggingface.co/a/b/blob/v1/x/encoder.onnx", "a/b", "v1", "x");
        ok("https://huggingface.co/a/b/blob/main/encoder.onnx", "a/b", "main", "");
        ok("a/b/71mb", "a/b", "main", "71mb");
        for bad in [
            "http://huggingface.co/a/b", "https://evil.com/a/b", "https://huggingface.co.evil.com/a/b", "hello",
            "https://huggingface.co/a/b/tree/main/../x", "https://huggingface.co/a/b/tree/main/%2e%2e/x",
            "https://huggingface.co/a/b/tree/main/x%5C..%5Cy", "https://huggingface.co/datasets/a/b", "file:///c/x", "a/..", "",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
        assert!(is_link("https://hf.co/a/b") && !is_link("src/main.rs"));
    }

    #[test]
    fn names_and_hosts() {
        assert!(safe_path("tokenizer/vocab.json"));
        for bad in ["../x", "/x", "a//b", "a\\b", "c:x", "nul.onnx", "x.", ""] {
            assert!(!safe_path(bad), "{bad}");
        }
        assert!(!is_data("run.py") && !is_data("x.sh") && is_data("tiny.en-tokens.txt"));
        assert!(from_hub("https://us.aws.cdn.hf.co/x?y") && from_hub("https://huggingface.co/x"));
        for bad in ["http://huggingface.co/x", "https://evilhf.co/", "https://huggingface.co@evil.com/", "https://evil.com/.hf.co"] {
            assert!(!from_hub(bad), "{bad}");
        }
        assert_eq!(licence("cc-by-nc-4.0"), "CC BY-NC 4.0");
        assert_eq!(licence("apache-2.0"), "Apache 2.0");
    }
}
