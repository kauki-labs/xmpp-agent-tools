# Directory document

A small JSON file the identity component hands to an agent at start. It lists rooms and accounts the agent may reach, including rooms it
has not joined (Prosody rooms are hidden from discovery). `xmpp-agent-directory` loads it with `load_path` or `load`
and merges it with live discovery: live data wins for presence and for whether a room is joined; the document adds its text and
the entries live discovery did not see.

```json
{
  "version": 1,
  "guide": "docs/guide.md",
  "entries": [
    { "kind": "room", "jid": "ops@rooms.chat.example.org", "about": "operations" },
    { "kind": "account", "jid": "bot-a1@chat.example.org" }
  ]
}
```

| Field | Rule |
| ----- | ---- |
| `version` | Required, the whole number `1`. Any other value, or none, is refused before the rest is read. |
| `guide` | Optional. One line of 1 to 500 characters, a path or URL the `guide` tool shows as a pointer. It is text: nothing fetches it. |
| `entries` | Optional, at most 1000. |
| `entries[].kind` | `room` or `account`. |
| `entries[].jid` | A bare JID `local@domain`, ASCII, at most 255 bytes, lowercased on load. No resource, port or second `@`. |
| `entries[].about` | Optional. One line of 1 to 200 characters. |

Unknown fields are refused, so a credential or token field cannot ride along unnoticed. A line of text has no control character.

## Refusals

The file is refused whole, never partly loaded. The error names the problem and its place and never repeats a value from the file.

| Error | Cause |
| ----- | ----- |
| `TooLarge` | More than 262144 bytes. A file is read at most that far plus one byte. |
| `Unreadable` | Not a regular file, or the OS refused; the error kind is named. |
| `Malformed` | Not UTF-8, not JSON, not an object, a wrong type, a missing field or an unknown field; with line and column. |
| `Version` | `version` missing, not a whole number, or not `1`. |
| `TooManyEntries` | More than 1000 entries. |
| `Entry(n)` | Entry `n` (from 0) has an unknown `kind`, a bad `jid` or a bad `about`. |
| `Duplicate(n)` | Entry `n` repeats the kind and JID of an earlier entry. A room and an account may share a JID. |
| `Guide` | `guide` is empty, too long or has a control character. |

## What an entry can show

An entry carries a kind, a JID, a line of text and what live discovery saw. The format has no field for a credential or a token. The
document is the identity component's statement of what the agent may know, so every JID in it is shown as given. A room member that
live discovery saw without a real JID stays `room@host/nick`.

Version 2 is a new file format. This crate reads version 1 only and refuses the rest.

## Serving it

`xmpp-agent mcp --directory FILE` loads the file and serves three read-only MCP tools on stdio: `directory_list` (optional `kind`:
`room`, `account` or `occupant`), `directory_whois` (`jid`) and `guide` (the built-in text, then `More guidance: <guide>` when the
document has one). The tool list is fixed and holds no room-creation tool; those are in `xmpp-agent-rooms`. A bad document stops the
start with exit code 2 and one line on stderr; stdout carries the protocol only. Until live discovery is wired in, every entry comes
from the document: rooms show as `not joined` and accounts as `unknown`.
