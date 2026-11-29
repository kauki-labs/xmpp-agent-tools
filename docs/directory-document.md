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

`xmpp-agent mcp --directory FILE [--snapshot FILE]` loads the file and serves three read-only MCP tools on stdio: `directory_list`
(optional `kind`: `room`, `account` or `occupant`), `directory_whois` (`jid`) and `guide` (the built-in text, then
`More guidance: <guide>` when the document has one). The tool list is fixed and holds no room-creation tool; those are in
`xmpp-agent-rooms`. A bad document stops the start with exit code 2 and one line on stderr; stdout carries the protocol only.

`--directory` is a file path or an `https://` URL. A URL is fetched once at start and checked like a file. The fetch:

- is HTTPS only: any other scheme, `http://` included, is refused and is never read as a path;
- verifies the certificate and the host name against the built-in public roots (a connection by IP address fails unless the certificate
  names it); no proxy from the environment is used;
- does not follow a redirect and accepts status 200 only;
- refuses a URL with a user name or password, and never prints the URL, because a query string may hold a secret: an error names the
  problem (`the server certificate or the TLS handshake was refused`, `the server answered with status 404, not 200`, ...);
- stops after 10 seconds for the whole call, and after 256 KiB of body whether or not the length was announced.

A bad document stops the start the same way for a URL as for a file: exit code 2, one line on stderr.

Without `--snapshot` every entry comes from the document: rooms show as `not joined` and accounts as `unknown`.

## Live snapshot

With `live_snapshot` set (file key, or `XAT_LIVE_SNAPSHOT`), the logged-in `xmpp-agent` reads its roster, follows presence and writes
what it sees to that file: on every change, and every 30 seconds so that a reader can tell a quiet writer from a dead one. The
MCP process reads the file again on every call and merges it over the document: live data wins for presence and for `joined`.

The file is JSON, replaced atomically (written to a new file next to it, then renamed), mode `0600`:

```json
{
  "version": 1,
  "at": 1760000000,
  "rooms": [{ "jid": "ops@rooms.chat.example.org", "members": [{ "nick": "ann", "real_jid": "ann@chat.example.org", "online": true }] }],
  "roster": [{ "jid": "bot-a1@chat.example.org", "online": true }]
}
```

`real_jid` is there only when the room showed it; a member without one is listed as `room@host/nick` and never under a real JID.
The reader refuses, and then uses the document alone, a file that:

- is not a regular file, is a symbolic link, or can be read or written by group or other;
- is over 1 MiB, is not JSON of schema version 1, has an unknown field or one bad JID (nothing is partly loaded);
- is older than 120 seconds or more than 60 seconds in the future (`at` is seconds since 1970).

Each answer then ends with `note: no live data: <reason>`; the reason names the problem and never a value from the file.
No network port is involved: the two processes share a file, and its mode keeps other users out.

`xmpp-agent` joins no room today (it works in direct messages), so the snapshot lists the roster and the presence of its
contacts. Rooms and occupants appear once the client joins rooms. Prosody rooms the agent has not joined come from the document.
