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
in
{
  # Both hosts evaluate with the real modules, the binary accepts the file each renders, and neither holds a secret.
  template-default = pkgs.runCommand "xmpp-agent-template-default" { } ''
    echo ${evaluated} > /dev/null
    export XAT_PASSWORD=placeholder XAT_CWD="$PWD"
    ${package}/bin/xmpp-agent --check-config --config ${toml nixos} | grep -q 'config ok'
    ${package}/bin/xmpp-agent --check-config --config ${toml darwin} | grep -q 'config ok'
    ! grep -q 'placeholder' ${toml nixos} ${toml darwin}
    grep -q '^password_file = ' ${toml nixos}
    grep -q '^password_file = ' ${toml darwin}
    touch "$out"
  '';

  # A template is public: placeholder names only, and the input names the repository a user would really add.
  template-hygiene =
    assert lib.assertMsg (lib.hasInfix "example.org" flakeText)
      "the template must use example.org values";
    assert lib.assertMsg (lib.hasInfix "github:kauki-labs/xmpp-agent-tools" flakeText)
      "the template must pull this flake from its public URL";
    assert lib.assertMsg (
      !(lib.hasInfix "/home/" (lib.replaceStrings [ "/home/user" ] [ "" ] flakeText))
    ) "the template must not hold a real home path";
    pkgs.runCommand "xmpp-agent-template-hygiene" { } "touch $out";
}
