//! Works out a new line for LANGUAGES in core/src/languages.rs: language <code> <name> <FLEURS folder>
//! Reads as much of the archive as holds the clips, and keeps none of it.

use std::io::Read;

use bench_core::languages::{CLIPS, archive, transcripts, unpack};
use sha2::{Digest, Sha256};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [code, name, folder] = &args[..] else { return eprintln!("language <code> <name> <FLEURS folder>, such as: nl Dutch nl_nl") };
    let said = transcripts(folder).unwrap();
    let mut from = ureq::get(archive(folder)).call().unwrap().into_body().into_reader();
    let mut got = Vec::new();
    loop {
        from.by_ref().take(1 << 20).read_to_end(&mut got).unwrap();
        // An error here is only the archive ending too soon.
        if unpack(&got[..], &said, None).is_ok_and(|r| r.len() == CLIPS) {
            break;
        }
    }
    let hash: String = Sha256::digest(&got).iter().map(|b| format!("{b:02x}")).collect();
    println!("    language({code:?}, {name:?}, {folder:?}, {}, {hash:?}, None),", got.len());
}
