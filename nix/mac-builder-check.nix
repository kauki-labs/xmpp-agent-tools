# Check of examples/mac-builder.nix, the nix-darwin module for a Mac that runs the agent all the time (docs/mac-builder.md).
# An evaluation: no Mac, no network. It proves the module evaluates with the flake's darwin module, the host stays awake, the agent
# restarts with the host, no secret is in the plist, and the doc shows the file it describes.
{
  inputs,
  pkgs,
  darwinModule,
}:
let
  lib = pkgs.lib;
  exampleFile = ../examples/mac-builder.nix;
  host = inputs.nix-darwin.lib.darwinSystem {
    system = "aarch64-darwin";
    modules = [
      darwinModule
      exampleFile
    ];
  };
  cfg = host.config;
  agent = cfg.launchd.user.agents.xmpp-agent.serviceConfig;
  plistText = builtins.unsafeDiscardStringContext (builtins.toJSON agent);
  docText = builtins.readFile ../docs/mac-builder.md;
  exampleText = builtins.readFile exampleFile;
  # Forcing the derivation path makes any option or assertion error fail the check at evaluation.
  evaluated = builtins.unsafeDiscardStringContext cfg.system.build.toplevel.drvPath;
  keepAwake = cfg.power.sleep.computer == "never" && cfg.power.sleep.display == "never";
  restarts = agent.RunAtLoad && agent.KeepAlive == true && cfg.power.restartAfterPowerFailure == true;
in
{
  mac-builder-example =
    assert lib.assertMsg keepAwake
      "mac-builder example: the host may sleep (power.sleep.computer and display must be never)";
    assert lib.assertMsg restarts
      "mac-builder example: the agent does not start at load and restart, or the host does not restart after a power failure";
    assert lib.assertMsg (lib.hasInfix exampleText docText)
      "docs/mac-builder.md does not contain examples/mac-builder.nix verbatim";
    assert lib.assertMsg (
      !(lib.hasInfix "password =" exampleText)
    ) "mac-builder example holds a password value";
    pkgs.runCommand "xmpp-agent-mac-builder-example" { } ''
      echo ${evaluated} > /dev/null
      echo '${plistText}' > plist.json
      ! grep -qi 'XAT_PASSWORD' plist.json
      ! grep -qi '"password' plist.json
      touch "$out"
    '';
}
