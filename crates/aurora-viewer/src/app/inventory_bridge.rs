//! Opt-in local inventory metadata for a companion application.

use std::{
    collections::HashSet,
    io::Read,
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime},
};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::App;
use crate::{
    theme::Palette,
    ui,
    world::inventory::{FetchState, Inventory, actions},
};

const FILE: &str = "inventory-snapshot.json";
const MIN_INTERVAL: Duration = Duration::from_secs(2);
const REFRESH_INTERVAL: Duration = Duration::from_secs(60);

pub(super) struct Bridge {
    path: Option<PathBuf>,
    last: Option<(Uuid, u64, Instant)>,
    session: Option<(Uuid, Uuid)>,
    next_read: Option<Instant>,
    reader: Option<crossbeam_channel::Receiver<Option<MoveRequest>>>,
    review: Option<MoveRequest>,
    approved: Option<MoveRequest>,
    in_flight: Option<(Uuid, MoveRequest)>,
    handled: HashSet<Uuid>,
}

#[derive(Serialize)]
struct Snapshot {
    version: u32,
    bridge_session: Uuid,
    captured_unix_seconds: u64,
    root_id: Uuid,
    generation: u64,
    complete: bool,
    folders: Vec<Folder>,
    items: Vec<Item>,
}

#[derive(Serialize)]
struct Folder {
    id: Uuid,
    parent_id: Option<Uuid>,
    name: String,
    folder_type: i32,
    fetched: bool,
}

#[derive(Serialize)]
struct Item {
    id: Uuid,
    parent_id: Uuid,
    name: String,
    asset_type: i32,
    inventory_type: i32,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
struct MoveRequest {
    version: u32,
    request_id: Uuid,
    bridge_session: Uuid,
    item_id: Uuid,
    source_id: Uuid,
    destination_id: Uuid,
}

#[derive(Serialize)]
struct MoveResult {
    request_id: Uuid,
    status: &'static str,
}

impl Bridge {
    pub(super) fn new(directory: Option<&Path>) -> Self {
        Self {
            path: directory.map(|directory| directory.join(FILE)),
            last: None,
            session: None,
            next_read: None,
            reader: None,
            review: None,
            approved: None,
            in_flight: None,
            handled: HashSet::new(),
        }
    }

    pub(super) fn end_session(&mut self) {
        let Some((_, session)) = self.session.take() else { return };
        self.last = None;
        self.next_read = None;
        self.reader = None;
        if let Some(request) = self.review.take() {
            self.result(request, "cancelled");
        }
        if let Some((_, request)) = self.in_flight.take() {
            self.result(request, "unverified");
        }
        self.handled.clear();
        if let Some(path) = self.path.clone() {
            crate::saves::replace(path.clone(), move || {
                if owns_snapshot(&path, session)
                    && let Err(error) = std::fs::remove_file(path)
                    && error.kind() != std::io::ErrorKind::NotFound
                {
                    log::warn!("Could not retire inventory bridge snapshot: {}", error.kind());
                }
            });
        }
    }

    pub(super) fn poll(&mut self, inventory: &Inventory) {
        if self.path.is_none() {
            return;
        }
        if inventory.root.is_nil() || inventory.requests_held() {
            self.end_session();
            return;
        }
        if self.session.is_none_or(|(root, _)| root != inventory.root) {
            self.end_session();
            self.session = Some((inventory.root, Uuid::new_v4()));
        }
        if let Some((_, session)) = self.session {
            self.publish(inventory, session);
            self.poll_request(session);
        }
    }

    fn publish(&mut self, inventory: &Inventory, session: Uuid) {
        let Some(path) = self.path.as_ref() else { return };
        let root = inventory.root;
        if root.is_nil() || inventory.requests_held() {
            return;
        }
        let now = Instant::now();
        if let Some((previous_root, generation, when)) = self.last
            && previous_root == root
            && (now.duration_since(when) < MIN_INTERVAL
                || (generation == inventory.generation && now.duration_since(when) < REFRESH_INTERVAL))
        {
            return;
        }
        let mut snapshot = Snapshot::capture(inventory, session);
        self.last = Some((root, inventory.generation, now));
        let path = path.clone();
        crate::saves::replace(path.clone(), move || {
            snapshot.folders.sort_unstable_by_key(|folder| folder.id);
            snapshot.items.sort_unstable_by_key(|item| item.id);
            let result = serde_json::to_vec(&snapshot)
                .map_err(std::io::Error::other)
                .and_then(|bytes| crate::atomic_file::publish(&path, &bytes));
            if let Err(error) = result {
                log::warn!("Could not publish inventory bridge snapshot: {}", error.kind());
            }
        });
    }

    fn poll_request(&mut self, session: Uuid) {
        if self.review.is_some() || self.in_flight.is_some() {
            return;
        }
        if let Some(reader) = &self.reader {
            match reader.try_recv() {
                Ok(candidate) => self.review = candidate.filter(|request| !self.handled.contains(&request.request_id)),
                Err(crossbeam_channel::TryRecvError::Empty) => return,
                Err(crossbeam_channel::TryRecvError::Disconnected) => {}
            }
            self.reader = None;
        }
        let now = Instant::now();
        if self.review.is_some() || self.next_read.is_some_and(|next| next > now) {
            return;
        }
        let Some(directory) = self.path.as_deref().and_then(Path::parent).map(Path::to_path_buf) else {
            return;
        };
        let handled = self.handled.clone();
        let (sender, receiver) = crossbeam_channel::bounded(1);
        self.next_read = Some(now + MIN_INTERVAL);
        crate::saves::replace(directory.join(".read-inventory-moves"), move || {
            let _ = sender.send(read_request(&directory, session, &handled));
        });
        self.reader = Some(receiver);
    }

    fn result(&mut self, request: MoveRequest, status: &'static str) {
        self.handled.insert(request.request_id);
        if let Some(directory) = self.path.as_deref().and_then(Path::parent) {
            let path = directory.join(format!("inventory-result-{}.json", request.request_id));
            let result = MoveResult {
                request_id: request.request_id,
                status,
            };
            crate::saves::replace(path.clone(), move || {
                if let Err(error) = serde_json::to_vec(&result)
                    .map_err(std::io::Error::other)
                    .and_then(|bytes| crate::atomic_file::publish(&path, &bytes))
                {
                    log::warn!("Could not publish inventory bridge move result: {}", error.kind());
                }
            });
        }
    }

    pub(super) fn finish(&mut self, request: Uuid, confirmed: bool, inv: &Inventory) {
        if let Some((_, movement)) = self.in_flight.take_if(|(network_id, _)| *network_id == request) {
            let matches = inv
                .items
                .get(&movement.item_id)
                .is_some_and(|item| item.parent == movement.destination_id);
            self.result(movement, if confirmed && matches { "verified" } else { "unverified" });
        }
    }

    pub(super) fn submitted(&mut self, network_id: Uuid) {
        if let Some(request) = self.approved.take() {
            self.in_flight = Some((network_id, request));
            self.result(request, "submitted");
        }
    }
}

impl Snapshot {
    fn capture(inventory: &Inventory, bridge_session: Uuid) -> Self {
        let mut snapshot = Self {
            version: 1,
            bridge_session,
            captured_unix_seconds: SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs(),
            root_id: inventory.root,
            generation: inventory.generation,
            complete: inventory.background_idle,
            folders: Vec::new(),
            items: Vec::new(),
        };
        let mut visited = HashSet::new();
        let mut pending = vec![(inventory.root, None)];
        while let Some((id, parent_id)) = pending.pop() {
            let Some(folder) = inventory.folders.get(&id) else {
                snapshot.complete = false;
                continue;
            };
            if folder.library || parent_id.is_some_and(|parent| folder.info.parent != parent) || !visited.insert(id) {
                continue;
            }
            let fetched = folder.state == FetchState::Fetched;
            snapshot.complete &= fetched;
            snapshot.folders.push(Folder {
                id,
                parent_id,
                name: folder.info.name.clone(),
                folder_type: folder.info.type_default,
                fetched,
            });
            pending.extend(folder.children.iter().map(|child| (*child, Some(id))));
            for item in folder.items.iter().filter_map(|id| inventory.items.get(id)) {
                if item.parent == id {
                    snapshot.items.push(Item {
                        id: item.id,
                        parent_id: id,
                        name: item.name.clone(),
                        asset_type: item.asset_type,
                        inventory_type: item.inv_type,
                    });
                }
            }
        }
        snapshot
    }
}

fn read_request(directory: &Path, session: Uuid, handled: &HashSet<Uuid>) -> Option<MoveRequest> {
    std::fs::read_dir(directory).ok()?.filter_map(Result::ok).find_map(|entry| {
        let filename = entry.file_name();
        let id = Uuid::parse_str(filename.to_str()?.strip_prefix("inventory-move-")?.strip_suffix(".json")?).ok()?;
        if handled.contains(&id) || !entry.file_type().ok()?.is_file() || directory.join(format!("inventory-result-{id}.json")).is_file() {
            return None;
        }
        let mut bytes = Vec::new();
        std::fs::File::open(entry.path()).ok()?.take(4097).read_to_end(&mut bytes).ok()?;
        if bytes.len() > 4096 {
            return None;
        }
        let request: MoveRequest = serde_json::from_slice(&bytes).ok()?;
        (request.version == 1 && request.request_id == id && request.bridge_session == session).then_some(request)
    })
}

fn owns_snapshot(path: &Path, session: Uuid) -> bool {
    let prefix = format!("{{\"version\":1,\"bridge_session\":\"{session}\"");
    let mut bytes = vec![0; prefix.len()];
    std::fs::File::open(path).and_then(|mut file| file.read_exact(&mut bytes)).is_ok() && bytes == prefix.as_bytes()
}

fn valid_move(inv: &Inventory, request: MoveRequest, worn: &HashSet<Uuid>) -> bool {
    let Some(item) = inv.items.get(&request.item_id) else {
        return false;
    };
    if item.parent != request.source_id
        || request.source_id == request.destination_id
        || matches!(item.asset_type, 24 | 25)
        || item.owner != inv.owner
        || item.group_owned
        || actions::held(inv, item) & actions::COPY == 0
        || worn.contains(&item.id)
        || !actions::relocatable(inv, item.id, worn)
    {
        return false;
    }
    [request.source_id, request.destination_id].into_iter().all(|id| {
        inv.folders
            .get(&id)
            .is_some_and(|folder| folder.state == FetchState::Fetched && folder.info.type_default == -1)
            && actions::destination(inv, id)
            && actions::under(inv, id, inv.root)
            && !actions::ancestors(inv, id).any(|folder| actions::pinned(inv, folder))
            && !actions::in_type(inv, id, 16)
            && !actions::in_type(inv, id, 50)
            && !actions::in_type(inv, id, 53)
    })
}

impl App {
    pub(super) fn inventory_bridge_ui(&mut self, ctx: &egui::Context, p: &Palette) {
        let Some(request) = self.inventory_bridge.review else { return };
        let inv = &self.world.inventory;
        let worn = ui::appearance::items::worn_items(&self.world);
        let Some(item) = inv.items.get(&request.item_id).filter(|_| valid_move(inv, request, &worn)) else {
            self.inventory_bridge.review = None;
            self.inventory_bridge.result(request, "rejected");
            return;
        };
        let from = ui::inventory::inventory_path(inv, request.source_id);
        let to = ui::inventory::inventory_path(inv, request.destination_id);
        let mut answer = None;
        ui::widgets::Modal::new(egui::Id::unique(("inventory-bridge-move", request.request_id))).show(ctx, |ui| {
            ui.set_max_width(460.0);
            ui.heading(aurora_i18n::tr!("inventory-bridge-review-title"));
            ui.label(aurora_i18n::tr!("inventory-bridge-review-item", item = item.name.as_str()));
            ui.monospace(request.item_id.to_string());
            ui.label(aurora_i18n::tr!("inventory-bridge-review-source", folder = from.as_str()));
            ui.monospace(request.source_id.to_string());
            ui.label(aurora_i18n::tr!("inventory-bridge-review-destination", folder = to.as_str()));
            ui.monospace(request.destination_id.to_string());
            ui.horizontal(|ui| {
                if ui.button(aurora_i18n::tr!("common-cancel")).clicked() {
                    answer = Some(false);
                }
                ui.add_enabled_ui(self.inventory_ui.pending.is_none(), |ui| {
                    if ui::widgets::primary_button_sized(ui, p, aurora_i18n::tr!("common-move"), egui::vec2(80.0, 28.0)).clicked() {
                        answer = Some(true);
                    }
                });
            });
        });
        let Some(approved) = answer else { return };
        self.inventory_bridge.review = None;
        if !approved {
            self.inventory_bridge.result(request, "cancelled");
            return;
        }
        let Ok(change) = actions::move_selection(inv, &[request.item_id], request.destination_id, &worn, &worn) else {
            self.inventory_bridge.result(request, "rejected");
            return;
        };
        self.inventory_ui.consume_clipboard = false;
        self.inventory_bridge.approved = Some(request);
        self.edit_inventory(change, false, Uuid::nil());
        if self.inventory_bridge.approved.take().is_some() {
            self.inventory_bridge.result(request, "rejected");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::inventory::Folder;
    use aurora_net::inventory::{InvFolder, InvItem};

    fn fixture() -> (Inventory, MoveRequest) {
        let root = Uuid::from_u128(1);
        let owner = Uuid::from_u128(2);
        let source_id = Uuid::from_u128(3);
        let destination_id = Uuid::from_u128(4);
        let item_id = Uuid::from_u128(5);
        let lib = Uuid::from_u128(6);
        let mut inventory = Inventory {
            root,
            owner,
            background_idle: true,
            ..Default::default()
        };
        for (id, parent, kind, children, items) in [
            (root, Uuid::nil(), 8, vec![source_id, destination_id, lib], vec![]),
            (source_id, root, -1, vec![], vec![item_id]),
            (destination_id, root, -1, vec![], vec![]),
            (lib, root, -1, vec![], vec![]),
        ] {
            inventory.folders.insert(
                id,
                Folder {
                    info: InvFolder {
                        id,
                        parent,
                        type_default: kind,
                        ..Default::default()
                    },
                    children,
                    items,
                    state: FetchState::Fetched,
                    library: id == lib,
                },
            );
        }
        inventory.items.insert(
            item_id,
            InvItem {
                id: item_id,
                parent: source_id,
                owner,
                base_mask: actions::COPY,
                owner_mask: actions::COPY,
                ..Default::default()
            },
        );
        (
            inventory,
            MoveRequest {
                version: 1,
                request_id: Uuid::new_v4(),
                bridge_session: Uuid::new_v4(),
                item_id,
                source_id,
                destination_id,
            },
        )
    }

    #[test]
    fn inventory_bridge_exports_personal_metadata_and_reports_unfetched_folders() {
        let (mut inventory, request) = fixture();
        inventory.folders.get_mut(&request.destination_id).unwrap().state = FetchState::Fetching;
        let snapshot = Snapshot::capture(&inventory, request.bridge_session);
        assert_eq!(snapshot.folders.len(), 3);
        assert_eq!(snapshot.items.len(), 1);
        assert!(!snapshot.complete);
        let json = serde_json::to_value(snapshot).unwrap();
        assert!(json["items"][0].get("asset_id").is_none());
    }

    #[test]
    fn inventory_bridge_refuses_changed_worn_no_copy_link_and_system_moves() {
        let (mut inventory, request) = fixture();
        assert!(valid_move(&inventory, request, &HashSet::new()));
        assert!(!valid_move(&inventory, request, &HashSet::from([request.item_id])));
        assert!(!valid_move(
            &inventory,
            MoveRequest {
                source_id: inventory.root,
                ..request
            },
            &HashSet::new()
        ));
        let original = inventory.items.get(&request.item_id).unwrap().clone();
        for item in [
            InvItem {
                owner_mask: 0,
                ..original.clone()
            },
            InvItem {
                asset_type: 24,
                ..original.clone()
            },
            InvItem {
                owner: Uuid::from_u128(9),
                ..original.clone()
            },
        ] {
            inventory.items.insert(request.item_id, item);
            assert!(!valid_move(&inventory, request, &HashSet::new()));
        }
        inventory.items.insert(request.item_id, original);
        inventory.folders.get_mut(&request.destination_id).unwrap().info.type_default = 14;
        assert!(!valid_move(&inventory, request, &HashSet::new()));
    }
}
