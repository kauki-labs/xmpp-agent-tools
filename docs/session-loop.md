# The session loop (DM mode and room mode)

`xmpp-agent` connects a human on XMPP to one coding agent over the official Agent Client Protocol (`agent-client-protocol`). It supports both interactive pairing (`chat_surface = "full"`) and quiet human-mimicking org workers (`chat_surface = "wrapper"` with the `comms` MCP server). Files, edits, reactions, history and OMEMO are out of scope for this version.

## Run

```sh
xmpp-agent --config agent.toml            # run
xmpp-agent --config agent.toml --check-config   # validate: exit 0 usable, 2 not
xmpp-agent --version
```

Exit codes: 0 clean stop, 1 a runtime failure (login refused, connection ended for good, the agent did not start), 2 a config that
cannot be used. `--check-config` also checks that `cwd` is a directory; it does not check that the agent command exists. Ctrl-C and
SIGTERM stop the loop, deny what waits and stop the agent.

## Config

A TOML file; an environment variable overrides the same key. An unknown key is an error, so a password written into the file is
refused. The password comes from `XAT_PASSWORD`, or from the file named by `password_file` / `XAT_PASSWORD_FILE`; there is no flag.

| Key | Env | Default |
| --- | --- | ------- |
| `jid` (bare) | `XAT_JID` | required |
| `password_file` | `XAT_PASSWORD`, `XAT_PASSWORD_FILE` | required |
| `server_host`, `server_port` | | SRV lookup of the JID's domain; port 5223 when only a host is set |
| `agent_command`, `agent_args` | | `claude-agent-acp`, none (shorthand for `[harness]` `command`/`args`) |
| `[harness]` (`name`, `transport`, `connect`, `command`, `args`, `env`, `auth_method`, `default_mode`, `blocked_commands`) | `XAT_HARNESS_CONNECT` | `transport = "stdio"`. Supports `stdio`, `unix` (`unix:///path`), and `tcp` (`tcp://host:port`) streams. `env` is passed verbatim to stdio harnesses (never `XAT_PASSWORD` / `XAT_PASSWORD_FILE`). `default_mode` refuses `bypassPermissions`, `auto`, and `dontAsk` |
| `chat_surface` (`full`, `wrapper`) | `XAT_CHAT_SURFACE` | `full`. `wrapper` silences routine tool calls and background prose from XMPP and injects the `comms` MCP server (`ask_advisor`, `escalate`, `discuss`) |
| `[wrapper]` (`escalation_target`, `advisors`, `ask_timeout_secs`, `max_posts_per_min`) | `XAT_WRAPPER_ESCALATION_TARGET`, `XAT_WRAPPER_ADVISORS`, `XAT_WRAPPER_ASK_TIMEOUT_SECS`, `XAT_WRAPPER_MAX_POSTS_PER_MIN` | none, `[]`, `300` (1..3600), `6` (1..600) |
| `cwd` | `XAT_CWD` | `.` |
| `allowed` (bare JIDs) | `XAT_ALLOWED` (comma or space separated) | required |
| `approvers` (bare JIDs, not empty) | `XAT_APPROVERS` | the allowed JIDs. An approver need not be allowed: they can only answer approvals |
| `approval_timeout_secs` | `XAT_APPROVAL_TIMEOUT_SECS` | 600, from 1 to 86400 |
| `agent_start_timeout_secs` | | 60, from 1 to 600: the time the agent has to open a session, at start and on `/new` |
| `log_path` | `XAT_LOG_PATH` | no log |
| `mode` | `XAT_MODE` | `default`. One of `default`, `acceptEdits`, `plan`; `bypassPermissions`, `auto` and `dontAsk` are refused because approvals cannot gate them. Applied via ACP `session/set_mode` on start and switchable live with `/mode <id>` |
| `control_room` (bare `org_` room JID, same rule as the rights service) | `XAT_CONTROL_ROOM` | none. Validated and carried; nothing reads it yet |
| `capabilities` (list of `rooms`, `directory`) | `XAT_CAPABILITIES` (comma or space separated, the variable `xmpp-agent-rooms` reads too) | none. An unknown name is refused. Each one adds an MCP server to the agent's session (see below) |
| `[directory]` `document` | `XAT_DIRECTORY_DOCUMENT` | none; required by the `directory` capability |
| `[rooms]` `config` | `XAT_ROOMS_CONFIG` | none; required by the `rooms` capability |
| `metrics_listen` (`IP:port`) | `XAT_METRICS_LISTEN` | none: no endpoint. A wildcard address (`0.0.0.0`, `::`), port 0, a host name and a bad value are refused ([Metrics](#metrics)) |
| `xmpp_proxy` (`HOST:PORT` or `http://HOST:PORT`) | `XAT_XMPP_PROXY` | none: connect directly. The XMPP connection goes through this HTTP CONNECT proxy, for a host with no network of its own (a sandy guest reaches the world through a relay on `127.0.0.1:3128`). Needs `server_host`, because no SRV lookup runs through a proxy, and a name with a space, `/`, `@`, `?`, `#` or a bracket is refused. A set but empty variable is refused, not read as no proxy. TLS and the certificate check still run end to end with the server. Another scheme, a user name or password in the value, a path, no port and port 0 are refused at load (exit 2), and the message never repeats the value. The value is not logged. A proxy that answers anything but 200 ends the start (exit 1) |

Unknown keys are refused at every level, `[directory]` and `[rooms]` included. `--check-config` validates all of them and exits 2 when one is bad.

**MCP servers.** `xmpp_agent::launch::mcp_servers_with_comms` turns the capabilities (and `wrapper` mode) into ACP `session/new` `mcpServers`: `directory` runs `xmpp-agent mcp --directory <document>`; `rooms` runs `xmpp-agent-rooms --config <config> --capabilities rooms mcp`; `wrapper` mode with a `stdio` harness adds `comms` running `xmpp-agent comms-mcp --socket <path>` backed by a `0700`-scoped host Unix domain socket (skipped for remote `unix` or `tcp` harness streams). No entry has an environment, and none carries a secret.

## Behaviour

- A message from a JID that is not allowed (or an advisor answering a pending `ask_advisor`) is ignored and logged. From an allowed JID it goes through the router: a prompt goes to
  the agent, `/stop` cancels the turn, `/new` starts a fresh session, `/resume <id>` loads an existing ACP session, `/mode [id]` shows or switches permission mode (refusing `bypassPermissions`, `auto`, `dontAsk`), `/model [id]` switches the `model` config option, `/status` and `/help` answer locally, a command the agent lists
  goes to it as text, anything else gets a one-line reply. Every command also accepts `!` or `//` instead of `/` (for example `!status`, `//help`) so XMPP clients such as Gajim do not intercept leading slashes.
- In `full` mode, the agent's text arrives as one message per turn, split at 3000 characters on a line boundary, plus one line per tool call formatted generically from ACP `kind`, `title`, and redacted safe `rawInput` fields (never file contents, diffs, tool output, or thoughts).
- In `wrapper` mode, routine tool calls and automated/background prose stay silent in XMPP (still logged/counted locally). The agent speaks deliberately through the `comms` MCP tools: `ask_advisor(to, context, question)` (allow-listed advisors, bounded timeout returning `silent_timeout`), `escalate(reason, detail)` (`reason` strictly in `spec-gap`, `ambiguity`, `unsolvable`, `blocker`), and `discuss(to, message)`. Approvals, fatal crashes, and direct human replies still surface without tool-call spam.
- A permission request carries its ACP `rawInput` into the approvals broker. Answer 1 allows once; answer 2 remembers the exact `(tool, rawInput)` call for the session so identical calls auto-allow while different inputs still prompt. Only an approver's real bare JID decides. `/stop` cancels waiting requests; timeouts deny and queue a follow-up prompt; answer 4 with a note passes the note only when the approver is also in `allowed`. The loop answers `allow_once` only; an agent offering no such option gets `cancelled`.
- The agent runs under `env -u XAT_PASSWORD -u XAT_PASSWORD_FILE`, so it does not inherit the account password. It does inherit the rest
  of the environment.
- A dead agent is reported once, with the end of its error output (redacted and cut); each allowed human who prompts it is told once that it is not running; prompts wait for `/new`. A reconnect of
  the XMPP layer is silent. A turn that ends in an error is reported as such.
- The operational log is one JSON object per line: starts, stops, approvals asked and decided, errors. It holds no message body and
  no secret.

## Room mode and hybrid (`both`) mode

`chat = "rooms"` (env `XAT_CHAT`) makes the agent work in the rooms of `join_rooms` instead of in direct messages. `chat = "both"` joins
every room in `join_rooms` and serves both direct messages and those rooms through one shared ACP session (suitable for single-client
remote harnesses such as a `sandy` Unix socket). The mode is chosen at start; there is no switch at run time, and a direct message is
ignored in `rooms` mode.

| Key | Env | Meaning |
| --- | --- | ------- |
| `chat` | `XAT_CHAT` | `dm` (default), `rooms`, or `both`. |
| `join_rooms` | `XAT_JOIN_ROOMS` | Bare room JIDs on the agent's domain or a subdomain. At least one in `rooms` or `both` mode. Joined at start and again after a reconnect. |
| `room_nick` | `XAT_ROOM_NICK` | The nickname in every room. Default: the local part of the agent's JID. |
| `room_rate_limit` | `XAT_ROOM_RATE_LIMIT` | Messages per minute per room that the agent takes. Default 6, 1 to 600. |
| `agent_turn_cap` | `XAT_AGENT_TURN_CAP` | Consecutive turns that `bot-*` and `sbx-*` accounts may start in a room until a human speaks. Under `require_signed_prompts` an unsigned message is not a human speaking. Default 2, 1 to 50. |

A bad value refuses to start (exit 2). There is no value for "unlimited".

Each room in `rooms` mode has its own loop: its own agent process and ACP session, its own approvals and turn queue. Two rooms never share
context, and `/stop`, `/new` and `/status` act on the room they are sent in. Everything the loop says goes to the room as a groupchat
message.

In `both` mode, one loop and one ACP session serve direct messages and every room in `join_rooms`. Replies, local commands, and approval
prompts route back to whichever channel originated the turn (groupchat for room turns, direct message with chat states for DM turns). Each
joined room keeps its own rate limit and agent turn cap, while room messages still follow the addressing and real-JID rules below.

Rules, in the order they apply to a message of a joined room:

1. The agent's own messages, edits (XEP-0308), other rooms and presences are ignored.
2. The sender's real JID must be known (a room that hides real JIDs leaves the agent silent, and the message is logged as ignored) and
   must be in `allowed` or `approvers`. Anyone else is ignored and logged.
3. An answer to a pending approval counts without a mention, but only from an approver and only while an approval is pending in that
   room. A bare `1` with nothing pending is dropped. A sender who is not an approver is told that only an approver can answer.
4. Any other message reaches the agent only when it names it (`nick: ...`, `nick, ...`, `nick ...` at the start, or `@nick` anywhere) or is
   a command of the bridge or of the harness. Plain text that does not name the agent, an unknown `/name` and a path such as `/etc/hosts`
   are dropped and never reach the model. A mention is taken off the front before the text is routed.
5. A human's message resets the count of consecutive turns that agent accounts started. A message from `bot-*` or `sbx-*` over
   `agent_turn_cap` is dropped until a human speaks, and a message over `room_rate_limit` in the last minute is dropped. Both are logged
   as `room limit` errors and answered with nothing.

`xmpp-agent` writes no chat states in a room. The live snapshot of the directory tools lists the joined rooms and their occupants.

## Signed messages

A human can sign a message with `gpg --clearsign` (the text is `to: <room JID>` and the message; in a one-to-one chat the target is the
agent's own bare JID). The rules of the check are in [signed-messages.md](signed-messages.md). Signing is optional: an unsigned message
from an allowed JID or an approver works as before unless a requirement below is on. The agent never signs.

| Key (`[signing]`) | Env | Meaning |
| ----------------- | --- | ------- |
| `keys` (table `jid = "/path"`) | `XAT_SIGNING_KEYS` (`jid=path` pairs, commas or spaces) | The armored public key of each human, in an owner-only file. Only a JID in `allowed` or `approvers`; absolute paths; one key per JID. The files are read at the start: a bad file, a revoked key or a file open to others stops it. |
| `window_secs` | `XAT_SIGNING_WINDOW_SECS` | A signed prompt may not be older than this. Default 300, 1 to 3600. |
| `skew_secs` | `XAT_SIGNING_SKEW_SECS` | A signature may be this far ahead of the agent's clock. Default 30, 1 to 300. |
| `require_signed_approvals` | `XAT_REQUIRE_SIGNED_APPROVALS` | `true` or `false` (default). An approver's answer without a valid signature is ignored and logged. Every approver needs a key: the start fails (exit 2) and names each approver without one. |
| `require_signed_prompts` | `XAT_REQUIRE_SIGNED_PROMPTS` | `true` or `false` (default). Text for the model without a valid signature is ignored and logged; `/stop`, `/new`, `/status` and `/help` still work. Every human in `allowed` needs a key: the start fails (exit 2) and names each one without a key. Agent accounts (`bot-*`, `sbx-*`) cannot sign, need no key, and can no longer prompt this agent. A signed harness command (for example `/model`) gets no marker line. |

What the loop does with a message that holds a signed block:

- It is checked against the key bound to the sender, the room it came in (or the agent's JID), the creation time of the signature and the
  memory of signatures seen. A refusal is a log line with the sender and a fixed reason (`bad-signature`, `no-key`, `wrong-room`, `too-old`,
  `too-new`, `replayed`, `malformed`, `key-expired`, `key-revoked`, `weak-hash`, `approval-without-id`), never the message, and nothing
  reaches the agent. A bad signature is never treated as unsigned.
- A signed answer to a request must be made after the agent asked: the agent writes down the time of each request itself, and the
  id is not needed for this check (a bare `1` answers the one request that waits). A capture from an earlier run, whose ids restarted,
  is refused (`too-old`).
- In a room a signed answer must name this agent, like a prompt (`helper: #a1 1`), so one signature cannot answer the requests of two
  agents that both have `#a1` waiting; an answer without the name is refused (`not-named`), and text that names another agent is
  chatter for this one. In a one-to-one chat the `to:` line names the agent. An unsigned answer is not affected: it works as before
  unless `require_signed_approvals` is on.
- A signature made before this process started is refused (`before-start`). The replay memory is not kept across a restart, and this
  closes that gap without state: nothing signed before the start counts.
- With `require_signed_approvals`, the agent asks the broker whether an unsigned text would answer a request (any text answers a
  question) and ignores it if so (`UnsignedRefused`, `approval`).
- A valid prompt reaches the model with the line `[signed by <jid>]` first; the JID is the one bound to the key. The loop adds the line,
  after the check. Text in any message, signed or not, that looks like it is changed so that it cannot pass for it.

## Metrics

Off by default. Set `metrics_listen` (for example `127.0.0.1:9464`) and the process serves `GET /metrics` there in the Prometheus text
format, and nothing else: another path gets 404, another method 405. There is no TLS and no authentication, so bind the loopback or the
mesh interface that the scraper reaches, never a public one. A wildcard address is refused at load, the IPv4-mapped form `::ffff:0.0.0.0` included. At most 16 connections are served at once; the rest are closed unanswered. The bound address is printed once on stderr at start. A port that cannot be bound ends the
start with exit 1: an agent that was meant to be watched does not run unwatched.

| Series | Type | Labels | Counts |
| ------ | ---- | ------ | ------ |
| `xmppagent_turns_started_total` | counter | `room` | prompts that reached the agent |
| `xmppagent_turns_ended_total` | counter | `room`, `stop_reason` | turns that ended; `stop_reason` is `end_turn`, `max_tokens`, `max_turn_requests`, `refusal`, `cancelled` or `other` |
| `xmppagent_approvals_asked_total` | counter | `room` | approvals asked of a human |
| `xmppagent_approvals_approved_total` | counter | `room` | decisions that allow |
| `xmppagent_approvals_denied_total` | counter | `room` | decisions that deny, for any reason but a timeout (a refusal, a stop, a shutdown) |
| `xmppagent_approvals_timed_out_total` | counter | `room` | approvals that nobody answered in time |
| `xmppagent_messages_dropped_total` | counter | `room`, `reason` | `not_addressed`, `sender_not_allowed` (a request to the agent from someone who may not talk to it, also in a room that hides the real JID; other chatter of such senders counts as `not_addressed`), `rate_limit`, `turn_cap`, `inbox_full` |
| `xmppagent_reconnects_total` | counter | none | completed reconnects of the chat connection, once for the process |
| `xmppagent_acp_exits_total` | counter | `room` | times the agent process ended, for any reason |
| `xmppagent_busy_sessions` | gauge | `room` | 1 while a turn is open, else 0 (one agent per room) |
| `xmppagent_comms_calls_total` | counter | `room`, `tool`, `outcome` | wrapper-mode `comms` MCP calls; `tool` is `ask_advisor`, `escalate` or `discuss`, `outcome` is `ok`, `refused`, `timeout` or `rate_limited` |

Labels are bounded. `room` is a room JID from `join_rooms`, as the settings spell it, and is absent in direct-message mode. `reason`
and `stop_reason` come from closed sets in the code; the stop reason is chosen by the agent, so any text outside the set counts as
`other`. A message body, a sender, a nickname and a secret are never a label. Every series is printed from the start at 0. A restart
resets the counters, which is what `rate()` expects.

Dashboards and alert rules are not part of this repository.

## Test against a real Prosody

`crates/xmpp-agent/tests/prosody.rs` runs the real binary against a throwaway Prosody with direct TLS and a throwaway CA, with the
scripted fake agent of the ACP crate, and a second XMPP client as the human. It is skipped unless `XAT_TEST_PROSODY_BIN` points at a
`prosody` binary (its `prosodyctl` sits next to it); `nix flake check` skips it.

```sh
XAT_TEST_PROSODY_BIN=/path/to/prosody cargo test -p xmpp-agent --test prosody -- --nocapture
```

Without the variable the test prints a `SKIPPED` line and tests nothing.

One test runs every step: the binary starts and answers `/status`; a prompt gets its answer and a tool line; a permission is approved
with 1 and another denied with 3; a stranger gets no reply; `/stop` cancels a turn; after a Prosody restart (the server is killed, so
both sides log in afresh; stream resumption is not tested) a new prompt still works; SIGTERM stops the binary with exit 0 and the operational log is complete. A second phase starts the binary again with Alice's public key and `require_signed_approvals`, and checks the signed messages against the real server: an unsigned prompt still works, a signed one arrives with the `[signed by …]` marker, a replay and a tampered copy are refused, an unsigned approval is ignored and a signed one is taken, and the log names each refusal without any signed text. GnuPG makes the key and the signatures when the test runs (real clock, no frozen vector), so `gpg` must be on `PATH`; the dev shell provides it. The XMPP crate's test uses the same
server setup. On macOS nixpkgs marks `prosody` as unsupported; see the comment at the top of the infra repo's
`scripts/prosody-dmrecord-test.sh` for the build flags.
