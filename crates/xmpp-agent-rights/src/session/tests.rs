use super::*;

#[test]
fn kind_should_name_the_failure_without_its_text() {
    assert_eq!(kind(&Error::Timeout("iq")), BackendErrorKind::Timeout);
    assert_eq!(
        kind(&Error::Server("item-not-found".to_owned())),
        BackendErrorKind::NotFound
    );
    assert_eq!(
        kind(&Error::Server("forbidden".to_owned())),
        BackendErrorKind::Refused
    );
    assert_eq!(
        kind(&Error::Auth("not-authorized".to_owned())),
        BackendErrorKind::Refused
    );
    assert_eq!(kind(&Error::Disconnected), BackendErrorKind::Other);
    assert_eq!(
        kind(&Error::InvalidArgument("x".to_owned())),
        BackendErrorKind::Other
    );
}

#[test]
fn debug_should_show_the_jid_and_no_password() {
    let session = XmppSession::new(
        "chat.example.org",
        "rights",
        Secret::new("hunter2-pw"),
        None,
    );
    let text = format!("{session:?}");
    assert!(text.contains("rights@chat.example.org"), "{text}");
    assert!(!text.contains("hunter2-pw"), "{text}");
}
