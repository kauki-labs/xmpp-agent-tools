# Checks of the exported binary packages: each exists, names its main program, and starts. `--help` needs no config and no network.
{ pkgs, packages }:
let
  binaries = [
    "xmpp-agent"
    "xmpp-agent-provision"
  ];
  check =
    name:
    assert pkgs.lib.assertMsg (packages ? ${name}) "packages.${name} is not exported";
    let
      package = packages.${name};
    in
    assert pkgs.lib.assertMsg (
      (package.meta.mainProgram or null) == name
    ) "packages.${name} must set meta.mainProgram = \"${name}\"";
    pkgs.runCommand "xmpp-agent-tools-package-${name}" { } ''
      ${pkgs.lib.getExe package} --help > help.txt
      grep -q . help.txt
      touch $out
    '';
in
builtins.listToAttrs (
  map (name: {
    name = "package-${name}";
    value = check name;
  }) binaries
)
