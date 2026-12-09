# Changelog

Versions follow [semantic versioning](https://semver.org/); before 1.0 a minor version may change options or the
API. Each release's section becomes its GitHub Release notes.

## [Unreleased]

### Added
- A getting-started guide in the README, from nothing to a misheard question answered, for Home Assistant OS
  (the app) and for a container, with troubleshooting and updating. The same in the app's documentation.
- `examples/getting-started/`: two questions every Home Assistant can answer (when the sun sets and rises), in
  English and Swedish, with their `intent_script` and a small test set.
- Release notes start with how to install: the app repository, the image tags and links to the images.

### Changed
- The app's **Guess intent** option is explained where it is set: the README, the app's documentation and the
  option's own help say that it is the name of the label intent under `intent_script:` (`IntentMatcherGuess` in
  the getting-started example), and that the field only shows after "Show unused optional configuration options".

## [0.5.0] - 2026-12-09

### Added
- Changed sentence files are picked up without a restart: the files are read every 5 seconds, and a changed
  catalog is embedded in the background and swapped in. A file with an error is logged and the previous sentences
  stay in use.
- An image with multilingual-e5-small in it, for hosts without internet access: the same tags with `-e5-small`
  appended (such as `0.5-e5-small`, about 0.5 GB). It starts without downloading anything. The binary looks for a
  model in `/models` before the cache; build it yourself with `--target with-model`.
- `--download` fetches the model into the cache directory and exits, to prepare an offline host.
- `--zeroconf NAME` announces the Wyoming service over mDNS (`_wyoming._tcp`), so Home Assistant finds it under
  Discovered instead of you entering host and port. Off by default; in a container it needs host networking.
- A Home Assistant OS app (experimental): add this repository as an app repository and install it. It reads the
  sentence files from Home Assistant's configuration, takes its options from the app page (language, guess
  intent) and announces itself through Supervisor, so it appears under Discovered. The model is in the image
  (`ghcr.io/mikael-gustavsson/ha-intent-matcher-app`). See `ha-app/DOCS.md` and `docs/ha-app.md`.
- English examples: `examples/sentences/en/energy.yaml`, `intent_script.en.yaml` and a synthetic test set,
  `testset.en.yaml`. With the default thresholds it gives 25 sure right and 0 sure wrong of 27, like the Swedish one.

## [0.4.0] - 2026-12-09

### Added
- `--eval FILE` (and `--details`) runs a test set in the binary and prints the outcome counts and the best `sure`
  thresholds, as `tools/eval.py` did, with the same results. No running service and no Python needed; `-` reads the
  test set from standard input, so it also runs inside the container (`docker exec -i ... --eval -`).
- Options as environment variables: `HIM_` and the option's name, e.g. `HIM_GUESS_INTENT`. The command line wins.
- `--healthcheck`, and a `HEALTHCHECK` in the image (the image has no curl).

### Changed
- About 190 MiB less memory with multilingual-e5-small (about 580 MiB instead of 770 MiB after start, and a
  loading peak of about 1.0 GiB instead of 1.2 GiB). The model's word-embedding table is kept as f16, which is
  lossless for this model: the answers are bit for bit the same. Models whose weights do not fit f16 exactly
  (such as KB-SBERT) are unchanged. See [docs/model-size.md](docs/model-size.md).
- The BERT encoder is a copy of candle-transformers' (`src/bert.rs`, Apache-2.0); candle-transformers is no
  longer a dependency.
- The image runs as the unprivileged user 65532, and its defaults (`HIM_HOST`, `HIM_CACHE_DIR`) are environment
  variables instead of entrypoint options.
- A cache directory that cannot be written is no longer fatal once the model is there: the catalog is then embedded
  again at each start, with a warning.

### Removed
- `tools/eval.py` (replaced by `--eval`) and the voice-bench test page, which measured one household's voice chain
  and now lives outside this repository. Python is only needed for the parity check (`tools/parity`).

### Upgrading
- A volume created by an older image is owned by root. The model in it is still read, but new embeddings cannot be
  cached until it is given to the new user, for example
  `docker run --rm -v hims-data:/data alpine chown -R 65532:65532 /data`, or for a bind mount `chown -R 65532:65532`
  on the host directory.
- If you set `--port` on the command line, set `HIM_PORT` instead, so that the health check finds the API.

## [0.3.1] - 2026-12-08

### Added
- Prebuilt images for amd64 and arm64: `ghcr.io/mikael-gustavsson/ha-intent-matcher` with the tags `0.3.1`,
  `0.3` and `latest`. Each architecture is built natively and smoke-tested before publishing.
- `compose.yaml` for Docker Compose and Podman Compose.
- This changelog, and issue templates that ask for what is needed to reproduce a wrong match.

### Changed
- README: install from the prebuilt image; building from source moved to Development. Status is now beta.
- `tools/parity/compare.py` accepts `tcp://` Wyoming addresses.

## [0.3.0] - 2026-12-08

The service is one statically linked Rust binary in a `FROM scratch` image: 11 MB instead of 1.53 GB, and it
starts in 0.5 s instead of 7.9 s. Questions take as long as before, and memory use is the same (the model
weights). The answers are the same as 0.2: see [docs/rust-port.md](docs/rust-port.md) for how that was checked.

0.2 (Python) is retired: the `v0.2.0` tag stays, without further fixes.

### Upgrading from 0.2
- Same options, ports and HTTP API.
- The model and embeddings are kept in `/data/cache`; the old `/data/hf` directory and `*.npy` files can be
  deleted.
- The evaluation tool is `python tools/eval.py` (needs only pyyaml).
- Known differences: number ranges expand to digits only; unquoted `yes`/`no`/`on`/`off` in sentence files are
  text (YAML 1.2); only BERT models; Wyoming only on `tcp://`. `tools/parity/compare.py catalog` checks your own
  sentence files.

## [0.2.0] - 2026-12-07

### Added
- Wyoming intent service, so Home Assistant's Assist pipeline can use the matcher as a conversation agent: a sure
  match is one intent, an unsure one a labelled guess and the intent, otherwise "say it again" or "ask another
  way".
- Signal-flow diagram.

## [0.1.0] - 2026-12-07

First version (Python): catalog expansion with hassil, multilingual-e5-small embeddings, fuzzy slot check,
`sure`/`unsure`/`none` decision, HTTP API, evaluation tool and the voice-bench test page.

[0.5.0]: https://github.com/Mikael-Gustavsson/ha-intent-matcher/compare/v0.4.0...v0.5.0
[0.4.0]: https://github.com/Mikael-Gustavsson/ha-intent-matcher/compare/v0.3.1...v0.4.0
[0.3.1]: https://github.com/Mikael-Gustavsson/ha-intent-matcher/compare/v0.3.0...v0.3.1
[0.3.0]: https://github.com/Mikael-Gustavsson/ha-intent-matcher/compare/v0.2.0...v0.3.0
[0.2.0]: https://github.com/Mikael-Gustavsson/ha-intent-matcher/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/Mikael-Gustavsson/ha-intent-matcher/releases/tag/v0.1.0
