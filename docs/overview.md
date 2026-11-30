# Overview

```
XMPP client (any app) <-> XMPP server <-> xmpp_agent_client <-> harness over ACP (claude, codex, opencode, pi, omp)
                                              ^
                       xmpp-agent-rooms (room tools, capability gated) -> a rights service that holds the room rights
```

| Module | Job | State |
| ------ | --- | ----- |
| `xmpp_agent_common.redact` | Remove secrets from tool arguments, describe a tool call for chat, cut to a size. Redacts first, then cuts. | built, tested |
| `xmpp_agent_client.router` | Classify a message: prompt, client command (`/stop`, `/mode`), harness command, or a rejection. Unknown names are refused because a harness would take them as plain text. | built, tested |
| `xmpp_agent_client.approvals` | Tool approvals and dialogs through chat: only an approver's real JID answers, one decision per request, timeout and shutdown deny. | built, tested |
| ACP adapter, XMPP layer, session loop | Run the harness, relay text both ways, files, history, presence. | planned |
| `xmpp-agent` | The session loop in direct messages: a human on XMPP talks to one agent over ACP, approvals are answered in chat ([details](session-loop.md)). | built, tested against a fake chat and a scripted agent, and in an opt-in test against a throwaway Prosody; never run with a real model |
| `xmpp-agent-signing` | Pure verification of clear-signed messages from a human (rPGP): the key bound to the sender's JID is the only one tried; expiry, revocation, signing flag, SHA-256 floor, the room in the signed `to:` line and the signature creation time are checked; key files are owner-only and any bad file stops the load. The agent never signs. [Details](signed-messages.md). | built and tested; wired into the session loop of `xmpp-agent` (settings in [session-loop.md](session-loop.md#signed-messages)); the Prosody end-to-end test is not written |
| `xmpp-agent-directory` | The directory of rooms and accounts an agent can reach: a pure merge of live discovery (joined rooms, roster, room members) and a directory document. Live wins for presence and for `joined`; the document adds text and the rooms the agent has not joined. A member appears under a real JID only when the room shows it, otherwise as `room/nick`. The versioned [directory document](directory-document.md) is loaded from a file with a size limit and refused whole when bad. The read-only tools `directory_list`, `directory_whois` and `guide` run as `xmpp-agent mcp --directory FILE` (MCP on stdio, document only). With `live_snapshot` set, `xmpp-agent` writes its live picture (roster, presence, joined rooms) to an owner-only file that the tools read on every call ([details](directory-document.md)). The document may be a file or an `https://` URL (verified certificate, no redirect, size and time limits). The `mcpServers` entry for the harness is planned. | model, merge, loader, plain-text tools, MCP server and live snapshot built, tested |
| `xmpp-agent-rooms` | Room creation and assignment as a CLI and an MCP server, in a separate binary that only higher entities get. It holds no XMPP credential: it calls a rights service ([contract](rights-service-api.md)) with a bearer token, and does nothing unless `XAT_CAPABILITIES` contains `rooms`. | built, tested; never run against a real rights service |
| `xmpp-agent-provision` | Create sandbox, human and bot accounts and rooms on Prosody. [`Provisioner`] holds the operations (`create`, `add-human`, `add-bot`, `reconcile`, `room-create`, `room-assign`, `delete`) over the `Admin` trait; input is validated before any call, a failed run undoes what it did, and passwords come from a `Secrets` source and never print. A `FakeAdmin` records calls for tests; `XmppAdmin` is the real one over direct TLS. The `xmpp-agent-provision` binary has the subcommands, flags, JSON and exit codes of the infra `xmpp_provision.py`; the admin password comes from `XMPP_ADMIN_PASSWORD` or a file named by `XMPP_ADMIN_PASSWORD_FILE` that only its owner can read; `XMPP_DOMAIN` and, for `create`, `add-bot` and `reconcile`, `XMPP_ORG_GROUPS_FILE` have no default. | built, tested against a throwaway Prosody |

Facts every module relies on are in [experiments.md](experiments.md): the permission tool receives
`{tool_name, input, tool_use_id}` and answers `{"behavior":"allow","updatedInput":...}` or `{"behavior":"deny","message":...}`; a
dialog is answered through `updatedInput.answers`; `auto` mode cannot be gated; an unknown `/name` reaches the model as text.

`just test` runs the unit tests, `just mutate` the mutation check (`scripts/mutation-check.py`), `just scrub` the public-repo scrub.
