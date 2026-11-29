//! Name rules. Pure: no I/O. Every check is on ASCII bytes, whole string, so a trailing newline or a look-alike letter fails.

use crate::error::Invalid;

pub const MAX_TTL: u64 = 24 * 3600;

/// Which org group gets which account prefix.
const ORG_PREFIX: [(&str, &str); 2] = [("c-suite", "cs"), ("observer", "obs")];

fn lower_digit(b: u8) -> bool {
    b.is_ascii_lowercase() || b.is_ascii_digit()
}

/// `[a-z0-9]{min,max}`
fn alnum(text: &str, min: usize, max: usize) -> bool {
    (min..=max).contains(&text.len()) && text.bytes().all(lower_digit)
}

/// `[a-z0-9][a-z0-9_]{0,31}`
fn group_name(text: &str) -> bool {
    let bytes = text.as_bytes();
    (1..=32).contains(&bytes.len())
        && lower_digit(bytes[0])
        && bytes.iter().all(|b| lower_digit(*b) || *b == b'_')
}

/// `[0-9]{1,12}`
fn epoch(text: &str) -> bool {
    (1..=12).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit())
}

/// `sbx-<id>-<epoch>` into its two parts.
fn sandbox_parts(user: &str) -> Option<(&str, &str)> {
    let (id, stamp) = user.strip_prefix("sbx-")?.split_once('-')?;
    (alnum(id, 1, 40) && epoch(stamp)).then_some((id, stamp))
}

/// `sbx-<id>-<epoch>` for a sandbox that expires at `expires_at`.
pub fn username(sandbox_id: &str, expires_at: u64) -> Result<String, Invalid> {
    if !alnum(sandbox_id, 1, 40) {
        return Err(Invalid::SandboxId);
    }
    Ok(format!("sbx-{sandbox_id}-{expires_at}"))
}

/// The expiry in an account name `sbx-<id>-<epoch>`, or none for any other name.
pub fn expiry_of(user: &str) -> Option<u64> {
    sandbox_parts(user)?.1.parse().ok()
}

/// `<group>@<muc>` for each group, in order, without repeats.
pub fn rooms_for(groups: &[&str], muc_host: &str) -> Result<Vec<String>, Invalid> {
    if !groups.iter().all(|g| group_name(g)) {
        return Err(Invalid::Group);
    }
    let mut seen: Vec<&str> = Vec::new();
    for group in groups {
        if !seen.contains(group) {
            seen.push(group);
        }
    }
    Ok(seen
        .into_iter()
        .map(|g| format!("{g}@{muc_host}"))
        .collect())
}

/// `cs-<name>@<domain>` or `obs-<name>@<domain>`.
pub fn org_jid(group: &str, name: &str, domain: &str) -> Result<String, Invalid> {
    let (_, prefix) = ORG_PREFIX
        .iter()
        .find(|(g, _)| *g == group)
        .ok_or(Invalid::OrgGroup)?;
    if !alnum(name, 1, 32) {
        return Err(Invalid::User);
    }
    Ok(format!("{prefix}-{name}@{domain}"))
}

/// The org members that every sandbox and bot room gets. Built only by [`org_members`], so no unchecked JID can become a member of
/// every room.
///
/// ```compile_fail
/// let _ = xmpp_agent_provision::OrgMembers(vec!["anyone@chat.example.org".to_owned()]);
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OrgMembers(Vec<String>);

impl OrgMembers {
    /// No org members.
    pub fn none() -> Self {
        Self::default()
    }

    pub fn as_slice(&self) -> &[String] {
        &self.0
    }
}

/// The validated JIDs of every org member, group by group.
pub fn org_members(org: &[(&str, &[&str])], domain: &str) -> Result<OrgMembers, Invalid> {
    let jids = org
        .iter()
        .flat_map(|(group, names)| names.iter().map(move |name| org_jid(group, name, domain)))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(OrgMembers(jids))
}

/// `bot-<name>`: a bot account name, outside every name pattern the server acts on.
pub fn bot_user(name: &str) -> Result<String, Invalid> {
    if !alnum(name, 1, 32) {
        return Err(Invalid::User);
    }
    Ok(format!("bot-{name}"))
}

/// `<name>@<muc>`; a name starting with `org_` needs `allow_org`.
pub fn room_jid(name: &str, muc_host: &str, allow_org: bool) -> Result<String, Invalid> {
    if !group_name(name) {
        return Err(Invalid::Room);
    }
    if name.starts_with("org_") && !allow_org {
        return Err(Invalid::OrgRoom);
    }
    Ok(format!("{name}@{muc_host}"))
}

/// Only an agent account (`bot-<name>` or `sbx-<id>-<epoch>`) on `domain` may be assigned to a room.
pub fn assign_target(domain: &str, jid: &str) -> Result<(), Invalid> {
    let refused = || Invalid::AssignTarget(domain.to_owned());
    let (local, host) = jid.split_once('@').ok_or_else(refused)?;
    let agent = local
        .strip_prefix("bot-")
        .is_some_and(|name| alnum(name, 1, 32))
        || sandbox_parts(local).is_some();
    if host == domain && agent {
        Ok(())
    } else {
        Err(refused())
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    const DOM: &str = "chat.example.org";
    const MUC: &str = "rooms.chat.example.org";

    #[rstest]
    #[case("")]
    #[case("A")]
    #[case("a-b")]
    #[case("a@b")]
    #[case("a b")]
    #[case("a\n")]
    #[case("run\u{43e}")]
    fn username_should_refuse_a_bad_sandbox_id(#[case] id: &str) {
        assert_eq!(username(id, 1), Err(Invalid::SandboxId), "{id:?}");
    }

    #[test]
    fn username_should_refuse_an_id_of_41_characters_and_take_40() {
        assert_eq!(username(&"x".repeat(41), 1), Err(Invalid::SandboxId));
        assert_eq!(
            username(&"x".repeat(40), 1),
            Ok(format!("sbx-{}-1", "x".repeat(40)))
        );
    }

    #[test]
    fn expiry_should_round_trip_through_the_username() {
        assert_eq!(expiry_of(&username("run9", 1234).unwrap()), Some(1234));
        assert_eq!(expiry_of("provisioner"), None);
    }

    #[rstest]
    #[case("sbx-abc-")]
    #[case("sbx--1")]
    #[case("sbx-abc-1\n")]
    #[case("sbx-abc-1x")]
    #[case("sbx-abc-1234567890123")]
    #[case("sbx-a-b-1")]
    #[case("obs-abc-1")]
    #[case("sbx-ABC-1")]
    #[case("sbx-abc-\u{661}")]
    fn expiry_should_be_none_when_the_name_is_not_a_sandbox_name(#[case] user: &str) {
        assert_eq!(expiry_of(user), None, "{user:?}");
    }

    #[rstest]
    #[case("Alpha")]
    #[case("a/b")]
    #[case("")]
    #[case("-x")]
    #[case("_x")]
    #[case("a-b")]
    #[case("ops\n")]
    fn rooms_for_should_refuse_a_bad_group(#[case] group: &str) {
        assert_eq!(rooms_for(&[group], MUC), Err(Invalid::Group), "{group:?}");
    }

    #[test]
    fn rooms_for_should_refuse_33_characters_and_drop_repeats() {
        assert_eq!(rooms_for(&[&"a".repeat(33)], MUC), Err(Invalid::Group));
        assert_eq!(
            rooms_for(&["alpha", "beta", "alpha"], MUC),
            Ok(vec![format!("alpha@{MUC}"), format!("beta@{MUC}")])
        );
    }

    #[test]
    fn org_members_should_prefix_by_group_and_validate() {
        let got =
            org_members(&[("c-suite", &["ann"]), ("observer", &["bob", "cy"])], DOM).expect("org");
        assert_eq!(
            got.as_slice(),
            [
                format!("cs-ann@{DOM}"),
                format!("obs-bob@{DOM}"),
                format!("obs-cy@{DOM}")
            ]
        );
        for bad in ["", "A", "a-b", "a@b", &"x".repeat(33), "ann\n"] {
            assert_eq!(
                org_members(&[("observer", &[bad])], DOM),
                Err(Invalid::User),
                "{bad:?}"
            );
        }
        assert_eq!(
            org_members(&[("admins", &["ann"])], DOM),
            Err(Invalid::OrgGroup)
        );
        assert!(OrgMembers::none().as_slice().is_empty());
    }

    #[rstest]
    #[case("", false)]
    #[case("Ops", false)]
    #[case("a.b", false)]
    #[case("a@b", false)]
    #[case("a/b", false)]
    #[case("a-b", false)]
    #[case("a b", false)]
    #[case("org_ops", false)]
    #[case("org_", false)]
    #[case("_", false)]
    #[case("_ops", false)]
    #[case("ops\n", false)]
    #[case("ops\n", true)]
    fn room_jid_should_refuse_a_bad_name(#[case] name: &str, #[case] allow_org: bool) {
        assert!(room_jid(name, MUC, allow_org).is_err(), "{name:?}");
    }

    #[test]
    fn room_jid_should_name_the_org_prefix_error_and_allow_it_on_request() {
        assert_eq!(room_jid("org_ops", MUC, false), Err(Invalid::OrgRoom));
        assert_eq!(room_jid("org_ops", MUC, true), Ok(format!("org_ops@{MUC}")));
        assert_eq!(room_jid("organ", MUC, false), Ok(format!("organ@{MUC}")));
        assert_eq!(
            room_jid(&"x".repeat(32), MUC, false),
            Ok(format!("{}@{MUC}", "x".repeat(32)))
        );
        assert_eq!(room_jid(&"x".repeat(33), MUC, false), Err(Invalid::Room));
    }

    #[rstest]
    #[case(format!("bot-a@{DOM}"))]
    #[case(format!("sbx-abc123-1700000000@{DOM}"))]
    fn assign_target_should_accept_an_agent_account(#[case] jid: String) {
        assert_eq!(assign_target(DOM, &jid), Ok(()));
    }

    #[rstest]
    #[case("bot-a@other.example".to_owned())]
    #[case(format!("bot-a@{DOM}/res"))]
    #[case(format!("@{DOM}"))]
    #[case("bot-a".to_owned())]
    #[case(DOM.to_owned())]
    #[case(format!("a@b@{DOM}"))]
    #[case(format!("bot-a@{DOM}.evil.example"))]
    #[case(String::new())]
    #[case(format!("a/b@{DOM}"))]
    #[case(format!("a b@{DOM}"))]
    #[case(format!("cs-ann@{DOM}"))]
    #[case(format!("obs-bob@{DOM}"))]
    #[case(format!("provisioner@{DOM}"))]
    #[case(format!("alice@{DOM}"))]
    #[case(format!("Bot-a@{DOM}"))]
    #[case(format!("bot-a\t@{DOM}"))]
    #[case(format!("bot-a\n@{DOM}"))]
    #[case(format!("bot-a<b@{DOM}"))]
    #[case(format!("bot-a&b@{DOM}"))]
    #[case(format!("bot-a:b@{DOM}"))]
    #[case(format!("b\u{43e}t-a@{DOM}"))]
    #[case(format!("bot-@{DOM}"))]
    #[case(format!("sbx-abc@{DOM}"))]
    #[case(format!("sbx--1@{DOM}"))]
    #[case(format!("bot-a@{DOM}\n"))]
    fn assign_target_should_refuse_anything_but_an_agent_account(#[case] jid: String) {
        assert_eq!(
            assign_target(DOM, &jid),
            Err(Invalid::AssignTarget(DOM.to_owned())),
            "{jid:?}"
        );
    }

    #[test]
    fn the_longest_ttl_should_be_one_day() {
        assert_eq!(MAX_TTL, 86_400);
    }
}
