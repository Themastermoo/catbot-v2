//! Teams: names, order, who is in them, and what is left when one goes.

use std::sync::{Arc, Mutex};

use chat_hub::{BotTeam, ChatHubError, SqliteChatHub, TeamEdit};
use sql_ledger::SqlLedger;

fn hub() -> SqliteChatHub {
    SqliteChatHub::new(Arc::new(Mutex::new(SqlLedger::open_in_memory().unwrap()))).unwrap()
}

fn edit(name: &str) -> TeamEdit {
    TeamEdit { name: name.into(), ..TeamEdit::default() }
}

fn team(hub: &SqliteChatHub, id: &str) -> BotTeam {
    hub.list_teams().unwrap().into_iter().find(|t| t.team_id == id).unwrap()
}

fn ids(teams: &[BotTeam]) -> Vec<&str> {
    teams.iter().map(|t| t.team_id.as_str()).collect()
}

#[test]
fn a_name_is_one_of_a_kind_and_can_be_a_files_name() {
    let hub = hub();
    assert_eq!(hub.save_team(edit("  Art   Lab ")).unwrap().name, "Art Lab");
    for bad in ["", "  ", "a/b", "a\\b", "@art", "#art", ".art", "art lab", &"x".repeat(61)] {
        assert!(matches!(hub.save_team(edit(bad)), Err(ChatHubError::Refused(_))), "{bad:?}");
    }
    // Another name that gives the same id never writes over the first.
    assert_eq!(hub.save_team(edit("Art-Lab")).unwrap().team_id, "art-lab-2");
    assert_eq!(hub.list_teams().unwrap().len(), 2);
    let gone = TeamEdit { team_id: "nobody".into(), ..edit("New") };
    assert!(matches!(hub.save_team(gone), Err(ChatHubError::UnknownTeam)));
}

#[test]
fn a_change_keeps_the_order_the_bots_and_the_id() {
    let hub = hub();
    for name in ["One", "Two"] {
        hub.save_team(edit(name)).unwrap();
    }
    hub.set_bot_team("palette", Some("two")).unwrap();
    hub.save_team(TeamEdit { team_id: "two".into(), instructions: "Be kind.".into(), ..edit("Second") }).unwrap();
    let two = team(&hub, "two");
    assert_eq!((two.name.as_str(), two.sort_order, two.members.len()), ("Second", 1, 1));
}

#[test]
fn a_chief_is_one_of_the_teams_bots() {
    let hub = hub();
    let made = hub.save_team(TeamEdit { chief_bot_id: Some("moxie".into()), ..edit("Desk") }).unwrap();
    assert_eq!(made.members, ["moxie"]);
    let stranger = TeamEdit { team_id: "desk".into(), chief_bot_id: Some("palette".into()), ..edit("Desk") };
    assert!(matches!(hub.save_team(stranger), Err(ChatHubError::Refused(_))));
    // Saving the bot, as its settings do, leaves its place as it was.
    hub.upsert_bot(hub.get_bot("moxie").unwrap()).unwrap();
    assert_eq!(team(&hub, "desk").chief_bot_id.as_deref(), Some("moxie"));
    hub.set_bot_team("moxie", None).unwrap();
    assert_eq!(team(&hub, "desk").chief_bot_id, None);
}

#[test]
fn a_bot_cannot_go_to_a_team_that_is_not_there() {
    let hub = hub();
    hub.save_team(edit("Desk")).unwrap();
    hub.set_bot_team("moxie", Some("desk")).unwrap();
    assert!(matches!(hub.set_bot_team("moxie", Some("gone")), Err(ChatHubError::UnknownTeam)));
    assert_eq!(hub.get_bot("moxie").unwrap().team_id.as_deref(), Some("desk"));
}

#[test]
fn the_order_is_the_persons() {
    let hub = hub();
    for name in ["A", "B", "C"] {
        hub.save_team(edit(name)).unwrap();
    }
    assert_eq!(ids(&hub.order_teams(&["c".into(), "a".into()]).unwrap()), ["c", "a", "b"]);
    assert!(matches!(hub.order_teams(&["x".into()]), Err(ChatHubError::UnknownTeam)));
    assert_eq!(ids(&hub.list_teams().unwrap()), ["c", "a", "b"]);
    hub.save_team(edit("D")).unwrap();
    assert_eq!(ids(&hub.list_teams().unwrap()).last(), Some(&"d"));
}

#[test]
fn a_deleted_team_leaves_its_bots() {
    let hub = hub();
    hub.save_team(TeamEdit { chief_bot_id: Some("moxie".into()), ..edit("Desk") }).unwrap();
    let bots = hub.list_bots().unwrap().len();
    assert_eq!(hub.delete_team("desk").unwrap().members, ["moxie"]);
    assert_eq!((hub.list_bots().unwrap().len(), hub.get_bot("moxie").unwrap().team_id), (bots, None));
    assert!(matches!(hub.delete_team("desk"), Err(ChatHubError::UnknownTeam)));
    // A new team with the same name begins empty.
    assert!(hub.save_team(edit("Desk")).unwrap().members.is_empty());
}
