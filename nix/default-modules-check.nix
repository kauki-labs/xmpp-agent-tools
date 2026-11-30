# Check of `nixosModules.default`: one import gives every NixOS module of this flake. An evaluation: it needs no VM and no network.
# The darwin side is in agent-darwin-check.nix, which holds the stand-in for nix-darwin.
{
  inputs,
  pkgs,
  module,
}:
let
  lib = pkgs.lib;
  system = "x86_64-linux";
  evaluated = inputs.nixpkgs.lib.nixosSystem {
    inherit system;
    modules = [
      (
        assert lib.assertMsg (module != null) "nixosModules.default is not exported";
        module
      )
      {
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
        system.stateVersion = "25.11";
      }
    ];
  };
  units = lib.attrNames evaluated.config.systemd.services;
in
{
  default-nixos-module =
    assert lib.assertMsg (
      lib.elem "xmpp-agent" units && lib.elem "xmpp-agent-rights" units
    ) "nixosModules.default must give both the xmpp-agent and the xmpp-agent-rights service";
    pkgs.runCommand "xmpp-agent-default-nixos-module" { } "touch $out";
}
