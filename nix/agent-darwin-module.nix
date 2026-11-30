# The nix-darwin module of xmpp-agent. It runs nothing by itself: a host enables it. The agent is a launchd user agent: it runs as the
# logged-in user, where the coding agent's model login lives. The plist holds paths only; the password stays in the file the operator names.
{ self }:
{
  config,
  lib,
  pkgs,
  ...
}:
let
  cfg = config.services.xmpp-agent;
  shared = import ./agent-options.nix { inherit lib self; };
  inherit (lib) mkOption types;
in
{
  options.services.xmpp-agent = shared.options pkgs // {
    outputPath = mkOption {
      type = types.nullOr types.str;
      default = null;
      example = "/Users/user/Library/Logs/xmpp-agent.out";
      description = "File for the process's standard output and error (start-up errors, panics). Discarded when null. The agent's own log is `logPath`.";
    };

    settings = mkOption {
      type = types.attrs;
      readOnly = true;
      internal = true;
      description = "The agent.toml as data. The password path is the option's value.";
      default = shared.settings cfg cfg.passwordFile;
    };
  };

  config = lib.mkIf cfg.enable {
    assertions = shared.assertions cfg ++ [
      {
        # nix-darwin runs activation as root and applies a per-user launchd agent to this user.
        assertion = config.system.primaryUser != null;
        message = "xmpp-agent: set system.primaryUser to the user that runs the agent (nix-darwin applies a per-user launchd agent to it). A nix-darwin configuration also needs system.stateVersion.";
      }
    ];

    launchd.user.agents.xmpp-agent = {
      serviceConfig = {
        ProgramArguments = [
          (lib.getExe cfg.package)
          "--config"
          "${(pkgs.formats.toml { }).generate "agent.toml" cfg.settings}"
        ];
        WorkingDirectory = cfg.cwd;
        RunAtLoad = true;
        KeepAlive = true;
        ProcessType = "Background";
      }
      // lib.optionalAttrs (cfg.outputPath != null) {
        StandardOutPath = cfg.outputPath;
        StandardErrorPath = cfg.outputPath;
      };
    };
  };
}
