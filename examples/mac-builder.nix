# A nix-darwin module for a Mac that runs xmpp-agent all the time: the agent starts at login and restarts when it ends, and the
# host does not sleep. Import it next to `xmpp-agent-tools.darwinModules.default`. Placeholder values: replace them.
{
  services.xmpp-agent = {
    enable = true;
    jid = "agent@chat.example.org";
    # A file you create out of band, mode 0400. The module never reads it and never copies it into the store.
    passwordFile = "/Users/user/.config/xmpp-agent/password";
    allowed = [ "alice@chat.example.org" ];
    approvers = [ "alice@chat.example.org" ];
    cwd = "/Users/user/work";
    logPath = "/Users/user/Library/Logs/xmpp-agent.log";
    outputPath = "/Users/user/Library/Logs/xmpp-agent.out";
  };

  # nix-darwin applies the per-user launchd agent to this user, who must be logged in (see "Login" in docs/mac-builder.md).
  system.primaryUser = "user";
  system.stateVersion = 6;

  # Keep the host awake. Sleep stops the agent and drops the chat connection.
  power.sleep.computer = "never";
  power.sleep.display = "never";
  # Start again after a power cut or a freeze.
  power.restartAfterPowerFailure = true;
  power.restartAfterFreeze = true;
}
