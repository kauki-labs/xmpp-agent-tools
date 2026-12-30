# Run xmpp-agent from a Nix flake

The flake exports the binaries, the modules for NixOS, nix-darwin and home-manager, an overlay, a library and a template. The modules
render `agent.toml` from typed options and share one option set (`nix/agent-options.nix`), so they cannot drift.

Every output is in this table. The flake check `outputs-shape` fails when an output is missing from it, or listed and not exported, and
when a system is missing from a per-system output. `<system>` is `x86_64-linux`, `aarch64-linux` or `aarch64-darwin`.

| Output | What | Platforms |
| --- | --- | --- |
| `packages.<system>.xmpp-agent` | The `xmpp-agent` binary. `nix run .#xmpp-agent -- --config agent.toml`. | All three systems |
| `packages.<system>.xmpp-agent-provision` | The `xmpp-agent-provision` binary (creates bot accounts). | All three systems |
| `packages.<system>.xmpp-agent-rights` | The rights service binary. | All three systems |
| `packages.<system>.xmpp-agent-image` | Minimal non-root OCI image for `xmpp-agent` (published to GHCR). | Linux (`x86_64-linux`, `aarch64-linux`) |
| `packages.<system>.xmpp-agent-provision-image` | Minimal non-root OCI image for `xmpp-agent-provision` (published to GHCR). | Linux (`x86_64-linux`, `aarch64-linux`) |
| `packages.<system>.xmpp-agent-rights-image` | Minimal non-root OCI image for `xmpp-agent-rights` (published to GHCR). | Linux (`x86_64-linux`, `aarch64-linux`) |
| `packages.<system>.default` | The `xmpp-agent-tools` workspace build. | All three systems |
| `overlays.default` | Adds `pkgs.xmpp-agent`, `pkgs.xmpp-agent-provision` and `pkgs.xmpp-agent-rights` to your `pkgs`, built for its platform. | Any `pkgs` on the three systems |
| `nixosModules.default`, `darwinModules.default` | One import for a host: the agent and the rights service on NixOS, the agent on macOS. The modules below stay exported one by one. | NixOS, nix-darwin |
| `nixosModules.xmpp-agent` | A hardened systemd unit. The password is a systemd credential. | NixOS (Linux) |
| `nixosModules.xmpp-agent-rights` | The rights service as a systemd unit. | NixOS (Linux) |
| `darwinModules.xmpp-agent` | A launchd user agent. The plist holds paths only. | nix-darwin (macOS) |
| `homeManagerModules.xmpp-agent` | One agent for one user: a systemd user unit on Linux, a launchd agent on macOS. Same options, same `agent.toml`. | home-manager on Linux and macOS |
| `lib.mkAgentConfig`, `lib.agentOptions` | The module's options and its `agent.toml`, as functions, for a consumer that builds its own unit. | Any `pkgs` |
| `templates.default` | A starting flake with a NixOS host and a nix-darwin host that run the agent, with placeholder values. | NixOS x86_64, nix-darwin aarch64 |
| `apps.<system>.audit` | `nix run .#audit`: cargo audit against a fresh clone of the RustSec database. | All three systems |
| `devShells.<system>.default` | The development shell of this repository. | All three systems |
| `checks.<system>.<name>` | Every check of the flake, built by `nix flake check`. | All three systems |
| `formatter.<system>` | `nix fmt`, the repository's formatter. | All three systems |

With the overlay (`nixpkgs.overlays = [ inputs.xmpp-agent-tools.overlays.default ];`) you can write
`environment.systemPackages = [ pkgs.xmpp-agent ];`. Your `nixpkgs` stays yours: the flake does not need to follow it. The modules take
`pkgs.xmpp-agent` (or `pkgs.xmpp-agent-rights`) as the `package` default when your `pkgs` has it, and this flake's own package
otherwise, so the overlay is optional.

The overlay packages are built from this flake's pinned `nixpkgs`, not from yours: your overlays and your `nixpkgs` version do not change
them. To build everything from one `nixpkgs`, make the input follow it: `inputs.xmpp-agent-tools.inputs.nixpkgs.follows = "nixpkgs";`.
On a platform outside the three systems above, using an overlay package fails with a message that names the platform.

The packages build for `x86_64-linux`, `aarch64-linux` and `aarch64-darwin`.

The home-manager module needs no root and no system module: `imports = [ inputs.xmpp-agent-tools.homeManagerModules.xmpp-agent ];`, then
`services.xmpp-agent = { enable = true; jid = ...; passwordFile = "/home/user/.config/xmpp-agent/password"; cwd = ...; };`. It takes
the options below, so `passwordFile` is a path you create out of band, as with the system modules. `outputPath` sends the process's
output to a file on both platforms. home-manager is an input of this flake for the checks only; the module needs your own.

To run the agent from your own unit (a container, a microVM, another init system), use the library. `lib.agentOptions pkgs` is the
option set the modules use. `lib.mkAgentConfig { inherit pkgs; passwordPath = "/run/secrets/agent-password"; config = { jid = ...; cwd = ...; }; }`
checks the values against those options and the modules' assertions, and returns the `agent.toml` store file. The file is
the one the NixOS and darwin modules write for the same values and the same password path. `passwordPath` takes the place of the `passwordFile`
option: it is a path outside the store, and the file holds the path, never the secret.

To start from a working host, run `nix flake init -t github:kauki-labs/xmpp-agent-tools` in an empty directory, then replace the
`example.org` values, the password file paths and (on NixOS) the boot and file system placeholders. The flake's own checks evaluate the
template, so it follows the modules. nixpkgs and nix-darwin must be on the same release (the template uses `nixos-unstable` and `nix-darwin` `master`): move both together. The macOS host is `aarch64-darwin`; change `system` on an Intel Mac.

## Secrets

No option takes a secret. `passwordFile` is an absolute path to a file that you create out of band; the module never reads it and
never copies it into the Nix store. A path inside the store, or a relative path, is refused when the configuration is evaluated.
Write the password with mode 0400 for the user that runs the agent (on NixOS the unit loads the file as a credential, so root may
own it).

The agent's config parser refuses unknown keys, so a password put in the rendered file would stop the start, not be ignored.

## Model login

The coding agent is not bundled: `agentCommand` takes a package or a path, and the default (`null`) starts `claude-agent-acp` from the
`PATH`. That agent needs its own model login on the machine that runs it. Log in once as the user that runs the service; the login
lives in that user's home. On NixOS the default is a transient user whose home is `/var/lib/xmpp-agent`; set `user` to run as an
existing user instead. On macOS the launchd user agent runs as the logged-in user, so the login you already have applies.

## Options

| Option | Type | Default | Meaning |
| --- | --- | --- | --- |
| `enable` | bool | `false` | Turn the module on. |
| `package` | package | the flake's `xmpp-agent` | The binary. |
| `jid` | string | required | Bare JID of the agent's account. |
| `passwordFile` | string | required | Path to the password file, outside the store. |
| `serverHost`, `serverPort` | string, port | `null` | XMPP server. The agent's own defaults when `null`. |
| `agentCommand`, `agentArgs` | package or string, list | `null`, `[]` | The coding agent and its arguments. |
| `cwd` | string | required | Working directory of the coding agent. It must exist. |
| `allowed`, `approvers` | list of JIDs | `[]` | Who may talk to the agent, who may approve tool use. |
| `approvalTimeoutSecs` | int, 1 to 86400 | `null` | Seconds an approval waits. |
| `logPath` | string | `null` | The agent's operational log. |
| `chat`, `joinRooms` | `dm` or `rooms`, list | `null`, `[]` | Where the agent talks to people. |
| `signing.keys` | JID to key file | `{}` | OpenPGP public keys per JID; signing is off while empty. See [signed-messages.md](signed-messages.md). |
| `signing.windowSecs`, `signing.skewSecs` | int, 1 to 3600 and 1 to 300 | `null` | Signature freshness window and clock skew, in seconds. |
| `signing.requireSignedApprovals`, `signing.requireSignedPrompts` | bool | `null` (off) | Refuse unsigned approvals or prompts. |
| `directory.document` | string | `null` | The directory document (a file or an https URL). |
| `metricsListen` | string | `null` | Address of the metrics endpoint; off when `null`. |
| `xmppProxy` | string | `null` | HTTP CONNECT proxy for the XMPP connection, `HOST:PORT` or `http://HOST:PORT`; needs `serverHost`. No user name or password: a value with one is refused at evaluation. Direct when `null`. |
| `user` (NixOS only) | string | `null` | Run as this user instead of a transient one. |
| `outputPath` (macOS only) | string | `null` | File for the process's stdout and stderr. |

On macOS, set `system.primaryUser` to the user that runs the agent: nix-darwin applies a per-user launchd agent to it, and the module
refuses to evaluate without it. Every nix-darwin configuration also needs `system.stateVersion`.

A `null` option is left out of the file, so the agent's own default applies. The keys and their defaults are in
[session-loop.md](session-loop.md#config).

## Example: NixOS

```nix
{
  inputs.xmpp-agent-tools.url = "github:kauki-labs/xmpp-agent-tools";

  outputs = { nixpkgs, xmpp-agent-tools, ... }: {
    nixosConfigurations.host = nixpkgs.lib.nixosSystem {
      system = "x86_64-linux";
      modules = [
        xmpp-agent-tools.nixosModules.xmpp-agent
        {
          services.xmpp-agent = {
            enable = true;
            jid = "agent@chat.example.org";
            passwordFile = "/run/secrets/xmpp-agent-password";
            allowed = [ "alice@chat.example.org" ];
            approvers = [ "alice@chat.example.org" ];
            cwd = "/var/lib/xmpp-agent/work";
            logPath = "/var/log/xmpp-agent/agent.log";
          };
        }
      ];
    };
  };
}
```

## Example: macOS

```nix
{
  inputs.xmpp-agent-tools.url = "github:kauki-labs/xmpp-agent-tools";

  outputs = { darwin, xmpp-agent-tools, ... }: {
    darwinConfigurations.mac = darwin.lib.darwinSystem {
      system = "aarch64-darwin";
      modules = [
        xmpp-agent-tools.darwinModules.xmpp-agent
        {
          services.xmpp-agent = {
            enable = true;
            jid = "agent@chat.example.org";
            passwordFile = "/Users/user/.config/xmpp-agent/password";
            allowed = [ "alice@chat.example.org" ];
            approvers = [ "alice@chat.example.org" ];
            cwd = "/Users/user/work";
            logPath = "/Users/user/Library/Logs/xmpp-agent.log";
            outputPath = "/Users/user/Library/Logs/xmpp-agent.out";
          };
        }
      ];
    };
  };
}
```

## Check it

1. The flake's own checks run `--check-config` against the rendered file with a placeholder password. On a host, find the file in the
   unit (`systemctl cat xmpp-agent` on NixOS, the argument after `--config` in the plist on macOS) and run
   `XAT_PASSWORD_FILE=<your password file> xmpp-agent --check-config --config <that file>`. It prints `config ok` and exits 0.
2. Send the agent a message from an `allowed` JID and send `/status`. A client that keeps slash commands for itself (Gajim) needs
   `!status` or `//status` instead; the agent takes all three prefixes.

## Not covered

The rights service has its own module, `nixosModules.xmpp-agent-rights`. A microVM or container wrapper, and a module that creates the
XMPP account, are out of scope: create the account with `xmpp-agent-provision` and put the password in the file yourself.

For a Mac that runs the agent all the time (launchd, no sleep), see [mac-builder.md](mac-builder.md).

The darwin module is checked by evaluation against a stand-in for nix-darwin's `launchd.user.agents` option; it has not been run on a Mac
by CI.
