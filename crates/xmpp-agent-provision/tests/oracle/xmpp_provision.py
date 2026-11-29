#!/usr/bin/env python3
# ORACLE for the parity test (tests/parity.rs), not part of the build. A copy of scripts/xmpp-provision/xmpp_provision.py from the
# infra repository, master 18fe7e6 (#248); the content is identical to commit 1652691, where it was first copied. One change: the default of --domain is a
# placeholder host (this repository is public). Do not edit it otherwise: it is the reference the Rust binary is compared with.
"""Per-run XMPP accounts for sandy sandboxes (docs/design/apps-xmpp.md).

  xmpp_provision.py create --id <sandbox-id> --group <g> [--group <g> ...] [--ttl 3600]
      stdout (JSON): {"jid","password","expires_at","rooms":[...],"host","port"}
  xmpp_provision.py add-human --group c-suite|observer --user <name>   (jid cs-<name> / obs-<name>, no expiry)
  xmpp_provision.py add-bot --user <name> --group <g> [--group <g> ...]   (jid bot-<name>, no expiry, member of those rooms only)
xmpp_provision.py reconcile --group <g> [--group <g> ...]   (org members -> those rooms; org list: org-groups.json)
xmpp_provision.py delete --jid <jid> [--group <g> ...]
  xmpp_provision.py room-create <name> [--allow-org-prefix]   stdout (JSON): {"room","created"}
  xmpp_provision.py room-assign <room-name> <jid> [--affiliation member|none] [--allow-org-prefix]

It logs in as the admin account `provisioner@<domain>` over direct TLS (certificate verified) and uses only
Prosody core: XEP-0133 ad-hoc add-user / delete-user, XEP-0045 owner IQs. The admin password comes from the
environment (XMPP_ADMIN_PASSWORD), never from argv. The account name carries its expiry (`sbx-<id>-<epoch>`);
the server module sbx_expiry deletes expired accounts even if this tool never ran `delete`.
Dependency: slixmpp (pin it where this runs).
"""
import argparse
import json
import os
import re
import secrets
import sys
import time

ID_RE = re.compile(r"^[a-z0-9]{1,40}$")
GROUP_RE = re.compile(r"^[a-z0-9][a-z0-9_]{0,31}$")
NAME_RE = re.compile(r"^sbx-([a-z0-9]{1,40})-(\d{1,12})$")
ROOM_RE = GROUP_RE  # a room name is a group name: add-bot and create must accept what room-create made
ASSIGN_AFFILIATIONS = ("member", "none")  # never admin or owner from room-assign
# room-assign may change agent accounts only, never org humans (cs-, obs-), the admin or a look-alike.
AGENT_RE = re.compile(r"^(bot-[a-z0-9]{1,32}|sbx-[a-z0-9]{1,40}-[0-9]{1,12})$")
MAX_TTL = 24 * 3600
ADHOC = "http://jabber.org/protocol/admin#"
HUMAN_RE = re.compile(r"^[a-z0-9]{1,32}$")
ORG_PREFIX = {"c-suite": "cs", "observer": "obs"}
ORG_GROUPS_FILE = os.path.join(os.path.dirname(os.path.abspath(__file__)), "org-groups.json")


def username(sandbox_id, expires_at):
    if not ID_RE.match(sandbox_id):
        raise ValueError("sandbox id must match [a-z0-9]{1,40}")
    return f"sbx-{sandbox_id}-{int(expires_at)}"


def expiry_of(user):
    m = NAME_RE.match(user)
    return int(m.group(2)) if m else None


def rooms_for(groups, muc_host):
    for g in groups:
        if not GROUP_RE.match(g):
            raise ValueError(f"group {g!r} must match [a-z0-9_]{{1,32}}")
    return [f"{g}@{muc_host}" for g in dict.fromkeys(groups)]


def create(admin, domain, muc_host, sandbox_id, groups, ttl, now=None, org=()):
    if not 1 <= ttl <= MAX_TTL:
        raise ValueError(f"ttl must be 1..{MAX_TTL} seconds")
    rooms = rooms_for(groups, muc_host)
    expires = int(now if now is not None else time.time()) + ttl
    jid = f"{username(sandbox_id, expires)}@{domain}"
    password = secrets.token_urlsafe(32)
    admin.add_user(jid, password)
    try:
        for room in rooms:
            admin.ensure_room(room)
            admin.set_affiliation(room, jid, "member")
            for member in org:
                admin.set_affiliation(room, member, "member")
    except Exception:
        admin.delete_user(jid)  # no half-provisioned account is left behind
        raise
    return {"jid": jid, "password": password, "expires_at": expires, "rooms": rooms}


def org_jid(group, name, domain):
    if group not in ORG_PREFIX:
        raise ValueError(f"org group must be one of {sorted(ORG_PREFIX)}")
    if not HUMAN_RE.match(name):
        raise ValueError("user name must match [a-z0-9]{1,32}")
    return f"{ORG_PREFIX[group]}-{name}@{domain}"


def org_jids(org, domain):
    return [org_jid(g, n, domain) for g in org for n in org[g]]


def add_human(admin, domain, group, name):
    jid = org_jid(group, name, domain)
    password = secrets.token_urlsafe(32)
    admin.add_user(jid, password)
    return {"jid": jid, "password": password}


def add_bot(admin, domain, muc_host, name, groups, org=()):
    if not HUMAN_RE.match(name):
        raise ValueError("bot name must match [a-z0-9]{1,32}")
    if not groups:
        raise ValueError("a bot needs at least one group")
    rooms = rooms_for(groups, muc_host)
    jid = f"bot-{name}@{domain}"  # no expiry suffix: sbx_expiry only deletes sbx-* accounts
    password = secrets.token_urlsafe(32)
    admin.add_user(jid, password)
    joined = []
    try:
        for room in rooms:
            admin.ensure_room(room)
            joined.append(room)
            for member in (jid, *org):
                admin.set_affiliation(room, member, "member")
    except Exception:
        # bot-<name> is reused, so no member entry may outlive a failed run (org entries stay: they belong everywhere)
        try:
            for room in joined:
                admin.set_affiliation(room, jid, "none")
        finally:
            admin.delete_user(jid)
        raise
    return {"jid": jid, "password": password, "rooms": rooms}


def reconcile(admin, muc_host, groups, members):
    for room in rooms_for(groups, muc_host):
        for member in members:
            admin.set_affiliation(room, member, "member")


def room_jid(name, muc_host, allow_org=False):
    if not ROOM_RE.fullmatch(name):
        raise ValueError("room name must match [a-z0-9_]{1,32}")
    if name.startswith("org_") and not allow_org:
        raise ValueError("room names starting with org_ are control rooms (--allow-org-prefix)")
    return f"{name}@{muc_host}"


def room_create(admin, muc_host, name, allow_org=False):
    room = room_jid(name, muc_host, allow_org)
    return {"room": room, "created": bool(admin.ensure_room(room))}


def assign_target(domain, jid):
    local, _, host = jid.partition("@")
    if host != domain or not AGENT_RE.fullmatch(local):
        raise ValueError(f"jid must be a bot-<name> or sbx-<id>-<epoch> account on {domain}")


def room_assign(admin, domain, muc_host, name, jid, affiliation="member", allow_org=False):
    room = room_jid(name, muc_host, allow_org)
    if affiliation not in ASSIGN_AFFILIATIONS:
        raise ValueError(f"affiliation must be one of {ASSIGN_AFFILIATIONS}")
    assign_target(domain, jid)
    admin.set_affiliation(room, jid, affiliation)


def delete(admin, jid, groups, muc_host):
    for room in rooms_for(groups, muc_host):
        admin.set_affiliation(room, jid, "none")
    admin.delete_user(jid)


class SlixAdmin:
    """Blocking facade over one slixmpp session. Every call raises on an error reply."""

    def __init__(self, jid, password, host, port):
        import asyncio
        import slixmpp

        self.loop = asyncio.new_event_loop()
        asyncio.set_event_loop(self.loop)
        self.x = slixmpp.ClientXMPP(jid, password)
        for p in ("xep_0004", "xep_0045", "xep_0050"):
            self.x.register_plugin(p)
        self.x["feature_mechanisms"].unencrypted_plain = False
        self.domain = self.x.boundjid.domain
        ready = self.loop.create_future()
        self.x.add_event_handler("session_start", lambda _: ready.done() or ready.set_result(True))
        self.x.add_event_handler(
            "failed_auth", lambda _: ready.done() or ready.set_exception(RuntimeError("admin login failed"))
        )
        # Direct TLS, certificate verified. slixmpp 1.8+ has no use_ssl argument: it takes these flags instead.
        if hasattr(self.x, "enable_direct_tls"):
            self.x.enable_direct_tls, self.x.enable_starttls, self.x.enable_plaintext = True, False, False
            self.x.connect(host=host, port=port)
        else:
            self.x.connect(host=host, port=port, use_ssl=True)
        self.loop.run_until_complete(asyncio.wait_for(ready, 30))
        self.x.send_presence()

    def run(self, coro):
        return self.loop.run_until_complete(coro)

    def adhoc(self, node, fields):
        iq = self.x.make_iq_set(ito=self.domain)
        iq["command"]["node"], iq["command"]["action"] = node, "execute"
        first = self.run(iq.send())
        iq = self.x.make_iq_set(ito=self.domain)
        c = iq["command"]
        c["node"], c["sessionid"], c["action"] = node, first["command"]["sessionid"], "complete"
        form = self.x.plugin["xep_0004"].make_form(ftype="submit")
        for var, val in fields.items():
            form.add_field(var=var, value=val)
        c.append(form)
        done = self.run(iq.send())
        errs = [t for k, t in done["command"]["notes"] if k == "error"]
        if errs or done["command"]["status"] != "completed":
            raise RuntimeError(f"{node}: {errs or done['command']['status']}")

    def add_user(self, jid, password):
        self.adhoc(ADHOC + "add-user", {"accountjid": jid, "password": password, "password-verify": password})

    def delete_user(self, jid):
        self.adhoc(ADHOC + "delete-user", {"accountjids": [jid]})

    def ensure_room(self, room):
        from slixmpp import JID

        muc = self.x.plugin["xep_0045"]
        created = []
        # status 201 in the join presence means the room did not exist (XEP-0045 7.2.2)
        self.x.add_event_handler(
            f"muc::{room}::got_online", lambda p: created.append(201 in p["muc"]["status_codes"])
        )
        self.run(muc.join_muc_wait(JID(room), "provisioner"))
        # Instant room: accept the defaults (persistent, members only, hidden) from the server config.
        self.run(muc.set_room_config(room, self.x.plugin["xep_0004"].make_form(ftype="submit")))
        muc.leave_muc(JID(room), "provisioner")
        return any(created)

    def set_affiliation(self, room, jid, affiliation):
        self.run(self.x.plugin["xep_0045"].set_affiliation(room, affiliation, jid=jid))

    def close(self):
        self.x.disconnect()


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--domain", default=os.environ.get("XMPP_DOMAIN", "chat.example.org"))
    ap.add_argument("--port", type=int, default=5223)
    sub = ap.add_subparsers(dest="cmd", required=True)
    c = sub.add_parser("create")
    c.add_argument("--id", required=True)
    c.add_argument("--group", action="append", default=[])
    c.add_argument("--ttl", type=int, default=3600)
    h = sub.add_parser("add-human")
    h.add_argument("--group", required=True, choices=sorted(ORG_PREFIX))
    h.add_argument("--user", required=True)
    b = sub.add_parser("add-bot")
    b.add_argument("--user", required=True)
    b.add_argument("--group", action="append", default=[])
    r = sub.add_parser("reconcile")
    r.add_argument("--group", action="append", default=[])
    d = sub.add_parser("delete")
    d.add_argument("--jid", required=True)
    d.add_argument("--group", action="append", default=[])
    rc = sub.add_parser("room-create")
    rc.add_argument("name")
    ra = sub.add_parser("room-assign")
    ra.add_argument("name")
    ra.add_argument("jid")
    ra.add_argument("--affiliation", default="member", choices=ASSIGN_AFFILIATIONS)
    for x in (rc, ra):
        x.add_argument("--allow-org-prefix", action="store_true")
    a = ap.parse_args(argv)
    muc = f"rooms.{a.domain}"
    try:  # reject bad input before the admin login: an untrusted caller must not cost a TLS session
        if a.cmd == "room-create":
            room_jid(a.name, muc, a.allow_org_prefix)
        elif a.cmd == "room-assign":
            room_jid(a.name, muc, a.allow_org_prefix)
            assign_target(a.domain, a.jid)
    except ValueError as e:
        ap.error(str(e))
    org = org_jids(json.load(open(ORG_GROUPS_FILE)), a.domain) if a.cmd in ("create", "add-bot", "reconcile") else []
    admin = SlixAdmin(f"provisioner@{a.domain}", os.environ["XMPP_ADMIN_PASSWORD"], a.domain, a.port)
    try:
        if a.cmd == "create":
            out = create(admin, a.domain, muc, a.id, a.group, a.ttl, org=org)
            out.update(host=a.domain, port=a.port)
            json.dump(out, sys.stdout)
            print()
        elif a.cmd == "add-human":
            out = add_human(admin, a.domain, a.group, a.user)
            out.update(host=a.domain, port=a.port)
            json.dump(out, sys.stdout)
            print()
        elif a.cmd == "add-bot":
            out = add_bot(admin, a.domain, muc, a.user, a.group, org=org)
            out.update(host=a.domain, port=a.port)
            json.dump(out, sys.stdout)
            print()
        elif a.cmd == "room-create":
            json.dump(room_create(admin, muc, a.name, a.allow_org_prefix), sys.stdout)
            print()
        elif a.cmd == "room-assign":
            room_assign(admin, a.domain, muc, a.name, a.jid, a.affiliation, a.allow_org_prefix)
        elif a.cmd == "reconcile":
            reconcile(admin, muc, a.group, org)
        else:
            delete(admin, a.jid, a.group, muc)
    finally:
        admin.close()


if __name__ == "__main__":
    main()
