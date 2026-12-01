# The home-manager module of xmpp-agent: one agent for one user, a systemd user unit on Linux and a launchd agent on macOS. The options
# are the system modules' (`nix/agent-options.nix`), so the agent.toml is the same file. It runs nothing by itself: a user enables it.
# The password stays in the file the user names; the unit holds its path only.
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
  isDarwin = pkgs.stdenv.hostPlatform.isDarwin;
  command = "${lib.getExe cfg.package}";
  configFile = "${shared.file pkgs cfg.settings}";
in
{
  options.services.xmpp-agent = shared.options pkgs // {
    outputPath = mkOption {
      type = types.nullOr types.str;
      default = null;
      example = "/home/user/.local/state/xmpp-agent/agent.out";
      description = "File for the process's standard output and error (start-up errors, panics). The journal or launchd's default when null. The agent's own log is `logPath`.";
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
    assertions = shared.assertions cfg;

    systemd.user.services.xmpp-agent = lib.mkIf (!isDarwin) {
      Unit = {
        Description = "xmpp-agent, a chat client for a coding agent";
        Wants = [ "network-online.target" ];
        After = [ "network-online.target" ];
      };
      Service = {
        ExecStart = "${command} --config ${configFile}";
        WorkingDirectory = cfg.cwd;
        Restart = "on-failure";
        RestartSec = "5s";
        NoNewPrivileges = true;
      }
      // lib.optionalAttrs (cfg.outputPath != null) {
        StandardOutput = "append:${cfg.outputPath}";
        StandardError = "append:${cfg.outputPath}";
      };
      Install.WantedBy = [ "default.target" ];
    };

    launchd.agents.xmpp-agent = lib.mkIf isDarwin {
      enable = true;
      config = {
        ProgramArguments = [
          command
          "--config"
          configFile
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
