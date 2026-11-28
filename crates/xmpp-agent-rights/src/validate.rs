//! Input rules, the same as the provisioner's `ROOM_RE` and `AGENT_RE` with `fullmatch`.

/// Longest room name, in characters.
const MAX_ROOM_NAME_CHARS: usize = 32;

/// Rooms whose names start with this prefix belong to the organization and are not created or changed through the service.
const RESERVED_PREFIX: &str = "org_";

/// A room name that passed validation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoomName(String);

impl RoomName {
    /// Accept `[a-z0-9_]{1,32}` that does not start with `org_`.
    pub fn parse(input: &str) -> Option<Self> {
        let well_formed = (1..=MAX_ROOM_NAME_CHARS).contains(&input.len())
            && input
                .bytes()
                .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_'));
        match well_formed && !input.starts_with(RESERVED_PREFIX) {
            true => Some(Self(input.to_owned())),
            false => None,
        }
    }

    /// The validated name.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The bare JID of an agent account on the service's domain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentJid(String);

impl AgentJid {
    /// Accept `<local>@<domain>` where `domain` is the given one and `local` is `bot-[a-z0-9]{1,32}` or `sbx-[a-z0-9]{1,40}-[0-9]{1,12}`.
    pub fn parse(input: &str, domain: &str) -> Option<Self> {
        let (local, host) = input.split_once('@')?;
        match host == domain && is_agent_local(local) {
            true => Some(Self(input.to_owned())),
            false => None,
        }
    }

    /// The validated JID.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// `bot-[a-z0-9]{1,32}` or `sbx-[a-z0-9]{1,40}-[0-9]{1,12}`, over the whole string.
fn is_agent_local(local: &str) -> bool {
    let run = |text: &str, max: usize, accept: fn(u8) -> bool| {
        (1..=max).contains(&text.len()) && text.bytes().all(accept)
    };
    let alnum = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    match (local.strip_prefix("bot-"), local.strip_prefix("sbx-")) {
        (Some(name), _) => run(name, 32, alnum),
        (_, Some(rest)) => match rest.rsplit_once('-') {
            Some((name, number)) => run(name, 40, alnum) && run(number, 12, |b| b.is_ascii_digit()),
            None => false,
        },
        _ => false,
    }
}

/// The affiliations a caller may set. Never admin or owner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Assignable {
    /// A room member.
    Member,
    /// No affiliation: removes the member.
    None,
}

impl Assignable {
    /// Accept `member` or `none`.
    pub fn parse(input: &str) -> Option<Self> {
        match input {
            "member" => Some(Self::Member),
            "none" => Some(Self::None),
            _ => None,
        }
    }
}
