# The shape of the flake's outputs: every output, per name and per system, and the one table of them in docs/nix.md. A new output, a
# renamed one or a missing system fails here until the table says so. It is an evaluation: no build, no VM, no network.
{ pkgs, outputs }:
let
  lib = pkgs.lib;
  systems = [
    "aarch64-darwin"
    "aarch64-linux"
    "x86_64-darwin"
    "x86_64-linux"
  ];
  names = set: lib.sort lib.lessThan (builtins.attrNames set);
  sameSet = a: b: names (lib.genAttrs a (_: null)) == names (lib.genAttrs b (_: null));

  # What the flake exports. `perSystem` outputs have these names on every system; the others have these names once.
  perSystem = {
    packages = [
      "default"
      "xmpp-agent"
      "xmpp-agent-provision"
      "xmpp-agent-rights"
    ];
    apps = [ "audit" ];
    devShells = [ "default" ];
    # flake-parts declares these two and leaves them empty: no output of ours, and nothing may appear in them unannounced.
    legacyPackages = [ ];
    checks = null; # the names change with every check: only the systems are fixed
  };
  flat = {
    overlays = [ "default" ];
    nixosModules = [
      "default"
      "xmpp-agent"
      "xmpp-agent-rights"
    ];
    darwinModules = [
      "default"
      "xmpp-agent"
    ];
    homeManagerModules = [ "xmpp-agent" ];
    lib = [
      "agentOptions"
      "mkAgentConfig"
    ];
    templates = [ "default" ];
    nixosConfigurations = [ ];
  };
  # `formatter` is one derivation per system.
  topLevel = names perSystem ++ names flat ++ [ "formatter" ];

  problems =
    lib.optional (names outputs != lib.sort lib.lessThan topLevel)
      "top-level outputs are ${builtins.toJSON (names outputs)}, expected ${builtins.toJSON (lib.sort lib.lessThan topLevel)}"
    ++ lib.concatLists (
      lib.mapAttrsToList (
        set: expected:
        lib.optional (!(outputs ? ${set})) "${set} is missing"
        ++ lib.optionals (outputs ? ${set}) (
          lib.optional (names outputs.${set} != systems)
            "${set} has systems ${builtins.toJSON (names outputs.${set})}, expected ${builtins.toJSON systems}"
          ++ lib.optionals (expected != null) (
            lib.concatMap (
              system:
              lib.optional
                (outputs.${set} ? ${system} && !(sameSet (builtins.attrNames outputs.${set}.${system}) expected))
                "${set}.${system} has ${
                  builtins.toJSON (builtins.attrNames outputs.${set}.${system})
                }, expected ${builtins.toJSON expected}"
            ) systems
          )
        )
      ) perSystem
    )
    ++ lib.optional (
      !(outputs ? formatter && names outputs.formatter == systems)
    ) "formatter must exist for every system"
    ++ lib.concatLists (
      lib.mapAttrsToList (
        set: expected:
        lib.optional (outputs ? ${set} && !(sameSet (builtins.attrNames outputs.${set}) expected))
          "${set} has ${
            builtins.toJSON (builtins.attrNames outputs.${set})
          }, expected ${builtins.toJSON expected}"
      ) flat
    );

  # The table in docs/nix.md: one row per output, in the form the table uses (`set.<system>.name` for the per-system ones).
  expectedRows =
    lib.concatLists (
      lib.mapAttrsToList (
        set: expected:
        if expected == null then [ "${set}.<system>.<name>" ] else map (n: "${set}.<system>.${n}") expected
      ) perSystem
    )
    ++ [ "formatter.<system>" ]
    ++ lib.concatLists (lib.mapAttrsToList (set: expected: map (n: "${set}.${n}") expected) flat);
  # The platforms the table must give for each row, by row name. The check compares the cell, so a row that claims more or less than this
  # fails; an output added to the flake needs its platform stated here as well as in the table.
  fourSystems = "All four systems";
  platformOf = {
    "packages.<system>.xmpp-agent" = fourSystems;
    "packages.<system>.xmpp-agent-provision" = fourSystems;
    "packages.<system>.xmpp-agent-rights" = fourSystems;
    "packages.<system>.default" = fourSystems;
    "apps.<system>.audit" = fourSystems;
    "devShells.<system>.default" = fourSystems;
    "checks.<system>.<name>" = fourSystems;
    "formatter.<system>" = fourSystems;
    "overlays.default" = "Any `pkgs` on the four systems";
    "nixosModules.default" = "NixOS, nix-darwin";
    "darwinModules.default" = "NixOS, nix-darwin";
    "nixosModules.xmpp-agent" = "NixOS (Linux)";
    "nixosModules.xmpp-agent-rights" = "NixOS (Linux)";
    "darwinModules.xmpp-agent" = "nix-darwin (macOS)";
    "homeManagerModules.xmpp-agent" = "home-manager on Linux and macOS";
    "lib.agentOptions" = "Any `pkgs`";
    "lib.mkAgentConfig" = "Any `pkgs`";
    "templates.default" = "NixOS x86_64, nix-darwin aarch64 or x86_64";
  };
  docLines = lib.splitString "\n" (builtins.readFile ../docs/nix.md);
  # Rows of the first table: `| Output | What | Platforms |`, then `| ... | ... | ... |`.
  takeWhile =
    pred: list:
    (builtins.foldl'
      (
        state: x:
        if state.done || !(pred x) then
          state // { done = true; }
        else
          state // { acc = state.acc ++ [ x ]; }
      )
      {
        done = false;
        acc = [ ];
      }
      list
    ).acc;
  headerAt = lib.lists.findFirstIndex (
    l: lib.hasPrefix "| Output | What | Platforms |" l
  ) null docLines;
  tableRows =
    if headerAt == null then [ ] else takeWhile (l: lib.hasPrefix "|" l) (lib.drop headerAt docLines);
  cells =
    row: map lib.trim (lib.splitString " | " (lib.removeSuffix " |" (lib.removePrefix "| " row)));
  rowNames =
    row:
    map (t: builtins.elemAt t 0) (
      builtins.filter builtins.isList (builtins.split "`([^`]*)`" (builtins.head (cells row)))
    );
  documented = lib.concatMap rowNames (lib.drop 1 tableRows);
  # Every documented name with the platforms cell of its row.
  documentedPlatforms = lib.concatMap (
    row:
    map (n: {
      name = n;
      platforms = builtins.elemAt (cells row) 2;
    }) (rowNames row)
  ) (lib.drop 1 tableRows);
  wrongPlatforms = builtins.filter (
    d: (platformOf.${d.name} or null) != null && platformOf.${d.name} != d.platforms
  ) documentedPlatforms;
  shapeOfRows =
    lib.optional (tableRows == [ ]) "docs/nix.md has no `| Output | What | Platforms |` table"
    ++ map (n: "docs/nix.md does not list `${n}`") (lib.subtractLists documented expectedRows)
    ++ map (
      d:
      "docs/nix.md gives `${d.name}` the platforms \"${d.platforms}\", expected \"${platformOf.${d.name}}\""
    ) wrongPlatforms
    ++ map (n: "platformOf has no entry for `${n}`") (
      lib.subtractLists (builtins.attrNames platformOf) expectedRows
    )
    ++ map (n: "platformOf has `${n}`, which the flake does not export") (
      lib.subtractLists expectedRows (builtins.attrNames platformOf)
    )
    ++ lib.optional (
      builtins.length (lib.unique documented) != builtins.length documented
    ) "docs/nix.md lists an output twice"
    ++ map (n: "docs/nix.md lists `${n}`, which the flake does not export") (
      lib.subtractLists expectedRows documented
    )
    ++ lib.concatMap (
      row:
      lib.optional (
        builtins.length (cells row) != 3 || lib.any (c: c == "") (cells row)
      ) "docs/nix.md row has no platform or no description: ${row}"
    ) (lib.drop 1 tableRows);
in
{
  outputs-shape =
    assert lib.assertMsg (problems == [ ]) (lib.concatStringsSep "; " problems);
    assert lib.assertMsg (shapeOfRows == [ ]) (lib.concatStringsSep "; " shapeOfRows);
    pkgs.runCommand "xmpp-agent-outputs-shape" { } "touch $out";
}
