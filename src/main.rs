//! ha-intent-matcher --sentences custom_sentences/sv [--model e5-small] [--port 8090] [--wyoming tcp://0.0.0.0:10500]
mod catalog;
mod encoder;
mod eval;
mod fuzz;
mod http;
mod matcher;
mod template;
mod wyoming;

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result, anyhow, bail};

use crate::catalog::Catalog;
use crate::encoder::{BertEncoder, model_dir};
use crate::matcher::{Matcher, PRESETS, Thresholds};

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

const HELP: &str = "\
ha-intent-matcher: local, tolerant intent matching for Home Assistant custom sentences

  --sentences PATH     custom sentence file or directory (repeatable), e.g. /config/custom_sentences/sv
  --model NAME         preset (e5-small, kb-sbert), a Hugging Face BERT model id, or a local model directory
                       (default e5-small)
  --prefix TEXT        text prefix for the model (presets set their own)
  --sure X             similarity for 'sure' (preset default)
  --margin X           margin to the runner-up intent for 'sure' (preset default)
  --unsure X           similarity for 'unsure'; below is 'none' (preset default)
  --cache-dir DIR      embedding cache and downloaded models (default ~/.cache/ha-intent-matcher)
  --threads N          CPU threads for the model; a short sentence gains nothing from more (default 2)
  --host ADDR          HTTP API address (default 127.0.0.1)
  --port N             HTTP API port (default 8090)
  --wyoming URI        also serve Wyoming intents, e.g. tcp://0.0.0.0:10500
  --guess-intent NAME  intent that speaks 'I understood that as: {sentence}' before an unsure answer (Wyoming)
  --say-again TEXT     reply when a name or room was guessed (Wyoming)
  --rephrase TEXT      reply when nothing matched (Wyoming)
  --dump-catalog       print the expanded catalog as JSON and exit (no model needed)
  --eval FILE          run a test set (YAML; - reads standard input), print the outcomes and exit
  --details            with --eval: one line per question
";

#[derive(Default)]
struct Args {
    sentences: Vec<PathBuf>,
    model: Option<String>,
    prefix: Option<String>,
    sure: Option<f64>,
    margin: Option<f64>,
    unsure: Option<f64>,
    cache_dir: Option<PathBuf>,
    threads: Option<usize>,
    host: Option<String>,
    port: Option<u16>,
    wyoming: Option<String>,
    guess_intent: Option<String>,
    say_again: Option<String>,
    rephrase: Option<String>,
    dump_catalog: bool,
    eval: Option<String>,
    details: bool,
}

fn parse_args() -> Result<Args> {
    let mut a = Args::default();
    let mut it = std::env::args().skip(1);
    while let Some(flag) = it.next() {
        if flag == "-h" || flag == "--help" {
            print!("{HELP}");
            std::process::exit(0);
        }
        if flag == "--dump-catalog" {
            a.dump_catalog = true;
            continue;
        }
        if flag == "--details" {
            a.details = true;
            continue;
        }
        let (flag, inline) = match flag.split_once('=') {
            Some((f, v)) => (f.to_string(), Some(v.to_string())),
            None => (flag, None),
        };
        let v = match inline.or_else(|| it.next()) {
            Some(v) => v,
            None => bail!("{flag} needs a value (see --help)"),
        };
        let num = |v: &str| v.parse::<f64>().with_context(|| format!("{flag}: not a number: {v}"));
        match flag.as_str() {
            "--sentences" => a.sentences.push(v.into()),
            "--model" => a.model = Some(v),
            "--prefix" => a.prefix = Some(v),
            "--sure" => a.sure = Some(num(&v)?),
            "--margin" => a.margin = Some(num(&v)?),
            "--unsure" => a.unsure = Some(num(&v)?),
            "--cache-dir" => a.cache_dir = Some(v.into()),
            "--threads" => a.threads = Some(v.parse().with_context(|| format!("--threads: {v}"))?),
            "--host" => a.host = Some(v),
            "--port" => a.port = Some(v.parse().with_context(|| format!("--port: {v}"))?),
            "--wyoming" => a.wyoming = Some(v),
            "--guess-intent" => a.guess_intent = Some(v),
            "--say-again" => a.say_again = Some(v),
            "--rephrase" => a.rephrase = Some(v),
            "--eval" => a.eval = Some(v),
            _ => bail!("unknown option {flag} (see --help)"),
        }
    }
    if a.sentences.is_empty() {
        bail!("--sentences is required (see --help)");
    }
    Ok(a)
}

fn main() -> Result<()> {
    let a = parse_args()?;
    let catalog = Catalog::load(&a.sentences)?;
    if a.dump_catalog {
        println!("{}", serde_json::to_string(&catalog.dump())?);
        return Ok(());
    }
    // Read the test set before loading the model, so a bad file fails fast.
    let cases = a.eval.as_deref().map(eval::load).transpose()?;

    // candle's CPU kernels and the tokenizer use rayon; one short sentence per request gains nothing from more
    // threads. Measured on an 8-core N305: 2 threads 29 ms, 6 threads 160 ms (Python, same model).
    // SAFETY: no other threads exist yet.
    unsafe { std::env::set_var("RAYON_NUM_THREADS", a.threads.unwrap_or(2).to_string()) };

    let name = a.model.clone().unwrap_or_else(|| "e5-small".into());
    let (model, prefix, th) = match PRESETS.iter().find(|p| p.0 == name) {
        Some(&(_, id, prefix, th)) => (id.to_string(), prefix.to_string(), th),
        None => (
            name,
            String::new(),
            Thresholds {
                sure: 0.9,
                margin: 0.0,
                unsure: 0.8,
            },
        ),
    };
    let th = Thresholds {
        sure: a.sure.unwrap_or(th.sure),
        margin: a.margin.unwrap_or(th.margin),
        unsure: a.unsure.unwrap_or(th.unsure),
    };
    let cache_dir = a.cache_dir.clone().unwrap_or_else(|| {
        PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| ".".into()))
            .join(".cache")
            .join("ha-intent-matcher")
    });
    println!(
        "catalog {}: {} sentences, {} intents ({}), model {model}",
        catalog.sha,
        catalog.rows.len(),
        catalog.intent_slots.len(),
        catalog.language.as_deref().unwrap_or("no language")
    );
    let dir = model_dir(&model, &cache_dir)?;
    let encoder = BertEncoder::load(&model, &dir, a.prefix.as_deref().unwrap_or(&prefix))?;
    let matcher = Arc::new(Matcher::new(catalog, Box::new(encoder), th, Some(&cache_dir))?);
    if let Some(cases) = cases {
        print!("{}", eval::report(&matcher, &cases, a.details)?);
        return Ok(());
    }

    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(serve(matcher, a))
}

async fn serve(matcher: Arc<Matcher>, a: Args) -> Result<()> {
    let addr = format!(
        "{}:{}",
        a.host.as_deref().unwrap_or("127.0.0.1"),
        a.port.unwrap_or(8090)
    );
    let listener = tokio::net::TcpListener::bind(&addr)
        .await
        .with_context(|| format!("HTTP on {addr}"))?;
    println!("HTTP on http://{addr}");
    let http = axum::serve(listener, http::app(matcher.clone()));

    let wyoming = match &a.wyoming {
        Some(uri) => {
            let mut phrases = wyoming::phrases_for(matcher.catalog.language.as_deref());
            if let Some(t) = a.say_again {
                phrases.again = t;
            }
            if let Some(t) = a.rephrase {
                phrases.rephrase = t;
            }
            let addr = wyoming::tcp_address(uri)?;
            let listener = tokio::net::TcpListener::bind(&addr)
                .await
                .with_context(|| format!("Wyoming on {uri}"))?;
            match &a.guess_intent {
                Some(g) => println!("Wyoming on {uri}, guess intent {g}"),
                None => println!("Wyoming on {uri}"),
            }
            Some(
                wyoming::Service {
                    matcher,
                    phrases,
                    guess_intent: a.guess_intent,
                }
                .serve(listener),
            )
        }
        None => None,
    };

    let stop = async {
        #[cfg(unix)]
        {
            let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
            tokio::select! { _ = term.recv() => {}, _ = tokio::signal::ctrl_c() => {} }
        }
        #[cfg(not(unix))]
        tokio::signal::ctrl_c().await?;
        Ok::<_, anyhow::Error>(())
    };
    tokio::select! {
        r = http => r.map_err(|e| anyhow!("HTTP: {e}")),
        r = async { match wyoming { Some(w) => w.await, None => std::future::pending().await } } => r,
        r = stop => r,
    }
}
