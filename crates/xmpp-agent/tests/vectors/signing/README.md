# Signing vectors

Public data only, made by `gpg` 2.4 with a throwaway ed25519 key (`Test Human <human@example.test>`, fingerprint
`03AE F8BA 988D 5370 A4D0 E55D 7495 412E 39BA BE9C`); the secret key was deleted.

- `human.pub.asc`: the public key. It expires on 2027-11-30: a test must fix the verification time, not use the clock.
- `message.txt`: the signed text (`approve 1`, newline).
- `message.clearsigned.asc`: `gpg --clearsign` of it.
- `message.detached.asc`: `gpg --detach-sign` of it.

Checked with `pgp` (rPGP) 0.21.1 in experiment E18: both verify; the detached signature over `approve 2` is refused.
