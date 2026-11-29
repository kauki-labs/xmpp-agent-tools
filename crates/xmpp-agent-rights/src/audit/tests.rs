use super::*;

fn entry(
    caller: Option<&str>,
    target: Option<&str>,
    status: Option<u16>,
    detail: Option<&'static str>,
) -> AuditEntry {
    AuditEntry {
        caller: caller.map(str::to_owned),
        operation: "room_assign",
        target: target.map(str::to_owned),
        status,
        detail,
    }
}

#[test]
fn audit_line_should_show_every_field_when_all_are_set() {
    let line = audit_line(&entry(
        Some("ops@chat.example.org"),
        Some("lab bot-a1@chat.example.org Member"),
        Some(200),
        Some("rule"),
    ));
    assert_eq!(
        line,
        "caller=ops@chat.example.org op=room_assign target=\"lab bot-a1@chat.example.org Member\" status=200 detail=rule"
    );
}

#[test]
fn audit_line_should_show_a_dash_for_what_is_missing() {
    assert_eq!(
        audit_line(&entry(None, None, Some(401), None)),
        "caller=- op=room_assign target=- status=401 detail=-"
    );
}

#[test]
fn audit_line_should_say_attempt_for_the_entry_before_a_backend_call() {
    let line = audit_line(&entry(
        Some("ops@chat.example.org"),
        Some("lab"),
        None,
        None,
    ));
    assert!(line.contains("status=attempt"), "{line}");
}

#[test]
fn audit_line_should_stay_one_line_when_a_field_holds_a_line_break() {
    let line = audit_line(&entry(
        Some("a\nb@chat.example.org"),
        Some("x\r\ny"),
        Some(200),
        None,
    ));
    assert!(!line.contains('\n') && !line.contains('\r'), "{line:?}");
}
