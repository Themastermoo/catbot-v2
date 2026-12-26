use std::sync::{Arc, Mutex};

use automation_hub::Channels;
use crew_port::stand_in::{Act, FakeCrew, say, until};
use crew_port::TeamCard;
use serde_json::json;
use sql_ledger::SqlLedger;
use team_port::{HandoffRules, HandoffRulesPort};
use turn_port::TurnOrigin;

struct Rules(HandoffRules);
impl HandoffRulesPort for Rules {
    fn rules(&self) -> HandoffRules {
        self.0.clone()
    }
}

fn setup(rules: HandoffRules) -> (Arc<FakeCrew>, Channels) {
    let crew = FakeCrew::new(&["Scout", "Kiwi", "Palette"]);
    let ledger = Arc::new(Mutex::new(SqlLedger::open_in_memory().unwrap()));
    let channels = Channels::new(ledger, crew.links(), Arc::new(Rules(rules))).unwrap();
    (crew, channels)
}

fn garden(channels: &Channels, burst: bool) -> String {
    channels
        .create(&json!({ "name": "garden", "members": ["scout", "kiwi", "palette"], "lead": "kiwi", "instructions": "Be kind.", "burst_mode": burst }))
        .unwrap()
        .id
}

/// Who said what, notes too.
fn said(channels: &Channels, id: &str) -> Vec<String> {
    channels.messages(id, 100).into_iter().map(|m| if m.kind == "note" { format!("* {}", m.body) } else { format!("{}: {}", m.sender_id, m.body) }).collect()
}

async fn quiet(channels: &Channels, id: &str) {
    until("the channel is quiet", || channels.shown(&channels.get(id).unwrap())["busy"] == false).await;
}

#[tokio::test]
async fn the_lead_answers_and_names_pick_others() {
    let (crew, channels) = setup(HandoffRules::default());
    let id = garden(&channels, false);
    crew.will("kiwi", vec![say("Hello from the lead.")]);
    crew.will("palette", vec![say("Green.")]);
    channels.say(&id, "Hi there").unwrap();
    quiet(&channels, &id).await;
    channels.say(&id, "@Palette which colour?").unwrap();
    quiet(&channels, &id).await;
    assert_eq!(said(&channels, &id), ["person: Hi there", "kiwi: Hello from the lead.", "person: @Palette which colour?", "palette: Green."]);
    let turn = &crew.turns_of("palette")[0];
    assert_eq!(turn.origin, TurnOrigin::Channel { channel_id: id.clone() });
    // It sees what was said before it came in, and the channel's instructions.
    assert!(turn.text.contains("[Kiwi]: Hello from the lead.") && turn.text.contains("Be kind."), "{}", turn.text);
    // The next time it is shown only what is new, in the same chat.
    channels.say(&id, "@Palette sure?").unwrap();
    quiet(&channels, &id).await;
    let again = &crew.turns_of("palette")[1];
    assert!(again.thread_id == turn.thread_id && !again.text.contains("Hello from the lead."));
    let live = crew.published.lock().unwrap().iter().filter(|(t, _)| t == "channel.message").count();
    assert_eq!(live, 6);
}

#[tokio::test]
async fn bots_that_name_each_other_stop_at_the_limits() {
    let (crew, channels) = setup(HandoffRules { room_replies: 4, ..HandoffRules::default() });
    let id = garden(&channels, false);
    crew.will("kiwi", vec![say("@Scout your turn"); 20]);
    crew.will("scout", vec![say("@Kiwi back to you"); 20]);
    channels.say(&id, "Go").unwrap();
    quiet(&channels, &id).await;
    assert_eq!(crew.seen.lock().unwrap().len(), 4);
    let lines = said(&channels, &id);
    assert!(lines.contains(&"* Kiwi handed this to Scout.".to_string()), "{lines:?}");
    assert!(lines.last().unwrap().contains("at most 4 replies"), "{lines:?}");
}

#[tokio::test]
async fn stop_ends_the_chain_and_what_was_said_meanwhile_is_answered() {
    let (crew, channels) = setup(HandoffRules::default());
    let id = garden(&channels, false);
    crew.will("kiwi", vec![Act::Hang, say("Now the second.")]);
    channels.say(&id, "First").unwrap();
    until("at work", || !crew.turns_of("kiwi").is_empty()).await;
    let shown = channels.shown(&channels.get(&id).unwrap());
    assert_eq!(shown["answering"][0]["bot_id"], "kiwi");
    let (_, waits) = channels.say(&id, "Second").unwrap();
    assert!(waits);
    assert!(channels.stop(&id));
    until("the second answer", || said(&channels, &id).iter().any(|l| l == "kiwi: Now the second.")).await;
    assert!(said(&channels, &id).contains(&"* Stopped.".to_string()));
    assert_eq!(crew.turns_of("kiwi").len(), 2);
}

#[tokio::test]
async fn burst_mode_asks_all_at_once() {
    let (crew, channels) = setup(HandoffRules::default());
    let id = garden(&channels, true);
    *crew.pace_ms.lock().unwrap() = 30;
    channels.say(&id, "Ideas?").unwrap();
    quiet(&channels, &id).await;
    assert_eq!(*crew.most_at_once.lock().unwrap(), 3);
    assert_eq!(said(&channels, &id).len(), 4);
    crew.will("scout", vec![Act::Fail("no key".into())]);
    channels.say(&id, "@Scout alone").unwrap();
    quiet(&channels, &id).await;
    assert_eq!(said(&channels, &id).last().unwrap(), "* Scout cannot answer: no key");
}

#[tokio::test]
async fn a_team_has_a_chat_that_follows_it() {
    let (crew, channels) = setup(HandoffRules::default());
    let team = |members: &[&str]| TeamCard { id: "t1".into(), name: "Art".into(), lead: Some("palette".into()), members: members.iter().map(|m| m.to_string()).collect() };
    *crew.team_cards.lock().unwrap() = vec![team(&["scout", "palette"])];
    channels.sync_teams();
    channels.sync_teams();
    let all = channels.list();
    assert_eq!((all.len(), all[0].lead.as_deref(), all[0].members.len()), (1, Some("palette"), 2));
    let id = all[0].id.clone();
    assert!(channels.update(&id, &json!({ "name": "Other" })).is_err());
    assert!(channels.delete(&id).unwrap_err().contains("team"));
    *crew.team_cards.lock().unwrap() = vec![team(&["scout", "palette", "kiwi"])];
    channels.sync_teams();
    assert_eq!(channels.get(&id).unwrap().members.len(), 3);
    // Without bots it keeps its chat, for when one comes back.
    *crew.team_cards.lock().unwrap() = vec![team(&[])];
    channels.sync_teams();
    let kept = channels.get(&id).unwrap();
    assert_eq!((kept.team_id.as_deref(), kept.members.len()), (Some("t1"), 0));
    assert!(channels.say(&id, "Anyone?").unwrap_err().contains("Put a bot"));
}

#[tokio::test]
async fn a_deleted_teams_chat_stays_when_something_was_said_in_it() {
    let (crew, channels) = setup(HandoffRules::default());
    let team = |id: &str, name: &str| TeamCard { id: id.into(), name: name.into(), lead: None, members: vec!["scout".into()] };
    *crew.team_cards.lock().unwrap() = vec![team("t1", "Art"), team("t2", "Quiet")];
    channels.sync_teams();
    let old = channels.list().into_iter().find(|c| c.name == "Art").unwrap().id;
    channels.say(&old, "Hello").unwrap();
    quiet(&channels, &old).await;
    crew.team_cards.lock().unwrap().clear();
    channels.sync_teams();
    let left = channels.list();
    assert_eq!((left.len(), left[0].id.as_str(), left[0].team_id.as_deref()), (1, old.as_str(), None));
    // It still answers, and a new team with the same name does not take it over.
    *crew.team_cards.lock().unwrap() = vec![team("t1", "art")];
    channels.sync_teams();
    let new = channels.list().into_iter().find(|c| c.team_id.is_some()).unwrap();
    assert_eq!((new.name.as_str(), said(&channels, &new.id).len()), ("art team", 0));
    let before = said(&channels, &old).len();
    channels.say(&old, "Still there?").unwrap();
    quiet(&channels, &old).await;
    assert_eq!(said(&channels, &old).len(), before + 2);
    channels.delete(&old).unwrap();
}

#[tokio::test]
async fn work_that_came_back_to_a_channels_chat_shows_in_the_channel() {
    let (crew, channels) = setup(HandoffRules::default());
    let id = garden(&channels, false);
    channels.say(&id, "Go").unwrap();
    quiet(&channels, &id).await;
    let seat = crew.turns_of("kiwi")[0].thread_id.unwrap();
    assert!(channels.said_in_seat(seat, "kiwi", "The report is in."));
    assert!(!channels.said_in_seat(uuid::Uuid::new_v4(), "kiwi", "Elsewhere"));
    assert_eq!(said(&channels, &id).last().unwrap(), "kiwi: The report is in.");
}

#[test]
fn names_are_one_of_a_kind_and_members_are_bots() {
    let (_, channels) = setup(HandoffRules::default());
    garden(&channels, false);
    assert!(channels.create(&json!({ "name": "garden" })).unwrap_err().contains("already"));
    assert!(channels.create(&json!({ "name": "x", "members": ["nobody"] })).is_err());
    assert!(channels.create(&json!({ "name": "x", "members": ["scout"], "lead": "kiwi" })).is_err());
    assert!(channels.create(&json!({ "name": " " })).is_err());
}
