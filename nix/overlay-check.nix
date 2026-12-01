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
  # The host's platform for the overlay itself; the NixOS evaluations below need the Linux platform of the same architecture.
  hostSystem = pkgs.stdenv.hostPlatform.system;
  linuxSystem = lib.replaceStrings [ "darwin" ] [ "linux" ] hostSystem;
  names = [
    "xmpp-agent"
    "xmpp-agent-provision"
    "xmpp-agent-rights"
  ];
  flakePackages = inputs.self.packages.${hostSystem};
  linuxPackages = inputs.self.packages.${linuxSystem};
  # The consumer's own pkgs: it does not follow this flake's nixpkgs, and it may add overlays of its own after ours.
  consumerOn =
    system: overlays:
    import inputs.nixpkgs {
      inherit system overlays;
    };
  consumer = consumerOn hostSystem;
  marker = name: (consumerOn linuxSystem [ ]).writeShellScriptBin name "";
  same = a: b: a.outPath == b.outPath;

  ours =
    assert lib.assertMsg (overlay != null) "overlays.default is not exported";
    overlay;
  withOverlay = consumer [ ours ];
  overlayGivesPackages = lib.all (name: same withOverlay.${name} flakePackages.${name}) names;
  overlayNamesMainProgram = lib.all (
    name: (withOverlay.${name}.meta.mainProgram or null) == name
  ) names;
  # The whole attribute list, not one name: any other attribute the overlay adds to a consumer's pkgs fails the check.
  overlayAddsNothingElse =
    lib.sort lib.lessThan (builtins.attrNames (ours (consumer [ ]) (consumer [ ])))
    == lib.sort lib.lessThan names;

  # A consumer that changes a dependency before our overlay still gets this flake's package: nothing is rebuilt on its nixpkgs.
  # The check can tell the two apart only if the consumer's change reaches its own pkgs, which the last line proves.
  changeOpenssl = _final: prev: {
    openssl = prev.openssl.overrideAttrs (old: {
      pname = "${old.pname}-consumer";
    });
  };
  consumerChanged = consumer [
    changeOpenssl
    ours
  ];
  overlayIgnoresConsumerNixpkgs = lib.all (
    name: same consumerChanged.${name} flakePackages.${name}
  ) names;
  consumerChangeIsReal = consumerChanged.openssl.outPath != (consumer [ ]).openssl.outPath;

  # A platform this flake has no packages for still gets the attributes (their names cannot depend on the platform), and each one fails.
  overlayOnUnsupportedSystem =
    let
      unsupported = ours { stdenv.hostPlatform.system = "riscv64-linux"; } { };
      builds = name: (builtins.tryEval unsupported.${name}.outPath).success;
    in
    lib.all (name: unsupported ? ${name} && !(builds name)) names;

  # A NixOS system on the consumer's pkgs, with `package` left at its default.
  evaluated =
    overlays: extra:
    inputs.nixpkgs.lib.nixosSystem {
      system = linuxSystem;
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
      ok = same withoutOverlay.xmpp-agent.package linuxPackages.xmpp-agent;
    }
    {
      name = "no overlay: the rights module uses the flake package";
      ok = same withoutOverlay.xmpp-agent-rights.package linuxPackages.xmpp-agent-rights;
    }
    {
      name = "an overlay package wins over the flake package";
      ok = same withMarker.xmpp-agent.package (marker "xmpp-agent");
    }
    {
      name = "this flake's overlay gives the same package as no overlay";
      ok =
        same withOurs.xmpp-agent.package linuxPackages.xmpp-agent
        && same withOurs.xmpp-agent-rights.package linuxPackages.xmpp-agent-rights;
    }
  ];
  failed = map (c: c.name) (lib.filter (c: !c.ok) defaults);
  # The text a consumer reads when a package is missing for its platform: one function, so the overlay and the modules say the same
  # thing, and it names the package and the platform.
  messages = import ./messages.nix;
  noPackage = messages.noPackage "xmpp-agent-rights" "riscv64-linux";
in
{
  overlay-messages =
    assert lib.assertMsg (
      lib.hasInfix "xmpp-agent-rights" noPackage && lib.hasInfix "riscv64-linux" noPackage
    ) "the missing-package message must name the package and the platform: ${noPackage}";
    pkgs.runCommand "xmpp-agent-overlay-messages" { } "touch $out";

  overlay-packages =
    assert lib.assertMsg overlayGivesPackages
      "overlays.default must give pkgs.{${lib.concatStringsSep "," names}} equal to this flake's packages";
    assert lib.assertMsg overlayNamesMainProgram "every overlay package must set meta.mainProgram";
    assert lib.assertMsg overlayAddsNothingElse "overlays.default adds only the three packages";
    assert lib.assertMsg consumerChangeIsReal
      "the consumer's openssl change must reach its pkgs, or the next check proves nothing";
    assert lib.assertMsg overlayIgnoresConsumerNixpkgs
      "the overlay packages must not depend on the consumer's nixpkgs";
    assert lib.assertMsg overlayOnUnsupportedSystem
      "on a platform without packages every overlay package must be present and fail when used";
    pkgs.runCommand "xmpp-agent-overlay-packages" { } "touch $out";

  overlay-module-default =
    assert lib.assertMsg (failed == [ ]) "module package default is wrong: ${builtins.toJSON failed}";
    pkgs.runCommand "xmpp-agent-overlay-module-default" { } "touch $out";
}
