//! ha-intent-matcher --sentences custom_sentences/sv [--model e5-small] [--port 8090] [--wyoming tcp://0.0.0.0:10500]
mod bert;
mod catalog;
mod encoder;
mod eval;
mod fuzz;
mod http;
mod matcher;
mod supervisor;
mod template;
mod wyoming;

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result, anyhow, bail};

use crate::catalog::Catalog;
use crate::encoder::{BertEncoder, model_dir};
use crate::matcher::{Current, Matcher, PRESETS, Thresholds};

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
  --zeroconf NAME      announce the Wyoming service on the network (mDNS) for Home Assistant to discover, under
                       this name; needs host networking in a container
  --guess-intent NAME  intent that speaks 'I understood that as: {sentence}' before an unsure answer (Wyoming)
  --say-again TEXT     reply when a name or room was guessed (Wyoming)
  --rephrase TEXT      reply when nothing matched (Wyoming)
  --dump-catalog       print the expanded catalog as JSON and exit (no model needed)
  --download           download the model into the cache directory and exit (no sentences needed)
  --eval FILE          run a test set (YAML; - reads standard input), print the outcomes and exit
  --details            with --eval: one line per question
  --healthcheck        exit 0 if the HTTP API on --host/--port answers /v1/health, else 1 (for containers)

Every option with a value except --eval can also be set in the environment: HIM_ and the option's name in capitals,
with _ for -, e.g. HIM_GUESS_INTENT=IntentMatcherGuess. HIM_SENTENCES takes several paths separated by ':'.
Options on the command line win over the environment. As a Home Assistant OS app, the options from Supervisor
(/data/options.json) come last.
";

/// Options that take a value and can also come from the environment (HIM_<NAME>).
const ENV_OPTIONS: [&str; 15] = [
    "--sentences",
    "--model",
    "--prefix",
    "--sure",
    "--margin",
    "--unsure",
    "--cache-dir",
    "--threads",
    "--host",
    "--port",
    "--wyoming",
    "--zeroconf",
    "--guess-intent",
    "--say-again",
    "--rephrase",
];

#[derive(Debug, Default)]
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
    zeroconf: Option<String>,
    guess_intent: Option<String>,
    say_again: Option<String>,
    rephrase: Option<String>,
    dump_catalog: bool,
    eval: Option<String>,
    details: bool,
    healthcheck: bool,
    download: bool,
}

fn env_name(option: &str) -> String {
    format!("HIM_{}", option[2..].to_uppercase().replace('-', "_"))
}

/// The environment's options as command-line arguments.
fn env_args(env: impl Fn(&str) -> Option<String>) -> Vec<String> {
    let mut args = Vec::new();
    for option in ENV_OPTIONS {
        let Some(v) = env(&env_name(option)) else { continue };
        if option == "--sentences" {
            for p in v.split(':').filter(|p| !p.is_empty()) {
                args.extend([option.to_string(), p.to_string()]);
            }
        } else {
            args.extend([option.to_string(), v]);
        }
    }
    args
}

/// The options from the environment, then from the command line. Sentences on the command line replace the
/// environment's instead of adding to them.
fn parse_args(cli: impl IntoIterator<Item = String>, env: impl Fn(&str) -> Option<String>) -> Result<Args> {
    let mut a = Args::default();
    parse_into(&mut a, env_args(env)).context("in the environment (HIM_*)")?;
    let from_env = std::mem::take(&mut a.sentences);
    parse_into(&mut a, cli)?;
    if a.sentences.is_empty() {
        a.sentences = from_env;
    }
    if a.sentences.is_empty() && !a.healthcheck && !a.download {
        bail!("--sentences is required (see --help)");
    }
    Ok(a)
}

fn parse_into(a: &mut Args, args: impl IntoIterator<Item = String>) -> Result<()> {
    let mut it = args.into_iter();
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
        if flag == "--healthcheck" {
            a.healthcheck = true;
            continue;
        }
        if flag == "--download" {
            a.download = true;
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
            "--zeroconf" => a.zeroconf = Some(v),
            "--guess-intent" => a.guess_intent = Some(v),
            "--say-again" => a.say_again = Some(v),
            "--rephrase" => a.rephrase = Some(v),
            "--eval" => a.eval = Some(v),
            _ => bail!("unknown option {flag} (see --help)"),
        }
    }
    Ok(())
}

/// GET /v1/health on the configured HTTP address; a wildcard address is checked on loopback.
fn healthcheck(a: &Args) -> Result<()> {
    let host = match a.host.as_deref().unwrap_or("127.0.0.1") {
        "0.0.0.0" => "127.0.0.1",
        "::" => "::1",
        h => h,
    };
    let host = if host.contains(':') {
        format!("[{host}]")
    } else {
        host.to_string()
    };
    let url = format!("http://{host}:{}/v1/health", a.port.unwrap_or(8090));
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(std::time::Duration::from_secs(5)))
        .build()
        .into();
    let body = agent.get(&url).call()?.body_mut().read_to_string()?;
    let health: serde_json::Value = serde_json::from_str(&body)?;
    if health["status"] != "ok" {
        bail!("{url}: {body}");
    }
    Ok(())
}

fn main() -> Result<()> {
    let options = match std::fs::read_to_string(supervisor::OPTIONS) {
        Ok(json) => supervisor::options_env(&json)?,
        Err(_) => vec![],
    };
    let a = parse_args(std::env::args().skip(1), |k| {
        std::env::var(k)
            .ok()
            .or_else(|| options.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone()))
    })?;
    if a.healthcheck {
        if let Err(e) = healthcheck(&a) {
            eprintln!("unhealthy: {e}");
            std::process::exit(1);
        }
        return Ok(());
    }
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
    if a.download {
        println!("model {model} in {}", model_dir(&model, &cache_dir)?.display());
        return Ok(());
    }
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

    println!(
        "catalog {}: {} sentences, {} intents ({}), model {model}",
        catalog.sha,
        catalog.rows.len(),
        catalog.intent_slots.len(),
        catalog.language.as_deref().unwrap_or("no language")
    );
    let dir = model_dir(&model, &cache_dir)?;
    let encoder = BertEncoder::load(&model, &dir, a.prefix.as_deref().unwrap_or(&prefix))?;
    let matcher = Matcher::new(catalog, Arc::new(encoder), th, Some(&cache_dir))?;
    if let Some(cases) = cases {
        print!("{}", eval::report(&matcher, &cases, a.details)?);
        return Ok(());
    }

    let current = Arc::new(Current::new(matcher));
    watch(current.clone(), a.sentences.clone(), cache_dir);
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(serve(current, a))
}

/// How often the sentence files are read to see whether they changed. Reading a few small files is cheap; the
/// catalog is only expanded and embedded again when their content differs.
const RELOAD_EVERY: std::time::Duration = std::time::Duration::from_secs(5);

/// Replace the matcher when the sentence files change, in a thread of its own so that embedding a changed catalog
/// does not hold up requests (they use the old matcher meanwhile). An error is printed once until it changes.
fn watch(current: Arc<Current>, paths: Vec<PathBuf>, cache_dir: PathBuf) {
    std::thread::spawn(move || {
        let mut last_error = String::new();
        loop {
            std::thread::sleep(RELOAD_EVERY);
            match current.reload(&paths, Some(&cache_dir)) {
                Ok(true) => {
                    let c = &current.get().catalog;
                    println!(
                        "sentences changed: catalog {}: {} sentences, {} intents",
                        c.sha,
                        c.rows.len(),
                        c.intent_slots.len()
                    );
                    last_error.clear();
                }
                Ok(false) => last_error.clear(),
                Err(e) => {
                    let e = format!("{e:#}");
                    if e != last_error {
                        eprintln!(
                            "sentences not reloaded, still using catalog {}: {e}",
                            current.get().catalog.sha
                        );
                        last_error = e;
                    }
                }
            }
        }
    });
}

async fn serve(current: Arc<Current>, a: Args) -> Result<()> {
    let addr = format!(
        "{}:{}",
        a.host.as_deref().unwrap_or("127.0.0.1"),
        a.port.unwrap_or(8090)
    );
    let listener = tokio::net::TcpListener::bind(&addr)
        .await
        .with_context(|| format!("HTTP on {addr}"))?;
    println!("HTTP on http://{addr}");
    let http = axum::serve(listener, http::app(current.clone()));

    if a.zeroconf.is_some() && a.wyoming.is_none() {
        bail!("--zeroconf announces the Wyoming service: set --wyoming too");
    }
    let mut zeroconf = None;
    let wyoming = match &a.wyoming {
        Some(uri) => {
            let mut phrases = wyoming::phrases_for(current.get().catalog.language.as_deref());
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
            if let Some(name) = &a.zeroconf {
                zeroconf = Some(wyoming::announce(name, &addr)?);
                println!("announced as {name} (zeroconf _wyoming._tcp)");
            }
            #[cfg(unix)]
            if let Ok(socket) = std::env::var("SUPERVISOR_SOCKET") {
                let port = listener.local_addr()?.port();
                tokio::spawn(async move {
                    let host = wyoming::host_name();
                    match supervisor::announce(&socket, &host, port).await {
                        Ok(()) => println!("announced to Home Assistant as tcp://{host}:{port} (Supervisor)"),
                        Err(e) => eprintln!("not announced to Home Assistant: {e:#}"),
                    }
                });
            }
            Some(
                wyoming::Service {
                    matcher: current,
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
    let result = tokio::select! {
        r = http => r.map_err(|e| anyhow!("HTTP: {e}")),
        r = async { match wyoming { Some(w) => w.await, None => std::future::pending().await } } => r,
        r = stop => r,
    };
    if let Some(daemon) = zeroconf {
        // Goodbye packets, so that the service disappears from the network at once.
        if let Ok(done) = daemon.shutdown() {
            let _ = done.recv_timeout(std::time::Duration::from_secs(1));
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(cli: &[&str], env: &[(&str, &str)]) -> Result<Args> {
        let env: Vec<(String, String)> = env.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        parse_args(cli.iter().map(|s| s.to_string()), |k| {
            env.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone())
        })
    }

    #[test]
    fn environment_sets_options() {
        let a = parse(
            &[],
            &[
                ("HIM_SENTENCES", "/a:/b"),
                ("HIM_GUESS_INTENT", "IntentMatcherGuess"),
                ("HIM_PORT", "9000"),
                ("HIM_SURE", "0.9"),
            ],
        )
        .unwrap();
        assert_eq!(a.sentences, [PathBuf::from("/a"), PathBuf::from("/b")]);
        assert_eq!(a.guess_intent.as_deref(), Some("IntentMatcherGuess"));
        assert_eq!((a.port, a.sure), (Some(9000), Some(0.9)));
    }

    #[test]
    fn command_line_wins() {
        let env = [("HIM_SENTENCES", "/env"), ("HIM_HOST", "0.0.0.0")];
        let a = parse(&["--sentences", "/cli", "--host=127.0.0.1"], &env).unwrap();
        assert_eq!(a.sentences, [PathBuf::from("/cli")]);
        assert_eq!(a.host.as_deref(), Some("127.0.0.1"));
    }

    #[test]
    fn errors() {
        assert!(parse(&[], &[]).is_err(), "sentences are required");
        let e = parse(&[], &[("HIM_SENTENCES", "/s"), ("HIM_PORT", "x")]).unwrap_err();
        assert!(format!("{e:#}").contains("HIM_"), "{e:#}");
        assert!(
            parse(&["--healthcheck"], &[]).unwrap().healthcheck,
            "no sentences needed"
        );
        assert!(parse(&["--download"], &[]).unwrap().download, "no sentences needed");
    }

    #[tokio::test]
    async fn healthcheck_passes_against_the_api() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port().to_string();
        let app = http::app(Arc::new(Current::new(crate::matcher::tests::matcher())));
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let a = parse(&["--healthcheck", "--host", "0.0.0.0", "--port", &port], &[]).unwrap();
        tokio::task::spawn_blocking(move || healthcheck(&a))
            .await
            .unwrap()
            .unwrap();
    }

    #[test]
    fn healthcheck_fails_without_a_server() {
        let a = parse(&["--healthcheck", "--port", "1"], &[]).unwrap();
        assert!(healthcheck(&a).is_err());
    }
}
