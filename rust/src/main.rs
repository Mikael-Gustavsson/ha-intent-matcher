//! Spike: does multilingual-e5-small run in pure Rust, statically linked, in a FROM scratch container?
//!
//! Reads one sentence per line on stdin and writes one JSON array (L2-normalised embedding) per line on stdout,
//! the same as sentence-transformers' `encode(..., normalize_embeddings=True)` with mean pooling.
//! Timing and peak memory go to stderr.
//!
//!   hims-embed [--model ID] [--dir DIR] [--prefix "query: "] [--threads N] [--bench N] < sentences.txt
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result, anyhow};
use candle_core::{DType, Device, Tensor};
use candle_nn::VarBuilder;
use candle_transformers::models::bert::{BertModel, Config};
use tokenizers::{PaddingParams, Tokenizer, TruncationParams};

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc; // musl's malloc is slow under contention

const FILES: [&str; 3] = ["config.json", "tokenizer.json", "model.safetensors"];

/// Download the three files the model needs, once. Plain HTTPS, rustls with bundled roots.
fn fetch(model: &str, dir: &Path) -> Result<()> {
    std::fs::create_dir_all(dir)?;
    for f in FILES {
        let path = dir.join(f);
        if path.exists() {
            continue;
        }
        let url = format!("https://huggingface.co/{model}/resolve/main/{f}");
        eprintln!("downloading {url}");
        let mut resp = ureq::get(&url).call().with_context(|| url.clone())?;
        let tmp = path.with_extension("part");
        let mut out = std::fs::File::create(&tmp)?;
        std::io::copy(&mut resp.body_mut().with_config().limit(u64::MAX).reader(), &mut out)?;
        std::fs::rename(&tmp, &path)?;
    }
    Ok(())
}

struct Embedder {
    model: BertModel,
    tok: Tokenizer,
    prefix: String,
}

impl Embedder {
    fn load(dir: &Path, prefix: &str) -> Result<Self> {
        let config: Config = serde_json::from_str(&std::fs::read_to_string(dir.join("config.json"))?)?;
        let mut tok = Tokenizer::from_file(dir.join("tokenizer.json")).map_err(|e| anyhow!(e))?;
        let pad_id = tok.token_to_id("<pad>").unwrap_or(1);
        tok.with_padding(Some(PaddingParams { pad_id, pad_token: "<pad>".into(), ..Default::default() }));
        tok.with_truncation(Some(TruncationParams { max_length: 512, ..Default::default() }))
            .map_err(|e| anyhow!(e))?;
        let weights = dir.join("model.safetensors");
        let vb = unsafe { VarBuilder::from_mmaped_safetensors(&[weights], DType::F32, &Device::Cpu)? };
        Ok(Self { model: BertModel::load(vb, &config)?, tok, prefix: prefix.into() })
    }

    /// Mean pooling over real tokens, then L2 normalisation.
    fn encode(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
        let inputs: Vec<String> = texts.iter().map(|t| format!("{}{t}", self.prefix)).collect();
        let enc = self.tok.encode_batch(inputs, true).map_err(|e| anyhow!(e))?;
        let dev = Device::Cpu;
        let ids = enc.iter().map(|e| Tensor::new(e.get_ids(), &dev)).collect::<candle_core::Result<Vec<_>>>()?;
        let mask = enc.iter().map(|e| Tensor::new(e.get_attention_mask(), &dev)).collect::<candle_core::Result<Vec<_>>>()?;
        let (ids, mask) = (Tensor::stack(&ids, 0)?, Tensor::stack(&mask, 0)?);
        let hidden = self.model.forward(&ids, &ids.zeros_like()?, Some(&mask))?; // (batch, tokens, 384)
        let m = mask.to_dtype(DType::F32)?.unsqueeze(2)?;
        let pooled = hidden.broadcast_mul(&m)?.sum(1)?.broadcast_div(&m.sum(1)?)?;
        let norm = pooled.sqr()?.sum_keepdim(1)?.sqrt()?;
        Ok(pooled.broadcast_div(&norm)?.to_vec2()?)
    }
}

/// Peak and current resident memory, from /proc (Linux only).
fn rss() -> String {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let field = |key: &str| status.lines().find_map(|l| l.strip_prefix(key)).unwrap_or("?").trim().to_string();
    format!("peak {}, now {}", field("VmHWM:"), field("VmRSS:"))
}

fn main() -> Result<()> {
    let mut model = "intfloat/multilingual-e5-small".to_string();
    let mut dir = PathBuf::from("/data/model");
    let mut prefix = "query: ".to_string();
    let mut bench = 0usize;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        let mut val = || args.next().ok_or_else(|| anyhow!("{a} needs a value"));
        match a.as_str() {
            "--model" => model = val()?,
            "--dir" => dir = val()?.into(),
            "--prefix" => prefix = val()?,
            "--bench" => bench = val()?.parse()?,
            // candle's CPU kernels use rayon; set before the first parallel call.
            "--threads" => unsafe { std::env::set_var("RAYON_NUM_THREADS", val()?) },
            _ => return Err(anyhow!("unknown argument {a}")),
        }
    }

    fetch(&model, &dir)?;
    let t = Instant::now();
    let emb = Embedder::load(&dir, &prefix)?;
    eprintln!("load: {:.0} ms", t.elapsed().as_secs_f64() * 1e3);

    let lines: Vec<String> = std::io::stdin().lock().lines().collect::<std::io::Result<_>>()?;
    let t = Instant::now();
    let mut out = std::io::BufWriter::new(std::io::stdout().lock());
    for chunk in lines.chunks(64) {
        for v in emb.encode(chunk)? {
            writeln!(out, "{}", serde_json::to_string(&v)?)?;
        }
    }
    out.flush()?;
    eprintln!("batch: {} sentences in {:.0} ms", lines.len(), t.elapsed().as_secs_f64() * 1e3);

    if bench > 0 && !lines.is_empty() {
        let mut ms: Vec<f64> = Vec::with_capacity(bench);
        for i in 0..bench {
            let one = [lines[i % lines.len()].clone()];
            let t = Instant::now();
            emb.encode(&one)?;
            ms.push(t.elapsed().as_secs_f64() * 1e3);
        }
        ms.sort_by(f64::total_cmp);
        eprintln!("single sentence: median {:.1} ms, p90 {:.1} ms ({bench} runs)", ms[bench / 2], ms[bench * 9 / 10]);
    }
    eprintln!("memory: {}", rss());
    Ok(())
}
