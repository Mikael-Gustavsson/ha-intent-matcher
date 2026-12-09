# Home Assistant OS app: what Supervisor requires

Findings from reading the source of Supervisor 2026.12.0 and Home Assistant Core (December 2026), before building
the app. Paths are in [home-assistant/supervisor](https://github.com/home-assistant/supervisor) unless they say
`core`. Supervisor calls add-ons "apps" since 2026.05, also in its code (`supervisor/apps/`).

## Summary

The app can be the same `FROM scratch` image with the same binary. It differs from the container image in two
ways: it runs as root, and the binary gains two small features (read `/data/options.json`, announce itself to
Supervisor over a Unix socket). No shell, no bashio, no base image.

| Question | Answer | Source |
|---|---|---|
| Does a prebuilt image need `io.hass.*` labels or a HA base image? | No. Supervisor pulls `image:<version>` with the platform for the host's arch, and checks only the image's `Os`/`Architecture`. The labels are read if present, never required. A multi-arch manifest works. | `docker/interface.py` `install`, `check_image`, `version` |
| Which tag is pulled? | Exactly the app's `version` from `config.yaml`. `image` must have no tag; `{arch}` in it is optional. | `docker/app.py` `run` (`tag=str(self.app.version)`), `validate.py` `docker_image` |
| Can the app read the sentence files? | Yes: `map: [homeassistant_config:ro]` mounts HA's config at `/homeassistant`, so the files are in `/homeassistant/custom_sentences/<language>/`. | `docker/app.py` `mounts`, `const.py` `PATH_HOMEASSISTANT_CONFIG` |
| Where are the options? | `/data/options.json`, written by Supervisor after validating them against `schema`. Mode **0600, owned by root**. | `apps/app.py` `write_options`, `utils/json.py` `write_json_file` |
| Can a non-root user run it? | Not usefully. `config.yaml` has no user setting, `/data` is created by root, and `options.json` is 0600. The app image must run as root (uid 0). The container image stays on 65532. | as above |
| How does the app announce itself? | `POST /discovery` with `{"service": "wyoming", "config": {"uri": "tcp://<host>:<port>"}}`. The service must be listed under `discovery:` in `config.yaml`, otherwise 403. Needs no `hassio_api` permission: `/discovery` is on the app bypass list. | `api/discovery.py` `set_discovery`, `api/middleware/security.py` `api_bypass` |
| Over TCP or a socket? | **The Unix socket.** Supervisor sets `SUPERVISOR_SOCKET=/run/supervisor/api/supervisor.sock`; the socket identifies the app, no token is read. TCP with `SUPERVISOR_TOKEN` (`http://supervisor`) still works but is logged as deprecated, "support for this will be removed". | `docker/app.py` `environment`, `security.py` `token_validation`, `_report_app_tcp_api_request` |
| Which host goes in the `uri`? | The app's hostname: its slug with `_` replaced by `-` (for a repository app, `<repo hash>-<slug>`). Docker sets it as the container's hostname and Supervisor adds it to its DNS, so Home Assistant resolves it. Read from `HOSTNAME`, or `/etc/hostname`. | `apps/model.py` `hostname`, `docker/app.py` `run` |
| What does Home Assistant do with it? | Core starts the config flow of the domain named by `service`. Wyoming's `async_step_hassio` reads `config["uri"]`, asks to confirm, and connects with `describe`. An existing entry with the same host and port is updated, not duplicated. | `core: hassio/discovery.py`, `core: wyoming/config_flow.py` |
| Can the app repository be this repository? | Yes. Supervisor reads `repository.yaml` at the root and every `config.yaml/json` below it, except under folders starting with `.` and `rootfs`. This repository has none (only `.github/ISSUE_TEMPLATE/config.yml`, which is skipped). | `store/data.py` `_read_git_repository`, `_find_app_configs` |
| Stopping | Supervisor stops the container with SIGTERM. The binary already handles it. `init: false` is fine (with the default `true`, Docker's own init is mounted in, which also works in an empty image). | `apps/validate.py` (`init` default true), `src/main.rs` |
| Slug length | The full slug (repo hash + `_` + slug) must be at most 60 characters, or the app gets no socket. `ha_intent_matcher` is far below. | `apps/const.py` `SLUG_MAX_LENGTH` |

## What was built

On branch `ha-app`, as planned below. Tested with the image locally: options from `/data/options.json`
(`sv` and `en`, identical `--eval` results to the container), and the discovery request against a fake Supervisor
socket with the app's host name. 
### Under a real Supervisor (2026-12-09)

Home Assistant OS with Supervisor 2026.12.0 and Core 2026.11.3, one vCPU and 4 GB, a household catalog of 2 245
sentences and 16 intents. Installed as a local app (a `FROM scratch` Dockerfile copying the binary and model, since
nothing was published yet); Supervisor built it in 26 s.

* Options: `language` and `guess_intent` reached the binary; sentences read from `/homeassistant/custom_sentences/sv`.
* AppArmor (default profile) allowed reading `/homeassistant` and the Supervisor socket.
* Discovery: Supervisor logged "Sending discovery to Home Assistant wyoming", and Home Assistant offered the flow
  `wyoming / hassio_confirm` named ha-intent-matcher under Discovered. Confirming it created the entry. Three app
  restarts later there was still one entry.
* Answers: 92 household questions through a test assistant with the app gave the same replies as the same
  questions through the household assistant with the container matcher (92 of 92).
* Memory: about 590 MiB for the app, next to about 415 MiB for Home Assistant Core.
* First start: 4 min 7 s from start to Wyoming listening (embedding on one core); a restart with the cache, under
  25 s. Because of that, `config.yaml` has no `watchdog`: two failed port checks 120 s apart would restart the first
  start before it finishes.
* A wrong `guess_intent` (an intent Home Assistant does not have) makes every unsure answer "Unknown intent";
  `DOCS.md` says so.


1. **Image**: a Containerfile target `app` = `with-model` with `USER 0:0`, published as its own image name with
   the plain version as its tag (for example `ghcr.io/mikael-gustavsson/ha-intent-matcher-app:0.5.0`), because the
   existing tags (`0.5.0` without the model, `0.5.0-e5-small` with it) do not fit "tag = version". The model is in
   the image, so the app starts without internet access.
2. **Binary**:
   * When `/data/options.json` exists and `SUPERVISOR_SOCKET` is set, read the options and turn them into the
     same settings as the `HIM_*` variables (command line > environment > options). Sentences default to
     `/homeassistant/custom_sentences/<language>`, Wyoming to `tcp://0.0.0.0:10500`.
   * After the Wyoming listener is up, POST the discovery message over the socket: a hand-written HTTP/1.1
     request on tokio's `UnixStream`, no new dependency.
3. **`ha-app/config.yaml`**: name, version, slug, description, `arch: [amd64, aarch64]`, `image`, `init: false`,
   `map: [homeassistant_config:ro]`, `discovery: [wyoming]`, options and schema (`language`, optional
   `guess_intent`), no published ports (Home Assistant reaches the app on Supervisor's internal network).
   Plus `repository.yaml` at the root, and README/DOCS for the app page.
4. **Release workflow**: build and push the `app` image per arch with the version tag; bump `version` in
   `config.yaml` in the release steps.

## To check in the test

* That the default AppArmor profile lets the app connect to the socket and read `/homeassistant`.
* Memory next to Home Assistant on the test VM (about 600 MiB running, 1 GiB briefly at start).
* That the discovered entry survives an app restart (same uuid, `already_configured`).
