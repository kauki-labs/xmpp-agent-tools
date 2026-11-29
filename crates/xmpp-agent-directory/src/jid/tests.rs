use rstest::rstest;

use super::*;

#[rstest]
#[case("ops@rooms.chat.example.org", "ops@rooms.chat.example.org")]
#[case("Ops@Rooms.Chat.Example.Org", "ops@rooms.chat.example.org")]
#[case("bot-a1@chat.example.org", "bot-a1@chat.example.org")]
#[case("a_b.c+d=e@x", "a_b.c+d=e@x")]
#[case("ops@chat-1.example2.org", "ops@chat-1.example2.org")]
#[case("ops@9.example.org", "ops@9.example.org")]
fn parse_should_accept_a_bare_jid_and_casefold_it(#[case] input: &str, #[case] expected: &str) {
    assert_eq!(Jid::parse(input).unwrap().as_str(), expected);
}

#[rstest]
#[case("")]
#[case("ops")]
#[case("@chat.example.org")]
#[case("ops@")]
#[case("a@b@chat.example.org")]
#[case("ops@chat.example.org/res")]
#[case("ops@chat.example.org\n")]
#[case("o ps@chat.example.org")]
#[case("o\tps@chat.example.org")]
#[case("o/ps@chat.example.org")]
#[case("o:ps@chat.example.org")]
#[case("o<ps@chat.example.org")]
#[case("o&ps@chat.example.org")]
#[case("o\"ps@chat.example.org")]
#[case("o'ps@chat.example.org")]
#[case("ops@chat..example.org")]
#[case("ops@.chat.example.org")]
#[case("ops@chat.example.org.")]
#[case("ops@-chat.example.org")]
#[case("ops@chat-.example.org")]
#[case("ops@chat_example.org")]
#[case("ops@chat.example.org:5222")]
#[case("\u{43e}ps@chat.example.org")]
#[case("ops@chat.\u{435}xample.org")]
fn parse_should_refuse_anything_but_a_bare_jid(#[case] input: &str) {
    assert_eq!(Jid::parse(input), Err(JidError), "{input:?}");
}

#[test]
fn parse_should_take_a_jid_of_255_bytes_and_refuse_256() {
    let domain = "d.example.org";
    let local = |len: usize| "a".repeat(len - domain.len() - 1);
    assert!(Jid::parse(&format!("{}@{domain}", local(255))).is_ok());
    assert_eq!(
        Jid::parse(&format!("{}@{domain}", local(256))),
        Err(JidError)
    );
}
