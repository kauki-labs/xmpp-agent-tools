# Checks of `lib.agentOptions` and `lib.mkAgentConfig`. The point of the lib is one code path with the modules: a consumer who wires
# its own service gets the same agent.toml. All are evaluations, plus one run of the real binary on the file the lib renders.
{
  inputs,
  pkgs,
  package,
  flakeLib,
  nixosModule,
}:
let
  lib = pkgs.lib;
  linuxSystem = lib.replaceStrings [ "darwin" ] [ "linux" ] pkgs.stdenv.hostPlatform.system;
  # The file name of a store path depends on the platform that builds it, so the lib and the module use the same pkgs.
  linux = inputs.nixpkgs.legacyPackages.${linuxSystem};
  api =
    assert lib.assertMsg (flakeLib != null) "lib is not exported";
    assert lib.assertMsg (
      flakeLib ? mkAgentConfig && flakeLib ? agentOptions
    ) "lib must export mkAgentConfig and agentOptions";
    flakeLib;

  passwordPath = "/run/credentials/xmpp-agent.service/password";
  values = {
    jid = "agent@chat.example.org";
    cwd = "/var/lib/xmpp-agent/work";
    allowed = [ "alice@chat.example.org" ];
    approvers = [ "alice@chat.example.org" ];
    logPath = "/var/log/xmpp-agent/agent.log";
    signing.windowSecs = 120;
  };
  renderAt =
    passwordPath: config:
    api.mkAgentConfig {
      pkgs = linux;
      inherit passwordPath config;
    };
  render = renderAt passwordPath;
  libFile = render values;

  nixos = inputs.nixpkgs.lib.nixosSystem {
    system = linuxSystem;
    modules = [
      nixosModule
      {
        services.xmpp-agent = {
          enable = true;
          package = linux.writeShellScriptBin "xmpp-agent" "";
          # The module reads this file; the unit hands it to the agent at `passwordPath`.
          passwordFile = "/run/secrets/agent-password";
        }
        // values;
        system.stateVersion = "25.11";
      }
    ];
  };
  execStart = builtins.unsafeDiscardStringContext nixos.config.systemd.services.xmpp-agent.serviceConfig.ExecStart;
  refusedAt =
    passwordPath: config:
    !(builtins.tryEval (builtins.deepSeq (toString (renderAt passwordPath config)) true)).success;
  refused = refusedAt passwordPath;
in
{
  # The NixOS unit starts the agent with the very file the lib renders from the same values.
  lib-config-is-the-module-config =
    assert lib.assertMsg
      (lib.hasSuffix " --config ${builtins.unsafeDiscardStringContext (toString libFile)}" execStart)
      "lib.mkAgentConfig must render the file the NixOS module passes to the agent";
    pkgs.runCommand "xmpp-agent-lib-config-is-the-module-config" { } "touch $out";

  # The lib refuses what the modules refuse: a password file in the store or a relative path.
  lib-config-refuses =
    # The control: the same values render, so a refusal below comes from the value and not from a typo in the check.
    assert lib.assertMsg (!refused values) "lib.mkAgentConfig must accept the control values";
    assert lib.assertMsg (refusedAt "${linux.hello}/share/password" values)
      "lib.mkAgentConfig must refuse a password path in the Nix store";
    assert lib.assertMsg (refusedAt "relative/password" values)
      "lib.mkAgentConfig must refuse a relative password path";
    assert lib.assertMsg (refused (
      values // { passwordFile = "/run/secrets/other"; }
    )) "lib.mkAgentConfig must refuse passwordFile in config: the path is passwordPath";
    assert lib.assertMsg (refused (
      values // { serverPort = 70000; }
    )) "lib.mkAgentConfig must refuse a port above 65535";
    assert lib.assertMsg (refused (
      values // { jidd = "x"; }
    )) "lib.mkAgentConfig must refuse an unknown key";
    assert lib.assertMsg (refused (
      values // { signing.windowSecs = 0; }
    )) "lib.mkAgentConfig must refuse signing.windowSecs 0";
    pkgs.runCommand "xmpp-agent-lib-config-refuses" { } "touch $out";

  # `lib.agentOptions` is the option set the modules declare, for a consumer's own service module.
  lib-agent-options =
    assert lib.assertMsg (lib.all (name: api.agentOptions pkgs ? ${name}) [
      "enable"
      "jid"
      "passwordFile"
      "cwd"
      "signing"
    ]) "lib.agentOptions must declare the agent options";
    pkgs.runCommand "xmpp-agent-lib-agent-options" { } "touch $out";

  # The binary accepts the file the lib renders. The password comes from the environment here, so the check needs no secret file.
  lib-config-runs =
    let
      file = api.mkAgentConfig {
        inherit pkgs;
        passwordPath = "/run/secrets/agent-password";
        config = values;
      };
    in
    pkgs.runCommand "xmpp-agent-lib-config-runs" { } ''
      export XAT_PASSWORD=placeholder XAT_CWD="$PWD"
      ${package}/bin/xmpp-agent --check-config --config ${file} | grep -q 'config ok'
      touch $out
    '';
}
