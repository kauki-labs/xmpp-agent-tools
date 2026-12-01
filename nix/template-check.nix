# Check of `templates.default`: the template flake is evaluated with this flake as its input, so it cannot drift from the modules.
# nix-darwin is an input of this flake for this check only. It is an evaluation: no VM, no Mac, no network.
{
  inputs,
  pkgs,
  package,
  template,
}:
let
  lib = pkgs.lib;
  tpl =
    assert lib.assertMsg (template != null) "templates.default is not exported";
    assert lib.assertMsg (builtins.pathExists (
      template.path + "/flake.nix"
    )) "templates.default has no flake.nix";
    template;
  example = (import (tpl.path + "/flake.nix")).outputs {
    inherit (inputs) nixpkgs nix-darwin;
    xmpp-agent-tools = inputs.self;
    self = example;
  };
  nixos = example.nixosConfigurations.example;
  darwin = example.darwinConfigurations.example;
  toml = sys: (pkgs.formats.toml { }).generate "agent.toml" sys.config.services.xmpp-agent.settings;
  # Forcing the derivation paths makes any option, assertion or module error fail the check at evaluation.
  evaluated = builtins.unsafeDiscardStringContext (
    nixos.config.system.build.toplevel.drvPath + darwin.config.system.build.toplevel.drvPath
  );
  flakeText = builtins.readFile (tpl.path + "/flake.nix");
  # The pins of the template and of this flake's check input must be the same string: the check evaluates the template with this flake's
  # nix-darwin, so a drift would leave the template's own pin untested.
  refOf = text: builtins.head (builtins.match ".*nix-darwin\\.url = \"([^\"]*)\".*" text);
  ownFlake = builtins.readFile ../flake.nix;
  # Every mail address and host name in the template is example.org, and every home directory is the placeholder user's.
  addresses = lib.concatLists (
    builtins.filter builtins.isList (builtins.split "[A-Za-z0-9._-]+@([A-Za-z0-9.-]+)" flakeText)
  );
  homes = lib.concatLists (
    builtins.filter builtins.isList (builtins.split "(/Users|/home)/([A-Za-z0-9._-]+)" flakeText)
  );
  foreignDomains = builtins.filter (
    d: !(d == "example.org" || lib.hasSuffix ".example.org" d)
  ) addresses;
  foreignHomes = builtins.filter (
    h:
    !(builtins.elem h [
      "/Users"
      "/home"
      "user"
    ])
  ) homes;
  # What the units hold: the NixOS unit and the launchd agent carry paths and no secret value.
  unitText = builtins.unsafeDiscardStringContext (
    builtins.toJSON nixos.config.systemd.services.xmpp-agent.serviceConfig
  );
  plistText = builtins.unsafeDiscardStringContext (
    builtins.toJSON darwin.config.launchd.user.agents.xmpp-agent.serviceConfig
  );
in
{
  # Both hosts evaluate with the real modules, the binary accepts the file each renders, and neither holds a secret.
  template-default =
    pkgs.runCommand "xmpp-agent-template-default" { nativeBuildInputs = [ pkgs.jq ]; }
      ''
        echo ${evaluated} > /dev/null
        export XAT_PASSWORD=placeholder XAT_CWD="$PWD"
        ${package}/bin/xmpp-agent --check-config --config ${toml nixos} | grep -q 'config ok'
        ${package}/bin/xmpp-agent --check-config --config ${toml darwin} | grep -q 'config ok'
        ! grep -q 'placeholder' ${toml nixos} ${toml darwin}
        grep -q '^password_file = ' ${toml nixos}
        grep -q '^password_file = ' ${toml darwin}
        # No secret in the unit or in the plist: no environment variable for the password, no password field.
        echo '${unitText}' > unit.json
        echo '${plistText}' > plist.json
        ! grep -q 'XAT_PASSWORD' unit.json plist.json
        ! grep -qi 'placeholder' unit.json plist.json
        ! grep -qi '"password' plist.json
        touch "$out"
      '';

  # A template is public: placeholder names only, a public URL, and the pins the check can see.
  template-hygiene =
    assert lib.assertMsg (lib.hasInfix "github:kauki-labs/xmpp-agent-tools" flakeText)
      "the template must pull this flake from its public URL";
    assert lib.assertMsg (addresses != [ ]) "the template must hold example.org addresses";
    assert lib.assertMsg (
      foreignDomains == [ ]
    ) "every address in the template must be at example.org: ${builtins.toJSON foreignDomains}";
    assert lib.assertMsg (foreignHomes == [ ])
      "every home directory in the template must be the placeholder user's: ${builtins.toJSON foreignHomes}";
    assert lib.assertMsg (refOf flakeText == refOf ownFlake)
      "the template's nix-darwin pin must equal the check input's: ${refOf flakeText} against ${refOf ownFlake}";
    pkgs.runCommand "xmpp-agent-template-hygiene" { } "touch $out";
}
