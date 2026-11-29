use std::sync::Arc;

use xmpp_agent_provision::fake::{Call, FakeAdmin};
use xmpp_agent_provision::{Admin, AdminError, Affiliation, OsSecrets, Provisioner, Site};

use super::*;

/// A fake the test keeps a handle on.
struct Shared(Arc<FakeAdmin>);

impl Admin for Shared {
    async fn add_user(&self, jid: &str, password: &str) -> Result<(), AdminError> {
        self.0.add_user(jid, password).await
    }

    async fn delete_user(&self, jid: &str) -> Result<(), AdminError> {
        self.0.delete_user(jid).await
    }

    async fn ensure_room(&self, room: &str) -> Result<bool, AdminError> {
        self.0.ensure_room(room).await
    }

    async fn set_affiliation(
        &self,
        room: &str,
        jid: &str,
        affiliation: Affiliation,
    ) -> Result<(), AdminError> {
        self.0.set_affiliation(room, jid, affiliation).await
    }
}

fn backend(admin: Arc<FakeAdmin>) -> ProvisionerBackend<Shared, OsSecrets> {
    ProvisionerBackend::new(Provisioner::new(
        Shared(admin),
        OsSecrets,
        Site::new("chat.example.org").expect("site"),
    ))
}

fn room(name: &str) -> RoomName {
    RoomName::parse(name).expect("room")
}

fn agent(local: &str) -> AgentJid {
    AgentJid::parse(&format!("{local}@chat.example.org"), "chat.example.org").expect("agent")
}

#[tokio::test]
async fn create_room_should_ensure_the_room_on_the_rooms_host() {
    let admin = Arc::new(FakeAdmin::default());
    let created = backend(admin.clone())
        .create_room(&room("lab"))
        .await
        .expect("created");
    assert_eq!(
        created,
        Created {
            room: "lab@rooms.chat.example.org".to_owned(),
            created: true
        }
    );
    assert_eq!(
        admin.calls(),
        [Call::Room("lab@rooms.chat.example.org".to_owned())]
    );
}

#[tokio::test]
async fn create_room_should_say_the_room_existed_the_second_time() {
    let admin = Arc::new(FakeAdmin::default());
    let backend = backend(admin);
    backend.create_room(&room("lab")).await.expect("first");
    let second = backend.create_room(&room("lab")).await.expect("second");
    assert!(!second.created);
}

#[tokio::test]
async fn set_affiliation_should_map_member_and_none() {
    let admin = Arc::new(FakeAdmin::default());
    let backend = backend(admin.clone());
    backend
        .set_affiliation(&room("lab"), &agent("bot-a1"), Assignable::Member)
        .await
        .expect("member");
    backend
        .set_affiliation(&room("lab"), &agent("bot-a1"), Assignable::None)
        .await
        .expect("none");
    let room_jid = "lab@rooms.chat.example.org".to_owned();
    let jid = "bot-a1@chat.example.org".to_owned();
    assert_eq!(
        admin.calls(),
        [
            Call::Affiliate(room_jid.clone(), jid.clone(), Affiliation::Member),
            Call::Affiliate(room_jid, jid, Affiliation::None),
        ]
    );
}

#[tokio::test]
async fn create_room_should_fail_with_a_kind_only_when_the_admin_fails() {
    let admin = Arc::new(FakeAdmin::failing_room("lab@rooms.chat.example.org"));
    let error = backend(admin)
        .create_room(&room("lab"))
        .await
        .expect_err("fails");
    assert_eq!(error, BackendError::new(BackendErrorKind::Other));
}
