# Rights service HTTP API

The rights service holds the XMPP admin credential and the rule for who may manage rooms. `xmpp-agent-rooms` calls it over HTTP and holds
no XMPP credential. The service is a separate piece and is not built here; this page is the contract both sides test against.

## Authentication

Every request carries `Authorization: Bearer <token>`. The token is bound to one caller JID. The service answers `401` when the token is
missing, malformed or unknown, and `403` when the caller is not a higher entity. The client never prints the token. It removes the token from any text the service sends back, also when the service echoes it with JSON escapes.

## Validation

The client checks every input before it sends a request, with the same rules as the provisioner's `room-create` and `room-assign`. The
service checks them again and answers `400` for a violation.

| Input | Rule |
| ----- | ---- |
| room name | matches `[a-z0-9][a-z0-9_]{0,31}` over the whole string, as the provisioner's `ROOM_RE`; a name starting with `org_` is refused |
| member JID | bare: one `@`, a non-empty local part, a non-empty domain, no `/`, no whitespace, no control character. The service accepts only agent accounts on its own domain: local part `bot-[a-z0-9]{1,32}` or `sbx-[a-z0-9]{1,40}-[0-9]{1,12}` |
| affiliation | `member` or `none` only; never `admin` or `owner` |

## `POST /v1/rooms`

Create a room, or report that it exists.

Request body: `{"name": "<name>"}`.

Response `200`: `{"room": "<name>@<muc host>", "created": true}`. `created` is `false` when the room already existed. The client accepts `room` only as `<name>@<host>` for the requested name, with a host that has no whitespace or control character.

## `POST /v1/rooms/{name}/members`

Set the affiliation of one member in a room.

Request body: `{"jid": "<bare jid>", "affiliation": "member"}`. `affiliation` is required (the provisioner CLI defaults to `member`; this API does not). Use `"none"` to remove the member.

Response `200`: exactly `{}`. A `200` with any other body is an error.

## Errors

An error response has a JSON body `{"error": "<text>"}`. The client shows the text only after it removes secrets from it.

| Status | Meaning | Client result |
| ------ | ------- | ------------- |
| `400` | invalid name or JID | `invalid` with the service text |
| `401` | bad or missing token | `unauthorized` |
| `403` | caller is not a higher entity | `forbidden` |
| `409` | conflict | `conflict` with the service text |
| `5xx` | service failure | `server` with the status |
| any other status, a malformed body, a timeout, a connection failure | unknown outcome | an error; never success |

A `200` whose body does not match the shape above is an error. The client fails closed. It reads at most 64 KiB of body, follows no redirect and ignores proxy environment variables, so the token goes only to the configured URL.

## Client settings

| Setting | Source | Default |
| ------- | ------ | ------- |
| rights service base URL | env `XAT_RIGHTS_URL`, or `rights_url` in the `--config` file; `https://`, or `http://` only for `127.0.0.1`, `::1` or `localhost` | none, required |
| bearer token | env `XAT_RIGHTS_TOKEN`, or `rights_token` in the `--config` file | none, required |
| request timeout | `timeout_secs` in the `--config` file | 10 |
| capabilities | env `XAT_CAPABILITIES`, a comma or space separated list, or `--capabilities`; the flag wins over the variable | none; `rooms` is required |

TLS is required: the bearer token and the answers must not cross a network in the clear, so the client refuses any other `http://` URL. The client trusts the bundled public web roots only; it does not read `SSL_CERT_FILE` or the system store, so a service behind a private CA needs a certificate from a public CA, or a loopback TLS-terminating proxy.

An environment variable overrides the same setting in the file. The file is read only when the `rooms` capability is granted.
