# Run the agent on a Mac builder host

The agent runs as a launchd user agent from `darwinModules.xmpp-agent`. launchd starts it at login and restarts it when it
ends (`RunAtLoad`, `KeepAlive`). After a restart of the Mac it runs again once its user is logged in (see Login). The example below also stops the host sleeping and
restarts it after a power cut or a freeze. The values are placeholders (`example.org`, `user`): replace them. The file is
`examples/mac-builder.nix`; the flake check `mac-builder-example` fails when this page and that file differ.

```nix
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
```

## Apply it

1. Create the password file as the user that runs the agent: `install -d -m 0700 ~/.config/xmpp-agent`, then
   `install -m 0600 /dev/null ~/.config/xmpp-agent/password`, write the password into it with your editor, then
   `chmod 0400 ~/.config/xmpp-agent/password`. Do not put the password in the Nix configuration.
2. Create the directories the example names: the `cwd`, and the folder of `logPath` and `outputPath`.
3. Add the module to your nix-darwin flake, next to the agent module:
   `modules = [ xmpp-agent-tools.darwinModules.default ./mac-builder.nix ];`
   Use `nix flake init -t github:kauki-labs/xmpp-agent-tools` for a whole starting flake.
4. Apply it: `sudo darwin-rebuild switch --flake .#<host>`.
5. Check: `launchctl print gui/$(id -u)/org.nixos.xmpp-agent | head`, then send the agent a message from an `allowed` JID.

## Login

A launchd user agent runs in the login session of its user. After a restart, the agent starts when that user logs in, so
enable automatic login for the user on a host nobody logs in to (System Settings, Users and Groups). Automatic login does not
work with FileVault: on such a host the disk must be unlocked at the keyboard after each restart.

## What was verified

- The example evaluates against `darwinModules.default` and nix-darwin on `aarch64-darwin`, and evaluates to a derivation path
  (flake check `mac-builder-example`; the toplevel is not built). The check asserts that sleep is off, the agent starts at load and restarts, the plist
  holds no password, and this page contains the example verbatim.
- The template check runs `xmpp-agent --check-config` on the file the darwin module renders, with a placeholder password in the
  environment. It does not run it on the `password_file` path alone.

## What was not verified

- No Mac applied this configuration. CI evaluates it and does not build it on darwin.
- The restart after a power cut, the login behaviour and the effect of `power.sleep` on a real host: the operator checks them
  after the first apply (`pmset -g | grep -E 'sleep|autorestart'`).
- No check runs the agent on the rendered `password_file` path alone (issue #108).
