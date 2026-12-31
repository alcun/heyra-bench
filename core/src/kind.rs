//! What kind of speech model a set of files is, and which of them it needs: from the
//! model's own metadata first, then file names, and the folder's name last. Works the
//! same on a folder here and on a list of files not downloaded yet.

use std::collections::HashMap;
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    NemoTransducer,
    /// Icefall's: Zipformer and the ones before it.
    Zipformer,
    NemoCtc,
    ZipformerCtc,
    Whisper,
    Moonshine,
    Canary,
    Qwen3,
    Cohere,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::NemoTransducer => "NeMo transducer",
            Kind::Zipformer => "Zipformer transducer",
            Kind::NemoCtc => "NeMo CTC",
            Kind::ZipformerCtc => "Zipformer CTC",
            Kind::Whisper => "Whisper",
            Kind::Moonshine => "Moonshine",
            Kind::Canary => "Canary",
            Kind::Qwen3 => "Qwen3",
            Kind::Cohere => "Cohere",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Found {
    pub kind: Kind,
    /// Hears the audio as it comes, rather than a whole piece at once.
    pub streaming: bool,
    /// Every file it needs, by name within the folder.
    pub files: Vec<String>,
}

pub type Meta = HashMap<String, String>;

/// The model file for one part, such as "encoder"; the int8 one where there's a choice.
pub fn pick<'a>(names: &'a [String], part: &str) -> Option<&'a String> {
    names
        .iter()
        .filter(|n| is_model(n) && n.contains(part))
        .min_by_key(|n| (!n.contains("int8") && !n.contains("quant"), n.len(), n.as_str()))
}

fn is_model(name: &str) -> bool {
    (name.ends_with(".onnx") || name.ends_with(".ort")) && !name.contains('/') && !name.contains("silero") && !name.starts_with("vad")
}

/// Weights kept beside the graph: name.onnx.data, name.onnx_data, or name.weights.
fn beside<'a>(names: &'a [String], model: &str) -> Vec<&'a String> {
    let stem = |n: &str| n.trim_end_matches(".onnx").trim_end_matches(".ort").to_string();
    let mine = stem(model);
    names
        .iter()
        .filter(|n| {
            let Some(base) = [".data", "_data", ".weights"].iter().find_map(|e| n.strip_suffix(e)) else { return false };
            let base = stem(base);
            // encoder.weights belongs to encoder.int8.onnx, unless there's an encoder.onnx for it.
            base == mine || (mine.starts_with(&format!("{base}.")) && !names.iter().any(|o| is_model(o) && stem(o) == base))
        })
        .collect()
}

/// `names` are paths within the folder; `folder` is its name; `meta` reads one model file's metadata.
pub fn detect(names: &[String], folder: &str, meta: &mut dyn FnMut(&str) -> Meta) -> Result<Found, String> {
    // macOS leaves ._ files beside the real ones in some archives.
    let names: Vec<String> = names.iter().filter(|n| !n.split('/').any(|p| p.starts_with('.'))).cloned().collect();
    let has = |n: &str| names.iter().any(|f| f == n);
    let ends = |e: &str| names.iter().any(|f| f.ends_with(e));
    if !names.iter().any(|n| is_model(n)) {
        return Err(if ends(".nemo") {
            "it's a NeMo training file (.nemo), which has to be converted to ONNX first".into()
        } else if ends(".gguf") || names.iter().any(|n| n.contains("ggml")) {
            "it's in whisper.cpp's format, and the bench needs ONNX".into()
        } else if ends(".safetensors") || ends(".bin") || ends(".pt") || ends(".pth") {
            "it's a PyTorch model, which has to be converted to ONNX first".into()
        } else {
            "there's no speech model (.onnx) in this folder".into()
        });
    }
    let pick = |part: &str| pick(&names, part).cloned();
    let folder = folder.to_lowercase();
    let found = |kind, streaming, models: Vec<String>, more: Vec<String>| {
        let mut files = models.clone();
        files.extend(models.iter().flat_map(|m| beside(&names, m)).cloned());
        files.extend(more);
        Ok(Found { kind, streaming, files })
    };

    if let (Some(front), Some(e), Some(d)) = (pick("conv_frontend"), pick("encoder"), pick("decoder")) {
        let words: Vec<String> = ["vocab.json", "merges.txt", "tokenizer_config.json"].map(|n| format!("tokenizer/{n}")).to_vec();
        if let Some(gone) = words.iter().find(|w| !has(w)) {
            return Err(format!("it's missing {gone}"));
        }
        return found(Kind::Qwen3, false, vec![front, e, d], words);
    }
    let Some(tokens) = names.iter().filter(|n| n.ends_with("tokens.txt") && !n.contains('/')).min_by_key(|n| n.len()).cloned() else {
        return Err("it has no tokens.txt, the word pieces sherpa-onnx needs beside the model".into());
    };
    let tokens = vec![tokens];
    if let (Some(p), Some(e), Some(u), Some(c)) = (pick("preprocess"), pick("encode"), pick("uncached"), pick("cached_decode")) {
        return found(Kind::Moonshine, false, vec![p, e, u, c], tokens);
    }

    if let (Some(e), Some(d)) = (pick("encoder"), pick("decoder")) {
        let m = meta(&e);
        let kind = m.get("model_type").cloned().unwrap_or_default();
        let named = folder.contains("streaming") && !folder.contains("non-streaming");
        let streaming = named || m.contains_key("decode_chunk_len") || m.contains_key("cache_last_channel_dim1");
        if let Some(j) = pick("joiner") {
            // NeMo's decoder is an LSTM; icefall's looks back a set number of tokens, and says so.
            let plain = ["zipformer", "conformer", "lstm"].iter().any(|k| kind.starts_with(k))
                || (kind.is_empty() && meta(&d).contains_key("context_size"));
            let kind = if plain { Kind::Zipformer } else { Kind::NemoTransducer };
            return found(kind, streaming, vec![e, d, j], tokens);
        }
        let is = |k: &str| kind.starts_with(k) || (kind.is_empty() && (folder.contains(k) || e.contains(k)));
        if kind == "EncDecMultiTaskModel" || is("canary") {
            return found(Kind::Canary, false, vec![e, d], tokens);
        } else if is("whisper") {
            return found(Kind::Whisper, false, vec![e, d], tokens);
        } else if is("cohere") {
            return found(Kind::Cohere, false, vec![e, d], tokens);
        } else if let Some(d) = pick("merged").filter(|d| is("moonshine") || (kind.is_empty() && d.ends_with(".ort"))) {
            return found(Kind::Moonshine, false, vec![e, d], tokens);
        }
        return Err(if kind.is_empty() {
            "it has an encoder and a decoder but doesn't say what kind of model it is".into()
        } else {
            format!("it's a {kind} model")
        });
    }

    let only: Vec<&String> = names.iter().filter(|n| is_model(n)).collect();
    let Some(model) = pick("model").or_else(|| (only.len() == 1).then(|| only[0].clone())) else {
        return Err("it's missing some of its parts".into());
    };
    let m = meta(&model);
    let kind = m.get("model_type").map(String::as_str).unwrap_or_default();
    match kind {
        "EncDecCTCModelBPE" | "EncDecCTCModel" | "EncDecHybridRNNTCTCBPEModel" => {
            found(Kind::NemoCtc, m.contains_key("cache_last_channel_dim1"), vec![model], tokens)
        }
        k if k.starts_with("zipformer2") => found(Kind::ZipformerCtc, m.contains_key("decode_chunk_len"), vec![model], tokens),
        "" => Err("the model file doesn't say what kind of model it is".into()),
        k => Err(format!("it's a {k} model")),
    }
}

/// A folder here.
pub fn inspect(dir: &Path) -> Result<Found, String> {
    let mut names = Vec::new();
    for (inside, at) in [("", dir.to_path_buf()), ("tokenizer/", dir.join("tokenizer"))] {
        match fs::read_dir(&at) {
            Ok(list) => names.extend(list.flatten().filter_map(|e| Some(format!("{inside}{}", e.file_name().to_str()?)))),
            Err(e) if inside.is_empty() => return Err(format!("the folder can't be read ({e})")),
            Err(_) => {}
        }
    }
    let folder = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    detect(&names, &folder, &mut |name| {
        let mut tail = Vec::new();
        if let Ok(mut f) = fs::File::open(dir.join(name)) {
            let len = f.metadata().map(|m| m.len()).unwrap_or(0);
            let _ = f.seek(SeekFrom::Start(len.saturating_sub(TAIL)));
            let _ = f.take(TAIL).read_to_end(&mut tail);
        }
        metadata(&tail)
    })
}

/// How much of a model's end to read: its metadata is the last thing written.
pub const TAIL: u64 = 1 << 16;

/// The metadata in the end of an ONNX file: ModelProto's field 14, pairs of strings.
/// Reading only the end avoids the weights, and works over the network.
pub fn metadata(tail: &[u8]) -> Meta {
    fn text<'a>(b: &'a [u8], at: &mut usize, tag: u8) -> Option<&'a str> {
        if *b.get(*at)? != tag {
            return None;
        }
        *at += 1;
        let len = varint(b, at)?;
        let s = std::str::from_utf8(b.get(*at..at.checked_add(len)?)?).ok()?;
        *at += len;
        Some(s)
    }
    let pair = |mut at: usize| {
        at += 1;
        let len = varint(tail, &mut at)?;
        let end = at.checked_add(len).filter(|e| *e <= tail.len())?;
        let key = text(tail, &mut at, 0x0a)?;
        // An empty value may be left out.
        let value = if at == end { "" } else { text(tail, &mut at, 0x12)? };
        (at == end && !key.is_empty()).then(|| (key.to_string(), value.to_string(), end))
    };
    let (mut found, mut at) = (Meta::new(), 0);
    while at < tail.len() {
        match (tail[at] == 0x72).then(|| pair(at)).flatten() {
            Some((k, v, end)) => {
                found.insert(k, v);
                at = end;
            }
            None => at += 1,
        }
    }
    found
}

fn varint(b: &[u8], at: &mut usize) -> Option<usize> {
    let mut n = 0usize;
    for shift in (0..35).step_by(7) {
        let byte = *b.get(*at)?;
        *at += 1;
        n |= ((byte & 0x7f) as usize) << shift;
        if byte < 0x80 {
            return Some(n);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn look(names: &[&str], folder: &str, meta: &[(&str, &str)]) -> Result<Found, String> {
        let names: Vec<String> = names.iter().map(|n| n.to_string()).collect();
        detect(&names, folder, &mut |_| meta.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect())
    }

    #[test]
    fn metadata_from_the_tail() {
        let mut b = vec![0x72, 0x03, 9, 9, 9, 0x72];
        for (k, v) in [("model_type", "zipformer2"), ("comment", "x".repeat(300).as_str()), ("empty", "")] {
            let mut inner = vec![0x0a, k.len() as u8];
            inner.extend(k.bytes());
            inner.push(0x12);
            if v.len() > 127 { inner.extend([(v.len() & 127) as u8 | 128, (v.len() >> 7) as u8]) } else { inner.push(v.len() as u8) }
            inner.extend(v.bytes());
            b.push(0x72);
            if inner.len() > 127 { b.extend([(inner.len() & 127) as u8 | 128, (inner.len() >> 7) as u8]) } else { b.push(inner.len() as u8) }
            b.extend(inner);
        }
        let m = metadata(&b);
        assert_eq!(m["model_type"], "zipformer2");
        assert_eq!(m["comment"].len(), 300);
        assert_eq!(m["empty"], "");
        assert_eq!(m.len(), 3);
    }

    #[test]
    fn kinds() {
        let t = ["encoder.int8.onnx", "encoder.onnx", "decoder.int8.onnx", "joiner.int8.onnx", "tokens.txt"];
        let f = look(&t, "whisper-like-name", &[("model_type", "zipformer2")]).unwrap();
        assert_eq!((f.kind, f.streaming), (Kind::Zipformer, false));
        assert_eq!(f.files, ["encoder.int8.onnx", "decoder.int8.onnx", "joiner.int8.onnx", "tokens.txt"]);
        assert_eq!(look(&t, "x", &[]).unwrap().kind, Kind::NemoTransducer);
        assert_eq!(look(&t, "x", &[("context_size", "2")]).unwrap().kind, Kind::Zipformer);
        assert!(look(&t, "x", &[("model_type", "zipformer"), ("decode_chunk_len", "32")]).unwrap().streaming);
        let w = ["tiny.en-encoder.onnx", "tiny.en-decoder.onnx", "tiny.en-tokens.txt"];
        assert_eq!(look(&w, "x", &[("model_type", "whisper-tiny.en")]).unwrap().kind, Kind::Whisper);
        assert_eq!(look(&w, "x", &[("model_type", "EncDecMultiTaskModel")]).unwrap().kind, Kind::Canary);
        assert!(look(&w, "x", &[]).is_err());
        let m = ["encoder_model.ort", "decoder_model_merged.ort", "tokens.txt"];
        assert_eq!(look(&m, "x", &[]).unwrap().kind, Kind::Moonshine);
        // Transformers.js Whisper: right shape, wrong layout.
        assert!(look(&["encoder_model.onnx", "decoder_model_merged.onnx", "tokenizer.json"], "whisper", &[]).is_err());
        assert_eq!(look(&["model.onnx", "tokens.txt"], "x", &[("model_type", "EncDecCTCModelBPE")]).unwrap().kind, Kind::NemoCtc);
        assert!(look(&["model.onnx", "tokens.txt"], "x", &[("model_type", "sense_voice_ctc")]).is_err());
        assert!(look(&["silero_vad.onnx", "bpe.vocab"], "x", &[]).is_err());
        assert!(look(&["parakeet.nemo"], "x", &[]).unwrap_err().contains(".nemo"));
    }

    #[test]
    fn weights_beside() {
        let n = ["encoder.int8.onnx", "encoder.weights", "encoder.onnx.data"].map(String::from);
        assert_eq!(beside(&n, "encoder.int8.onnx").len(), 2);
        let n = ["encoder.int8.onnx", "encoder.onnx", "encoder.onnx.data", "encoder.int8.onnx.data"].map(String::from);
        assert_eq!(beside(&n, "encoder.int8.onnx"), ["encoder.int8.onnx.data"]);
    }
}
