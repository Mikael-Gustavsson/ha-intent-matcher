//! Sentence embeddings with a BERT model, as sentence-transformers computes them: the model's tokenizer,
//! pooling from `1_Pooling/config.json` (mean or CLS), L2 normalisation.
//!
//! A model is a Hugging Face id (downloaded once, over HTTPS, into the cache directory) or a local directory
//! with `config.json`, `tokenizer.json` and `model.safetensors`.
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use candle_core::{DType, Device, Tensor};
use serde_json::Value;
use tokenizers::{PaddingParams, Tokenizer, TruncationParams};

use crate::bert::{self, BertModel, Config};

pub trait Encoder: Send + Sync {
    fn name(&self) -> &str;
    /// L2-normalised embeddings, one per text.
    fn encode(&self, texts: &[String]) -> Result<Vec<Vec<f32>>>;
}

/// Where an image with the model in it keeps it (`<id with -- for />`, the same layout as the cache).
pub const BUILTIN_MODELS: &str = "/models";

const REQUIRED: [&str; 3] = ["config.json", "tokenizer.json", "model.safetensors"];
const OPTIONAL: [&str; 2] = ["1_Pooling/config.json", "sentence_bert_config.json"];

/// The local directory of a model: a directory given as the model, the image's built-in copy, or the cache,
/// downloading the files it needs on first use.
pub fn model_dir(model: &str, cache_dir: &Path) -> Result<PathBuf> {
    let local = PathBuf::from(model);
    if local.join("config.json").is_file() {
        return Ok(local);
    }
    let builtin = Path::new(BUILTIN_MODELS).join(model.replace('/', "--"));
    if builtin.join("config.json").is_file() {
        return Ok(builtin);
    }
    let dir = cache_dir.join("models").join(model.replace('/', "--"));
    for (file, required) in REQUIRED
        .iter()
        .map(|f| (f, true))
        .chain(OPTIONAL.iter().map(|f| (f, false)))
    {
        let path = dir.join(file);
        let missing_marker = path.with_extension("missing");
        if path.exists() || missing_marker.exists() {
            continue;
        }
        std::fs::create_dir_all(path.parent().unwrap())
            .with_context(|| format!("{} (is the cache directory writable?)", dir.display()))?;
        let url = format!("https://huggingface.co/{model}/resolve/main/{file}");
        println!("downloading {url}");
        match ureq::get(&url).call() {
            Ok(mut resp) => {
                let tmp = path.with_extension("part");
                let mut out = std::fs::File::create(&tmp)
                    .with_context(|| format!("{} (is the cache directory writable?)", tmp.display()))?;
                std::io::copy(&mut resp.body_mut().with_config().limit(u64::MAX).reader(), &mut out)
                    .with_context(|| url.clone())?;
                std::fs::rename(&tmp, &path)?;
            }
            Err(ureq::Error::StatusCode(404)) if !required => {
                std::fs::write(&missing_marker, b"")?;
            }
            Err(e) => return Err(anyhow!(e)).with_context(|| url.clone()),
        }
    }
    Ok(dir)
}

pub struct BertEncoder {
    name: String,
    prefix: String,
    model: BertModel,
    tokenizer: Tokenizer,
    cls: bool,
}

fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

impl BertEncoder {
    pub fn load(name: &str, dir: &Path, prefix: &str) -> Result<Self> {
        let config: Config = serde_json::from_str(&std::fs::read_to_string(dir.join("config.json"))?)
            .context("config.json: only BERT models are supported")?;
        let mut tokenizer = Tokenizer::from_file(dir.join("tokenizer.json")).map_err(|e| anyhow!(e))?;
        if tokenizer.get_padding().is_none() {
            let (pad_token, pad_id) = ["<pad>", "[PAD]"]
                .iter()
                .find_map(|t| tokenizer.token_to_id(t).map(|id| (t.to_string(), id)))
                .ok_or_else(|| anyhow!("tokenizer has no padding token"))?;
            tokenizer.with_padding(Some(PaddingParams {
                pad_id,
                pad_token,
                ..Default::default()
            }));
        }
        let max_length = read_json(&dir.join("sentence_bert_config.json"))
            .and_then(|c| c.get("max_seq_length")?.as_u64())
            .unwrap_or(512) as usize;
        tokenizer
            .with_truncation(Some(TruncationParams {
                max_length,
                ..Default::default()
            }))
            .map_err(|e| anyhow!(e))?;
        let pooling = read_json(&dir.join("1_Pooling/config.json"));
        let flag = |k: &str| pooling.as_ref().and_then(|p| p.get(k)?.as_bool()).unwrap_or(false);
        let cls = flag("pooling_mode_cls_token");
        if flag("pooling_mode_max_tokens") || flag("pooling_mode_mean_sqrt_len_tokens") {
            bail!("{name}: only mean or CLS pooling is supported");
        }
        let model = BertModel::load(bert::weights(&dir.join("model.safetensors"))?, &config)?;
        Ok(Self {
            name: name.into(),
            prefix: prefix.into(),
            model,
            tokenizer,
            cls,
        })
    }
}

impl Encoder for BertEncoder {
    fn name(&self) -> &str {
        &self.name
    }

    fn encode(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
        let mut out = Vec::with_capacity(texts.len());
        for chunk in texts.chunks(64) {
            let inputs: Vec<String> = chunk.iter().map(|t| format!("{}{t}", self.prefix)).collect();
            let enc = self.tokenizer.encode_batch(inputs, true).map_err(|e| anyhow!(e))?;
            let dev = Device::Cpu;
            let ids = enc
                .iter()
                .map(|e| Tensor::new(e.get_ids(), &dev))
                .collect::<candle_core::Result<Vec<_>>>()?;
            let mask = enc
                .iter()
                .map(|e| Tensor::new(e.get_attention_mask(), &dev))
                .collect::<candle_core::Result<Vec<_>>>()?;
            let (ids, mask) = (Tensor::stack(&ids, 0)?, Tensor::stack(&mask, 0)?);
            let hidden = self.model.forward(&ids, &ids.zeros_like()?, &mask)?; // (batch, tokens, dim)
            let pooled = if self.cls {
                hidden.narrow(1, 0, 1)?.squeeze(1)?
            } else {
                let m = mask.to_dtype(DType::F32)?.unsqueeze(2)?;
                hidden.broadcast_mul(&m)?.sum(1)?.broadcast_div(&m.sum(1)?)?
            };
            let norm = pooled.sqr()?.sum_keepdim(1)?.sqrt()?.clamp(1e-12, f32::MAX)?;
            out.extend(pooled.broadcast_div(&norm)?.to_vec2::<f32>()?);
        }
        Ok(out)
    }
}
