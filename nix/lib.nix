# The library output: the option set and the agent.toml of the modules, for a consumer that wires its own service (a container, a
# microVM, another init system). It is the code the modules run, so the two cannot drift.
{ self }:
let
  shared =
    pkgs:
    import ./agent-options.nix {
      inherit (pkgs) lib;
      inherit self;
    };
in
{
  # The options of `services.xmpp-agent` (without the module's `settings` and platform options), as an attribute set of `mkOption`s.
  agentOptions = pkgs: (shared pkgs).options pkgs;

  # The agent.toml, as a file in the store, from option values (`jid`, `cwd` ... as in the modules, but not `passwordFile`).
  # `passwordPath` is where the password file is when the service runs, and it is the option `passwordFile`: one value, so the checks
  # below see the path the file holds. It fails on what the modules refuse: a password file in the Nix store or a relative path, a
  # value outside the option's type or bounds, and an unknown key.
  mkAgentConfig =
    {
      pkgs,
      passwordPath,
      config,
    }:
    let
      inherit (pkgs) lib;
      options = (shared pkgs).options pkgs;
      cfg =
        (lib.evalModules {
          modules = [
            {
              inherit options;
              config = config // {
                passwordFile = passwordPath;
              };
            }
          ];
        }).config;
      failed = builtins.filter (a: !a.assertion) ((shared pkgs).assertions cfg);
    in
    assert lib.assertMsg (
      !(config ? passwordFile)
    ) "lib.mkAgentConfig takes the password file as passwordPath, not in config";
    assert lib.assertMsg (failed == [ ]) (lib.concatMapStringsSep "; " (a: a.message) failed);
    (shared pkgs).file pkgs ((shared pkgs).settings cfg passwordPath);
}
