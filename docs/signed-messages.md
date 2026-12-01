# Signed messages from a human

Experiment E18 and issue 71 decide the design. This page describes the crate `xmpp-agent-signing`; the settings and the behaviour
of the loop are in [session-loop.md](session-loop.md#signed-messages).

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
| the primary key and the signing subkey are not expired at `now`, nor at the signature creation time (the newest self-signature made by the key itself decides; certifications by other keys are ignored) | `KeyExpired` |
| the key carries no revocation (checked when the key is loaded); the signing subkey carries none (any date) | `KeyRevoked` at load; `KeyRevoked` |
| the hash is SHA-256 or stronger | `WeakHash` |
| a creation time exists | `NoCreationTime` |

`check_fresh(signed, room, since, now, skew)` then checks the room (`WrongRoom`), the age and the clock. `since` is
`Since::Window(secs)` for a prompt (not older than `secs`; zero or less refuses everything, never means unlimited) or
`Since::Issued(t)` for an answer to a request the agent issued at `t`, read from the agent's own state, never from the message.
A signature later than `now + skew` is `TooNew`.

`Replay::admit(jid, signed, now, window)` accepts a signed message from a sender once. The memory is per loop and is not kept across a
restart; the agent refuses any signature made before it started, which closes that gap. The entry stays until `created + window`,
when the freshness check would refuse the message anyway. The memory is bounded per sender; when a sender's share is full, nothing more
is accepted from that sender (`TooMany`) and the other senders are not affected. Without it, anyone who reads the room could paste a signed prompt again within its window.

A message that holds the start of a signed block is treated as signed, and a failure is a refusal, never "unsigned".
Refusals carry no message text, so a log line cannot leak it.

## Keys

The key file is trusted input: it is a file of the operator, and the signatures inside it (bindings, flags, expiry) are read but
not verified. Do not point the configuration at a file that someone else can write.

`Keys::load` reads one armored public key per JID from an owner-only file: a regular file of the same user, no group or other
permissions, opened without following a link, at most 64 KiB. Any bad file, and a revoked key, stops the load; nothing is skipped.
A key is never taken from the chat.

## The marker

`render(jid, signed)` is the text for the model: the line `[signed by <jid>]`, then the body with every marker-like text made
harmless. `jid` is the JID bound to the key in the configuration, never text from the message. `neutralise` also runs on messages
that are not signed. It changes a `[` or `［` followed by `signed by` to `(`, in any case and with any white space or zero-width
characters between the letters. A look-alike letter from another script is not caught; the marker is the first line of the prompt
and a body never is.

## Limits

A revocation of a user ID is not looked at, the signatures inside a key file are not verified (see Keys), and the audit status of
rPGP was not checked. See E18.

`to:` is compared exactly, so the human types the room JID in lowercase, without a resource. A text that quotes a clear-signed block is
treated as signed, and refused if the block does not verify.
