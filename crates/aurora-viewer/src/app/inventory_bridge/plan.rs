//! A companion's sorting plan: new folders and item moves that the resident
//! reviews once, sent in batches through the normal inventory edit path.
//!
//! Each batch is one step of the inventory's own history, so Undo takes it
//! back. Second Life does not answer a move (MoveInventoryItem is reliable
//! UDP): once everything is sent, the destination folders are read again and
//! only the items the server lists there count as verified.

use std::{
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    time::{Duration, Instant},
};

use aurora_net::inventory::{
    InvItem,
    operations::{Mutation, Operation},
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    app::App,
    theme::Palette,
    ui::{self, widgets},
    world::inventory::{FetchState, Inventory, actions},
};

pub(super) const MAX_BYTES: u64 = 8 * 1024 * 1024;
const MAX_MOVES: usize = 10_000;
const MAX_FOLDERS: usize = 500;
/// Moves per history step: the largest plan stays within `undo::LIMIT`.
const BATCH: usize = 250;
const BATCH_GAP: Duration = Duration::from_secs(1);
/// The time the simulator gets to file the moves before the folders are read.
const SETTLE: Duration = Duration::from_secs(3);
const READ_TIMEOUT: Duration = Duration::from_secs(30);
const READ_ATTEMPTS: usize = 3;

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Request {
    pub version: u32,
    pub request_id: Uuid,
    pub bridge_session: Uuid,
    /// New folders, each after its parent. Their ids only serve this plan.
    folders: Vec<NewFolder>,
    moves: Vec<Move>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct NewFolder {
    id: Uuid,
    parent_id: Uuid,
    name: String,
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Move {
    item_id: Uuid,
    source_id: Uuid,
    destination_id: Uuid,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Status {
    Running,
    Completed,
    /// Sent, but the server does not list every item where it was sent.
    Unverified,
    Stopped,
    Failed,
    Cancelled,
    Rejected,
    /// The inventory session ended while the plan ran.
    Interrupted,
}

/// Moves left out, by reason.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
struct Skipped {
    /// The item or one of its folders is no longer as in the plan.
    changed: usize,
    worn: usize,
    /// System folders, links, items of others.
    protected: usize,
    no_copy: usize,
}

impl Skipped {
    fn add(&mut self, reason: Skip) {
        match reason {
            Skip::Changed => self.changed += 1,
            Skip::Worn => self.worn += 1,
            Skip::Protected => self.protected += 1,
        }
    }

    fn total(self) -> usize {
        self.changed + self.worn + self.protected + self.no_copy
    }
}

#[derive(Serialize)]
pub(super) struct Report {
    request_id: Uuid,
    status: Status,
    total: usize,
    sent: usize,
    verified: usize,
    folders_created: usize,
    skipped: Skipped,
}

impl Report {
    /// The answer to a plan that never ran.
    pub fn refused(request_id: Uuid, status: Status) -> Self {
        Self {
            request_id,
            status,
            total: 0,
            sent: 0,
            verified: 0,
            folders_created: 0,
            skipped: Skipped::default(),
        }
    }

    pub fn id(&self) -> Uuid {
        self.request_id
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Skip {
    Changed,
    Worn,
    Protected,
}

/// The shape of a plan, whatever the inventory holds.
fn well_formed(plan: &Request) -> bool {
    if plan.moves.is_empty() || plan.moves.len() > MAX_MOVES || plan.folders.len() > MAX_FOLDERS {
        return false;
    }
    let mut pending: HashSet<Uuid> = plan.folders.iter().map(|folder| folder.id).collect();
    if pending.len() != plan.folders.len() || pending.contains(&Uuid::nil()) {
        return false;
    }
    for folder in &plan.folders {
        // a parent still pending comes after its child, or is the folder itself
        let reserved = matches!(folder.name.trim(), "#RLV" | "#Firestorm" | "#Aurora");
        if pending.contains(&folder.parent_id) || reserved || actions::clean_name(&folder.name).is_err() {
            return false;
        }
        pending.remove(&folder.id);
    }
    let mut items = HashSet::new();
    plan.moves.iter().all(|movement| items.insert(movement.item_id))
}

/// Whether a plan may take items from this folder or put some in it:
/// ordinary folders, the inventory root and the standard folders of the item
/// types, outside the outfits, the Trash, the received items, the Marketplace
/// and the viewers' support folders.
fn open_folder(inv: &Inventory, id: Uuid) -> bool {
    let kind = |id: &Uuid| inv.folders.get(id).map(|folder| folder.info.type_default);
    inv.folders.get(&id).is_some_and(|folder| folder.state == FetchState::Fetched)
        && matches!(kind(&id), Some(-1 | 0..=3 | 5..=8 | 10 | 13 | 20 | 21 | 56 | 57))
        && actions::destination(inv, id)
        && actions::under(inv, id, inv.root)
        && !actions::ancestors(inv, id)
            .any(|folder| actions::pinned(inv, folder) || matches!(kind(&folder), Some(14 | 16 | 46..=48 | 50 | 53 | 54)))
}

/// The item a move names, when it may leave its folder now.
fn movable<'a>(inv: &'a Inventory, movement: &Move, worn: &HashSet<Uuid>) -> Result<&'a InvItem, Skip> {
    let item = inv
        .items
        .get(&movement.item_id)
        .filter(|item| item.parent == movement.source_id)
        .ok_or(Skip::Changed)?;
    if worn.contains(&item.id) {
        return Err(Skip::Worn);
    }
    if matches!(item.asset_type, 24 | 25)
        || item.owner != inv.owner
        || item.group_owned
        || !actions::relocatable(inv, item.id, &HashSet::new())
    {
        return Err(Skip::Protected);
    }
    Ok(item)
}

fn no_copy(inv: &Inventory, item: &InvItem) -> bool {
    actions::held(inv, item) & actions::COPY == 0
}

/// A plan waiting for the resident's answer.
pub(super) struct Review {
    request: Request,
    ready: Vec<Move>,
    /// Moved only when the resident asks for it.
    no_copy: Vec<Move>,
    skipped: Skipped,
    include_no_copy: bool,
    opened: Instant,
}

impl Review {
    /// None when the plan is malformed or one of its folders cannot be made.
    pub fn new(inv: &Inventory, request: Request, worn: &HashSet<Uuid>) -> Option<Self> {
        if !well_formed(&request) {
            return None;
        }
        let mut new = HashSet::new();
        for folder in &request.folders {
            if inv.folders.contains_key(&folder.id) || !(new.contains(&folder.parent_id) || open_folder(inv, folder.parent_id)) {
                return None;
            }
            new.insert(folder.id);
        }
        // thousands of moves share a few folders: each is judged once
        let mut known: HashMap<Uuid, bool> = HashMap::new();
        let mut open = |id: Uuid| *known.entry(id).or_insert_with(|| open_folder(inv, id));
        let (mut ready, mut no_copies, mut skipped) = (Vec::new(), Vec::new(), Skipped::default());
        for movement in &request.moves {
            let places = movement.source_id != movement.destination_id
                && open(movement.source_id)
                && (new.contains(&movement.destination_id) || open(movement.destination_id));
            match movable(inv, movement, worn) {
                Err(reason) => skipped.add(reason),
                Ok(_) if !places => skipped.add(Skip::Protected),
                Ok(item) if no_copy(inv, item) => no_copies.push(*movement),
                Ok(_) => ready.push(*movement),
            }
        }
        Some(Self {
            request,
            ready,
            no_copy: no_copies,
            skipped,
            include_no_copy: false,
            opened: Instant::now(),
        })
    }

    pub fn id(&self) -> Uuid {
        self.request.request_id
    }

    /// How many moves the Apply button sends.
    fn count(&self) -> usize {
        self.ready.len() + if self.include_no_copy { self.no_copy.len() } else { 0 }
    }

    fn shown(&self, index: usize) -> Option<&Move> {
        self.ready.iter().chain(&self.no_copy).nth(index)
    }

    /// A folder's path, one of the plan's new folders included.
    fn path(&self, inv: &Inventory, id: Uuid) -> String {
        match self.request.folders.iter().find(|folder| folder.id == id) {
            Some(folder) => format!("{} / {}", self.path(inv, folder.parent_id), folder.name.trim()),
            None => ui::inventory::inventory_path(inv, id),
        }
    }

    pub fn start(mut self) -> Job {
        let total = self.request.moves.len();
        if self.include_no_copy {
            self.ready.append(&mut self.no_copy);
        } else {
            self.skipped.no_copy = self.no_copy.len();
        }
        // only the folders that receive something, and those around them
        let mut used: HashSet<Uuid> = self.ready.iter().map(|movement| movement.destination_id).collect();
        for folder in self.request.folders.iter().rev() {
            if used.contains(&folder.id) {
                used.insert(folder.parent_id);
            }
        }
        self.request.folders.retain(|folder| used.contains(&folder.id));
        Job {
            request_id: self.request.request_id,
            total,
            planned: self.ready.len(),
            folders: self.request.folders.into(),
            ids: HashMap::new(),
            moves: self.ready.into(),
            allow_no_copy: self.include_no_copy,
            in_flight: None,
            sent: Vec::new(),
            skipped: self.skipped,
            folders_created: 0,
            verified: 0,
            next: Instant::now(),
            stop: false,
            failed: false,
            phase: Phase::Sending,
        }
    }
}

#[derive(Clone, Copy)]
enum Phase {
    /// New folders, then moves.
    Sending,
    /// The folders are read again from `at`; `reading` since then.
    Checking {
        attempt: usize,
        at: Instant,
        reading: Option<Instant>,
    },
    Done(Status),
}

/// A change on its way, and what it holds.
struct InFlight {
    /// None until the edit path gives the change its request.
    request: Option<Uuid>,
    /// The new folders: the plan's id, then the one sent.
    folders: Vec<(Uuid, Uuid)>,
    /// The items, with their destination.
    moves: Vec<(Uuid, Uuid)>,
}

pub(super) struct Job {
    request_id: Uuid,
    total: usize,
    planned: usize,
    folders: VecDeque<NewFolder>,
    /// The folders made: the plan's id, then the server's.
    ids: HashMap<Uuid, Uuid>,
    moves: VecDeque<Move>,
    allow_no_copy: bool,
    in_flight: Option<InFlight>,
    /// Items sent, with their destination.
    sent: Vec<(Uuid, Uuid)>,
    skipped: Skipped,
    folders_created: usize,
    verified: usize,
    next: Instant,
    stop: bool,
    failed: bool,
    phase: Phase,
}

impl Job {
    pub fn current(&self) -> Report {
        self.report(match self.phase {
            Phase::Done(status) => status,
            _ => Status::Running,
        })
    }

    pub fn report(&self, status: Status) -> Report {
        Report {
            request_id: self.request_id,
            status,
            total: self.total,
            sent: self.sent.len(),
            verified: self.verified,
            folders_created: self.folders_created,
            skipped: self.skipped,
        }
    }

    pub fn done(&self) -> bool {
        matches!(self.phase, Phase::Done(_))
    }

    /// Our change is being handed to the edit path.
    pub fn sending(&self) -> bool {
        self.in_flight.as_ref().is_some_and(|change| change.request.is_none())
    }

    /// The edit path sends our change as `request`.
    pub fn submitted(&mut self, request: Uuid) {
        if let Some(change) = self.in_flight.as_mut().filter(|change| change.request.is_none()) {
            change.request = Some(request);
        }
    }

    pub fn owns(&self, request: Uuid) -> bool {
        self.in_flight.as_ref().is_some_and(|change| change.request == Some(request))
    }

    /// The answer to our change: the server's ids of the folders made, or
    /// None when it was refused.
    pub fn finish(&mut self, created: Option<&HashMap<Uuid, Uuid>>) {
        let Some(change) = self.in_flight.take() else { return };
        if let Some(created) = created {
            self.folders_created += change.folders.len();
            for (plan, sent) in change.folders {
                self.ids.insert(plan, created.get(&sent).copied().unwrap_or(sent));
            }
            self.sent.extend(change.moves);
        } else {
            self.failed = true;
        }
        self.next = Instant::now() + BATCH_GAP;
    }

    fn place(&self, id: Uuid) -> Uuid {
        self.ids.get(&id).copied().unwrap_or(id)
    }

    /// The next change to send: the new folders that share a parent, then
    /// the moves by batch. None once nothing is left.
    fn next_change(&mut self, inv: &Inventory, locked: &HashSet<Uuid>, worn: &HashSet<Uuid>) -> Option<Mutation> {
        self.next_folders(inv).or_else(|| self.next_moves(inv, locked, worn))
    }

    fn next_folders(&mut self, inv: &Inventory) -> Option<Mutation> {
        while let Some(parent) = self.folders.front().map(|folder| self.place(folder.parent_id)) {
            let mut change = Mutation::default();
            let mut made = Vec::new();
            while self.folders.front().is_some_and(|folder| self.place(folder.parent_id) == parent) {
                let Some(folder) = self.folders.pop_front() else { break };
                // one of that name made since the plan is used as it is
                if let Some(existing) = open_child(inv, parent, &folder.name) {
                    self.ids.insert(folder.id, existing);
                    continue;
                }
                let Ok(one) = actions::create_folder(parent, &folder.name) else {
                    // `well_formed` checked the name
                    continue;
                };
                if let Some(Operation::Folder { id, .. }) = one.operations.first() {
                    made.push((folder.id, *id));
                }
                change.operations.extend(one.operations);
                change.refresh.extend(one.refresh);
            }
            if !made.is_empty() {
                self.in_flight = Some(InFlight {
                    request: None,
                    folders: made,
                    moves: Vec::new(),
                });
                return Some(change);
            }
        }
        None
    }

    /// Every move is judged again: the inventory may have changed since the
    /// review.
    fn next_moves(&mut self, inv: &Inventory, locked: &HashSet<Uuid>, worn: &HashSet<Uuid>) -> Option<Mutation> {
        while !self.moves.is_empty() {
            let mut known: HashMap<Uuid, bool> = HashMap::new();
            let mut open = |id: Uuid| *known.entry(id).or_insert_with(|| open_folder(inv, id));
            let mut groups: BTreeMap<Uuid, Vec<Uuid>> = BTreeMap::new();
            for _ in 0..BATCH {
                let Some(movement) = self.moves.pop_front() else { break };
                // a folder the plan just made may not be read yet
                let made = self.ids.get(&movement.destination_id).copied();
                let to = made.unwrap_or(movement.destination_id);
                let places = open(movement.source_id) && (made.is_some() || open(to)) && to != movement.source_id;
                match movable(inv, &movement, worn) {
                    Err(reason) => self.skipped.add(reason),
                    Ok(_) if !places => self.skipped.add(Skip::Changed),
                    Ok(item) if !self.allow_no_copy && no_copy(inv, item) => self.skipped.no_copy += 1,
                    Ok(_) => groups.entry(to).or_default().push(movement.item_id),
                }
            }
            let mut change = Mutation::default();
            let mut moves = Vec::new();
            for (to, items) in groups {
                match actions::move_selection(inv, &items, to, locked, worn) {
                    Ok(one) => {
                        change.operations.extend(one.operations);
                        change.refresh.extend(one.refresh);
                        moves.extend(items.into_iter().map(|item| (item, to)));
                    }
                    Err(_) => self.skipped.protected += items.len(),
                }
            }
            if !moves.is_empty() {
                change.refresh.sort_unstable();
                change.refresh.dedup();
                self.in_flight = Some(InFlight {
                    request: None,
                    folders: Vec::new(),
                    moves,
                });
                return Some(change);
            }
        }
        None
    }

    /// The items the server lists where they were sent, and the folders that
    /// miss some.
    fn arrived(&self, inv: &Inventory) -> (usize, HashSet<Uuid>) {
        let mut wanted: HashMap<Uuid, HashSet<Uuid>> = HashMap::new();
        for (item, to) in &self.sent {
            wanted.entry(*to).or_default().insert(*item);
        }
        let (mut verified, mut missing) = (0, HashSet::new());
        for (folder, items) in wanted {
            let listed = inv.folders.get(&folder).filter(|folder| folder.state == FetchState::Fetched);
            let found = listed.map_or(0, |folder| folder.items.iter().filter(|item| items.contains(item)).count());
            verified += found;
            if found < items.len() {
                missing.insert(folder);
            }
        }
        (verified, missing)
    }

    fn end(&mut self) {
        self.phase = Phase::Done(if self.failed {
            Status::Failed
        } else if self.stop {
            Status::Stopped
        } else if self.verified < self.sent.len() {
            Status::Unverified
        } else {
            Status::Completed
        });
    }

    /// Reads the destinations again until they list what was sent. True once
    /// the plan is over. `local`: the demo, which has no server to ask.
    fn check(&mut self, inv: &mut Inventory, local: bool, now: Instant) -> bool {
        let Phase::Checking { attempt, at, reading } = self.phase else {
            return false;
        };
        let Some(since) = reading else {
            if now < at && !local {
                return false;
            }
            let folders: HashSet<Uuid> = if attempt == 0 {
                self.sent.iter().map(|(_, to)| *to).collect()
            } else {
                self.arrived(inv).1
            };
            if !local {
                inv.mark_unread(folders.iter().copied());
                for folder in folders {
                    inv.request(folder);
                }
            }
            self.phase = Phase::Checking {
                attempt,
                at,
                reading: Some(now),
            };
            return false;
        };
        let waiting = self.sent.iter().any(|(_, to)| {
            inv.folders
                .get(to)
                .is_some_and(|folder| matches!(folder.state, FetchState::Unknown | FetchState::Fetching))
        });
        if waiting && now.duration_since(since) < READ_TIMEOUT {
            return false;
        }
        let (verified, missing) = self.arrived(inv);
        self.verified = verified;
        if missing.is_empty() || attempt + 1 >= READ_ATTEMPTS {
            self.end();
            return true;
        }
        self.phase = Phase::Checking {
            attempt: attempt + 1,
            at: now + SETTLE,
            reading: None,
        };
        false
    }
}

/// The open folder of that name in `parent`, whatever the case.
fn open_child(inv: &Inventory, parent: Uuid, name: &str) -> Option<Uuid> {
    let wanted = name.trim().to_lowercase();
    inv.folders.get(&parent)?.children.iter().copied().find(|id| {
        inv.folders
            .get(id)
            .is_some_and(|folder| folder.info.name.trim().to_lowercase() == wanted)
            && open_folder(inv, *id)
    })
}

impl App {
    /// Carries the approved plan on, one change at a time, while no other
    /// inventory change is under way.
    pub(in crate::app) fn step_inventory_plan(&mut self) {
        let now = Instant::now();
        let Some(job) = &mut self.inventory_bridge.plan else { return };
        if job.in_flight.is_some() {
            return;
        }
        match job.phase {
            Phase::Done(_) => {}
            Phase::Checking { .. } => {
                if job.check(&mut self.world.inventory, self.demo, now) {
                    self.inventory_bridge.report_plan();
                }
            }
            Phase::Sending => {
                if !(job.stop || job.failed) {
                    if now < job.next || self.inventory_ui.pending.is_some() {
                        return;
                    }
                    let worn = ui::appearance::items::worn_items(&self.world);
                    if let Some(change) = job.next_change(&self.world.inventory, &self.settings.inventory.protected, &worn) {
                        self.inventory_ui.consume_clipboard = false;
                        self.edit_inventory(change, false, Uuid::nil());
                        // the edit path can refuse a change without an answer
                        if let Some(job) = self.inventory_bridge.plan.as_mut().filter(|job| job.sending()) {
                            job.finish(None);
                        }
                        self.inventory_bridge.report_plan();
                        return;
                    }
                }
                job.phase = Phase::Checking {
                    attempt: 0,
                    at: now + SETTLE,
                    reading: None,
                };
            }
        }
    }

    pub(super) fn inventory_plan_ui(&mut self, ctx: &egui::Context, p: &Palette) {
        if self.inventory_bridge.plan_review.is_some() {
            self.plan_review_ui(ctx, p);
        } else if self.inventory_bridge.plan.is_some() {
            self.plan_progress_ui(ctx, p);
        }
    }

    fn plan_review_ui(&mut self, ctx: &egui::Context, p: &Palette) {
        let inv = &self.world.inventory;
        let Some(review) = &mut self.inventory_bridge.plan_review else {
            return;
        };
        let mut answer = None;
        widgets::Modal::new(egui::Id::unique(("inventory-bridge-plan", review.id()))).show(ctx, |ui| {
            ui.set_width(620.0);
            ui.heading(aurora_i18n::tr!("inventory-plan-title"));
            ui.label(aurora_i18n::tr!("inventory-plan-help"));
            ui.add_space(6.0);
            let count = review.count();
            let moves = aurora_i18n::tr!("inventory-plan-moves", count = count as i64);
            ui.label(egui::RichText::new(moves).strong().color(p.ink));
            if !review.request.folders.is_empty() {
                ui.label(aurora_i18n::tr!(
                    "inventory-plan-folders",
                    count = review.request.folders.len() as i64
                ));
            }
            ui.add_space(4.0);
            egui::ScrollArea::vertical()
                .max_height(300.0)
                .auto_shrink([false, true])
                .show_rows(ui, 36.0, count, |ui, range| {
                    for movement in range.filter_map(|index| review.shown(index)) {
                        let name = inv.items.get(&movement.item_id).map_or("", |item| item.name.as_str());
                        let places = format!(
                            "{}  →  {}",
                            review.path(inv, movement.source_id),
                            review.path(inv, movement.destination_id)
                        );
                        ui.allocate_ui(egui::vec2(ui.available_width(), 36.0), |ui| {
                            ui.set_min_height(36.0);
                            ui.spacing_mut().item_spacing.y = 0.0;
                            ui.add(egui::Label::new(egui::RichText::new(name).color(p.ink)).truncate());
                            ui.add(egui::Label::new(egui::RichText::new(&places).size(11.5).color(p.muted)).truncate())
                                .on_hover_text(places);
                        });
                    }
                });
            ui.add_space(6.0);
            if !review.no_copy.is_empty() {
                let label = aurora_i18n::tr!("inventory-plan-no-copy", count = review.no_copy.len() as i64);
                widgets::checkbox(ui, p, &mut review.include_no_copy, label);
            }
            skipped_ui(ui, p, review.skipped);
            ui.label(egui::RichText::new(aurora_i18n::tr!("inventory-plan-undo")).color(p.muted));
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let apply = widgets::action_button_if(
                    ui,
                    p,
                    "check",
                    aurora_i18n::tr!("common-apply"),
                    widgets::ActionKind::Primary,
                    egui::vec2(0.0, 28.0),
                    review.count() > 0,
                );
                if apply.clicked() {
                    answer = Some(true);
                }
                if widgets::flat_button(ui, p, aurora_i18n::tr!("common-cancel")).clicked() {
                    answer = Some(false);
                }
            });
        });
        // AURORA_DEMO_INVENTORY_PLAN=apply: the offline demo, and only it,
        // answers its own review
        if self.demo
            && review.count() > 0
            && review.opened.elapsed() > Duration::from_secs(6)
            && std::env::var("AURORA_DEMO_INVENTORY_PLAN").is_ok_and(|mode| mode == "apply")
        {
            answer = Some(true);
        }
        if let Some(approved) = answer {
            self.inventory_bridge.answer_plan(approved);
        }
    }

    fn plan_progress_ui(&mut self, ctx: &egui::Context, p: &Palette) {
        let Some(job) = &mut self.inventory_bridge.plan else { return };
        let mut close = false;
        widgets::Modal::new(egui::Id::unique(("inventory-bridge-plan-progress", job.request_id))).show(ctx, |ui| {
            ui.set_width(420.0);
            ui.heading(aurora_i18n::tr!("inventory-plan-progress-title"));
            ui.add_space(6.0);
            let (sent, verified) = (job.sent.len() as i64, job.verified as i64);
            let status: String = match job.phase {
                Phase::Sending => aurora_i18n::tr!(
                    "inventory-plan-sending",
                    sent = aurora_i18n::integer(sent),
                    total = aurora_i18n::integer(job.planned as i64)
                ),
                Phase::Checking { .. } => aurora_i18n::tr!("inventory-plan-checking").into(),
                Phase::Done(Status::Completed) => aurora_i18n::tr!("inventory-plan-completed", count = verified),
                Phase::Done(Status::Stopped) => aurora_i18n::tr!("inventory-plan-stopped", count = verified),
                Phase::Done(Status::Failed) => aurora_i18n::tr!("inventory-plan-failed", count = verified),
                Phase::Done(_) => aurora_i18n::tr!(
                    "inventory-plan-unverified",
                    verified = aurora_i18n::integer(verified),
                    sent = aurora_i18n::integer(sent)
                ),
            };
            ui.label(egui::RichText::new(status).color(p.ink));
            ui.add_space(4.0);
            if job.done() {
                skipped_ui(ui, p, job.skipped);
                if sent > 0 {
                    ui.label(egui::RichText::new(aurora_i18n::tr!("inventory-plan-undo")).color(p.muted));
                }
                ui.add_space(8.0);
                close = widgets::flat_button(ui, p, aurora_i18n::tr!("common-close")).clicked();
                return;
            }
            let width = ui.available_width();
            widgets::progress(ui, p, "inventory-plan", sent as f32 / job.planned.max(1) as f32, width, "", None);
            ui.add_space(8.0);
            if matches!(job.phase, Phase::Sending) && !job.stop && widgets::flat_button(ui, p, aurora_i18n::tr!("common-stop")).clicked() {
                job.stop = true;
            }
        });
        if close {
            self.inventory_bridge.plan = None;
        }
    }
}

fn skipped_ui(ui: &mut egui::Ui, p: &Palette, skipped: Skipped) {
    if skipped.total() == 0 {
        return;
    }
    let title = aurora_i18n::tr!("inventory-plan-skipped", count = skipped.total() as i64);
    ui.label(egui::RichText::new(title).color(p.warn));
    for (count, reason) in [
        (skipped.worn, aurora_i18n::tr!("inventory-plan-skipped-worn")),
        (skipped.protected, aurora_i18n::tr!("inventory-plan-skipped-protected")),
        (skipped.changed, aurora_i18n::tr!("inventory-plan-skipped-changed")),
        (skipped.no_copy, aurora_i18n::tr!("inventory-plan-skipped-no-copy")),
    ] {
        if count > 0 {
            let line = format!("{reason} {}", aurora_i18n::integer(count as i64));
            ui.label(egui::RichText::new(line).color(p.muted));
        }
    }
}

#[cfg(test)]
#[path = "plan_tests.rs"]
mod tests;
