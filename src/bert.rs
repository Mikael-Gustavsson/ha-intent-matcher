//! BERT encoder, adapted from candle-transformers 0.11 (`src/models/bert.rs`),
//! https://github.com/huggingface/candle, licensed under the Apache License 2.0
//! (licenses/candle-Apache-2.0.txt). Changes: only the encoder (no masked-LM head, tracing or dropout), and
//! the word-embedding table is kept as f16 when that is lossless, converted to f32 per looked-up row (see
//! docs/model-size.md).
//! Everything else is f32 and computes exactly as candle's `BertModel`.
use std::path::Path;

use candle_core::safetensors::MmapedSafetensors;
use candle_core::{D, DType, Device, Result, Shape, Tensor};
use candle_nn::var_builder::SimpleBackend;
use candle_nn::{Embedding, Init, LayerNorm, Linear, Module, VarBuilder, embedding, layer_norm, linear};
use half::f16;
use serde::Deserialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HiddenAct {
    Gelu,
    GeluApproximate,
    Relu,
}

impl HiddenAct {
    fn forward(self, xs: &Tensor) -> Result<Tensor> {
        match self {
            // https://github.com/huggingface/transformers/blob/cd4584e3c809bb9e1392ccd3fe38b40daba5519a/src/transformers/activations.py#L213
            HiddenAct::Gelu => xs.gelu_erf(),
            HiddenAct::GeluApproximate => xs.gelu(),
            HiddenAct::Relu => xs.relu(),
        }
    }
}

/// The fields of a Hugging Face BERT `config.json` that the encoder needs.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Config {
    pub vocab_size: usize,
    pub hidden_size: usize,
    pub num_hidden_layers: usize,
    pub num_attention_heads: usize,
    pub intermediate_size: usize,
    pub hidden_act: HiddenAct,
    pub max_position_embeddings: usize,
    pub type_vocab_size: usize,
    pub layer_norm_eps: f64,
    pub model_type: Option<String>,
}

/// The word-embedding table: by far the largest tensor (250 002 × 384 in multilingual-e5-small, 82 % of the
/// weights), and only ever looked up. Kept as f16 when every value fits f16 exactly, as in multilingual-e5-small
/// (an f16 model stored as f32): that nearly halves the model's memory and changes no result. The looked-up rows
/// are converted to f32, so the rest of the model computes in f32 as before. Models with true f32 values keep an
/// f32 table.
struct WordEmbeddings {
    table: Tensor, // (vocab, hidden), f16 or f32
}

impl WordEmbeddings {
    fn load(vocab: usize, hidden: usize, vb: VarBuilder) -> Result<Self> {
        let table = vb.get_with_hints_dtype((vocab, hidden), "weight", Init::Const(0.), DType::F16)?;
        Ok(Self { table })
    }

    fn forward(&self, ids: &Tensor) -> Result<Tensor> {
        let mut dims = ids.dims().to_vec();
        dims.push(self.table.dim(1)?);
        let rows = self.table.index_select(&ids.flatten_all()?, 0)?;
        rows.to_dtype(DType::F32)?.reshape(dims)
    }
}

/// The weights of a `model.safetensors` file, memory-mapped. A tensor asked for as f16 is f16 only if that is
/// lossless: it is converted straight from the mapped f32 data (without a full f32 copy first), and if any value
/// does not fit f16 exactly, the tensor is returned as f32 instead.
struct Weights(MmapedSafetensors);

impl SimpleBackend for Weights {
    fn get(&self, s: Shape, name: &str, init: Init, dtype: DType, dev: &Device) -> Result<Tensor> {
        let view = self.0.get(name)?;
        if dtype != DType::F16 || view.dtype() != safetensors::Dtype::F32 {
            return SimpleBackend::get(&self.0, s, name, init, dtype, dev);
        }
        if view.shape() != s.dims() {
            candle_core::bail!("shape mismatch for {name}: expected {s:?}, got {:?}", view.shape());
        }
        let mut data = Vec::with_capacity(s.elem_count());
        for b in view.data().as_chunks::<4>().0 {
            let x = f32::from_le_bytes(*b);
            let h = f16::from_f32(x);
            if h.to_f32() != x {
                return SimpleBackend::get(&self.0, s, name, init, DType::F32, dev);
            }
            data.push(h);
        }
        Tensor::from_vec(data, s, dev)
    }

    fn get_unchecked(&self, name: &str, dtype: DType, dev: &Device) -> Result<Tensor> {
        SimpleBackend::get_unchecked(&self.0, name, dtype, dev)
    }

    fn contains_tensor(&self, name: &str) -> bool {
        SimpleBackend::contains_tensor(&self.0, name)
    }
}

/// A `VarBuilder` (f32) over a memory-mapped `model.safetensors`.
pub fn weights(path: &Path) -> Result<VarBuilder<'static>> {
    // SAFETY: the file is not expected to change while it is mapped (candle's own loader has the same contract).
    let st = unsafe { MmapedSafetensors::new(path)? };
    Ok(VarBuilder::from_backend(Box::new(Weights(st)), DType::F32, Device::Cpu))
}

// https://github.com/huggingface/transformers/blob/6eedfa6dd15dc1e22a55ae036f681914e5a0d9a1/src/transformers/models/bert/modeling_bert.py#L180
struct BertEmbeddings {
    word_embeddings: WordEmbeddings,
    position_embeddings: Embedding,
    token_type_embeddings: Embedding,
    layer_norm: LayerNorm,
}

impl BertEmbeddings {
    fn load(vb: VarBuilder, config: &Config) -> Result<Self> {
        Ok(Self {
            word_embeddings: WordEmbeddings::load(config.vocab_size, config.hidden_size, vb.pp("word_embeddings"))?,
            position_embeddings: embedding(
                config.max_position_embeddings,
                config.hidden_size,
                vb.pp("position_embeddings"),
            )?,
            token_type_embeddings: embedding(
                config.type_vocab_size,
                config.hidden_size,
                vb.pp("token_type_embeddings"),
            )?,
            layer_norm: layer_norm(config.hidden_size, config.layer_norm_eps, vb.pp("LayerNorm"))?,
        })
    }

    fn forward(&self, input_ids: &Tensor, token_type_ids: &Tensor) -> Result<Tensor> {
        let (_batch, seq_len) = input_ids.dims2()?;
        let input_embeddings = self.word_embeddings.forward(input_ids)?;
        let token_type_embeddings = self.token_type_embeddings.forward(token_type_ids)?;
        let embeddings = (&input_embeddings + token_type_embeddings)?;
        let position_ids = Tensor::new(&(0..seq_len as u32).collect::<Vec<_>>()[..], input_ids.device())?;
        let embeddings = embeddings.broadcast_add(&self.position_embeddings.forward(&position_ids)?)?;
        self.layer_norm.forward(&embeddings)
    }
}

struct BertSelfAttention {
    query: Linear,
    key: Linear,
    value: Linear,
    num_attention_heads: usize,
    attention_head_size: usize,
}

impl BertSelfAttention {
    fn load(vb: VarBuilder, config: &Config) -> Result<Self> {
        let attention_head_size = config.hidden_size / config.num_attention_heads;
        let all_head_size = config.num_attention_heads * attention_head_size;
        let hidden_size = config.hidden_size;
        Ok(Self {
            query: linear(hidden_size, all_head_size, vb.pp("query"))?,
            key: linear(hidden_size, all_head_size, vb.pp("key"))?,
            value: linear(hidden_size, all_head_size, vb.pp("value"))?,
            num_attention_heads: config.num_attention_heads,
            attention_head_size,
        })
    }

    fn transpose_for_scores(&self, xs: &Tensor) -> Result<Tensor> {
        let mut shape = xs.dims().to_vec();
        shape.pop();
        shape.push(self.num_attention_heads);
        shape.push(self.attention_head_size);
        xs.reshape(shape.as_slice())?.transpose(1, 2)?.contiguous()
    }

    fn forward(&self, hidden_states: &Tensor, attention_mask: &Tensor) -> Result<Tensor> {
        let query_layer = self.transpose_for_scores(&self.query.forward(hidden_states)?)?;
        let key_layer = self.transpose_for_scores(&self.key.forward(hidden_states)?)?;
        let value_layer = self.transpose_for_scores(&self.value.forward(hidden_states)?)?;
        let attention_scores = query_layer.matmul(&key_layer.t()?)?;
        let attention_scores = (attention_scores / (self.attention_head_size as f64).sqrt())?;
        let attention_scores = attention_scores.broadcast_add(attention_mask)?;
        let attention_probs = candle_nn::ops::softmax(&attention_scores, D::Minus1)?;
        let context_layer = attention_probs.matmul(&value_layer)?;
        context_layer.transpose(1, 2)?.contiguous()?.flatten_from(D::Minus2)
    }
}

/// A dense layer followed by a residual connection and layer norm (`BertSelfOutput` and `BertOutput`).
struct DenseResidual {
    dense: Linear,
    layer_norm: LayerNorm,
}

impl DenseResidual {
    fn load(in_size: usize, vb: VarBuilder, config: &Config) -> Result<Self> {
        Ok(Self {
            dense: linear(in_size, config.hidden_size, vb.pp("dense"))?,
            layer_norm: layer_norm(config.hidden_size, config.layer_norm_eps, vb.pp("LayerNorm"))?,
        })
    }

    fn forward(&self, hidden_states: &Tensor, input_tensor: &Tensor) -> Result<Tensor> {
        let hidden_states = self.dense.forward(hidden_states)?;
        self.layer_norm.forward(&(hidden_states + input_tensor)?)
    }
}

// https://github.com/huggingface/transformers/blob/6eedfa6dd15dc1e22a55ae036f681914e5a0d9a1/src/transformers/models/bert/modeling_bert.py#L470
struct BertLayer {
    self_attention: BertSelfAttention,
    self_output: DenseResidual,
    intermediate: Linear,
    act: HiddenAct,
    output: DenseResidual,
}

impl BertLayer {
    fn load(vb: VarBuilder, config: &Config) -> Result<Self> {
        Ok(Self {
            self_attention: BertSelfAttention::load(vb.pp("attention.self"), config)?,
            self_output: DenseResidual::load(config.hidden_size, vb.pp("attention.output"), config)?,
            intermediate: linear(
                config.hidden_size,
                config.intermediate_size,
                vb.pp("intermediate.dense"),
            )?,
            act: config.hidden_act,
            output: DenseResidual::load(config.intermediate_size, vb.pp("output"), config)?,
        })
    }

    fn forward(&self, hidden_states: &Tensor, attention_mask: &Tensor) -> Result<Tensor> {
        let attention = self.self_attention.forward(hidden_states, attention_mask)?;
        let attention_output = self.self_output.forward(&attention, hidden_states)?;
        let intermediate = self.act.forward(&self.intermediate.forward(&attention_output)?)?;
        self.output.forward(&intermediate, &attention_output)
    }
}

// https://github.com/huggingface/transformers/blob/6eedfa6dd15dc1e22a55ae036f681914e5a0d9a1/src/transformers/models/bert/modeling_bert.py#L874
pub struct BertModel {
    embeddings: BertEmbeddings,
    layers: Vec<BertLayer>,
}

impl BertModel {
    pub fn load(vb: VarBuilder, config: &Config) -> Result<Self> {
        let vb = if vb.contains_tensor("bert") { vb.pp("bert") } else { vb };
        let load = |vb: VarBuilder| -> Result<Self> {
            Ok(Self {
                embeddings: BertEmbeddings::load(vb.pp("embeddings"), config)?,
                layers: (0..config.num_hidden_layers)
                    .map(|i| BertLayer::load(vb.pp(format!("encoder.layer.{i}")), config))
                    .collect::<Result<_>>()?,
            })
        };
        load(vb.clone()).or_else(|err| match &config.model_type {
            Some(model_type) => load(vb.pp(model_type)).map_err(|_| err),
            None => Err(err),
        })
    }

    /// The last hidden state, (batch, tokens, hidden).
    pub fn forward(&self, input_ids: &Tensor, token_type_ids: &Tensor, attention_mask: &Tensor) -> Result<Tensor> {
        let mut hidden_states = self.embeddings.forward(input_ids, token_type_ids)?;
        // https://github.com/huggingface/transformers/blob/6eedfa6dd15dc1e22a55ae036f681914e5a0d9a1/src/transformers/models/bert/modeling_bert.py#L995
        let mask = attention_mask
            .unsqueeze(1)?
            .unsqueeze(1)?
            .to_dtype(hidden_states.dtype())?;
        let mask = (mask.ones_like()? - &mask)?.broadcast_mul(&Tensor::new(f32::MIN, mask.device())?)?;
        for layer in &self.layers {
            hidden_states = layer.forward(&hidden_states, &mask)?;
        }
        Ok(hidden_states)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    #[test]
    fn f16_only_when_lossless() -> Result<()> {
        let path = std::env::temp_dir().join(format!("him-bert-{}.safetensors", std::process::id()));
        let exact = Tensor::randn(0f32, 1., (7, 5), &Device::Cpu)?
            .to_dtype(DType::F16)?
            .to_dtype(DType::F32)?;
        let inexact = (&exact + 1e-6)?;
        let tensors = HashMap::from([
            ("exact".to_string(), exact.clone()),
            ("inexact".to_string(), inexact.clone()),
        ]);
        candle_core::safetensors::save(&tensors, &path)?;
        let vb = weights(&path)?;
        let as_f16 = |name| vb.get_with_hints_dtype((7, 5), name, Init::Const(0.), DType::F16);

        let t = as_f16("exact")?;
        assert_eq!(t.dtype(), DType::F16);
        assert_eq!(t.to_dtype(DType::F32)?.to_vec2::<f32>()?, exact.to_vec2::<f32>()?);
        let t = as_f16("inexact")?;
        assert_eq!(t.dtype(), DType::F32);
        assert_eq!(t.to_vec2::<f32>()?, inexact.to_vec2::<f32>()?);
        assert_eq!(vb.get((7, 5), "exact")?.dtype(), DType::F32);
        assert!(
            vb.get_with_hints_dtype((5, 7), "exact", Init::Const(0.), DType::F16)
                .is_err()
        );

        drop(vb);
        std::fs::remove_file(path)?;
        Ok(())
    }
}
