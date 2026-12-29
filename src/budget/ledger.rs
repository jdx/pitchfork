//! Who holds and who waits for the machine's budget.
//!
//! Accounts take turns: when capacity is free it goes to the first waiting
//! request of the account whose turn it is, and that account goes to the back.
//! Within an account, requests keep their order. A request whose turn it is
//! and that does not fit holds back everyone behind it, so a large one is
//! never starved by small ones. An account that already holds as much as one
//! may is passed over, since waiting for it would only leave capacity idle.

use crate::budget::protocol::{
    Amount, Entry, Failure, LeaseStatus, Limit, Reason, Snapshot, State, code,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, VecDeque};
use std::time::{Duration, Instant};

/// How many requests of one account may wait, and how many leases it may hold.
pub const MAX_WAITING: usize = 64;
pub const MAX_GRANTED: usize = 1024;

/// How long a waiting request keeps its place with nobody connected for it.
pub const KEEP_PLACE: Duration = Duration::from_secs(30);

/// How long such a request holds back those behind it when it is its turn,
/// so that all clients can come back after a restart before anyone is served.
const HOLD_LINE: Duration = Duration::from_secs(1);

/// The longest label kept, in bytes.
const MAX_LABEL: usize = 256;

/// Tolerance for fractional cores that add up exactly.
const EPSILON: f64 = 1e-9;

/// The budget, and what one account may hold of it.
#[derive(Debug, Clone, Default)]
pub struct Rules {
    pub budget: Limit,
    /// Percent of each resource.
    pub account_share: u8,
    pub exceptions: BTreeMap<u32, u8>,
}

impl Rules {
    pub fn account_limit(&self, uid: u32) -> Limit {
        let share = f64::from(*self.exceptions.get(&uid).unwrap_or(&self.account_share)) / 100.0;
        Limit {
            cpu: self.budget.cpu.map(|cpu| cpu * share),
            memory: self.budget.memory.map(|m| (m as f64 * share) as u64),
        }
    }

    /// What a request for `asked` can get: no more than its account may hold,
    /// so that a larger one runs at the limit rather than never.
    fn reduce(&self, uid: u32, asked: Amount) -> Amount {
        let limit = self.account_limit(uid);
        Amount {
            cpu: limit.cpu.map_or(asked.cpu, |l| asked.cpu.min(l)),
            memory: limit.memory.map_or(asked.memory, |l| asked.memory.min(l)),
        }
    }
}

/// Whether `more` fits beside `used`. Something not asked for always fits,
/// even where the limit is already passed.
fn fits(limit: &Limit, used: Amount, more: Amount) -> bool {
    let cpu = limit
        .cpu
        .is_none_or(|l| more.cpu <= 0.0 || used.cpu + more.cpu <= l + EPSILON);
    let memory = limit
        .memory
        .is_none_or(|l| more.memory == 0 || used.memory.saturating_add(more.memory) <= l);
    cpu && memory
}

/// The process a lease belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Holder {
    pub pid: u32,
    pub start: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Lease {
    id: String,
    uid: u32,
    label: String,
    holder: Holder,
    asked: Amount,
    /// Set when granted, and kept if the budget changes afterwards.
    granted: Option<Amount>,
    since: u64,
    granted_at: Option<u64>,
    /// Connections following it, and since when there are none.
    #[serde(skip)]
    followers: usize,
    #[serde(skip)]
    alone_since: Option<Instant>,
}

/// What is written down for the next run of the service.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Saved {
    /// The boot these processes belong to.
    pub boot: String,
    granted: Vec<Lease>,
    /// In order within each account.
    waiting: Vec<Lease>,
    turns: Vec<u32>,
}

#[derive(Debug, Default)]
pub struct Ledger {
    rules: Rules,
    granted: BTreeMap<String, Lease>,
    /// Never holds an empty queue. `turns` has exactly the same accounts.
    waiting: BTreeMap<u32, VecDeque<Lease>>,
    turns: VecDeque<u32>,
}

impl Ledger {
    pub fn new(rules: Rules) -> Self {
        Self {
            rules,
            ..Self::default()
        }
    }

    /// Take over what an earlier run wrote down. Granted leases stay granted,
    /// even if they no longer fit; waiting ones keep their place for as long
    /// as [`KEEP_PLACE`] without their client.
    pub fn restore(rules: Rules, saved: Saved, now: Instant) -> Self {
        let mut ledger = Self::new(rules);
        for lease in saved.granted {
            ledger.granted.insert(lease.id.clone(), lease);
        }
        for mut lease in saved.waiting {
            lease.alone_since = Some(now);
            ledger
                .waiting
                .entry(lease.uid)
                .or_default()
                .push_back(lease);
        }
        for uid in saved.turns {
            if ledger.waiting.contains_key(&uid) && !ledger.turns.contains(&uid) {
                ledger.turns.push_back(uid);
            }
        }
        for uid in ledger.waiting.keys() {
            if !ledger.turns.contains(uid) {
                ledger.turns.push_back(*uid);
            }
        }
        ledger
    }

    pub fn save(&self, boot: &str) -> Saved {
        Saved {
            boot: boot.to_string(),
            granted: self.granted.values().cloned().collect(),
            waiting: self.waiting.values().flatten().cloned().collect(),
            turns: self.turns.iter().copied().collect(),
        }
    }

    /// Ask for `asked`, at the back of `uid`'s requests.
    pub fn reserve(
        &mut self,
        id: String,
        uid: u32,
        label: &str,
        holder: Holder,
        asked: Amount,
        now: u64,
    ) -> Result<(), Failure> {
        if !asked.cpu.is_finite() || asked.cpu < 0.0 {
            return Err(Failure::new(
                code::INVALID,
                format!("cpu must be a number of cores from 0, not {}", asked.cpu),
            ));
        }
        if asked.cpu == 0.0 && asked.memory == 0 {
            return Err(Failure::new(code::INVALID, "nothing was asked for"));
        }
        // IDs are random, so this is no accident.
        let mut leases = self.granted.values().chain(self.waiting.values().flatten());
        if leases.any(|l| l.id == id) {
            return Err(Failure::new(code::INVALID, "this ID is in use"));
        }
        if self.waiting.get(&uid).map_or(0, VecDeque::len) >= MAX_WAITING {
            return Err(Failure::new(
                code::TOO_MANY,
                format!("{MAX_WAITING} requests of this account are already waiting"),
            ));
        }
        if self.holds_too_many(uid) {
            return Err(Failure::new(
                code::TOO_MANY,
                format!("this account already holds {MAX_GRANTED} reservations"),
            ));
        }
        self.waiting.entry(uid).or_default().push_back(Lease {
            id,
            uid,
            label: clean_label(label),
            holder,
            asked,
            granted: None,
            since: now,
            granted_at: None,
            followers: 1,
            alone_since: None,
        });
        if !self.turns.contains(&uid) {
            self.turns.push_back(uid);
        }
        Ok(())
    }

    /// Follow lease `id` of `uid` on one more connection, and pass it to
    /// `holder` if given. False if the account has no such lease.
    pub fn claim(&mut self, id: &str, uid: u32, holder: Option<Holder>) -> bool {
        let Some(lease) = self.find_mut(id, uid) else {
            return false;
        };
        lease.followers += 1;
        lease.alone_since = None;
        if let Some(holder) = holder {
            lease.holder = holder;
        }
        true
    }

    /// A connection following lease `id` is gone.
    pub fn unfollow(&mut self, id: &str, uid: u32, now: Instant) {
        if let Some(lease) = self.find_mut(id, uid) {
            lease.followers = lease.followers.saturating_sub(1);
            if lease.followers == 0 {
                lease.alone_since = Some(now);
            }
        }
    }

    fn find_mut(&mut self, id: &str, uid: u32) -> Option<&mut Lease> {
        // Another account's lease is not told apart from one that is gone.
        if let Some(lease) = self.granted.get_mut(id) {
            return (lease.uid == uid).then_some(lease);
        }
        self.waiting.get_mut(&uid)?.iter_mut().find(|l| l.id == id)
    }

    /// End lease `id` of `uid`, waiting or granted. False if there is none.
    pub fn release(&mut self, id: &str, uid: u32) -> bool {
        self.remove_where(|l| l.id == id && l.uid == uid)
    }

    /// End leases whose holder `is_running` says is gone, and waiting ones
    /// nobody has been connected for in a while. Returns whether there were
    /// any.
    pub fn reap(&mut self, is_running: impl Fn(Holder) -> bool, now: Instant) -> bool {
        self.remove_where(|l| {
            let abandoned = l.granted.is_none()
                && l.alone_since
                    .is_some_and(|since| now.duration_since(since) >= KEEP_PLACE);
            abandoned || !is_running(l.holder)
        })
    }

    fn remove_where(&mut self, remove: impl Fn(&Lease) -> bool) -> bool {
        let before = self.len();
        self.granted.retain(|_, l| !remove(l));
        for queue in self.waiting.values_mut() {
            queue.retain(|l| !remove(l));
        }
        self.waiting.retain(|_, queue| !queue.is_empty());
        self.turns.retain(|uid| self.waiting.contains_key(uid));
        self.len() != before
    }

    fn len(&self) -> usize {
        self.granted.len() + self.waiting.values().map(VecDeque::len).sum::<usize>()
    }

    fn used(&self, of: impl Fn(&Lease) -> bool) -> Amount {
        self.granted
            .values()
            .filter(|l| of(l))
            .filter_map(|l| l.granted)
            .fold(Amount::default(), |sum, a| sum + a)
    }

    fn holds_too_many(&self, uid: u32) -> bool {
        self.granted.values().filter(|l| l.uid == uid).count() >= MAX_GRANTED
    }

    /// Whether account `uid` may hold `more` beside what it holds.
    fn account_has_room(&self, uid: u32, more: Amount) -> bool {
        if self.holds_too_many(uid) {
            return false;
        }
        let used = self.used(|l| l.uid == uid);
        fits(&self.rules.account_limit(uid), used, more)
    }

    /// Grant what fits, at `now` in seconds since the Unix epoch. Returns
    /// whether anything was granted.
    pub fn admit(&mut self, now: u64, clock: Instant) -> bool {
        let mut any = false;
        while let Some((uid, at)) = self.next_to_grant(clock) {
            let queue = self.waiting.get_mut(&uid).expect("has a request");
            let mut lease = queue.remove(at).expect("has this request");
            let more_waiting = !queue.is_empty();
            lease.granted = Some(self.rules.reduce(uid, lease.asked));
            lease.granted_at = Some(now);
            self.granted.insert(lease.id.clone(), lease);
            self.turns.retain(|u| *u != uid);
            if more_waiting {
                self.turns.push_back(uid);
            } else {
                self.waiting.remove(&uid);
            }
            any = true;
        }
        any
    }

    /// The request that can be granted now: its account and place there.
    ///
    /// Never one without a client. That client may have given up unheard, and
    /// a holder that lives on would then keep a share nobody uses.
    fn next_to_grant(&self, clock: Instant) -> Option<(u32, usize)> {
        for uid in &self.turns {
            let mut queue = self.waiting.get(uid)?.iter().enumerate();
            let Some((at, first)) = queue.find(|(_, l)| {
                l.alone_since
                    .is_none_or(|since| clock.duration_since(since) < HOLD_LINE)
            }) else {
                continue;
            };
            let amount = self.rules.reduce(*uid, first.asked);
            if !self.account_has_room(*uid, amount) {
                continue;
            }
            // Its turn: if it does not fit, those behind it wait as well.
            let fits = fits(&self.rules.budget, self.used(|_| true), amount);
            return (fits && first.alone_since.is_none()).then_some((*uid, at));
        }
        None
    }

    /// Where lease `id` of `uid` stands.
    pub fn status(&self, id: &str, uid: u32) -> LeaseStatus {
        let status = |state, amount, ahead, reason| LeaseStatus {
            lease: id.to_string(),
            state,
            amount,
            ahead,
            reason,
        };
        if let Some(lease) = self.granted.get(id).filter(|l| l.uid == uid) {
            return status(
                State::Granted,
                lease.granted.unwrap_or_default(),
                None,
                None,
            );
        }
        let place = self
            .waiting
            .get(&uid)
            .and_then(|q| q.iter().position(|l| l.id == id).map(|at| (at, &q[at])));
        let Some((at, lease)) = place else {
            return status(State::Gone, Amount::default(), None, None);
        };
        let amount = self.rules.reduce(uid, lease.asked);
        let ahead = self.ahead(uid, at);
        let reason = if at == 0 && !self.account_has_room(uid, amount) {
            Reason::AccountLimit
        } else if ahead == 0 {
            Reason::Capacity
        } else {
            Reason::Turn
        };
        status(State::Waiting, amount, Some(ahead), Some(reason))
    }

    /// How many requests come before the one at `at` in `uid`'s queue, with
    /// accounts taking turns.
    fn ahead(&self, uid: u32, at: usize) -> usize {
        let mine = self.turns.iter().position(|u| *u == uid).unwrap_or(0);
        let others = self.turns.iter().enumerate().filter(|(_, u)| **u != uid);
        at + others
            .map(|(turn, u)| {
                let rounds = at + usize::from(turn < mine);
                self.waiting.get(u).map_or(0, VecDeque::len).min(rounds)
            })
            .sum::<usize>()
    }

    /// The holders of all leases, to watch.
    pub fn holders(&self) -> impl Iterator<Item = Holder> + '_ {
        let waiting = self.waiting.values().flatten();
        self.granted.values().chain(waiting).map(|l| l.holder)
    }

    /// What `uid` may see, with accounts named by `name`. Root sees all.
    pub fn snapshot(&self, uid: u32, name: impl Fn(u32) -> String) -> Snapshot {
        let entry = |l: &Lease| {
            let full = uid == 0 || l.uid == uid;
            Entry {
                account: name(l.uid),
                amount: l
                    .granted
                    .unwrap_or_else(|| self.rules.reduce(l.uid, l.asked)),
                since: l.since,
                granted_at: l.granted_at,
                lease: full.then(|| l.id.clone()),
                label: full.then(|| l.label.clone()),
                pid: full.then_some(l.holder.pid),
            }
        };
        let mut waiting: Vec<_> = self
            .waiting
            .iter()
            .flat_map(|(uid, q)| {
                q.iter()
                    .enumerate()
                    .map(|(at, l)| (self.ahead(*uid, at), l))
            })
            .collect();
        waiting.sort_by_key(|(ahead, _)| *ahead);
        let mut granted: Vec<_> = self.granted.values().collect();
        granted.sort_by_key(|l| (l.granted_at, l.since));
        Snapshot {
            budget: self.rules.budget,
            account_limit: self.rules.account_limit(uid),
            used: self.used(|_| true),
            measured: None,
            granted: granted.into_iter().map(entry).collect(),
            waiting: waiting.into_iter().map(|(_, l)| entry(l)).collect(),
        }
    }
}

/// `label` cut to a sensible length, without control characters: it ends up
/// on other people's terminals.
fn clean_label(label: &str) -> String {
    let mut clean = String::new();
    for c in label.chars() {
        let c = if c.is_control() { ' ' } else { c };
        if clean.len() + c.len_utf8() > MAX_LABEL {
            break;
        }
        clean.push(c);
    }
    clean
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALICE: u32 = 1001;
    const BOB: u32 = 1002;
    const CAROL: u32 = 1003;

    fn ledger(cpu: f64, share: u8) -> Ledger {
        Ledger::new(Rules {
            budget: Limit {
                cpu: Some(cpu),
                memory: None,
            },
            account_share: share,
            exceptions: BTreeMap::new(),
        })
    }

    fn holder(pid: u32) -> Holder {
        Holder { pid, start: 7 }
    }

    fn cores(cpu: f64) -> Amount {
        Amount { cpu, memory: 0 }
    }

    fn ask(l: &mut Ledger, id: &str, uid: u32, cpu: f64) -> LeaseStatus {
        l.reserve(id.into(), uid, id, holder(1), cores(cpu), 0)
            .unwrap();
        l.admit(0, Instant::now());
        l.status(id, uid)
    }

    fn granted(l: &Ledger) -> Vec<&str> {
        l.granted.keys().map(String::as_str).collect()
    }

    #[test]
    fn accounts_share_one_budget() {
        let mut l = ledger(10.0, 80);
        assert_eq!(ask(&mut l, "a", ALICE, 8.0).state, State::Granted);
        let b = ask(&mut l, "b", BOB, 8.0);
        assert_eq!(b.state, State::Waiting);
        assert_eq!((b.ahead, b.reason), (Some(0), Some(Reason::Capacity)));
        assert!(l.release("a", ALICE));
        assert!(l.admit(0, Instant::now()));
        assert_eq!(l.status("b", BOB).state, State::Granted);
    }

    #[test]
    fn one_account_cannot_hold_everything() {
        let mut l = ledger(8.0, 75);
        let a = ask(&mut l, "a", ALICE, 64.0);
        assert_eq!((a.state, a.amount.cpu), (State::Granted, 6.0));
        let a2 = ask(&mut l, "a2", ALICE, 1.0);
        assert_eq!(a2.reason, Some(Reason::AccountLimit));
        // Passed over, not holding back an account with room of its own.
        assert_eq!(ask(&mut l, "b", BOB, 2.0).state, State::Granted);
    }

    #[test]
    fn an_account_can_have_its_own_share() {
        let mut l = ledger(8.0, 50);
        l.rules.exceptions.insert(BOB, 100);
        assert_eq!(ask(&mut l, "b", BOB, 8.0).amount.cpu, 8.0);
        assert_eq!(l.rules.account_limit(ALICE).cpu, Some(4.0));
    }

    #[test]
    fn accounts_take_turns_and_keep_their_own_order() {
        let mut l = ledger(1.0, 100);
        ask(&mut l, "held", CAROL, 1.0);
        for id in ["a1", "a2", "a3"] {
            ask(&mut l, id, ALICE, 1.0);
        }
        ask(&mut l, "b1", BOB, 1.0);
        let expected = ["a1", "b1", "a2", "a3"];
        let shown: Vec<_> = l
            .snapshot(0, |u| u.to_string())
            .waiting
            .into_iter()
            .map(|e| e.label.unwrap())
            .collect();
        assert_eq!(shown, expected);
        for (ahead, id) in expected.iter().enumerate() {
            let uid = if id.starts_with('a') { ALICE } else { BOB };
            assert_eq!(l.status(id, uid).ahead, Some(ahead), "{id}");
        }
        let mut last = "held".to_string();
        for id in expected {
            let uid = l.granted[&last].uid;
            l.release(&last, uid);
            l.admit(0, Instant::now());
            assert_eq!(granted(&l), [id]);
            last = id.to_string();
        }
    }

    #[test]
    fn a_large_request_is_not_starved_by_small_ones() {
        let mut l = ledger(4.0, 100);
        ask(&mut l, "small", ALICE, 1.0);
        assert_eq!(ask(&mut l, "large", BOB, 4.0).state, State::Waiting);
        for i in 0..5 {
            let s = ask(&mut l, &format!("more{i}"), ALICE, 1.0);
            assert_eq!((s.state, s.reason), (State::Waiting, Some(Reason::Turn)));
        }
        l.release("small", ALICE);
        l.admit(0, Instant::now());
        assert_eq!(granted(&l), ["large"]);
    }

    #[test]
    fn another_accounts_lease_looks_gone() {
        let mut l = ledger(4.0, 100);
        ask(&mut l, "a", ALICE, 4.0);
        ask(&mut l, "a2", ALICE, 1.0);
        for id in ["a", "a2", "none"] {
            assert!(!l.release(id, BOB));
            assert!(!l.claim(id, BOB, Some(holder(9))));
            assert_eq!(l.status(id, BOB).state, State::Gone);
        }
        assert_eq!(l.status("a", ALICE).state, State::Granted);
        assert!(l.holders().all(|h| h == holder(1)));

        let seen = l.snapshot(BOB, |u| u.to_string());
        assert_eq!(seen.granted[0].amount.cpu, 4.0);
        assert_eq!(seen.granted[0].account, ALICE.to_string());
        for e in seen.granted.iter().chain(&seen.waiting) {
            assert_eq!((&e.label, &e.lease, e.pid), (&None, &None, None));
        }
        assert!(
            l.snapshot(ALICE, |u| u.to_string()).granted[0]
                .label
                .is_some()
        );
        assert!(l.snapshot(0, |u| u.to_string()).granted[0].label.is_some());
    }

    #[test]
    fn invalid_amounts_are_refused() {
        let mut l = ledger(4.0, 100);
        for cpu in [-3.0, f64::NAN, f64::INFINITY, 0.0, -0.0] {
            let refused = l.reserve("x".into(), ALICE, "x", holder(1), cores(cpu), 0);
            assert_eq!(refused.unwrap_err().code, code::INVALID, "{cpu}");
        }
        assert_eq!(l.len(), 0);
    }

    #[test]
    fn waiting_requests_are_limited_per_account() {
        let mut l = ledger(1.0, 100);
        ask(&mut l, "held", CAROL, 1.0);
        for i in 0..MAX_WAITING {
            ask(&mut l, &format!("a{i}"), ALICE, 1.0);
        }
        let refused = l.reserve("more".into(), ALICE, "x", holder(1), cores(1.0), 0);
        assert_eq!(refused.unwrap_err().code, code::TOO_MANY);
        assert_eq!(ask(&mut l, "b", BOB, 1.0).ahead, Some(1));
    }

    #[test]
    fn held_reservations_are_limited_per_account() {
        let mut l = ledger(2048.0, 100);
        for i in 0..MAX_GRANTED - 1 {
            ask(&mut l, &format!("a{i}"), ALICE, 1.0);
        }
        ask(&mut l, "all", CAROL, 1025.0);
        // Accepted, since the account may hold one more.
        ask(&mut l, "last", ALICE, 1.0);
        ask(&mut l, "over", ALICE, 1.0);
        ask(&mut l, "b", BOB, 1.0);
        l.release("all", CAROL);
        l.admit(0, Instant::now());
        assert_eq!(l.status("last", ALICE).state, State::Granted);
        assert_eq!(l.status("over", ALICE).reason, Some(Reason::AccountLimit));
        assert_eq!(l.status("b", BOB).state, State::Granted);
        l.release("a0", ALICE);
        l.admit(0, Instant::now());
        assert_eq!(l.status("over", ALICE).state, State::Granted);
    }

    #[test]
    fn a_lease_ends_with_its_holder() {
        let mut l = ledger(4.0, 100);
        ask(&mut l, "a", ALICE, 4.0);
        ask(&mut l, "b", BOB, 4.0);
        let now = Instant::now();
        assert!(!l.reap(|_| true, now));
        // Passed on: the first holder no longer matters.
        assert!(l.claim("a", ALICE, Some(holder(2))));
        assert!(!l.reap(|h| h != holder(3), now));
        assert!(l.reap(|h| h != holder(2), now));
        l.admit(0, Instant::now());
        assert_eq!(granted(&l), ["b"]);
    }

    #[test]
    fn a_waiting_request_keeps_its_place_for_a_while() {
        let mut l = ledger(4.0, 100);
        ask(&mut l, "a", ALICE, 4.0);
        ask(&mut l, "b", BOB, 4.0);
        let now = Instant::now();
        l.unfollow("a", ALICE, now);
        l.unfollow("b", BOB, now);
        let later = now + KEEP_PLACE;
        assert!(!l.reap(|_| true, later - Duration::from_secs(1)));
        // Followed again in time.
        assert!(l.claim("b", BOB, None));
        assert!(!l.reap(|_| true, later));
        l.unfollow("b", BOB, later);
        assert!(l.reap(|_| true, later + KEEP_PLACE));
        // A granted one needs nobody connected.
        assert_eq!(granted(&l), ["a"]);
    }

    #[test]
    fn a_request_without_a_client_is_not_granted() {
        let mut l = ledger(4.0, 100);
        ask(&mut l, "held", CAROL, 4.0);
        ask(&mut l, "a1", ALICE, 4.0);
        ask(&mut l, "a2", ALICE, 3.0);
        let now = Instant::now();
        l.unfollow("a1", ALICE, now);
        l.release("held", CAROL);
        // Its client has a moment to come back, and then others go ahead.
        assert!(!l.admit(0, now));
        assert!(l.admit(0, now + HOLD_LINE));
        assert_eq!(granted(&l), ["a2"]);
        l.release("a2", ALICE);
        assert!(!l.admit(0, now + HOLD_LINE));
        // It is still first in line for a client that does come back.
        assert!(l.claim("a1", ALICE, None));
        assert!(l.admit(0, now + HOLD_LINE));
        assert_eq!(granted(&l), ["a1"]);
    }

    #[test]
    fn a_restart_keeps_grants_places_and_turns() {
        let mut l = ledger(8.0, 100);
        ask(&mut l, "a", ALICE, 8.0);
        for (id, uid) in [("b1", BOB), ("b2", BOB), ("a2", ALICE)] {
            ask(&mut l, id, uid, 2.0);
        }
        let saved = serde_json::to_string(&l.save("boot")).unwrap();
        let mut smaller = l.rules.clone();
        smaller.budget.cpu = Some(4.0);
        let now = Instant::now();
        let mut l = Ledger::restore(smaller, serde_json::from_str(&saved).unwrap(), now);
        // Over budget, and still held.
        assert_eq!(l.used(|_| true).cpu, 8.0);
        assert!(!l.admit(0, Instant::now()));
        assert_eq!(l.status("b2", BOB).ahead, Some(2));
        assert!(l.claim("b1", BOB, None));
        assert!(l.claim("a2", ALICE, None));
        l.release("a", ALICE);
        l.admit(0, Instant::now());
        assert_eq!(granted(&l), ["a2", "b1"]);
        // Only those whose client came back stay in line.
        assert!(l.reap(|_| true, now + KEEP_PLACE));
        assert_eq!(l.status("b2", BOB).state, State::Gone);
    }

    #[test]
    fn labels_are_safe_to_print() {
        assert_eq!(clean_label("a\x1b[31mb\nc"), "a [31mb c");
        assert_eq!(clean_label(&"é".repeat(300)).len(), 256);
    }
}
