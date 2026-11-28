# How the pull-request workflow works

One workflow, [`.github/workflows/pr.yaml`](../.github/workflows/pr.yaml), runs on every pull request into `main` and on the merge
queue (`merge_group`). **`Merge gate` is the only required check.** A ruleset requires that exact job name, so do not rename it.

| Job | Runs when | What it does |
| --- | --------- | ------------ |
| `changes` | always | Lists the changed paths and classifies them with `ci/changes.py`. |
| `tests` | code changed | Flake check `py-tests`: unit tests with branch coverage and a 90% floor. |
| `mutation` | code changed | Flake check `mutation` (`scripts/mutation-check.py`): every one-line mutation must fail the tests. |
| `scrub` | always | Flake check `scrub` (`ci/scrub.py`): no internal hostnames, private addresses, home paths or personal names in this public repo. |
| `workflows` | `.github/` changed | Flake check `workflows`: `actionlint` and `zizmor` (offline) on the workflow files. |
| `rust` | Rust changed | Flake checks `fmt`, `clippy` and `test`. |
| `prosody` | Rust changed | Runs every `crates/*/tests/prosody.rs` against a real Prosody in the dev shell (`XAT_TEST_PROSODY_BIN`). Fails if there is no `prosody` binary. Not a flake check, so `nix flake check` does not run it. |
| `Merge gate` | always, after the others | Green only if every job above is `success` or `skipped`. |

## Which jobs a change runs

`ci/changes.py` reads the changed paths and answers three questions:

- **Docs:** a `.md` file or `LICENSE`. A change that touches only docs skips `tests` and `mutation`.
- **Workflows:** anything under `.github/`. Only these changes run `workflows`.
- **Rust:** anything under `crates/`, a `.rs` or `.nix` file, a Cargo, toolchain or flake manifest or config. Only these changes run `rust` and `prosody`.
- **Everything else is code**, including unknown file types and scripts under `docs/`. An empty or unknown diff runs everything.

A skipped job does not block the merge: the gate treats `skipped` as green. It treats `failure`, `cancelled`, any unknown result, a
malformed entry and an empty list of jobs as red (`ci/merge_gate.py`, fail closed).

## Add a job

1. Add the job to `pr.yaml`. Give it `permissions: contents: read` (or less), pin every action by commit SHA with the version in a
   comment, and pass `${{ }}` values through `env:`, never inside a `run:` block.
2. List it in the `needs` of `Merge gate`.
3. If it should be skipped for some changes, add an `if:` on a `changes` output and extend `ci/changes.py` with a test first.
4. Run `actionlint` and `zizmor` on the workflow before pushing.

## Flake outputs, and the one job that is not

Each job except `prosody` runs one named output, `nix build -L .#checks.x86_64-linux.<name>`, so a failure reproduces on a laptop with
the same command. The names are `fmt`, `clippy`, `test` (Rust) and `py-tests`, `mutation`, `scrub`, `workflows` (Python and the
workflow files). The definitions are in `nix/xmpp-agent-tools.nix`. `.github/workflows/main.yaml` runs `nix flake check` after every
merge to `main`. Per-job skipping stays in `pr.yaml`, because the Nix checks themselves do not know which paths changed.

`prosody` runs `cargo test` in the dev shell (`nix develop`), not as a flake check: the Nix build sandbox has no `resolv.conf`, and the
XMPP client times out there. So `nix flake check` on `main` does not run it. The dev shell has `prosody`, `openssl` and `procps` on
Linux only (nixpkgs does not build `prosody` for darwin). To run it locally on Linux:
`nix develop -c bash -euc 'XAT_TEST_PROSODY_BIN="$(command -v prosody)" cargo test --workspace --test prosody'`. It has no build cache, so a cold
run compiles the dependencies again (about 4.5 minutes on the first CI run) and has a 20 minute timeout; a timeout cancels the job and turns the gate red.

## Run the checks locally

```sh
nix flake check -L   # every check
nix build -L .#checks.$(nix eval --impure --raw --expr builtins.currentSystem).scrub   # one check

# Without Nix, for the Python side only:
just test      # unit tests
just coverage  # coverage, floor 90% (needs `pip install coverage`)
just mutate    # mutation check
just scrub     # scrub check
```

## Known limits

- The gate runs code from the pull request itself (`ci/merge_gate.py` and the workflow file), as any required check does. A pull
  request could weaken it. `.github/CODEOWNERS` names the owner of `.github/` and `ci/`, but it only enforces review when the ruleset
  has "Require review from Code Owners" turned on.
- Tool versions come from `flake.lock`. Dependabot (`.github/dependabot.yml`) updates it weekly, as in the hoprnet repos; Renovate's nix
  manager is off because it cannot compute the lock hashes. Renovate updates the action SHAs, the Cargo dependencies and the pinned tools.
