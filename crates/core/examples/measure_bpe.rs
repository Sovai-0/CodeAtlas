//! Offline o200k_base counter for experiment payloads. One JSON string per line.
use std::io::{self, BufRead};

fn main() -> anyhow::Result<()> {
    let bpe = tiktoken_rs::o200k_base()?;
    for line in io::stdin().lock().lines() {
        let text: String = serde_json::from_str(&line?)?;
        println!("{}", bpe.encode_ordinary(&text).len());
    }
    Ok(())
}
