# Signed messages from a human

Experiment E18 and issue 71 decide the design. This page describes the crate `xmpp-agent-signing`. The wiring into `xmpp-agent`
is a separate step and is not built yet.

A human can sign a message with `gpg --clearsign`. Signing is optional, and an unsigned message from an allowed JID keeps working.
A valid signature adds proof that does not depend on trusting the server. The agent never signs.

## The signed text

```
to: room@rooms.example
#a3 1
```

- `to:` is the room JID the message is sent in. The agent refuses any other value (replay into another room).
- The rest is the message. An approval carries the `#id` of the request the agent issued.
- The time is the signature creation time, which is part of the signed data. A signature without one is refused.

## What the agent checks

`verify(text, key, now)` accepts one clear-signed block and nothing around it, made with the key bound to the sender's JID and with
no other key:

| Check | Refusal |
| ----- | ------- |
| one block, no text before or after, one signature, a `to:` line and a body | `Malformed` |
| the signature matches the text and the signing key (primary or subkey) | `BadSignature` |
| the key may sign (key flags); the signature is not older than the key | `BadSignature` |
| the primary key and the signing subkey are not expired at `now` (newest self-signature decides) | `KeyExpired` |
| the key carries no revocation (checked when the key is loaded); the signing subkey carries none (any date) | `KeyRevoked` at load; `KeyRevoked` |
| the hash is SHA-256 or stronger | `WeakHash` |
| a creation time exists | `NoCreationTime` |

`check_fresh(signed, room, not_before, now, skew)` then checks the room (`WrongRoom`), that the signature is not before
`not_before` (`TooOld`) and not after `now + skew` (`TooNew`). `not_before` is the moment the agent issued the request for an
approval, and `now - window` for a prompt. The caller reads the issue time from its own state, never from the message.

A message that holds the start of a signed block is treated as signed, and a failure is a refusal, never "unsigned".
Refusals carry no message text, so a log line cannot leak it.

## Keys

`Keys::load` reads one armored public key per JID from an owner-only file: a regular file of the same user, no group or other
permissions, opened without following a link, at most 64 KiB. Any bad file, and a revoked key, stops the load; nothing is skipped.
A key is never taken from the chat.

## The marker

`marker(jid)` is the line `[signed by <jid>]`. The agent adds it after verification. `neutralise` changes the start of any such text
in a message, signed or not, to `(signed by`, so a sender cannot forge it.

## Limits

Expiry is read from the newest self-signature only, a revocation of a user ID is not looked at, and the audit status of rPGP was
not checked. See E18.
