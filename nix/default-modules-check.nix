# Checks of `nixosModules.default`: one import gives every NixOS module of this flake, and only those. An evaluation: it needs no VM and no
# network. The darwin side is in agent-darwin-check.nix, which holds the stand-in for nix-darwin.
{
  inputs,
  pkgs,
  module,
  agentModule,
  rightsModule,
}:
let
  lib = pkgs.lib;
  system = lib.replaceStrings [ "darwin" ] [ "linux" ] pkgs.stdenv.hostPlatform.system;
  enabled = {
    services.xmpp-agent = {
      enable = true;
      jid = "agent@chat.example.org";
      passwordFile = "/run/secrets/agent-password";
      cwd = "/var/lib/xmpp-agent/work";
    };
    services.xmpp-agent-rights = {
      enable = true;
      domain = "chat.example.org";
      controlRoom = "org_control@rooms.chat.example.org";
      certificateFile = "/run/secrets/cert.pem";
      privateKeyFile = "/run/secrets/key.pem";
      tokensFile = "/run/secrets/tokens";
      adminPasswordFile = "/run/secrets/admin-password";
    };
  };
  evaluate =
    modules:
    inputs.nixpkgs.lib.nixosSystem {
      inherit system;
      modules = modules ++ [ { system.stateVersion = "25.11"; } ];
    };
  default =
    assert lib.assertMsg (module != null) "nixosModules.default is not exported";
    module;
  # The units this flake owns: every service whose name starts with `xmpp`.
  ours = system: lib.filter (lib.hasPrefix "xmpp") (lib.attrNames system.config.systemd.services);
  ownAssertions =
    system:
    lib.filter (a: !a.assertion && lib.hasPrefix "xmpp-agent" a.message) system.config.assertions;

  alone = evaluate [
    default
    enabled
  ];
  # A host (or a consumer flake) that imports the default and a single module as well, or the default twice, must not see an option
  # declared twice.
  together = evaluate [
    default
    agentModule
    rightsModule
    default
    enabled
  ];
  inert = evaluate [ default ];
  exactly = [
    "xmpp-agent"
    "xmpp-agent-rights"
  ];
in
{
  default-nixos-module =
    assert lib.assertMsg (ours alone == exactly)
      "nixosModules.default must give exactly ${builtins.toJSON exactly}, got ${builtins.toJSON (ours alone)}";
    pkgs.runCommand "xmpp-agent-default-nixos-module" { } "touch $out";

  # The default and the single modules can be imported together: the modules carry a stable key, so the module system sees one module.
  default-nixos-module-with-singles =
    assert lib.assertMsg (
      ours together == exactly
    ) "default plus the single modules must give exactly ${builtins.toJSON exactly}";
    pkgs.runCommand "xmpp-agent-default-nixos-module-with-singles" { } "touch $out";

  # Importing the default and enabling nothing changes nothing: no unit, no failed assertion of ours.
  default-nixos-module-inert =
    assert lib.assertMsg (
      ours inert == [ ]
    ) "nixosModules.default with nothing enabled must add no unit, got ${builtins.toJSON (ours inert)}";
    assert lib.assertMsg (
      ownAssertions inert == [ ]
    ) "nixosModules.default with nothing enabled must pass its assertions";
    pkgs.runCommand "xmpp-agent-default-nixos-module-inert" { } "touch $out";
}
