# Adytum: notes for agents

- Read [docs/design.md](docs/design.md) before changing a rule, and [README.md](README.md) for the commands. Working in a cell, rather than on Adytum: [docs/operating.md](docs/operating.md), or the skill in [skills/adytum](skills/adytum/SKILL.md).
- Build and install with `sh scripts/install.sh`, which uses the pinned Rust; for the checks, put that toolchain's `bin` first on PATH, since another `cargo` may come first.
- Checks are in [CONTRIBUTING.md](CONTRIBUTING.md). Live tests (`ADYTUM_LIVE=1`) make real VMs named `adytum-test-*`; never start, stop or delete another VM.
- A new refusal gets its test first. No secret in an argument, a temporary file or a log.
- Exit codes: 0 done, 1 refused or failed, 2 misuse; `adytum exec` passes the command's own code through. The `--json` error codes are a contract.
- Browsers in cells run as normal browsers: never Marionette, WebDriver BiDi or a remote debugging port. Agents drive them from outside, through the Adytum hand and at the screen ([the Firefox recipe](docs/recipes/firefox.md)).
