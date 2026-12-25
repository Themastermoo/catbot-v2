use std::sync::{Arc, Mutex};

use crew_port::NewsKind;
use crew_port::stand_in::{FakeCrew, until};
use review_check::ReviewCheck;
use sql_ledger::SqlLedger;
use uuid::Uuid;

#[tokio::test]
async fn answers_wait_for_a_look_only_when_the_check_is_on() {
    let crew = FakeCrew::new(&["Scout"]);
    let check = ReviewCheck::new(Arc::new(Mutex::new(SqlLedger::open_in_memory().unwrap())), crew.links()).unwrap();
    let chat = Uuid::new_v4();
    check.answered("scout", chat, "An answer");
    assert!(check.open().is_empty());
    check.set("scout", true);
    check.answered("scout", chat, "First");
    check.answered("scout", chat, "Second");
    let open = check.open();
    assert_eq!(open.iter().map(|r| r.excerpt.as_str()).collect::<Vec<_>>(), ["Second"]);
    assert_eq!(crew.told.lock().unwrap().last().unwrap().kind, NewsKind::Review);

    check.answer(open[0].id, false, "The dates are wrong").unwrap();
    until("back at it", || !crew.turns_of("scout").is_empty()).await;
    let turn = &crew.turns_of("scout")[0];
    assert!(turn.thread_id == Some(chat) && turn.text.contains("The dates are wrong"));
    assert!(check.answer(open[0].id, true, "").is_err(), "answered once");
    assert!(crew.settled.lock().unwrap().contains(&format!("review:{}", open[0].id)));

    check.answered("scout", chat, "Third");
    check.answer(check.open()[0].id, true, "").unwrap();
    assert_eq!(crew.turns_of("scout").len(), 1);
    check.answered("scout", chat, "Fourth");
    check.set("scout", false);
    assert!(check.open().is_empty());
}
