# Checks of `homeManagerModules.xmpp-agent`: a per-user agent, a systemd user unit on Linux and a launchd agent on macOS, from one set of
# options. home-manager is an input of this flake for these checks only. All are evaluations: they need no VM, no Mac and no network.
{
  inputs,
  pkgs,
  package,
  module,
}:
let
  lib = pkgs.lib;
  hostSystem = pkgs.stdenv.hostPlatform.system;
  linuxSystem = lib.replaceStrings [ "darwin" ] [ "linux" ] hostSystem;
  darwinSystem = "aarch64-darwin";
  mod =
    assert lib.assertMsg (module != null) "homeManagerModules.xmpp-agent is not exported";
    module;

  values = home: {
    enable = true;
    package = pkgs.writeShellScriptBin "xmpp-agent" "";
    jid = "agent@chat.example.org";
    passwordFile = "${home}/.config/xmpp-agent/password";
    cwd = "${home}/work";
    allowed = [ "alice@chat.example.org" ];
    approvers = [ "alice@chat.example.org" ];
    logPath = "${home}/.local/state/xmpp-agent/agent.log";
  };
  # One home-manager configuration per platform. `extra` replaces or adds agent options.
  homeOn =
    system: extra:
    let
      home = if lib.hasSuffix "darwin" system then "/Users/user" else "/home/user";
    in
    inputs.home-manager.lib.homeManagerConfiguration {
      pkgs = import inputs.nixpkgs { inherit system; };
      modules = [
        mod
        {
          home = {
            username = "user";
            homeDirectory = home;
            stateVersion = "25.11";
          };
          services.xmpp-agent = values home // extra;
        }
      ];
    };
  linuxHome = homeOn linuxSystem { };
  darwinHome = homeOn darwinSystem { };

  # Store paths are cut to their name: the checks must not build the stub package.
  json = value: builtins.unsafeDiscardStringContext (builtins.toJSON value);
  linuxUnit = linuxHome.config.systemd.user.services.xmpp-agent;
  darwinAgent = darwinHome.config.launchd.agents.xmpp-agent;
  # home-manager refuses a configuration with a failed assertion as soon as its `config` is read, so a refusal is an evaluation failure.
  refuses =
    extra:
    !(builtins.tryEval (builtins.deepSeq (homeOn linuxSystem extra).config.home.homeDirectory true))
    .success;
  # The agent.toml data does not depend on the platform: the same options give the same keys, only the paths differ by the home.
  settingsOf = hm: hm.config.services.xmpp-agent.settings;
  toml = (pkgs.formats.toml { }).generate "agent.toml" ((settingsOf linuxHome) // { });
in
{
  home-manager-linux-unit =
    pkgs.runCommand "xmpp-agent-home-manager-linux-unit" { nativeBuildInputs = [ pkgs.jq ]; }
      ''
        echo '${json linuxUnit}' > unit.json
        jq -e '.Service.ExecStart | join(" ") | test("xmpp-agent --config ")' unit.json
        jq -e '.Install.WantedBy == ["default.target"]' unit.json
        jq -e '.Service.WorkingDirectory == "/home/user/work"' unit.json
        jq -e '.Service.Restart == "on-failure"' unit.json
        echo '${json (linuxHome.config.launchd.agents or { })}' > launchd.json
        jq -e 'has("xmpp-agent") | not' launchd.json
        touch $out
      '';

  home-manager-darwin-agent =
    pkgs.runCommand "xmpp-agent-home-manager-darwin-agent" { nativeBuildInputs = [ pkgs.jq ]; }
      ''
        echo '${json darwinAgent}' > agent.json
        jq -e '.enable == true' agent.json
        jq -e '.config.ProgramArguments | length == 3 and (.[0] | test("xmpp-agent$")) and .[1] == "--config"' agent.json
        jq -e '.config.RunAtLoad == true and .config.KeepAlive == true' agent.json
        jq -e '.config.WorkingDirectory == "/Users/user/work"' agent.json
        echo '${json (darwinHome.config.systemd.user.services or { })}' > units.json
        jq -e 'has("xmpp-agent") | not' units.json
        touch $out
      '';

  # Both platforms render the same keys: only the paths of the home differ.
  home-manager-same-settings =
    assert lib.assertMsg (
      builtins.attrNames (settingsOf linuxHome) == builtins.attrNames (settingsOf darwinHome)
    ) "the Linux and the macOS agent must render the same agent.toml keys";
    pkgs.runCommand "xmpp-agent-home-manager-same-settings" { } "touch $out";

  # The binary accepts the file, and the file holds the path of the password file, never a secret.
  home-manager-settings = pkgs.runCommand "xmpp-agent-home-manager-settings" { } ''
    export XAT_PASSWORD=placeholder XAT_CWD="$PWD"
    grep -q 'password_file = "/home/user/.config/xmpp-agent/password"' ${toml}
    ${package}/bin/xmpp-agent --check-config --config ${toml} | grep -q 'config ok'
    touch $out
  '';

  # A password file in the store is world-readable: refused, as in the system modules. Neither unit holds a secret.
  home-manager-no-secret =
    assert lib.assertMsg (!refuses { }) "the control configuration must evaluate";
    assert lib.assertMsg (refuses {
      passwordFile = "${pkgs.hello}/share/password";
    }) "a password file in the Nix store must be refused";
    assert lib.assertMsg (refuses {
      passwordFile = "relative/password";
    }) "a relative password file must be refused";
    pkgs.runCommand "xmpp-agent-home-manager-no-secret" { nativeBuildInputs = [ pkgs.jq ]; } ''
      echo '${json linuxUnit}' > unit.json
      ! grep -q 'XAT_PASSWORD=' unit.json
      touch $out
    '';
}
