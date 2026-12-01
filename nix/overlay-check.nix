# Checks of `overlays.default` and of the package default of the modules. All are evaluations: they need no VM and no network.
{
  inputs,
  pkgs,
  overlay,
  nixosModule,
  rightsModule,
}:
let
  lib = pkgs.lib;
  system = pkgs.stdenv.hostPlatform.system;
  names = [
    "xmpp-agent"
    "xmpp-agent-provision"
    "xmpp-agent-rights"
  ];
  flakePackages = inputs.self.packages.${system};
  # The consumer's own pkgs: it does not follow this flake's nixpkgs, and it may add overlays of its own after ours.
  consumer =
    overlays:
    import inputs.nixpkgs {
      inherit system overlays;
    };
  marker = name: (consumer [ ]).writeShellScriptBin name "";
  same = a: b: a.outPath == b.outPath;

  ours =
    assert lib.assertMsg (overlay != null) "overlays.default is not exported";
    overlay;
  withOverlay = consumer [ ours ];
  overlayGivesPackages = lib.all (name: same withOverlay.${name} flakePackages.${name}) names;
  overlayNamesMainProgram = lib.all (
    name: (withOverlay.${name}.meta.mainProgram or null) == name
  ) names;
  # exactly the three packages: nothing else is added to the consumer's pkgs
  overlayAddsNothingElse = builtins.attrNames (ours (consumer [ ]) (consumer [ ])) == names;

  # The consumer's own overlay, placed before ours, changes a dependency. The packages must not follow it: they are built from
  # this flake's pinned nixpkgs. The control line proves the change reaches the consumer's pkgs, so equal paths mean "not followed".
  changed = consumer [
    (_final: prev: {
      openssl = prev.openssl.overrideAttrs (old: {
        pname = "${old.pname}-consumer";
      });
    })
    ours
  ];
  consumerChangeReachesPkgs = changed.openssl.outPath != (consumer [ ]).openssl.outPath;
  overlayIgnoresConsumerChanges = lib.all (name: same changed.${name} flakePackages.${name}) names;

  # A system this flake has no packages for: the overlay must fail with its own message, not "attribute missing" (which
  # `tryEval` cannot catch and which a module default `pkgs.x or ...` would not fall back from).
  unsupported = import inputs.nixpkgs {
    system = "i686-linux";
    overlays = [ ours ];
  };
  unsupportedFailsCleanly = !(builtins.tryEval unsupported.xmpp-agent.outPath).success;

  # A NixOS system on the consumer's pkgs, with `package` left at its default.
  evaluated =
    overlays: extra:
    inputs.nixpkgs.lib.nixosSystem {
      inherit system;
      modules = [
        nixosModule
        rightsModule
        {
          nixpkgs.overlays = overlays;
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
          }
          // extra;
          system.stateVersion = "25.11";
        }
      ];
    };
  # Without an overlay the module falls back to this flake's package; with one it takes the consumer's `pkgs.xmpp-agent`.
  withoutOverlay = (evaluated [ ] { }).config.services;
  withMarker =
    (evaluated [ (final: prev: { xmpp-agent = marker "xmpp-agent"; }) ] { }).config.services;
  withOurs = (evaluated [ ours ] { }).config.services;
  defaults = [
    {
      name = "no overlay: the agent module uses the flake package";
      ok = same withoutOverlay.xmpp-agent.package flakePackages.xmpp-agent;
    }
    {
      name = "no overlay: the rights module uses the flake package";
      ok = same withoutOverlay.xmpp-agent-rights.package flakePackages.xmpp-agent-rights;
    }
    {
      name = "an overlay package wins over the flake package";
      ok = same withMarker.xmpp-agent.package (marker "xmpp-agent");
    }
    {
      name = "this flake's overlay gives the same package as no overlay";
      ok =
        same withOurs.xmpp-agent.package flakePackages.xmpp-agent
        && same withOurs.xmpp-agent-rights.package flakePackages.xmpp-agent-rights;
    }
  ];
  failed = map (c: c.name) (lib.filter (c: !c.ok) defaults);
in
{
  overlay-packages =
    assert lib.assertMsg overlayGivesPackages
      "overlays.default must give pkgs.{${lib.concatStringsSep "," names}} equal to this flake's packages";
    assert lib.assertMsg overlayNamesMainProgram "every overlay package must set meta.mainProgram";
    assert lib.assertMsg overlayAddsNothingElse "overlays.default adds only the three packages";
    pkgs.runCommand "xmpp-agent-overlay-packages" { } "touch $out";

  overlay-own-nixpkgs =
    assert lib.assertMsg consumerChangeReachesPkgs "the test's consumer overlay must change the consumer's openssl";
    assert lib.assertMsg overlayIgnoresConsumerChanges "overlay packages must not follow the consumer's nixpkgs";
    assert lib.assertMsg unsupportedFailsCleanly "on a system without packages the overlay must throw its own message";
    pkgs.runCommand "xmpp-agent-overlay-own-nixpkgs" { } "touch $out";

  overlay-module-default =
    assert lib.assertMsg (failed == [ ]) "module package default is wrong: ${builtins.toJSON failed}";
    pkgs.runCommand "xmpp-agent-overlay-module-default" { } "touch $out";
}
