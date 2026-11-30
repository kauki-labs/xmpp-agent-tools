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

  # The agent.toml, as a file in the store, from option values (`jid`, `passwordFile`, `cwd` ... as in the modules).
  # `passwordPath` is where the password file is when the service runs. It fails on what the modules refuse: a password file in the
  # Nix store or a relative path, and a value outside the option's type or bounds.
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
              inherit config;
              _module.args.pkgs = pkgs;
            }
          ];
        }).config;
      failed = builtins.filter (a: !a.assertion) ((shared pkgs).assertions cfg);
    in
    assert lib.assertMsg (failed == [ ]) (lib.concatMapStringsSep "; " (a: a.message) failed);
    (shared pkgs).file pkgs ((shared pkgs).settings cfg passwordPath);
}
