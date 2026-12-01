# The options of the xmpp-agent modules and the agent.toml they render. The NixOS and the darwin module share this file, so the two
# cannot drift. A secret is never an option: the password is a file the operator names, read at run time.
{ lib, self }:
let
  messages = import ./messages.nix;
  inherit (lib) mkOption mkEnableOption types;
  stringList =
    description: example:
    mkOption {
      type = types.listOf types.str;
      default = [ ];
      inherit example description;
    };
in
{
  options = pkgs: {
    enable = mkEnableOption "the xmpp-agent chat client";

    package = mkOption {
      type = types.package;
      default =
        pkgs.xmpp-agent or self.packages.${pkgs.stdenv.hostPlatform.system}.xmpp-agent
          or (throw "${messages.noPackage "xmpp-agent" pkgs.stdenv.hostPlatform.system}; set services.xmpp-agent.package");
      defaultText = lib.literalExpression "pkgs.xmpp-agent or xmpp-agent-tools.packages.\${system}.xmpp-agent";
      description = "The xmpp-agent package.";
    };

    jid = mkOption {
      type = types.str;
      example = "agent@chat.example.org";
      description = "The bare JID of the agent's account.";
    };

    passwordFile = mkOption {
      type = types.str;
      example = "/run/secrets/xmpp-agent-password";
      description = ''
        The file with the account's password. An absolute path outside the Nix store. The module never reads it and
        never copies it into the store.
      '';
    };

    serverHost = mkOption {
      type = types.nullOr types.str;
      default = null;
      description = "The XMPP server host. The domain of the JID when null.";
    };

    serverPort = mkOption {
      type = types.nullOr types.port;
      default = null;
      description = "The XMPP direct-TLS port. The agent's default (5223) when null.";
    };

    agentCommand = mkOption {
      type = types.nullOr (types.either types.package types.str);
      default = null;
      example = lib.literalExpression "pkgs.claude-agent-acp";
      description = ''
        The coding agent to start: a package or a path. Not bundled. When null, the agent starts `claude-agent-acp` from its PATH.
        The agent process needs its own model login on the machine that runs it.
      '';
    };

    agentArgs = stringList "Arguments of the agent command." [ ];

    cwd = mkOption {
      type = types.str;
      example = "/var/lib/xmpp-agent/work";
      description = "The working directory of the coding agent. It must exist.";
    };

    allowed = stringList "Bare JIDs that may talk to the agent." [ "alice@chat.example.org" ];

    approvers = stringList "Bare JIDs that may approve tool use." [ "alice@chat.example.org" ];

    approvalTimeoutSecs = mkOption {
      type = types.nullOr (types.ints.between 1 86400);
      default = null;
      description = "Seconds an approval waits for an answer, 1 to 86400. The agent's default when null.";
    };

    logPath = mkOption {
      type = types.nullOr types.str;
      default = null;
      example = "/var/log/xmpp-agent/agent.log";
      description = "File for the operational log. None when null.";
    };

    chat = mkOption {
      type = types.nullOr (
        types.enum [
          "dm"
          "rooms"
        ]
      );
      default = null;
      description = "Where the agent talks to people: `dm` or `rooms`. The agent's default (`dm`) when null.";
    };

    joinRooms = stringList "Bare room JIDs the agent joins when `chat` is `rooms`." [
      "org_control@rooms.chat.example.org"
    ];

    signing = {
      keys = mkOption {
        type = types.attrsOf types.str;
        default = { };
        example = {
          "alice@chat.example.org" = "/etc/xmpp-agent/alice.pub.asc";
        };
        description = "Bare JID to the file with that person's OpenPGP public key. Signing is off while empty.";
      };
      windowSecs = mkOption {
        type = types.nullOr (types.ints.between 1 3600);
        default = null;
        description = "How old a signed message may be, in seconds, 1 to 3600. The agent's default when null.";
      };
      skewSecs = mkOption {
        type = types.nullOr (types.ints.between 1 300);
        default = null;
        description = "How far ahead of the agent's clock a signature may be, in seconds, 1 to 300. The agent's default when null.";
      };
      requireSignedApprovals = mkOption {
        type = types.nullOr types.bool;
        default = null;
        description = "Ignore an approval without a valid signature. Off in the agent when null.";
      };
      requireSignedPrompts = mkOption {
        type = types.nullOr types.bool;
        default = null;
        description = "Drop a prompt without a valid signature. Off in the agent when null.";
      };
    };

    directory.document = mkOption {
      type = types.nullOr types.str;
      default = null;
      description = "The directory document the agent's directory tools read: a JSON file path or an https URL.";
    };

    xmppProxy = mkOption {
      type = types.nullOr types.str;
      default = null;
      example = "127.0.0.1:3128";
      description = ''
        An HTTP CONNECT proxy the XMPP connection goes through, `HOST:PORT` or `http://HOST:PORT`, for a host with no network of its own
        (a sandy guest reaches the world through a relay on `127.0.0.1:3128`). Needs `serverHost`: no SRV lookup runs through a proxy.
        No user name or password: a value with one is refused. TLS and the certificate check still run end to end with the server.
        A direct connection when null.
      '';
    };

    metricsListen = mkOption {
      type = types.nullOr types.str;
      default = null;
      example = "127.0.0.1:9464";
      description = "Address of the metrics scrape endpoint. Off when null.";
    };
  };

  # The agent.toml as data. `passwordPath` is where the password file is when the unit runs. Null values are left out, so the agent's
  # own defaults stand.
  settings =
    cfg: passwordPath:
    let
      set = lib.filterAttrs (_: v: v != null && v != [ ] && v != { });
      signing = set {
        keys = cfg.signing.keys;
        window_secs = cfg.signing.windowSecs;
        skew_secs = cfg.signing.skewSecs;
        require_signed_approvals = cfg.signing.requireSignedApprovals;
        require_signed_prompts = cfg.signing.requireSignedPrompts;
      };
    in
    set {
      jid = cfg.jid;
      password_file = passwordPath;
      server_host = cfg.serverHost;
      server_port = cfg.serverPort;
      agent_command =
        if cfg.agentCommand == null then
          null
        else if lib.isDerivation cfg.agentCommand then
          lib.getExe cfg.agentCommand
        else
          cfg.agentCommand;
      agent_args = cfg.agentArgs;
      cwd = cfg.cwd;
      allowed = cfg.allowed;
      approvers = cfg.approvers;
      approval_timeout_secs = cfg.approvalTimeoutSecs;
      log_path = cfg.logPath;
      chat = cfg.chat;
      join_rooms = cfg.joinRooms;
      metrics_listen = cfg.metricsListen;
      xmpp_proxy = cfg.xmppProxy;
      inherit signing;
      directory = set { document = cfg.directory.document; };
    };

  # The agent.toml as a file. The modules and `lib.mkAgentConfig` both call this, so a consumer's own service gets the same file.
  # The option of the per-user modules (darwin, home-manager), declared once so their wording cannot drift. The NixOS unit logs to the journal.
  outputPath = lib.mkOption {
    type = lib.types.nullOr lib.types.str;
    default = null;
    example = "/home/user/.local/state/xmpp-agent/agent.out";
    description = "File for the process's standard output and error (start-up errors, panics). Discarded or left to the service manager when null. The agent's own log is `logPath`.";
  };

  file = pkgs: settings: (pkgs.formats.toml { }).generate "agent.toml" settings;

  # Refusals at evaluation time: a secret in the store, a relative path.
  assertions = cfg: [
    {
      assertion =
        lib.hasPrefix "/" cfg.passwordFile && !(lib.hasPrefix builtins.storeDir cfg.passwordFile);
      message = "xmpp-agent: passwordFile must be an absolute path outside the Nix store (a password file in the store is world-readable).";
    }
    {
      # what the agent accepts at load; the message never repeats the value, which may hold a password
      assertion =
        cfg.xmppProxy == null
        || (
          let
            rest = lib.removePrefix "http://" cfg.xmppProxy;
            parts = lib.splitString ":" rest;
            port = lib.last parts;
            host = lib.concatStringsSep ":" (lib.init parts);
          in
          !(lib.hasInfix "://" rest)
          && !(builtins.any (
            c:
            builtins.elem c [
              "@"
              "/"
              "?"
              "#"
              " "
              "\t"
              "\n"
              "\r"
            ]
          ) (lib.stringToCharacters rest))
          && builtins.length parts >= 2
          && host != ""
          && (
            if lib.hasPrefix "[" host then
              lib.hasSuffix "]" host && builtins.stringLength host > 2
            else
              !(lib.hasInfix ":" host)
          )
          && builtins.match "[1-9][0-9]*" port != null
          && builtins.stringLength port <= 5
          && lib.toInt port <= 65535
        );
      message = "xmpp-agent: xmppProxy is HOST:PORT or http://HOST:PORT, with no user name, password, path or other scheme.";
    }
    {
      assertion = cfg.xmppProxy == null || cfg.serverHost != null;
      message = "xmpp-agent: xmppProxy needs serverHost (no SRV lookup runs through a proxy).";
    }
  ];
}
