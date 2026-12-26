//! Channels that answer.
//!
//! A message goes to the bots it @names, or to the lead. They answer one after another and see what
//! the others said. A bot brings in another with @Name. A chain ends at a depth and a number of
//! replies. What the person says meanwhile waits until the bots are done.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use crew_port::{BotCard, ChannelSayPort, CrewLinks, named, one_line, outside_code, responders, short};
use serde_json::{Value, json};
use sql_ledger::{LedgerError, SqlLedger};
use team_port::HandoffRulesPort;
use tokio::sync::{Semaphore, watch};
use turn_port::{NoObserver, TurnError, TurnOrigin, TurnRequest, TurnRunnerPort};
use uuid::Uuid;

use crate::channel_store::{Channel, ChannelMessage, ChannelStore, OldJob, stamp};

/// The most of a channel's talk that one bot is shown at once.
const SHOWN: usize = 60;
const TEXT_MAX: usize = 100_000;

struct Busy {
    run: Uuid,
    cancel: watch::Sender<bool>,
    /// Bots at work now, with their turn and chat.
    answering: Vec<(String, Uuid, Uuid)>,
}

struct Inner {
    store: ChannelStore,
    links: CrewLinks,
    rules: Arc<dyn HandoffRulesPort>,
    busy: Mutex<HashMap<String, Busy>>,
    /// Said while the bots were at work.
    held: Mutex<HashMap<String, Vec<String>>>,
}

#[derive(Clone)]
pub struct Channels {
    inner: Arc<Inner>,
}

struct Turn {
    bot: BotCard,
    depth: u32,
    from: Option<BotCard>,
}

fn ids(v: &Value) -> Option<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    for id in v.as_array()?.iter().filter_map(Value::as_str) {
        if !out.iter().any(|o| o == id) {
            out.push(id.into());
        }
    }
    Some(out)
}

impl Channels {
    pub fn new(ledger: Arc<Mutex<SqlLedger>>, links: CrewLinks, rules: Arc<dyn HandoffRulesPort>) -> Result<Self, LedgerError> {
        let store = ChannelStore::new(ledger)?;
        Ok(Self { inner: Arc::new(Inner { store, links, rules, busy: Mutex::default(), held: Mutex::default() }) })
    }

    pub fn list(&self) -> Vec<Channel> {
        self.inner.store.list()
    }

    pub fn get(&self, id: &str) -> Option<Channel> {
        self.inner.store.get(id)
    }

    pub fn messages(&self, id: &str, limit: usize) -> Vec<ChannelMessage> {
        self.inner.store.messages(id, limit)
    }

    pub fn take_old_jobs(&self, keep: impl FnMut(&OldJob) -> Result<(), String>) {
        self.inner.store.take_old_jobs(keep);
    }

    /// As the page lists it: with who answers now.
    pub fn shown(&self, channel: &Channel) -> Value {
        let mut out = json!(channel);
        let busy = self.inner.busy.lock().unwrap();
        let now = busy.get(&channel.id);
        out["busy"] = json!(now.is_some());
        out["answering"] = json!(now.map(|b| b.answering.iter().map(|(bot, turn, thread)| json!({ "bot_id": bot, "turn_id": turn, "thread_id": thread })).collect::<Vec<_>>()).unwrap_or_default());
        out
    }

    fn changed(&self, id: &str) {
        if let Some(channel) = self.get(id) {
            self.inner.links.events.publish("channel.changed", json!({ "channel": self.shown(&channel) }));
        }
    }

    /// `{name, topic?, instructions?, members?, lead?, burst_mode?}`.
    pub fn create(&self, body: &Value) -> Result<Channel, String> {
        let blank = Channel {
            id: Uuid::new_v4().to_string(),
            name: String::new(),
            topic: String::new(),
            instructions: String::new(),
            burst_mode: false,
            max_concurrency: 4,
            team_id: None,
            members: Vec::new(),
            lead: None,
            created_at: stamp(),
        };
        self.fill(blank, body)
    }

    pub fn update(&self, id: &str, body: &Value) -> Result<Channel, String> {
        self.fill(self.get(id).ok_or("There is no such channel.")?, body)
    }

    fn fill(&self, mut c: Channel, body: &Value) -> Result<Channel, String> {
        let name = body["name"].as_str().map(one_line);
        let members = ids(&body["members"]);
        if c.team_id.is_some() {
            if name.as_ref().is_some_and(|n| *n != c.name) {
                return Err("A team chat has its team's name. Rename the team.".into());
            }
            if members.as_ref().is_some_and(|m| *m != c.members) {
                return Err("A team chat has its team's bots. Move bots between teams.".into());
            }
        }
        if let Some(name) = name {
            c.name = name;
        }
        if c.name.is_empty() || c.name.chars().count() > 80 {
            return Err("Give the channel a name of 1 to 80 characters.".into());
        }
        if let Some(members) = members {
            if let Some(gone) = members.iter().find(|m| self.inner.links.crew.bot(m).is_none()) {
                return Err(format!("There is no bot {gone}."));
            }
            c.members = members;
        }
        if let Some(lead) = body["lead"].as_str() {
            if !c.members.iter().any(|m| m == lead) {
                return Err("The lead has to be one of the channel's bots.".into());
            }
            c.lead = Some(lead.into());
        }
        c.lead = c.lead.filter(|l| c.members.contains(l)).or_else(|| c.members.first().cloned());
        for (key, field) in [("topic", &mut c.topic), ("instructions", &mut c.instructions)] {
            if let Some(text) = body[key].as_str() {
                *field = text.trim().into();
            }
        }
        if let Some(on) = body["burst_mode"].as_bool() {
            c.burst_mode = on;
        }
        self.inner.store.save(&c)?;
        self.changed(&c.id);
        Ok(c)
    }

    pub fn add_member(&self, id: &str, bot: &str, lead: bool) -> Result<Channel, String> {
        let c = self.get(id).ok_or("There is no such channel.")?;
        let mut members = c.members.clone();
        if !members.iter().any(|m| m == bot) {
            members.push(bot.into());
        }
        let mut body = json!({ "members": members });
        if lead {
            body["lead"] = json!(bot);
        }
        self.fill(c, &body)
    }

    pub fn delete(&self, id: &str) -> Result<(), String> {
        let c = self.get(id).ok_or("There is no such channel.")?;
        if c.team_id.is_some() {
            return Err("A team chat stays while its team does.".into());
        }
        self.inner.held.lock().unwrap().remove(id);
        self.stop(id);
        self.inner.store.delete(id)?;
        self.inner.links.events.publish("channel.changed", json!({ "deleted": id }));
        Ok(())
    }

    /// One chat for each team, with the team's bots. Cheap: call it when bots or teams may have
    /// changed.
    pub fn sync_teams(&self) {
        // Teams that can't be read are not teams that are gone.
        let Ok(teams) = self.inner.links.crew.teams() else { return };
        for id in self.inner.store.sync(&teams) {
            if self.get(&id).is_some() {
                self.changed(&id);
            } else {
                self.inner.links.events.publish("channel.changed", json!({ "deleted": id }));
            }
        }
    }

    fn post(&self, channel: &str, sender: &str, is_bot: bool, body: &str, kind: &str, thread: Option<Uuid>) -> Result<ChannelMessage, String> {
        let m = self.inner.store.post(channel, sender, is_bot, body, kind, thread)?;
        self.inner.links.events.publish("channel.message", json!({ "message": m }));
        Ok(m)
    }

    fn note(&self, channel: &str, text: &str) {
        let _ = self.post(channel, "catbot", false, text, "note", None);
    }

    /// The person says something. True: the bots are still at work, and answer it after that.
    pub fn say(&self, id: &str, text: &str) -> Result<(ChannelMessage, bool), String> {
        let text = text.trim();
        let channel = self.get(id).ok_or("There is no such channel.")?;
        if text.is_empty() {
            return Err("Write something first.".into());
        }
        if text.len() > TEXT_MAX {
            return Err("That is too long for one message.".into());
        }
        if channel.members.is_empty() {
            return Err("Put a bot in the channel first.".into());
        }
        if !self.inner.links.turns.ready() {
            return Err("Chat is not ready yet. Try again in a moment.".into());
        }
        let message = self.post(id, "person", false, text, "message", None)?;
        self.inner.held.lock().unwrap().entry(id.into()).or_default().push(text.into());
        let waits = !self.release(id);
        Ok((message, waits))
    }

    /// Answers what was said, if the channel is free. All that waited counts as one message.
    fn release(&self, id: &str) -> bool {
        let (said, stop, run) = {
            let mut busy = self.inner.busy.lock().unwrap();
            if busy.contains_key(id) {
                return false;
            }
            let Some(said) = self.inner.held.lock().unwrap().remove(id).filter(|h| !h.is_empty()) else { return false };
            let (cancel, stop) = watch::channel(false);
            let run = Uuid::new_v4();
            busy.insert(id.into(), Busy { run, cancel, answering: Vec::new() });
            (said.join("\n\n"), stop, run)
        };
        let me = self.clone();
        let id = id.to_string();
        tokio::spawn(async move {
            me.answer(&id, &said, &stop).await;
            {
                let mut busy = me.inner.busy.lock().unwrap();
                if busy.get(&id).is_some_and(|b| b.run == run) {
                    busy.remove(&id);
                }
            }
            me.changed(&id);
            me.release(&id);
        });
        true
    }

    /// Stops the bots in this channel. What was said meanwhile is answered next.
    pub fn stop(&self, id: &str) -> bool {
        self.inner.busy.lock().unwrap().get(id).is_some_and(|b| b.cancel.send(true).is_ok())
    }

    pub fn shut_down(&self) {
        self.inner.held.lock().unwrap().clear();
        for busy in self.inner.busy.lock().unwrap().values() {
            let _ = busy.cancel.send(true);
        }
    }

    fn members(&self, channel: &Channel) -> Vec<BotCard> {
        channel.members.iter().filter_map(|m| self.inner.links.crew.bot(m)).filter(|b| !b.archived).collect()
    }

    async fn answer(&self, id: &str, said: &str, stop: &watch::Receiver<bool>) {
        let Some(channel) = self.get(id) else { return };
        let members = self.members(&channel);
        if members.is_empty() {
            return self.note(id, "None of this channel's bots is here any more.");
        }
        let said = outside_code(said);
        let all_at_once = channel.burst_mode && named(&said, &members).is_empty();
        let asked = if all_at_once { members.clone() } else { responders(&said, &members, channel.lead.as_deref()) };
        let rules = self.inner.rules.rules();
        let most = (asked.len() as u32).max(rules.room_replies);
        let mut queue: VecDeque<Turn> = asked.into_iter().map(|bot| Turn { bot, depth: 0, from: None }).collect();
        let mut answered: Vec<String> = Vec::new();
        let mut done = 0;

        if all_at_once {
            let room = Arc::new(Semaphore::new(channel.max_concurrency));
            let turns: Vec<_> = queue
                .drain(..)
                .map(|turn| {
                    let (me, id, stop, room) = (self.clone(), id.to_string(), stop.clone(), room.clone());
                    tokio::spawn(async move {
                        let _place = room.acquire_owned().await;
                        let reply = me.turn(&id, &turn, &stop).await;
                        (turn, reply)
                    })
                })
                .collect();
            for joined in turns {
                let Ok((turn, reply)) = joined.await else { continue };
                done += 1;
                answered.push(turn.bot.id.clone());
                if let Some(reply) = reply {
                    self.hand_on(id, &turn, &reply, &members, &answered, &mut queue, done, most);
                }
            }
        }
        while let Some(turn) = queue.pop_front() {
            if *stop.borrow() {
                break;
            }
            let reply = self.turn(id, &turn, stop).await;
            done += 1;
            answered.push(turn.bot.id.clone());
            if let Some(reply) = reply {
                self.hand_on(id, &turn, &reply, &members, &answered, &mut queue, done, most);
            }
        }
        if *stop.borrow() {
            self.note(id, "Stopped.");
        }
    }

    /// Queues the bots that a reply @names, as far as the limits go.
    #[allow(clippy::too_many_arguments)]
    fn hand_on(&self, id: &str, turn: &Turn, reply: &str, members: &[BotCard], answered: &[String], queue: &mut VecDeque<Turn>, done: u32, most: u32) {
        let rules = self.inner.rules.rules();
        let others: Vec<BotCard> = members.iter().filter(|b| b.id != turn.bot.id).cloned().collect();
        let me = &turn.bot.name;
        for next in named(&outside_code(reply), &others) {
            // One that has answered gets the work again only when the bot it handed to hands it back.
            let back = turn.from.as_ref().is_some_and(|f| f.id == next.id);
            if (answered.contains(&next.id) && !back) || queue.iter().any(|t| t.bot.id == next.id) {
                continue;
            }
            if !rules.unlimited && turn.depth + 1 > rules.room_depth {
                self.note(id, &format!("{me} asked {} to help, but hand-offs here go only {} deep.", next.name, rules.room_depth));
                continue;
            }
            if !rules.unlimited && done + queue.len() as u32 >= most {
                self.note(id, &format!("{me} asked {} to help, but one message brings at most {most} replies.", next.name));
                continue;
            }
            self.note(id, &format!("{me} handed this to {}.", next.name));
            queue.push_back(Turn { bot: next, depth: turn.depth + 1, from: Some(turn.bot.clone()) });
        }
    }

    /// One bot's turn: it is shown what was said since its last one, and its reply is posted.
    async fn turn(&self, id: &str, turn: &Turn, stop: &watch::Receiver<bool>) -> Option<String> {
        let inner = &self.inner;
        if *stop.borrow() {
            return None;
        }
        let channel = self.get(id)?;
        let bot = &turn.bot;
        let (thread, seen) = match inner.store.seat(id, &bot.id).filter(|(t, _)| inner.links.desk.exists(*t)) {
            Some(seat) => seat,
            None => match inner.links.desk.open_chat(&bot.id, &format!("#{}", channel.name)) {
                Ok(thread) => (thread, 0),
                Err(why) => {
                    self.note(id, &format!("{} cannot answer: {why}", bot.name));
                    return None;
                }
            },
        };
        let talk = inner.store.after(id, seen, SHOWN);
        inner.store.set_seat(id, &bot.id, thread, talk.last().map_or(seen, |m| m.row));
        let turn_id = Uuid::new_v4();
        if let Some(b) = inner.busy.lock().unwrap().get_mut(id) {
            b.answering.push((bot.id.clone(), turn_id, thread));
        }
        self.changed(id);
        let request = TurnRequest {
            turn_id,
            bot_id: bot.id.clone(),
            thread_id: Some(thread),
            text: self.cue(&channel, turn, &talk),
            attachments: Vec::new(),
            origin: TurnOrigin::Channel { channel_id: id.into() },
            engine_id: None,
            model: None,
            cancel: stop.clone(),
        };
        let outcome = inner.links.turns.run_turn(request, Arc::new(NoObserver)).await;
        if let Some(b) = inner.busy.lock().unwrap().get_mut(id) {
            b.answering.retain(|(_, t, _)| *t != turn_id);
        }
        // Deleted while the bot wrote.
        self.get(id)?;
        let reply = match outcome {
            Ok(done) if !done.reply.trim().is_empty() => {
                let _ = self.post(id, &bot.id, true, done.reply.trim(), "message", Some(thread));
                Some(done.reply)
            }
            Ok(_) => {
                self.note(id, &format!("{} gave no answer.", bot.name));
                None
            }
            Err(TurnError::Stopped) => None,
            Err(why) => {
                self.note(id, &format!("{} cannot answer: {}", bot.name, short(&why.to_string(), 300)));
                None
            }
        };
        self.changed(id);
        reply
    }

    fn cue(&self, channel: &Channel, turn: &Turn, talk: &[ChannelMessage]) -> String {
        let crew = &self.inner.links.crew;
        let me = &turn.bot;
        let others: Vec<String> = self
            .members(channel)
            .into_iter()
            .filter(|b| b.id != me.id)
            .map(|b| if channel.lead.as_ref() == Some(&b.id) { format!("{} (the lead)", b.name) } else { b.name })
            .collect();
        let mut text = format!(
            "This is the channel #{}, a group chat of the person and the bots {}.",
            channel.name,
            if others.is_empty() { "(only you)".into() } else { others.join(", ") }
        );
        if channel.lead.as_ref() == Some(&me.id) {
            text.push_str(" You are its lead: you answer what is not for someone by @Name.");
        }
        for (what, words) in [("It is about", &channel.topic), ("Its instructions", &channel.instructions)] {
            if !words.trim().is_empty() {
                text.push_str(&format!("\n{what}: {}", words.trim()));
            }
        }
        text.push_str("\n\nSaid since your last turn:\n");
        for m in talk.iter().filter(|m| m.kind == "message" && m.sender_id != me.id) {
            let who = if m.sender_is_bot { crew.name_of(&m.sender_id) } else { "The person".into() };
            text.push_str(&format!("\n[{who}]: {}\n", m.body));
        }
        match &turn.from {
            Some(from) => text.push_str(&format!("\n({} handed this to you.", from.name)),
            None => text.push_str("\n(It is your turn to answer the person."),
        }
        text.push_str(&format!(
            " Answer as {}, briefly, and do not repeat what others said. Your reply is posted in the channel. To bring in another bot here, write @Name and what you need from it. To only mention a bot, leave the @ out.)",
            me.name
        ));
        text
    }

    /// A bot went on, in its chat for a channel, with work that came back from another bot: the
    /// channel sees it too. False: that chat is not a channel's.
    pub fn said_in_seat(&self, thread: Uuid, bot: &str, text: &str) -> bool {
        let Some((channel, owner)) = self.inner.store.seat_of(thread) else { return false };
        owner == bot && !text.trim().is_empty() && self.post(&channel, bot, true, text.trim(), "message", Some(thread)).is_ok()
    }
}

impl ChannelSayPort for Channels {
    fn say(&self, channel_id: &str, text: &str) -> Result<(), String> {
        Channels::say(self, channel_id, text).map(|_| ())
    }
}
