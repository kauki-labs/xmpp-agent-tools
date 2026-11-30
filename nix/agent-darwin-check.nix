# Checks of the xmpp-agent darwin module. nix-darwin is not an input of this flake, so the check declares the one option the module
# defines (`launchd.user.agents`), in the shape nix-darwin gives it. It is an evaluation: it needs no Mac and no network.
{
  inputs,
  pkgs,
  package,
  module,
  defaultModule,
}:
let
  lib = pkgs.lib;
  # `host` is the part of the nix-darwin configuration outside the module: `evaluated` sets the primary user, as a real host must.
  evaluatedFrom =
    mod: host: extra:
    lib.evalModules {
      modules = [
        (
          { lib, ... }:
          {
            options = {
              assertions = lib.mkOption {
                type = lib.types.listOf lib.types.attrs;
                default = [ ];
              };
              system.primaryUser = lib.mkOption {
                type = lib.types.nullOr lib.types.str;
                default = null;
              };
              launchd.user.agents = lib.mkOption {
                type = lib.types.attrsOf (
                  lib.types.submodule {
                    options.serviceConfig = lib.mkOption { type = lib.types.attrs; };
                  }
                );
                default = { };
              };
            };
            config._module.args.pkgs = pkgs;
          }
        )
        (
          assert lib.assertMsg (mod != null) "darwinModules.xmpp-agent is not exported";
          mod
        )
        {
          services.xmpp-agent = {
            enable = true;
            package = pkgs.writeShellScriptBin "xmpp-agent" "";
            jid = "agent@chat.example.org";
            passwordFile = "/Users/user/.config/xmpp-agent/password";
            cwd = "/Users/user/work";
            allowed = [ "alice@chat.example.org" ];
            approvers = [ "alice@chat.example.org" ];
            logPath = "/Users/user/Library/Logs/xmpp-agent.log";
          }
          // extra;
        }
        host
      ];
    };
  evaluatedOn = evaluatedFrom module;
  evaluated = evaluatedOn { system.primaryUser = "user"; };
  render = extra: (evaluated extra).config.services.xmpp-agent.settings;
  toml = extra: (pkgs.formats.toml { }).generate "agent.toml" (render extra);
  agentConfig = extra: (evaluated extra).config.launchd.user.agents.xmpp-agent.serviceConfig;
  # Store paths are cut to their name: the check must not build the stub package.
  describe = extra: builtins.unsafeDiscardStringContext (builtins.toJSON (agentConfig extra));
  failed = extra: builtins.filter (a: !a.assertion) (evaluated extra).config.assertions;
  messages = extra: builtins.toJSON (map (a: a.message) (failed extra));
  # Without a primary user nix-darwin refuses a per-user launchd agent; the module says so in its own words.
  messagesWithoutPrimaryUser = builtins.toJSON (
    map (a: a.message) (builtins.filter (a: !a.assertion) (evaluatedOn { } { }).config.assertions)
  );
  # `darwinModules.default` must give the same agent as importing `darwinModules.xmpp-agent`.
  agentVia =
    m:
    builtins.unsafeDiscardStringContext (
      builtins.toJSON
        (evaluatedFrom m { system.primaryUser = "user"; } { })
        .config.launchd.user.agents.xmpp-agent.serviceConfig
    );
  defaultGivesTheAgent =
    assert lib.assertMsg (defaultModule != null) "darwinModules.default is not exported";
    agentVia defaultModule == agentVia module;
  onUser = {
    system.primaryUser = "user";
  };
  agentNames = m: extra: builtins.attrNames (evaluatedFrom m onUser extra).config.launchd.user.agents;
in
{
  # The default and the single module can be imported together, and the default twice: one module key each, so no option is declared
  # twice.
  agent-darwin-default-module-with-singles =
    assert lib.assertMsg (defaultModule != null) "darwinModules.default is not exported";
    assert lib.assertMsg (
      agentNames {
        imports = [
          defaultModule
          module
          defaultModule
        ];
      } { } == [ "xmpp-agent" ]
    ) "darwinModules.default plus darwinModules.xmpp-agent must give exactly one launchd agent";
    pkgs.runCommand "xmpp-agent-darwin-default-module-with-singles" { } "touch $out";

  # Imported and not enabled, the default adds no launchd agent and no failed assertion.
  agent-darwin-default-module-inert =
    assert lib.assertMsg (defaultModule != null) "darwinModules.default is not exported";
    assert lib.assertMsg (
      agentNames defaultModule { enable = false; } == [ ]
    ) "darwinModules.default with the agent disabled must add no launchd agent";
    assert lib.assertMsg (
      builtins.filter (a: !a.assertion)
        (evaluatedFrom defaultModule onUser { enable = false; }).config.assertions == [ ]
    ) "darwinModules.default with the agent disabled must pass its assertions";
    pkgs.runCommand "xmpp-agent-darwin-default-module-inert" { } "touch $out";

  agent-darwin-default-module =
    assert lib.assertMsg defaultGivesTheAgent
      "darwinModules.default does not give the xmpp-agent launchd agent";
    pkgs.runCommand "xmpp-agent-darwin-default-module" { } "touch $out";

  agent-darwin-module =
    pkgs.runCommand "xmpp-agent-darwin-module" { nativeBuildInputs = [ pkgs.jq ]; }
      ''
        echo '${describe { }}' > agent.json
        jq -e '.ProgramArguments | length == 3 and (.[0] | test("xmpp-agent$")) and .[1] == "--config"' agent.json
        jq -e '.RunAtLoad == true and .KeepAlive == true' agent.json
        jq -e '.WorkingDirectory == "/Users/user/work"' agent.json
        echo '${describe { outputPath = "/Users/user/Library/Logs/xmpp-agent.out"; }}' > out.json
        jq -e '.StandardOutPath == "/Users/user/Library/Logs/xmpp-agent.out" and .StandardErrorPath == .StandardOutPath' out.json
        touch $out
      '';

  # The binary accepts the file the module writes, with the password file path, not a secret, in it.
  agent-darwin-settings = pkgs.runCommand "xmpp-agent-darwin-settings" { } ''
    export XAT_PASSWORD=placeholder XAT_CWD="$PWD"
    grep -q 'password_file = "/Users/user/.config/xmpp-agent/password"' ${toml { }}
    ${package}/bin/xmpp-agent --check-config --config ${toml { }} | grep -q 'config ok'
    touch $out
  '';

  # The launchd file is world-readable: it holds no secret, only paths, and a password file in the store is refused.
  agent-darwin-no-secret =
    pkgs.runCommand "xmpp-agent-darwin-no-secret" { nativeBuildInputs = [ pkgs.jq ]; }
      ''
        echo '${describe { }}' > agent.json
        ! grep -qi -e password agent.json
        ! grep -q 'EnvironmentVariables' agent.json
        echo '${messages { passwordFile = "${pkgs.hello}/share/password"; }}' > refused.json
        jq -e 'length >= 1 and (.[0] | test("password"))' refused.json
        echo '${messages { }}' > ok.json
        jq -e 'length == 0' ok.json
        touch $out
      '';

  # nix-darwin applies a per-user launchd agent to `system.primaryUser`: the module asserts it, with a message that names the option and
  # the stateVersion every nix-darwin configuration needs.
  agent-darwin-primary-user =
    pkgs.runCommand "xmpp-agent-darwin-primary-user" { nativeBuildInputs = [ pkgs.jq ]; }
      ''
        echo '${messagesWithoutPrimaryUser}' > unset.json
        jq -e 'length == 1 and (.[0] | test("system.primaryUser") and test("system.stateVersion"))' unset.json
        echo '${messages { }}' > set.json
        jq -e 'length == 0' set.json
        touch $out
      '';
}
