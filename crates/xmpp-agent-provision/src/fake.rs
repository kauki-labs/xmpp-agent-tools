//! A recording [`Admin`] for tests of this crate and of code built on it.

use std::collections::HashSet;
use std::sync::{Mutex, MutexGuard, PoisonError};

use crate::admin::{Admin, Affiliation};
use crate::error::AdminError;

/// One call the fake received.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Call {
    Add(String, String),
    Delete(String),
    Room(String),
    Affiliate(String, String, Affiliation),
}

/// Records every call. Rooms exist after the first `ensure_room`. Can be told to fail a room, a user deletion or the next calls.
#[derive(Default)]
pub struct FakeAdmin {
    calls: Mutex<Vec<Call>>,
    rooms: Mutex<HashSet<String>>,
    fail_room: Mutex<Option<String>>,
    fail_delete: Mutex<bool>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl FakeAdmin {
    /// A fake whose `ensure_room` fails for `room`.
    pub fn failing_room(room: &str) -> Self {
        let fake = Self::default();
        *lock(&fake.fail_room) = Some(room.to_owned());
        fake
    }

    /// Make every `delete_user` fail from now on.
    pub fn fail_deletes(&self) {
        *lock(&self.fail_delete) = true;
    }

    /// The calls so far, in order.
    pub fn calls(&self) -> Vec<Call> {
        lock(&self.calls).clone()
    }

    fn record(&self, call: Call) {
        lock(&self.calls).push(call);
    }
}

impl Admin for FakeAdmin {
    async fn add_user(&self, jid: &str, password: &str) -> Result<(), AdminError> {
        self.record(Call::Add(jid.to_owned(), password.to_owned()));
        Ok(())
    }

    async fn delete_user(&self, jid: &str) -> Result<(), AdminError> {
        self.record(Call::Delete(jid.to_owned()));
        if *lock(&self.fail_delete) {
            return Err(AdminError::new("delete-user: refused"));
        }
        Ok(())
    }

    async fn ensure_room(&self, room: &str) -> Result<bool, AdminError> {
        if lock(&self.fail_room).as_deref() == Some(room) {
            return Err(AdminError::new("room: boom"));
        }
        self.record(Call::Room(room.to_owned()));
        Ok(lock(&self.rooms).insert(room.to_owned()))
    }

    async fn set_affiliation(
        &self,
        room: &str,
        jid: &str,
        affiliation: Affiliation,
    ) -> Result<(), AdminError> {
        self.record(Call::Affiliate(
            room.to_owned(),
            jid.to_owned(),
            affiliation,
        ));
        Ok(())
    }
}
